//! The daemon, not either decoder, owns the shared personal service.
//! The same receipt handler is used for idle drains and piggybacked replies.
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use zeta_core::context::is_han;
use zeta_core::{ConfirmedChoice, EditId, ZetaEngine};
use zeta_engine::{EmptyView, Lang, PathSegment, PersonalView, SegmentSource};
use zeta_personal::{EventId, LearningEvent, LearningSpan, LearningView, PersonalService};
use zeta_protocol::{EDIT_WINDOW, EditReceipt, EditReply, VerifiedKey};

use crate::{
    SessionEntry,
    backend::{BackendDecision, Compatibility},
};

#[derive(Default)]
pub(crate) struct Learning {
    pub(crate) service: Option<Arc<PersonalService>>,
    next: AtomicU64,
}

impl Learning {
    pub(crate) fn new(service: PersonalService) -> Self {
        Self {
            service: Some(Arc::new(service)),
            next: AtomicU64::new(1),
        }
    }

    pub(crate) fn diagnostics(&self) -> String {
        let Some(service) = &self.service else {
            return "unavailable, changes cannot be saved".into();
        };
        let status = service.status();
        format!(
            "visible={}, saved={}, pending={}, paused={}, read_only={}, save_error={}, rejected={}, dropped={}",
            status.visible.seq,
            status.saved.seq,
            status.pending_writes,
            status.paused,
            status.read_only,
            status.save_error.is_some(),
            status.rejected_strong,
            status.dropped_weak
        )
    }
}

struct Edit {
    id: EditId,
    root: u64,
}

// All edits correcting one decision share the originating barriers and the
// one currently published event. Receipt delivery can skip predecessors.
struct Contribution {
    view: Arc<LearningView>,
    applied_seq: Option<u64>,
    event: Option<EventId>,
}

#[derive(Default)]
pub(crate) struct SessionLearning {
    // None in ordinary sessions. Only the isolated worker narrows publication.
    pub(crate) replay: Option<zeta_protocol::replay::Policy>,
    pub(crate) view: Option<Arc<LearningView>>,
    edits: VecDeque<Edit>,
    contributions: HashMap<u64, Contribution>,
}

impl SessionLearning {
    pub(crate) fn pin(
        &mut self,
        engine: &mut ZetaEngine,
        learning: &Learning,
        decision: BackendDecision,
    ) {
        if !engine.decoder_idle() {
            return;
        }
        self.prepare(engine, learning, decision);
    }

    fn prepare(&mut self, engine: &mut ZetaEngine, learning: &Learning, decision: BackendDecision) {
        self.view = learning.service.as_ref().map(|s| s.view());
        if let Some(bundle) = decision
            .dictionary
            .as_ref()
            .filter(|_| decision.name == "native")
        {
            let view: Arc<dyn PersonalView> = match &self.view {
                Some(view) => view.clone(),
                None => Arc::new(EmptyView),
            };
            engine.set_native(bundle.clone(), view);
        } else {
            let view = self.view.as_ref().map(|view| {
                Arc::new(Compatibility {
                    dictionary: decision.dictionary,
                    view: view.clone(),
                }) as Arc<dyn zeta_core::hybrid::RimeView>
            });
            engine.set_rime_view(view, decision.name == "raw");
        }
    }

    fn bind(&mut self, engine: &mut ZetaEngine, id: &EditId) {
        engine.bind_edit(id);
        let (Some(choice), Some(view)) = (engine.edit_choice(id), self.view.as_ref()) else {
            return;
        };
        let root = if let Some(old) = &choice.replaces {
            let Some(root) = self.root(old) else { return };
            root
        } else {
            self.contributions.insert(
                id.op_seq,
                Contribution {
                    view: view.clone(),
                    applied_seq: None,
                    event: None,
                },
            );
            id.op_seq
        };
        self.edits.push_back(Edit {
            id: id.clone(),
            root,
        });
        if self.edits.len() > EDIT_WINDOW
            && let Some(expired) = self.edits.pop_front()
            && !self.edits.iter().any(|edit| edit.root == expired.root)
        {
            self.contributions.remove(&expired.root);
        }
    }

