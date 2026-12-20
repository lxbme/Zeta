use std::time::{Duration, Instant};
use zeta_core::{EditId, EngineAction, Outcome};
use zeta_protocol::{EditEvidence, EditReceipt, EditReply};

use std::collections::VecDeque;
use unicode_segmentation::GraphemeCursor;
use zeta_core::{KeyEvent, keysym};

const ECHO_TIMEOUT: Duration = Duration::from_millis(250);

/// A real surrounding_text event, including the context after the cursor.
/// The compositor reports UTF-8 byte offsets. Never round a malformed offset.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Echo {
    pub focus_epoch: u64,
    pub text: String,
    pub cursor: usize,
    pub anchor: usize,
}

pub(super) fn safe_cursor(text: &str, cursor: usize, anchor: usize) -> bool {
    cursor == anchor
        && text.is_char_boundary(cursor)
        && GraphemeCursor::new(cursor, text.len(), true).is_boundary(text, 0) == Ok(true)
}

pub(super) fn delete_bytes(text: &str, cursor: usize, anchor: usize, chars: usize) -> Option<u32> {
    let before = text.get(..cursor)?;
    let (start, _) = before.char_indices().rev().nth(chars.checked_sub(1)?)?;
    // A scalar boundary can still split an accent or a ZWJ emoji.
    if !safe_cursor(text, start, start) || !safe_cursor(text, cursor, anchor) {
        return None;
    }
    (cursor - start).try_into().ok()
}

impl Echo {
    fn before(&self) -> Option<&str> {
        if !safe_cursor(&self.text, self.cursor, self.anchor) {
            return None;
        }
        self.text.get(..self.cursor)
    }

    fn delete_bytes(&self, chars: usize) -> Option<u32> {
        delete_bytes(&self.text, self.cursor, self.anchor, chars)
    }

    fn replace(&self, bytes: u32, text: &str) -> Option<Self> {
        let start = self.cursor.checked_sub(bytes as usize)?;
        self.before()?.get(..start)?;
        let mut next = self.clone();
        next.text.replace_range(start..self.cursor, text);
        next.cursor = start + text.len();
        next.anchor = next.cursor;
        Some(next)
    }
}

/// Immutable snapshot used for both the request and the pre-send comparison.
pub(super) struct Evidence {
    focus_epoch: u64,
    echo: Option<Echo>,
    temporary_preedit: bool,
    completed_boundary: bool,
}