    fn root(&self, id: &EditId) -> Option<u64> {
        self.edits.iter().find(|e| &e.id == id).map(|e| e.root)
    }

    fn apply(&mut self, learning: &Learning, id: &EditId, choice: &ConfirmedChoice) {
        use zeta_protocol::replay::Policy;
        if self.replay == Some(Policy::Off) {
            return;
        }
        if !choice.restores.is_empty() {
            // A literal can reverse multiple independently converted domain
            // labels. Only this Applied permits the prior evidence to change.
            for target in &choice.restores {
                self.publish(learning, target, id.op_seq, Vec::new());
            }
        } else {
            let mut spans = learning_spans(choice);
            if self.replay == Some(Policy::Explicit) {
                for span in &mut spans {
                    if matches!(span, LearningSpan::Default(_) | LearningSpan::Predicted(_)) {
                        *span = LearningSpan::Break;
                    }
                }
            }
            self.publish(learning, id, id.op_seq, spans);
        }
    }

    fn publish(
        &mut self,
        learning: &Learning,
        target: &EditId,
        seq: u64,
        spans: Vec<LearningSpan>,
    ) {
        let Some(service) = &learning.service else {
            return;
        };
        let Some(root) = self.root(target) else {
            return;
        };
        let Some(active) = self.contributions.get_mut(&root) else {
            return;
        };
        if active.applied_seq.is_some_and(|applied| applied >= seq) {
            return;
        }
        active.applied_seq = Some(seq);
        if spans.iter().all(|s| matches!(s, LearningSpan::Break)) {
            if let Some(old) = active.event
                && service.undo(old).accepted()
            {
                active.event = None;
            }
            return;
        }
        // dispatch_request holds the session lock through submission.
        // IDs increase across all sessions, independent of client order.
        let event_id = EventId(learning.next.fetch_add(1, Ordering::Relaxed));
        let event = LearningEvent::new(event_id, active.view.clone(), spans);
        let state = if let Some(old) = active.event {
            service.replace(old, &event)
        } else {
            service.observe(&event)
        };
        if state.accepted() {
            active.event = Some(event_id);
        }
    }
}

impl SessionEntry {
    pub(crate) fn receive_edits(&mut self, learning: &Learning, receipts: &[EditReceipt]) {
        for receipt in receipts {
            if self.edits.resolve(&receipt.id, receipt.outcome)
                && let Some(choice) = self.engine.confirm_edit(&receipt.id, receipt.outcome)
            {
                self.learning.apply(learning, &receipt.id, &choice);
            }
        }
    }

    pub(crate) fn verified(
        &mut self,
        input: &VerifiedKey,
        learning: &Learning,
        decision: BackendDecision,
    ) -> EditReply {
        if input.evidence.completed_boundary {
            self.engine.complete_external_boundary();
        }
        if self.engine.is_stream_picker_active()
            && self.engine.active_raw().is_empty()
            && input
                .key
                .as_ascii_char()
                .is_some_and(|ch| ch.is_ascii_alphabetic())
            && !input.key.modifiers.has_non_shift()
        {
            // One key can both replace the old edit and start a fresh
            // composition. Stage the next resources before that transition.
            self.learning.prepare(&mut self.engine, learning, decision);
        } else {
            self.learning.pin(&mut self.engine, learning, decision);
        }
        let reply = self.edits.process(&mut self.engine, input);
        self.learning.bind(&mut self.engine, &reply.id);
        reply
    }
}

/// Match complete original word edges to the manually chosen syllables.
/// A dictionary word may cover several individual picks. Its segmentation
/// alone says nothing about how many characters the user changed.
fn supports_group(base: &[PathSegment], picked: &[PathSegment], standalone: bool) -> bool {
    let start = picked[0].keys.start;
    let end = picked[picked.len() - 1].keys.end;
    let words = &base[base.partition_point(|s| s.keys.end <= start)..];
    let known_word = words.first().is_some_and(|s| s.keys == (start..end));
    let short_group = picked.len() == 3 || (standalone && picked.len() == 2);
    if !known_word && !short_group {
        return false;
    }

    let mut rest = picked;
    let mut changes = 0;
    let mut previous_end = start;
    for word in words {
        let Some(key) = word.key.as_ref() else {
            return false;
        };
        if word.correction.is_some()
            || !matches!(
                word.source,
                SegmentSource::Base | SegmentSource::Combined | SegmentSource::Personal
            )
            || key.lang() != Lang::Chinese
            || key.text().chars().count() != key.reading().len()
        {
            return false;
        }
        let Some((part, tail)) = rest.split_at_checked(key.reading().len()) else {
            return false;
        };
        if word.keys.start != part[0].keys.start || word.keys.end != part[part.len() - 1].keys.end {
            return false;
        }
        for ((syllable, original), single) in key.reading().iter().zip(key.text().chars()).zip(part)
        {
            let Some(selected) = single.key.as_ref() else {
                return false;
            };
            // The decoder excludes the single apostrophe between picks.
            if !matches!(single.keys.start.checked_sub(previous_end), Some(0 | 1))
                || single.keys.is_empty()
                || selected.lang() != Lang::Chinese
                || selected.reading() != [*syllable]
                || !is_han(original)
            {
                return false;
            }
            previous_end = single.keys.end;
            let mut chars = selected.text().chars();
            let Some(chosen) = chars.next() else {
                return false;
            };
            if !is_han(chosen) || chars.next().is_some() {
                return false;
            }
            changes += usize::from(chosen != original);
        }
        if tail.is_empty() {
            return known_word || changes >= picked.len() - 1;
        }
        rest = tail;
    }
    false
}