impl Evidence {
    pub fn request(&self) -> EditEvidence {
        EditEvidence {
            confirmed_before: self.echo.as_ref().and_then(Echo::before).map(str::to_owned),
            temporary_preedit: self.temporary_preedit,
            completed_boundary: self.completed_boundary,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum DeliveryPlan {
    Send(u32),
    Reject,
    Duplicate,
}

struct Waiting {
    id: EditId,
    deleted: Option<Echo>,
    target: Option<Echo>,
    deadline: Instant,
}

/// Provenance of the last forwarded keys. Only a confirmed run of at
/// least two letters can lose one and still be the same stream word.
#[derive(Default, PartialEq, Eq)]
enum LetterRun {
    #[default]
    None,
    One,
    Several,
    Deleting,
    Retyping,
    Confirming,
}

/// Only one edit can be in flight. Predictions never become evidence until
/// the application reports the exact same buffer and collapsed cursor.
#[derive(Default)]
pub(super) struct Delivery {
    // A cursor change revokes permission to edit but a late rejection still
    // applies to this widget until a new focus or privacy context starts.
    context_start: u64,
    focus_epoch: u64,
    observed: Option<Echo>,
    predictions: VecDeque<Echo>,
    predicted_at: Option<Instant>,
    letters: LetterRun,
    waiting: Option<Waiting>,
    last: Option<(u64, u64)>,
    fallback: bool,
    fallbacks: u64,
    completed_boundary: bool,
    external_edit: bool,
}

impl Delivery {
    pub fn change_focus(&mut self, epoch: u64) -> Option<EditReceipt> {
        let pending = self.waiting.take();
        *self = Self {
            context_start: epoch,
            focus_epoch: epoch,
            fallbacks: self.fallbacks,
            ..Self::default()
        };
        pending.map(|edit| EditReceipt {
            id: edit.id,
            outcome: Outcome::Unknown,
        })
    }

    pub fn evidence(&self, chromium: bool) -> Evidence {
        let confirmed = self.predictions.is_empty() && self.waiting.is_none();
        Evidence {
            focus_epoch: self.focus_epoch,
            echo: if confirmed {
                self.observed.clone()
            } else {
                None
            },
            temporary_preedit: chromium || self.fallback,
            completed_boundary: self.completed_boundary,
        }
    }

    pub fn word_boundary(key: &KeyEvent) -> bool {
        !key.modifiers.has_non_shift()
            && (matches!(key.keyval, keysym::RETURN | keysym::KP_ENTER)
                || matches!(
                    key.as_ascii_char(),
                    Some(' ' | ',' | '.' | '?' | '!' | ';' | ':')
                ))
    }

    pub fn bypassed(&mut self, key: &KeyEvent) {
        self.forget_echo();
        if Self::word_boundary(key) {
            self.completed_boundary = true;
            self.degrade("locally forwarded boundary");
        }
    }

    pub fn accepted_key(&mut self) {
        self.completed_boundary = false;
    }

    pub fn plan(&self, edit: &EditReply, evidence: &Evidence) -> DeliveryPlan {
        let id = &edit.id;
        if self
            .last
            .is_some_and(|(daemon, seq)| daemon == id.daemon_epoch && seq >= id.op_seq)
        {
            return DeliveryPlan::Duplicate;
        }
        if id.focus_epoch != self.focus_epoch
            || evidence.focus_epoch != self.focus_epoch
            || self.correcting()
            || self.waiting.is_some()
            || self
                .observed
                .as_ref()
                .is_some_and(|echo| echo.before().is_none())
        {
            return DeliveryPlan::Reject;
        }
        let EngineAction::Commit {
            delete_before_chars,
            ..
        } = &edit.action
        else {
            return DeliveryPlan::Reject;
        };
        if *delete_before_chars == 0 {
            return DeliveryPlan::Send(0);
        }
        let (Some(echo), Some(suffix)) = (&evidence.echo, &edit.expected_suffix) else {
            return DeliveryPlan::Reject;
        };
        if self.fallback
            || evidence.temporary_preedit
            || edit.chromium_client
            || !self.predictions.is_empty()
            || self.observed.as_ref() != Some(echo)
            || !echo.before().is_some_and(|s| s.ends_with(suffix))
            || echo.delete_bytes(*delete_before_chars).map(|n| n as usize) != Some(suffix.len())
        {
            return DeliveryPlan::Reject;
        }
        DeliveryPlan::Send(suffix.len() as u32)
    }

    pub fn degrade(&mut self, reason: &'static str) {
        if !self.fallback {
            self.fallback = true;
            self.fallbacks = self.fallbacks.saturating_add(1);
            tracing::info!(
                reason,
                count = self.fallbacks,
                "using preedit at next boundary"
            );
        }
    }

    pub fn reject(&mut self, id: EditId) -> EditReceipt {
        if (self.context_start..=self.focus_epoch).contains(&id.focus_epoch) {
            self.last = Some((id.daemon_epoch, id.op_seq));
            self.degrade("unverified range");
        }
        EditReceipt {
            id,
            outcome: Outcome::Rejected,
        }
    }

    pub fn sent(&mut self, edit: &EditReply, bytes: u32, now: Instant) {
        let EngineAction::Commit { text, .. } = &edit.action else {
            return;
        };
        self.letters = LetterRun::None;
        self.last = Some((edit.id.daemon_epoch, edit.id.op_seq));
        // Display-only commands such as the punctuation toggle edit no text.
        if bytes == 0 && text.is_empty() {
            return;
        }
        let baseline = self
            .observed
            .as_ref()
            .filter(|_| self.predictions.is_empty());
        self.waiting = Some(Waiting {
            id: edit.id.clone(),
            deleted: baseline.and_then(|echo| echo.replace(bytes, "")),
            target: baseline.and_then(|echo| echo.replace(bytes, text)),
            deadline: now + ECHO_TIMEOUT,
        });
        self.predictions.clear();
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.waiting.as_ref().map(|edit| edit.deadline)
    }

    pub fn expire(&mut self, now: Instant) -> Option<EditReceipt> {
        if self.deadline().is_some_and(|deadline| now >= deadline) {
            return self.unknown("echo timeout");
        }
        None
    }

    pub fn unknown(&mut self, reason: &'static str) -> Option<EditReceipt> {
        let pending = self.waiting.take()?;
        self.observed = None;
        self.degrade(reason);
        Some(EditReceipt {
            id: pending.id,
            outcome: Outcome::Unknown,
        })
    }

    pub fn observe(&mut self, echo: &Echo) -> Option<EditReceipt> {
        if echo.focus_epoch != self.focus_epoch {
            return None;
        }
        // The poll loop dispatches queued input before running due timers.
        if let Some(receipt) = self.expire(Instant::now()) {
            self.observed = Some(echo.clone());
            return Some(receipt);
        }
        if let Some(waiting) = &self.waiting {
            if waiting.target.as_ref() == Some(echo) && self.observed.as_ref() != Some(echo) {
                let id = waiting.id.clone();
                self.waiting = None;
                self.observed = Some(echo.clone());
                self.fallback = false;
                return Some(EditReceipt {
                    id,
                    outcome: Outcome::Applied,
                });
            }
            // GTK may report the intermediate deletion before commit_string.
            if self.observed.as_ref() == Some(echo) || waiting.deleted.as_ref() == Some(echo) {
                return None;
            }
            self.external_edit = waiting.target.is_some();
            let result = self.unknown("unmatched commit");
            self.observed = Some(echo.clone());
            return result;
        }

        if self.correcting() {
            // The deletion reported as Other stays at the head of the queue.
            // A retyped letter can exactly reproduce the pre-Backspace state.
            // In that case keep both predictions until a distinct new echo.
            if self.predictions.back() != Some(echo)
                || echo.before().is_none()
                || !self.prediction_live()
                || (self.letters == LetterRun::Retyping && self.observed.as_ref() != Some(echo))
            {
                self.forget_echo();
                self.external_edit = true;
                return None;
            }
            if self.observed.as_ref() == Some(echo) {
                self.letters = LetterRun::Retyping;
                return None;
            }
            self.letters = LetterRun::None;
        }
        // Delayed reports can match more than one point in a burst containing
        // Backspace. Consume the earliest possible one, never the newer one.
        if self.observed.as_ref() == Some(echo) {
            return None;
        }
        if let Some(i) = self.predictions.iter().position(|p| p == echo) {
            self.predictions.drain(..=i);
        } else if let Some(newest) = self.predictions.back()
            && newest.text.get(newest.cursor..) == echo.text.get(echo.cursor..)
            && super::is_partial_echo(
                newest.before(),
                echo.before(),
                self.predicted_at,
                self.observed.as_ref().and_then(Echo::before),
            )
        {
            // Ignore older partial reports. They do not authorize a delete.
            return None;
        } else if self.observed.is_some() {
            self.external_edit = true;
            self.predictions.clear();
        }
        self.observed = Some(echo.clone());
        None
    }

    pub fn take_external_edit(&mut self) -> Option<u64> {
        if !std::mem::take(&mut self.external_edit) {
            return None;
        }
        Some(self.invalidate_composition())
    }

    pub fn invalidate_composition(&mut self) -> u64 {
        self.letters = LetterRun::None;
        self.focus_epoch = self.focus_epoch.wrapping_add(1);
        if let Some(echo) = &mut self.observed {
            echo.focus_epoch = self.focus_epoch;
        }
        self.focus_epoch
    }

    pub fn has_predictions(&self) -> bool {
        !self.predictions.is_empty()
    }

    // After a private field only an empty baseline, its verified echoes,
    // and changes we initiated in this focus can identify public text.
    pub fn knows_context(&self, text: &str, cursor: usize, anchor: usize) -> bool {
        let waiting = self
            .waiting
            .as_ref()
            .filter(|edit| Instant::now() < edit.deadline);
        self.observed
            .iter()
            .chain(&self.predictions)
            .chain(waiting.and_then(|edit| edit.deleted.as_ref()))
            .chain(waiting.and_then(|edit| edit.target.as_ref()))
            .any(|echo| echo.text == text && echo.cursor == cursor && echo.anchor == anchor)
    }

    pub fn correcting(&self) -> bool {
        matches!(
            self.letters,
            LetterRun::Deleting | LetterRun::Retyping | LetterRun::Confirming
        )
    }

    pub fn break_letter_run(&mut self) {
        self.letters = LetterRun::None;
    }

    pub fn confirmed(&self, evidence: &Evidence) -> bool {
        !evidence.temporary_preedit && evidence.echo.is_some() && evidence.echo == self.observed
    }

    fn prediction_live(&self) -> bool {
        self.predicted_at
            .is_some_and(|at| at.elapsed() < ECHO_TIMEOUT)
    }

    pub fn defer_backspace(&mut self, text: &str, cursor: usize, anchor: usize) -> bool {
        if self.letters == LetterRun::Deleting
            && self.prediction_live()
            && self.predictions.back().is_some_and(|echo| {
                echo.text == text && echo.cursor == cursor && echo.anchor == anchor
            })
        {
            self.letters = LetterRun::Retyping;
            return true;
        }
        false
    }

    fn letter(key: &KeyEvent) -> bool {
        key.modifiers == Default::default()
            && key
                .as_ascii_char()
                .is_some_and(|ch| ch.is_ascii_lowercase())
    }

    pub fn can_retype(&self, key: &KeyEvent) -> bool {
        self.letters == LetterRun::Retyping && Self::letter(key) && self.prediction_live()
    }

    pub fn forward(&mut self, key: &KeyEvent, empty_hint: bool, stream_key: bool) {
        let empty = Echo {
            focus_epoch: self.focus_epoch,
            text: String::new(),
            cursor: 0,
            anchor: 0,
        };
        let Some(base) = self
            .predictions
            .back()
            .or(self.observed.as_ref())
            .or(empty_hint.then_some(&empty))
        else {
            return;
        };
        let next = if key.modifiers.has_non_shift() {
            None
        } else if key.keyval == keysym::BACKSPACE {
            base.delete_bytes(1).and_then(|n| base.replace(n, ""))
        } else {
            key.as_ascii_char()
                .and_then(|ch| base.replace(0, &ch.to_string()))
        };
        // Missing echoes must not allow unbounded local history.
        if let Some(next) = next
            && self.predictions.len() < zeta_protocol::EDIT_WINDOW
            && next.text.len() <= 4000
        {
            let stream_key = stream_key && !self.fallback && self.waiting.is_none();
            self.letters = if self.correcting() {
                // Expiry after the IPC check must not turn a correction into
                // an ordinary prediction with a fresh timestamp.
                if !stream_key || !self.can_retype(key) {
                    return;
                }
                LetterRun::Confirming
            } else if !stream_key || !self.predictions.is_empty() {
                LetterRun::None
            } else if Self::letter(key) {
                match self.letters {
                    LetterRun::One | LetterRun::Several => LetterRun::Several,
                    _ => LetterRun::One,
                }
            } else if self.letters == LetterRun::Several
                && key.keyval == keysym::BACKSPACE
                && key.modifiers == Default::default()
                && base.cursor == next.cursor + 1
                && next.before().is_some()
            {
                LetterRun::Deleting
            } else {
                LetterRun::None
            };
            self.predictions.push_back(next);
            self.predicted_at = Some(Instant::now());
        } else {
            self.forget_echo();
        }
    }

    pub fn forget_echo(&mut self) {
        self.letters = LetterRun::None;
        self.observed = None;
        self.predictions.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_core::InputMode::{PreeditPopup as Preedit, StreamReplace as Stream};

    fn edit(seq: u64, suffix: &str, text: &str) -> EditReply {
        EditReply {
            id: EditId {
                daemon_epoch: 7,
                session_id: "test".into(),
                focus_epoch: 1,
                composition_id: seq,
                revision: seq,
                op_seq: seq,
            },
            action: EngineAction::Commit {
                text: text.into(),
                delete_before_chars: suffix.chars().count(),
                mode_badge: String::new(),
                is_undo_flip: false,
                hint: None,
                candidates: vec![],
                selected_index: 0,
                semantic_trigger: None,
            },
            expected_suffix: (!suffix.is_empty()).then(|| suffix.into()),
            preserved_boundary: false,
            chromium_client: false,
            next_preedit: None,
            collect: None,
        }
    }

    fn echo(text: &str) -> Echo {
        Echo {
            focus_epoch: 1,
            text: text.into(),
            cursor: text.len(),
            anchor: text.len(),
        }
    }

    fn ready(text: &str) -> Delivery {
        let mut d = Delivery::default();
        d.change_focus(1);
        d.observe(&echo(text));
        d
    }

    #[test]
    fn delivery_local_boundary_is_explicit_and_scoped_to_the_current_context() {
        let mut d = ready("ni");
        d.bypassed(&KeyEvent::from_char('h'));
        d.bypassed(&KeyEvent::special(keysym::BACKSPACE, Default::default()));
        assert_eq!(d.evidence(false).request(), EditEvidence::default());
        d.bypassed(&KeyEvent::from_char(' '));
        for _ in 0..2 {
            let request = d.evidence(false).request();
            assert!(request.completed_boundary);
            assert!(request.temporary_preedit);
            assert!(request.confirmed_before.is_none());
        }
        d.accepted_key();
        assert!(!d.evidence(false).request().completed_boundary);
        assert!(d.evidence(false).request().temporary_preedit);
        d.bypassed(&KeyEvent::from_char('.'));
        assert!(d.evidence(false).request().completed_boundary);
        d.change_focus(2);
        assert_eq!(d.evidence(false).request(), EditEvidence::default());
    }

    #[test]
    fn delivery_stale_commit_in_same_widget_enables_temporary_preedit() {
        let mut d = ready("ab");
        let request = d.evidence(false);
        let reply = edit(1, "", "你");
        let mut moved = echo("ab");
        moved.cursor = 1;
        moved.anchor = 1;
        d.observe(&moved);
        assert_eq!(d.take_external_edit(), Some(2));
        assert_eq!(d.plan(&reply, &request), DeliveryPlan::Reject);
        assert_eq!(d.reject(reply.id.clone()).outcome, Outcome::Rejected);
        assert!(d.evidence(false).request().temporary_preedit);
        d.change_focus(3);
        assert_eq!(d.reject(reply.id).outcome, Outcome::Rejected);
        assert!(!d.evidence(false).request().temporary_preedit);
    }

    #[test]
    fn delivery_gtk_intermediate_deletion_and_duplicate_boundary() {
        let mut d = ready("nihao");
        let first = edit(1, "nihao", "你好");
        let evidence = d.evidence(false);
        assert_eq!(d.plan(&first, &evidence), DeliveryPlan::Send(5));
        d.sent(&first, 5, Instant::now());
        for interim in ["nihao", ""] {
            assert!(d.observe(&echo(interim)).is_none());
            assert_eq!(d.plan(&first, &evidence), DeliveryPlan::Duplicate);
            assert!(d.evidence(false).request().confirmed_before.is_none());
        }
        assert_eq!(
            d.observe(&echo("你好")),
            Some(EditReceipt {
                id: first.id.clone(),
                outcome: Outcome::Applied
            })
        );
        assert!(d.observe(&echo("你好")).is_none());
        assert_eq!(d.plan(&first, &evidence), DeliveryPlan::Duplicate);
        let invalid = edit(2, "再见", "hello");
        assert_eq!(d.plan(&invalid, &d.evidence(false)), DeliveryPlan::Reject);
        d.reject(invalid.id.clone());
        assert_eq!(
            d.plan(&invalid, &d.evidence(false)),
            DeliveryPlan::Duplicate
        );
    }

    #[test]
    fn delivery_refuses_selected_stale_truncated_and_chromium_targets() {
        let first = edit(1, "nihao", "你好");
        let mut d = ready("🙂nihao");
        let prior = d.evidence(false);
        assert_eq!(d.plan(&first, &prior), DeliveryPlan::Send(5));
        assert_eq!(d.plan(&first, &d.evidence(true)), DeliveryPlan::Reject);
        let mut chromium = first.clone();
        chromium.chromium_client = true;
        assert_eq!(d.plan(&chromium, &prior), DeliveryPlan::Reject);
        let mut selected = echo("🙂nihao");
        selected.anchor = 4;
        d.observe(&selected);
        assert_eq!(d.plan(&first, &prior), DeliveryPlan::Reject);
        assert_eq!(d.plan(&first, &d.evidence(false)), DeliveryPlan::Reject);
        assert!(d.evidence(false).request().confirmed_before.is_none());
        assert_eq!(
            d.plan(&edit(2, "", "你好"), &d.evidence(false)),
            DeliveryPlan::Reject
        );
        let mut d = ready("hao");
        assert_eq!(d.plan(&first, &d.evidence(false)), DeliveryPlan::Reject);
        d.observe(&echo("外nihao"));
        assert_eq!(d.plan(&first, &prior), DeliveryPlan::Reject);
        let mut wrong_len = edit(2, "你好", "OK");
        wrong_len.expected_suffix = Some("好".into());
        let d = ready("你好");
        assert_eq!(d.plan(&wrong_len, &d.evidence(false)), DeliveryPlan::Reject);
    }

    fn correction_candidate() -> Delivery {
        let mut d = ready("🙂");
        for (ch, text) in [('n', "🙂n"), ('i', "🙂ni")] {
            d.forward(&KeyEvent::from_char(ch), false, true);
            assert!(d.observe(&echo(text)).is_none());
        }
        d
    }

    #[test]
    fn delivery_backspace_only_accepts_one_confirmed_plain_delete() {
        use zeta_core::KeyModifiers;
        let key = |modifiers| KeyEvent::special(keysym::BACKSPACE, modifiers);
        for modifiers in [
            KeyModifiers {
                shift: true,
                ..Default::default()
            },
            KeyModifiers {
                alt: true,
                ..Default::default()
            },
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
        ] {
            let mut d = correction_candidate();
            d.forward(&key(modifiers), false, true);
            assert!(!d.defer_backspace("🙂n", 5, 5));
        }
        let plain = key(Default::default());
        let mut d = ready("🙂ni");
        d.forward(&plain, false, true);
        assert!(!d.defer_backspace("🙂n", 5, 5));
        let mut d = correction_candidate();
        d.forward(&plain, false, false); // Auto-repeat.
        assert!(!d.defer_backspace("🙂n", 5, 5));
        let mut d = correction_candidate();
        d.forward(&KeyEvent::from_char('h'), false, true);
        d.forward(&plain, false, true);
        assert!(!d.defer_backspace("🙂ni", 6, 6));
    }

    #[test]
    fn delivery_backspace_pending_report_cannot_refresh_an_expired_prediction() {
        let mut d = correction_candidate();
        let plain = KeyEvent::special(keysym::BACKSPACE, Default::default());
        d.forward(&plain, false, true);
        d.predicted_at = Some(Instant::now() - ECHO_TIMEOUT);
        assert!(!d.defer_backspace("🙂n", 5, 5));

        let mut d = correction_candidate();
        let evidence = d.evidence(false);
        d.forward(&plain, false, true);
        assert!(d.defer_backspace("🙂n", 5, 5));
        for suffix in ["", "ni"] {
            assert_eq!(
                d.plan(&edit(1, suffix, "甲"), &evidence),
                DeliveryPlan::Reject
            );
        }
        d.forward(&KeyEvent::from_char('h'), false, true);
        d.predicted_at = Some(Instant::now() - ECHO_TIMEOUT);
        assert!(!d.can_retype(&KeyEvent::from_char('a')));
        assert!(d.observe(&echo("🙂nh")).is_none());
        assert_eq!(d.take_external_edit(), Some(2));
        assert!(d.evidence(false).request().confirmed_before.is_none());
    }

    #[test]
    fn delivery_backspace_retyping_expires_after_other_or_an_identical_echo() {
        for identical in [false, true] {
            let mut d = correction_candidate();
            let plain = KeyEvent::special(keysym::BACKSPACE, Default::default());
            d.forward(&plain, false, true);
            assert!(d.defer_backspace("🙂n", 5, 5));
            if identical {
                d.forward(&KeyEvent::from_char('i'), false, true);
                assert!(d.observe(&echo("🙂ni")).is_none());
            }
            let next = KeyEvent::from_char('h');
            assert!(d.can_retype(&next));
            d.predicted_at = Some(Instant::now() - ECHO_TIMEOUT);
            assert!(!d.can_retype(&next));
        }
    }

    #[test]
    fn delivery_backspace_expiry_at_forward_cannot_authorize_a_fresh_echo() {
        let mut d = correction_candidate();
        d.forward(
            &KeyEvent::special(keysym::BACKSPACE, Default::default()),
            false,
            true,
        );
        assert!(d.defer_backspace("🙂n", 5, 5));
        let next = KeyEvent::from_char('h');
        assert!(d.can_retype(&next));
        d.predicted_at = Some(Instant::now() - ECHO_TIMEOUT);
        d.forward(&next, false, true);
        assert!(d.observe(&echo("🙂nh")).is_none());
        assert_eq!(d.take_external_edit(), Some(2));
        assert!(d.evidence(false).request().confirmed_before.is_none());
    }

    #[test]
    fn delivery_backspace_waits_for_the_later_matching_echo() {
        let mut d = ready("沉。");
        for ch in "yix".chars() {
            d.forward(&KeyEvent::from_char(ch), false, false);
        }
        d.forward(
            &KeyEvent::special(keysym::BACKSPACE, Default::default()),
            false,
            false,
        );
        for late in ["沉。y", "沉。yi", "沉。yix"] {
            d.observe(&echo(late));
            assert_eq!(d.evidence(false).request().confirmed_before, None);
        }
        d.observe(&echo("沉。yi"));
        assert_eq!(
            d.evidence(false).request().confirmed_before.as_deref(),
            Some("沉。yi")
        );
        d.forward(&KeyEvent::from_char('x'), false, false);
        d.forward(
            &KeyEvent::special(keysym::BACKSPACE, Default::default()),
            false,
            false,
        );
        d.observe(&echo("沉。yi"));
        assert_eq!(d.evidence(false).request().confirmed_before, None);
    }

    #[test]
    fn delivery_timeout_precedes_a_late_echo_even_if_poll_wakes_on_input() {
        let mut d = ready("nihao");
        let first = edit(1, "nihao", "你好");
        d.sent(&first, 5, Instant::now() - Duration::from_secs(1));
        assert_eq!(d.observe(&echo("你好")).unwrap().outcome, Outcome::Unknown);
        assert!(d.observe(&echo("你好")).is_none());
        assert!(d.evidence(false).request().temporary_preedit);
        assert_eq!(d.plan(&first, &d.evidence(false)), DeliveryPlan::Duplicate);
    }

    #[test]
    fn delivery_external_change_while_waiting_prevents_late_success() {
        let mut d = ready("nihao");
        let first = edit(1, "nihao", "你好");
        d.sent(&first, 5, Instant::now());
        let mut moved = echo("你好X");
        moved.anchor = 6;
        moved.cursor = 6;
        assert_eq!(d.observe(&moved).unwrap().outcome, Outcome::Unknown);
        assert!(d.observe(&echo("你好")).is_none());
        assert!(d.evidence(false).request().temporary_preedit);
        assert_eq!(d.take_external_edit(), Some(2));
    }

    #[test]
    fn delivery_no_echo() {
        let mut d = Delivery::default();
        d.change_focus(1);
        let mode = |d: &Delivery| {
            if d.evidence(false).request().temporary_preedit {
                Preedit
            } else {
                Stream
            }
        };
        let mut trace = vec![mode(&d)];
        let first = edit(1, "nihao", "你好");
        assert_eq!(d.plan(&first, &d.evidence(false)), DeliveryPlan::Reject);
        assert_eq!(d.reject(first.id).outcome, Outcome::Rejected);
        trace.push(mode(&d));
        let second = edit(2, "", "你好");
        assert_eq!(d.plan(&second, &d.evidence(false)), DeliveryPlan::Send(0));
        let now = Instant::now();
        d.sent(&second, 0, now);
        assert_eq!(
            d.expire(now + Duration::from_secs(1)).unwrap().outcome,
            Outcome::Unknown
        );
        trace.push(mode(&d));
        assert!(d.observe(&echo("nihao 你好")).is_none());
        let third = edit(3, "", "你好");
        assert_eq!(d.plan(&third, &d.evidence(false)), DeliveryPlan::Send(0));
        d.sent(&third, 0, Instant::now());
        assert_eq!(
            d.observe(&echo("nihao 你好你好")).unwrap().outcome,
            Outcome::Applied
        );
        trace.push(mode(&d));
        assert_eq!(trace, [Stream, Preedit, Preedit, Stream]);
    }

    #[test]
    fn delivery_utf8() {
        let delete_bytes = |s: &str, n| echo(s).delete_bytes(n);
        assert_eq!(delete_bytes("你好🙂", 1), Some(4));
        assert_eq!(delete_bytes("你好e\u{301}", 1), None);
        assert_eq!(delete_bytes("你好e\u{301}", 2), Some(3));
        assert_eq!(delete_bytes("👩‍💻", 1), None);
        let mut invalid = echo("你好🙂");
        invalid.cursor = 9;
        invalid.anchor = 9;
        assert_eq!(invalid.delete_bytes(1), None);
        invalid.cursor = 10;
        assert_eq!(invalid.delete_bytes(1), None);
    }

    #[test]
    fn delivery_late() {
        let mut d = Delivery::default();
        d.change_focus(1);
        d.observe(&echo("nihao"));
        let first = edit(1, "nihao", "你好");
        let evidence = d.evidence(false);
        assert_eq!(d.plan(&first, &evidence), DeliveryPlan::Send(5));
        d.sent(&first, 5, Instant::now());
        assert_eq!(d.change_focus(2).unwrap().outcome, Outcome::Unknown);
        let edits_after_focus_change =
            usize::from(matches!(d.plan(&first, &evidence), DeliveryPlan::Send(_)));
        assert_eq!(edits_after_focus_change, 0);
        assert!(d.observe(&echo("你好")).is_none());
        assert!(d.evidence(false).request().confirmed_before.is_none());
        assert!(!d.evidence(false).request().temporary_preedit);
    }
}