/// Classify only the selected canonical edges. A sentence alternative is
/// never itself a new lexeme, and unrelated literals split adjacency.
fn learning_spans(choice: &ConfirmedChoice) -> Vec<LearningSpan> {
    let Some(path) = &choice.chosen else {
        return Vec::new();
    };
    let edges = &path.segments;
    let baseline = choice.paths.first();
    // An alternative or replacement can drop the scored edge that caused
    // an unchanged neighbor to win. Its automatic parts still come from
    // the original decision, including neighbors identified by the picker.
    let (origin, agrees) = if choice.explicit {
        (baseline, choice.base_agrees)
    } else {
        (Some(path), choice.base_agrees && baseline == Some(path))
    };
    let disputed =
        !agrees && origin.is_some_and(|p| p.segments.iter().any(|s| s.personal_score > 0.));
    let automatic = |s: &PathSegment| match LearningSpan::automatic(s, agrees) {
        LearningSpan::Default(k) if disputed => LearningSpan::Predicted(k),
        span => span,
    };
    if !choice.explicit {
        return edges.iter().map(automatic).collect();
    }
    let mut result = Vec::new();
    let mut i = 0;
    while i < edges.len() {
        if let Some(Some(context)) = choice.neighbors.get(i) {
            result.push(automatic(context));
            i += 1;
            while i < edges.len() && edges[i].keys.end <= context.keys.end {
                i += 1;
            }
            continue;
        }
        let edge = &edges[i];
        let Some(key) = edge.key.as_ref().filter(|_| edge.correction.is_none()) else {
            result.push(LearningSpan::Break);
            i += 1;
            continue;
        };
        if edge.source == SegmentSource::Fixed && key.reading().len() == 1 {
            let start = i;
            let mut group = Vec::new();
            while i < edges.len()
                && edges[i].source == SegmentSource::Fixed
                && edges[i].correction.is_none()
                && !matches!(choice.neighbors.get(i), Some(Some(_)))
            {
                let Some(single) = edges[i].key.as_ref().filter(|k| k.reading().len() == 1) else {
                    break;
                };
                group.push(single.clone());
                i += 1;
            }
            // A whole spelling assembled in the picker, or a run with
            // independently selected word boundaries. A two-character tail
            // alone is insufficient evidence for a new word inside a phrase.
            let standalone = start == 0 && i == edges.len();
            let aligned = baseline
                .is_some_and(|base| supports_group(&base.segments, &edges[start..i], standalone));
            // A single explicit character already has its full reading,
            // including on a Rime fallback without a native dictionary.
            if aligned || (standalone && group.len() == 1) {
                result.push(LearningSpan::Selected(group));
            } else {
                result.extend(group.into_iter().map(LearningSpan::Partial));
            }
        } else {
            let unchanged = baseline.is_some_and(|base| {
                base.segments
                    .iter()
                    .any(|s| s.keys == edge.keys && s.key == edge.key)
            });
            if edges.len() == 1
                || edge.source == SegmentSource::Fixed
                || !unchanged && key.reading().len() > 1
            {
                result.push(LearningSpan::Selected(vec![key.clone()]));
            } else if unchanged {
                result.push(automatic(edge));
            } else {
                result.push(LearningSpan::Partial(key.clone()));
            }
            i += 1;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::Range;
    use zeta_engine::{Correction, LexemeKey, PathCandidate};

    fn segment(keys: Range<usize>, reading: &[&str], text: &str) -> PathSegment {
        PathSegment {
            keys,
            key: Some(LexemeKey::new(Lang::Chinese, reading, text).unwrap()),
            source: SegmentSource::Base,
            text: text.into(),
            correction: None,
            personal_score: 0.,
        }
    }

    fn path(segments: Vec<PathSegment>) -> PathCandidate {
        PathCandidate {
            text: segments.iter().map(|e| e.text.as_str()).collect(),
            score: 1.,
            segments,
        }
    }

    fn grouped(base: Vec<PathSegment>, mut picked: Vec<PathSegment>) -> bool {
        for s in &mut picked {
            s.source = SegmentSource::Fixed;
        }
        let choice = ConfirmedChoice {
            chosen: Some(path(picked)),
            paths: Arc::from([path(base)]),
            base_agrees: false,
            explicit: true,
            neighbors: Vec::new(),
            replaces: None,
            restores: Vec::new(),
        };
        learning_spans(&choice)
            .iter()
            .any(|span| matches!(span, LearningSpan::Selected(words) if words.len() > 1))
    }

    #[test]
    fn native_cross_segment_uncertain() {
        let singles = vec![
            segment(0..3, &["lin"], "林"),
            segment(3..5, &["yu"], "钰"),
            segment(5..7, &["mo"], "墨"),
        ];
        let last = segment(5..7, &["mo"], "魔");
        let first = segment(0..5, &["lin", "yu"], "淋浴");
        let mut corrected = first.clone();
        corrected.correction = Some(Correction::Adjacent);
        let mut literal = first.clone();
        literal.key = None;
        literal.source = SegmentSource::Literal;
        let mut english = first.clone();
        english.key = Some(LexemeKey::new(Lang::English, &["lin", "yu"], "ok").unwrap());
        english.text = "ok".into();
        for original in [
            vec![segment(0..5, &["lin", "yu"], "林钰"), singles[2].clone()],
            vec![segment(0..5, &["lin", "yu"], "林钰"), last.clone()],
            vec![segment(0..5, &["lin", "yi"], "林一"), last.clone()],
            vec![segment(0..5, &["lin", "yu"], "淋"), last.clone()],
            vec![segment(0..5, &["lin", "yu"], "AB"), last.clone()],
            vec![segment(0..6, &["lin", "yu"], "淋浴"), last.clone()],
            vec![first.clone(), segment(5..9, &["mo", "le"], "魔了")],
            vec![corrected, last.clone()],
            vec![literal, last.clone()],
            vec![english, last.clone()],
            vec![first.clone()],
            vec![last.clone()],
        ] {
            assert!(!grouped(original.clone(), singles.clone()), "{original:?}");
        }
        // Both readings spell fangan. The same overall key range does
        // not establish word evidence for a different syllable boundary.
        assert!(!grouped(
            vec![segment(0..6, &["fang", "an"], "方案")],
            vec![segment(0..3, &["fan"], "反"), segment(3..6, &["gan"], "感")],
        ));
    }

    #[test]
    fn native_cross_segment_spelling_separator() {
        assert!(grouped(
            vec![
                segment(0..6, &["lin", "yu"], "淋浴"),
                segment(7..9, &["mo"], "魔")
            ],
            vec![
                segment(0..3, &["lin"], "林"),
                segment(4..6, &["yu"], "钰"),
                segment(7..9, &["mo"], "墨")
            ],
        ));
    }
}
