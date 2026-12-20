use std::collections::VecDeque;

use zeta_core::{EditId, EngineAction, Outcome, ZetaEngine};
use zeta_protocol::{EDIT_WINDOW, EditReply, VerifiedKey};

struct Decision {
    reply: EditReply,
    outcome: Option<Outcome>,
}

/// Owned by a single session. The session lock covers lookup, engine dispatch
/// and recording so two connections retrying concurrently cannot both run.
#[derive(Default)]
pub(crate) struct EditLedger {
    highest: u64,
    focus: Option<u64>,
    recent: VecDeque<Decision>,
}

impl EditLedger {
    pub(crate) fn invalidate_focus(&mut self) {
        // Legacy focus notifications have no epoch and may be repeated.
        // Invalidate the last observed target only once.
        if !self.recent.is_empty() {
            self.recent.clear();
            self.focus = self.focus.map(|epoch| epoch.saturating_add(1));
        }
    }

    pub(crate) fn replay(&mut self, key: &VerifiedKey) -> Result<Option<EditReply>, &'static str> {
        if self.focus.is_some_and(|current| key.focus_epoch < current) {
            return Err("expired focus");
        }
        if key.seq <= self.highest {
            return self
                .recent
                .iter()
                .find(|decision| {
                    let id = &decision.reply.id;
                    id.focus_epoch == key.focus_epoch && id.op_seq == key.seq
                })
                .map(|decision| Some(decision.reply.clone()))
                .ok_or("expired sequence");
        }
        if self.focus != Some(key.focus_epoch) {
            self.recent.clear();
            self.focus = Some(key.focus_epoch);
        }
        Ok(None)
    }

    pub(crate) fn process(&mut self, engine: &mut ZetaEngine, input: &VerifiedKey) -> EditReply {
        let before = input.evidence.confirmed_before.as_deref();
        engine.set_temporary_preedit(input.evidence.temporary_preedit);
        let raw = engine.stream_word().to_owned();
        let previous_id = engine.composition().id();
        let action = engine.process_verified_key(&input.key, input.focus_epoch, before);
        let mut composition_id = engine.composition().id();
        let mut expected_suffix = None;
        let mut next_preedit = None;
        if let EngineAction::Commit {
            delete_before_chars,
            ..
        } = &action
        {
            // A post-commit picker can accept a choice and begin the next
            // composition in one key. The receipt belongs to the choice.
            if !engine.active_raw().is_empty() {
                composition_id = previous_id;
            }
            if *delete_before_chars > 0 {
                expected_suffix = if raw.chars().count() == *delete_before_chars {
                    Some(raw)
                } else {
                    // A post-commit correction or undo targets a confirmed
                    // application suffix which may contain multibyte text.
                    before
                        .and_then(|text| suffix(text, *delete_before_chars))
                        .map(str::to_owned)
                };
            }
            next_preedit = (!engine.preedit().is_empty()).then(|| engine.preedit().to_owned());
        }
        let reply = EditReply {
            id: EditId {
                daemon_epoch: input.daemon_epoch,
                session_id: input.session_id.clone(),
                focus_epoch: input.focus_epoch,
                composition_id,
                revision: engine.composition().revision(),
                op_seq: input.seq,
            },
            action,
            expected_suffix,
            preserved_boundary: engine.preserved_boundary(),
            chromium_client: crate::window::is_chromium_client(&engine.ctx.window.app_class),
            next_preedit,
        };
        self.highest = input.seq;
        if self.recent.len() == EDIT_WINDOW {
            self.recent.pop_front();
        }
        self.recent.push_back(Decision {
            reply: reply.clone(),
            outcome: None,
        });
        reply
    }

    /// First resolution of an exact pending commit, including a terminal
    /// rejection or uncertain send. No later result can reverse this decision.
    pub(crate) fn resolve(&mut self, id: &EditId, result: Outcome) -> bool {
        let Some(decision) = self.recent.iter_mut().find(|item| item.reply.id == *id) else {
            return false;
        };
        if decision.outcome.is_some()
            || !matches!(decision.reply.action, EngineAction::Commit { .. })
        {
            return false;
        }
        decision.outcome = Some(result);
        true
    }
}

fn suffix(text: &str, chars: usize) -> Option<&str> {
    let (offset, _) = text.char_indices().rev().nth(chars.checked_sub(1)?)?;
    Some(&text[offset..])
}

#[cfg(test)]
mod tests {
    use crate::*;
    use zeta_core::{EditId, InputMode, Outcome};
    use zeta_protocol::{EditEvidence, EditReceipt, EditReply, VerifiedKey};

    fn daemon() -> Arc<DaemonState> {
        let mut config = ZetaConfig::default();
        config.general.input_mode = InputMode::StreamReplace;
        config.general.stream_fallback_apps.clear();
        config.llm.active_profile.clear();
        Arc::new(DaemonState {
            learning: Default::default(),
            daemon_epoch: 9,
            config_path: None,
            runtime: RwLock::new(RuntimeBundle {
                dictionary: None,
                lexicon: Arc::new(EnglishLexicon::from_config(&config)),
                llm: Arc::new(LlmClient::new(config.llm.clone())),
                config,
                reload_count: 0,
                last_reload_error: None,
            }),
            pinyin: Arc::new(MockPinyinEngine::default()),
            memory: Arc::new(MemoryStore::open_in_memory().unwrap()),
            telemetry: Arc::new(TelemetryStore::open(None)),
            sidecar: Arc::new(ManagedLlamaSidecar::new()),
            assets: Arc::new(ManagedAssetInstaller::new()),
            window_tracker: Arc::new(window::NoopWindowTracker),
            active_window: Arc::new(RwLock::new(WindowInfo {
                app_class: "chromium".into(),
                app_title: String::new(),
            })),
            tab_picker_grid: false.into(),
            sessions: Mutex::new(HashMap::new()),
        })
    }

    fn key(seq: u64, ch: char, before: Option<&str>) -> VerifiedKey {
        VerifiedKey {
            daemon_epoch: 9,
            session_id: "ime".into(),
            focus_epoch: 3,
            seq,
            key: KeyEvent::from_char(ch),
            evidence: EditEvidence {
                confirmed_before: before.map(str::to_owned),
                ..Default::default()
            },
            receipts: vec![],
        }
    }

    async fn send(state: &Arc<DaemonState>, request: VerifiedKey) -> EditReply {
        match dispatch_request(DaemonRequest::VerifiedKey(request), state).await {
            DaemonResponse::EditReply(edit) => edit,
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn edit_v1_replay() {
        let state = daemon();
        for (i, ch) in "nihao".chars().enumerate() {
            send(&state, key(i as u64 + 1, ch, None)).await;
        }
        let commit = key(6, ' ', Some("🙂nihao"));
        let before = state.telemetry.snapshot(0, 0.0).total_keystrokes;
        let first = send(&state, commit.clone()).await;
        let retry = send(&state, commit).await;
        assert_eq!(first, retry);
        assert!(first.chromium_client);
        assert!(!first.preserved_boundary);
        assert_eq!(first.expected_suffix.as_deref(), Some("nihao"));
        assert!(
            matches!(&first.action, EngineAction::Commit { text, delete_before_chars: 5, .. } if text == "你好")
        );
        let key_calls = state.telemetry.snapshot(0, 0.0).total_keystrokes - before;
        let mut sessions = state.sessions.lock().await;
        let session = sessions.get_mut("ime").unwrap();
        assert_eq!(first.id.composition_id, session.engine.composition().id());
        assert_eq!(first.id.revision, session.engine.composition().revision());
        let applied_receipts = [first, retry]
            .iter()
            .filter(|reply| session.edits.resolve(&reply.id, Outcome::Applied))
            .count();
        assert_eq!((key_calls, applied_receipts), (1, 1));
    }

    async fn rejected(state: &Arc<DaemonState>, request: VerifiedKey) {
        assert!(matches!(
            dispatch_request(DaemonRequest::VerifiedKey(request), state).await,
            DaemonResponse::Error { .. }
        ));
    }

    #[tokio::test]
    async fn edit_v1_picker_append_identifies_the_replaced_composition() {
        let state = daemon();
        for (i, ch) in "nihao".chars().enumerate() {
            send(&state, key(i as u64 + 1, ch, None)).await;
        }
        let first = send(&state, key(6, ' ', Some("nihao"))).await;
        let mut tab = key(7, ' ', Some("🙂你好"));
        tab.key = KeyEvent::special(keysym::TAB, Default::default());
        let picker = send(&state, tab).await;
        assert!(matches!(picker.action, EngineAction::UpdatePreedit { .. }));
        let corrected = send(&state, key(8, 'n', Some("🙂你好"))).await;
        assert!(matches!(
            corrected.action,
            EngineAction::Commit {
                delete_before_chars: 2,
                ..
            }
        ));
        assert_eq!(corrected.expected_suffix.as_deref(), Some("你好"));
        assert_eq!(corrected.id.composition_id, first.id.composition_id);
        let next = send(&state, key(9, 'i', None)).await;
        assert_ne!(next.id.composition_id, corrected.id.composition_id);
    }

    #[tokio::test]
    async fn edit_v1_sensitive_focus_clears_replays_and_receipts_until_new_focus() {
        let state = daemon();
        let mut letter = key(1, 'n', None);
        letter.evidence.temporary_preedit = true;
        send(&state, letter).await;
        let commit = send(&state, key(2, ' ', None)).await;
        for is_password in [true, true, false] {
            let focus = DaemonRequest::FocusIn {
                session_id: "ime".into(),
                app_class: "test".into(),
                app_title: String::new(),
                is_password,
            };
            dispatch_request(focus, &state).await;
            rejected(&state, key(2, ' ', None)).await;
            let mut sessions = state.sessions.lock().await;
            let entry = sessions.get_mut("ime").unwrap();
            assert!(!entry.edits.resolve(&commit.id, Outcome::Applied));
            assert!(entry.engine.active_raw().is_empty());
        }
        let mut letter = key(3, 'a', None);
        letter.focus_epoch = 5;
        send(&state, letter).await;
        assert_eq!(state.telemetry.snapshot(0, 0.0).total_keystrokes, 3);
    }

    #[tokio::test]
    async fn edit_v1_modifier_does_not_reopen_old_unverified_action_path() {
        let state = daemon();
        let mut modifier = key(1, ' ', None);
        modifier.key = KeyEvent::special(0xffe1, Default::default());
        let first = send(&state, modifier.clone()).await;
        assert!(matches!(first.action, EngineAction::PassThrough { .. }));
        assert_eq!(first, send(&state, modifier).await);
        assert_eq!(state.telemetry.snapshot(0, 0.0).total_keystrokes, 0);
    }

    #[tokio::test]
    async fn edit_v1_64_decisions_per_session_with_high_water_mark() {
        let state = daemon();
        for seq in 1..=65 {
            send(&state, key(seq, ' ', None)).await;
        }
        rejected(&state, key(1, ' ', None)).await;
        let cached = send(&state, key(2, ' ', None)).await;
        assert_eq!(cached.id.op_seq, 2);
        assert_eq!(state.telemetry.snapshot(0, 0.0).total_keystrokes, 65);
        let mut other = key(1, 'a', None);
        other.session_id = "other".into();
        let fresh = send(&state, other).await;
        assert_eq!(fresh.id.session_id, "other");
        assert_eq!(state.telemetry.snapshot(0, 0.0).total_keystrokes, 66);
    }

    #[tokio::test]
    async fn delivery_local_boundary_ends_interruption_before_the_next_word() {
        for completed_boundary in [true, false] {
            let state = daemon();
            send(&state, key(1, 'n', Some("LXR"))).await;
            send(&state, key(2, 'i', Some("LXRn"))).await;
            for (index, ch) in "hao ".chars().enumerate() {
                let before = if completed_boundary {
                    "L "
                } else {
                    &"L hao"[..2 + index]
                };
                let mut next = key(index as u64 + 3, ch, Some(before));
                next.focus_epoch = 5;
                next.evidence.temporary_preedit = true;
                next.evidence.completed_boundary = completed_boundary && index == 0;
                let reply = send(&state, next.clone()).await;
                assert_eq!(reply, send(&state, next).await);
                if !completed_boundary {
                    // A focus change alone must still protect an interrupted suffix.
                    assert!(matches!(reply.action, EngineAction::PassThrough { .. }));
                    assert_eq!(reply.preserved_boundary, ch == ' ');
                } else if ch == ' ' {
                    assert!(matches!(
                        reply.action,
                        EngineAction::Commit {
                            delete_before_chars: 0,
                            ..
                        }
                    ));
                } else {
                    assert!(
                        matches!(reply.action, EngineAction::UpdatePreedit { ref preedit, .. } if preedit == &"hao"[..=index])
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn edit_v1_fallback_and_focus_invalidation() {
        let state = daemon();
        send(&state, key(1, 'n', None)).await;
        let preserved = send(&state, key(2, ' ', None)).await;
        assert!(preserved.preserved_boundary);
        assert!(matches!(preserved.action, EngineAction::PassThrough { .. }));
        let mut popup = key(3, 'n', None);
        popup.evidence.temporary_preedit = true;
        let displayed = send(&state, popup).await;
        assert!(
            matches!(&displayed.action, EngineAction::UpdatePreedit { preedit, .. } if preedit == "n")
        );
        let mut next = key(4, 'a', None);
        next.focus_epoch = 4;
        let fresh = send(&state, next).await;
        assert_eq!(fresh.id.focus_epoch, 4);
        assert!(matches!(fresh.action, EngineAction::PassThrough { .. }));
        rejected(&state, key(2, ' ', None)).await;
        rejected(&state, key(5, ' ', None)).await;
        let mut stale = key(5, ' ', None);
        stale.daemon_epoch = 8;
        stale.focus_epoch = 4;
        rejected(&state, stale).await;
        assert_eq!(state.telemetry.snapshot(0, 0.0).total_keystrokes, 4);
    }

    #[tokio::test]
    async fn edit_v1_receipts_match_every_id_field_and_first_result_is_final() {
        let state = daemon();
        for (offset, outcome) in [Outcome::Rejected, Outcome::Unknown, Outcome::Applied]
            .into_iter()
            .enumerate()
        {
            let seq = 2 * offset as u64 + 1;
            let mut letter = key(seq, 'n', None);
            letter.evidence.temporary_preedit = true;
            let preedit = send(&state, letter).await;
            let edit = send(&state, key(seq + 1, ' ', None)).await;
            assert!(matches!(edit.action, EngineAction::Commit { .. }));
            let mut sessions = state.sessions.lock().await;
            let ledger = &mut sessions.get_mut("ime").unwrap().edits;
            assert!(!ledger.resolve(&preedit.id, Outcome::Applied));
            let id = edit.id;
            for other in [
                EditId {
                    session_id: "other".into(),
                    ..id.clone()
                },
                EditId {
                    daemon_epoch: 8,
                    ..id.clone()
                },
                EditId {
                    focus_epoch: 2,
                    ..id.clone()
                },
                EditId {
                    composition_id: id.composition_id + 1,
                    ..id.clone()
                },
                EditId {
                    revision: id.revision + 1,
                    ..id.clone()
                },
                EditId {
                    op_seq: 999,
                    ..id.clone()
                },
            ] {
                assert!(!ledger.resolve(&other, Outcome::Applied));
            }
            assert!(ledger.resolve(&id, outcome));
            assert!(!ledger.resolve(&id, Outcome::Applied));
        }
    }

    #[tokio::test]
    async fn edit_v1_receipts_arrive_on_key_or_idle_without_dispatching_another_key() {
        let state = daemon();
        let mut letter = key(1, 'n', None);
        letter.evidence.temporary_preedit = true;
        send(&state, letter.clone()).await;
        let first = send(&state, key(2, ' ', None)).await;
        letter.seq = 3;
        letter.receipts.push(EditReceipt {
            id: first.id.clone(),
            outcome: Outcome::Applied,
        });
        send(&state, letter).await;
        let second = send(&state, key(4, ' ', None)).await;
        let drain = DaemonRequest::EditReceipts {
            session_id: "ime".into(),
            receipts: vec![EditReceipt {
                id: second.id.clone(),
                outcome: Outcome::Applied,
            }],
        };
        assert!(matches!(
            dispatch_request(drain, &state).await,
            DaemonResponse::Ok { .. }
        ));
        let mut sessions = state.sessions.lock().await;
        let ledger = &mut sessions.get_mut("ime").unwrap().edits;
        assert!(!ledger.resolve(&first.id, Outcome::Applied));
        assert!(!ledger.resolve(&second.id, Outcome::Applied));
        assert_eq!(state.telemetry.snapshot(0, 0.0).total_keystrokes, 4);
    }

    #[tokio::test]
    async fn native_reconnect() {
        let state = native_daemon(InputMode::StreamReplace);
        for (i, ch) in "nihao".chars().enumerate() {
            send(&state, key(i as u64 + 1, ch, None)).await;
        }
        let boundary = key(6, ' ', Some("nihao"));
        let first = send(&state, boundary.clone()).await;
        assert_eq!(first, send(&state, boundary).await);
        let service = state.learning.service.as_ref().unwrap();
        assert_eq!(service.snapshot().meta().seq, 0);
        let receipt = EditReceipt {
            id: first.id,
            outcome: Outcome::Applied,
        };
        for _ in 0..2 {
            dispatch_request(
                DaemonRequest::EditReceipts {
                    session_id: "ime".into(),
                    receipts: vec![receipt.clone()],
                },
                &state,
            )
            .await;
        }
        let key = zeta_engine::LexemeKey::new(zeta_engine::Lang::Chinese, &["ni", "hao"], "你好")
            .unwrap();
        let learn_count = service.snapshot().count(&key);
        assert_eq!(learn_count, 1);
    }
    fn native_daemon(mode: InputMode) -> Arc<DaemonState> {
        let mut state = daemon();
        let st = Arc::get_mut(&mut state).unwrap();
        st.learning = learning::Learning::new(
            zeta_personal::PersonalService::new(Box::new(
                zeta_personal::VolatileStore::new().unwrap(),
            ))
            .unwrap(),
        );
        let runtime = st.runtime.get_mut();
        runtime.config.llm.active_profile = "disabled".into();
        runtime.config.llm.semantic_verifier.enabled = false;
        runtime.config.general.input_mode = mode;
        runtime.config.general.decoder = zeta_core::DecoderKind::Native;
        runtime.dictionary = Some(native_fixture::bundle(
            "王\twang\t20\n丝\tsi\t16\n思\tsi\t1\n荣\trong\t15\n蓉\trong\t1\n",
        ));
        state
    }

    async fn select_words(
        state: &Arc<DaemonState>,
        mode: InputMode,
        raw: &str,
        words: &[&str],
    ) -> EditReply {
        for (i, ch) in raw.chars().enumerate() {
            send(state, key(i as u64 + 1, ch, None)).await;
        }
        let echo = if mode == InputMode::StreamReplace {
            raw
        } else {
            ""
        };
        let start = raw.len() as u64 + 1;
        let mut open = key(start, ' ', Some(echo));
        open.key = KeyEvent::special(
            keysym::ISO_LEFT_TAB,
            zeta_core::KeyModifiers {
                shift: true,
                ..Default::default()
            },
        );
        let mut reply = send(state, open).await;
        for (i, expected) in words.iter().copied().enumerate() {
            let EngineAction::UpdatePreedit { candidates, .. } = &reply.action else {
                panic!("picker not opened: {:?}", reply.action)
            };
            let index = candidates.iter().position(|c| c.text == expected).unwrap();
            let choice = key(
                start + i as u64 + 1,
                (b'1' + index as u8) as char,
                Some(echo),
            );
            reply = send(state, choice.clone()).await;
            assert_eq!(reply, send(state, choice).await);
        }
        assert!(
            matches!(&reply.action, EngineAction::Commit { text, .. } if text == &words.concat())
        );
        reply
    }

    #[tokio::test]
    async fn native_first_use_transfers_only_after_applied() {
        for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
            let state = native_daemon(mode);
            let commit = select_words(&state, mode, "linyumo", &["林", "钰", "墨"]).await;
            let service = state.learning.service.as_ref().unwrap();
            assert_eq!(service.snapshot().meta().seq, 0);
            let receipt = EditReceipt {
                id: commit.id,
                outcome: Outcome::Applied,
            };
            let mut following = key(12, 'n', Some("林钰墨"));
            following.receipts = vec![receipt.clone(), receipt];
            send(&state, following).await;
            let name = zeta_engine::LexemeKey::new(
                zeta_engine::Lang::Chinese,
                &["lin", "yu", "mo"],
                "林钰墨",
            )
            .unwrap();
            let snap = service.snapshot();
            assert_eq!(snap.entry(&name).unwrap().explicit, 1);
            assert_eq!(snap.semantic_rows().len(), 1);
            for (i, ch) in "wojiaolinyumo ".chars().enumerate() {
                let mut second = key(i as u64 + 1, ch, Some("wojiaolinyumo"));
                second.session_id = "second".into();
                let reply = send(&state, second).await;
                if ch == ' ' {
                    assert!(
                        matches!(&reply.action, EngineAction::Commit { text, .. } if text == "我叫林钰墨"),
                        "{:?}",
                        reply.action
                    );
                }
            }
        }
    }

    async fn confirm(state: &Arc<DaemonState>, reply: &EditReply, outcome: Outcome) {
        dispatch_request(
            DaemonRequest::EditReceipts {
                session_id: reply.id.session_id.clone(),
                receipts: vec![EditReceipt {
                    id: reply.id.clone(),
                    outcome,
                }],
            },
            state,
        )
        .await;
    }

    #[tokio::test]
    async fn native_manual_sentence_stores_only_the_bounded_correction() {
        use zeta_engine::{Lang, LexemeKey};
        let name = LexemeKey::new(Lang::Chinese, &["lin", "yu", "mo"], "林钰墨").unwrap();
        for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
            for (raw, words, reading) in [
                (
                    "wojiaolinyumo",
                    &["我", "叫", "林", "钰", "墨"][..],
                    &["wo", "jiao", "lin", "yu", "mo"][..],
                ),
                (
                    "linyumolaile",
                    &["林", "钰", "墨", "来了"][..],
                    &["lin", "yu", "mo", "lai", "le"][..],
                ),
            ] {
                let state = native_daemon(mode);
                let reply = select_words(&state, mode, raw, words).await;
                confirm(&state, &reply, Outcome::Applied).await;
                let snap = state.learning.service.as_ref().unwrap().snapshot();
                let sentence = LexemeKey::new(Lang::Chinese, reading, &words.concat()).unwrap();
                assert_eq!(snap.count(&sentence), 0);
                assert_eq!(snap.entry(&name).unwrap().explicit, 1);
                for (syllable, text) in [("lin", "林"), ("yu", "钰"), ("mo", "墨")] {
                    assert_eq!(
                        snap.count(&LexemeKey::new(Lang::Chinese, &[syllable], text).unwrap()),
                        0
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn native_ambiguous_spans_do_not_become_sentence_or_tail_entries() {
        use zeta_engine::{Lang, LexemeKey};
        for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
            let state = native_daemon(mode);
            let reply = select_words(
                &state,
                mode,
                "linyumowojiao",
                &["林", "钰", "墨", "我", "叫"],
            )
            .await;
            confirm(&state, &reply, Outcome::Applied).await;
            let snap = state.learning.service.as_ref().unwrap().snapshot();
            let name = LexemeKey::new(Lang::Chinese, &["lin", "yu", "mo"], "林钰墨").unwrap();
            assert_eq!(snap.entry(&name).unwrap().explicit, 1);
            for (raw, words, reading) in [
                (
                    "wojiaoyumo",
                    &["我", "叫", "钰", "墨"][..],
                    &["wo", "jiao", "yu", "mo"][..],
                ),
                (
                    "wolinyumo",
                    &["我", "林", "钰", "墨"][..],
                    &["wo", "lin", "yu", "mo"][..],
                ),
            ] {
                let state = native_daemon(mode);
                let reply = select_words(&state, mode, raw, words).await;
                confirm(&state, &reply, Outcome::Applied).await;
                let snap = state.learning.service.as_ref().unwrap().snapshot();
                let whole = LexemeKey::new(Lang::Chinese, reading, &words.concat()).unwrap();
                let tail = LexemeKey::new(Lang::Chinese, &["yu", "mo"], "钰墨").unwrap();
                assert_eq!(snap.count(&whole), 0);
                assert_eq!(snap.count(&tail), 0);
                assert_eq!(snap.count(&name), 0);
            }
        }
    }

    #[tokio::test]
    async fn native_unrelated_name_manual_transfer_and_no_implicit_group() {
        use zeta_engine::{Lang, LexemeKey};
        for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
            let state = native_daemon(mode);
            let name = LexemeKey::new(Lang::Chinese, &["wang", "si", "rong"], "王思蓉").unwrap();
            let reply =
                select_words(&state, mode, "nihaowangsirong", &["你好", "王", "思", "蓉"]).await;
            confirm(&state, &reply, Outcome::Applied).await;
            let snap = state.learning.service.as_ref().unwrap().snapshot();
            assert_eq!(snap.entry(&name).unwrap().explicit, 1);
            let sentence = LexemeKey::new(
                Lang::Chinese,
                &["ni", "hao", "wang", "si", "rong"],
                "你好王思蓉",
            )
            .unwrap();
            assert_eq!(snap.count(&sentence), 0);
            for (i, ch) in "wojiaowangsirong ".chars().enumerate() {
                let mut next = key(i as u64 + 1, ch, Some("wojiaowangsirong"));
                next.session_id = "second".into();
                let reply = send(&state, next).await;
                if ch == ' ' {
                    assert!(
                        matches!(&reply.action, EngineAction::Commit { text, .. } if text == "我叫王思蓉"),
                        "{:?}",
                        reply.action
                    );
                }
            }
        }
        let state = native_daemon(InputMode::PreeditPopup);
        let mut index = None;
        for (i, ch) in "linyumo".chars().enumerate() {
            let reply = send(&state, key(i as u64 + 1, ch, None)).await;
            let EngineAction::UpdatePreedit { candidates, .. } = reply.action else {
                panic!()
            };
            index = candidates.iter().position(|c| c.text == "林钰墨");
        }
        let picked = send(&state, key(8, (b'1' + index.unwrap() as u8) as char, None)).await;
        confirm(&state, &picked, Outcome::Applied).await;
        let snap = state.learning.service.as_ref().unwrap().snapshot();
        let name = LexemeKey::new(Lang::Chinese, &["lin", "yu", "mo"], "林钰墨").unwrap();
        let tail = LexemeKey::new(Lang::Chinese, &["yu", "mo"], "钰墨").unwrap();
        assert_eq!(snap.count(&name), 0);
        assert_eq!(snap.count(&tail), 0);
    }

    async fn greeting(state: &Arc<DaemonState>) -> EditReply {
        for (i, ch) in "nihao".chars().enumerate() {
            send(state, key(i as u64 + 1, ch, None)).await;
        }
        send(state, key(6, ' ', Some("nihao"))).await
    }

    #[tokio::test]
    async fn native_tab_semantic_and_undo_are_verified_replacements() {
        use zeta_engine::{Lang, LexemeKey};
        for semantic in [false, true] {
            let state = native_daemon(InputMode::StreamReplace);
            let service = state.learning.service.as_ref().unwrap();
            let first = greeting(&state).await;
            confirm(&state, &first, Outcome::Applied).await;
            let original = LexemeKey::new(Lang::Chinese, &["ni", "hao"], "你好").unwrap();
            let alternate = LexemeKey::new(Lang::Chinese, &["ni", "hao"], "拟好").unwrap();
            assert_eq!(service.snapshot().count(&original), 1);
            let second = if semantic {
                let mut sessions = state.sessions.lock().await;
                let engine = &mut sessions.get_mut("ime").unwrap().engine;
                assert!(
                    engine
                        .prepare_semantic_suggestion(engine.revision(), 1, "拟好".into())
                        .is_some()
                );
                drop(sessions);
                let mut accept = key(7, ' ', Some("你好"));
                accept.key = KeyEvent::special(
                    keysym::RETURN,
                    zeta_core::KeyModifiers {
                        alt: true,
                        ..Default::default()
                    },
                );
                send(&state, accept).await
            } else {
                let mut tab = key(7, ' ', Some("你好"));
                tab.key = KeyEvent::special(keysym::TAB, Default::default());
                let menu = send(&state, tab).await;
                assert!(matches!(menu.action, EngineAction::UpdatePreedit { .. }));
                send(&state, key(8, '2', Some("你好"))).await
            };
            assert!(
                matches!(&second.action,EngineAction::Commit{text,..} if text=="拟好"),
                "{:?}",
                second.action
            );
            assert_eq!(service.snapshot().count(&original), 1);
            assert_eq!(service.snapshot().count(&alternate), 0);
            confirm(&state, &second, Outcome::Applied).await;
            confirm(&state, &second, Outcome::Applied).await;
            assert_eq!(service.snapshot().count(&original), 0);
            assert_eq!(service.snapshot().count(&alternate), 1);
            let mut undo = key(9, ' ', Some("拟好"));
            undo.key = KeyEvent::special(
                keysym::BACKSPACE,
                zeta_core::KeyModifiers {
                    alt: true,
                    ..Default::default()
                },
            );
            let reversed = send(&state, undo).await;
            assert!(matches!(
                reversed.action,
                EngineAction::Commit {
                    is_undo_flip: true,
                    ..
                }
            ));
            assert_eq!(service.snapshot().count(&alternate), 1);
            confirm(&state, &reversed, Outcome::Applied).await;
            assert_eq!(service.snapshot().count(&alternate), 0);
            assert_eq!(service.snapshot().count(&original), u64::from(semantic));
            assert!(state.memory.list_entries(100).unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn native_unknown_pause_and_forget_invalidate_delayed_confirmation() {
        for outcome in [Outcome::Unknown, Outcome::Rejected] {
            let state = native_daemon(InputMode::PreeditPopup);
            let first = greeting(&state).await;
            confirm(&state, &first, outcome).await;
            confirm(&state, &first, Outcome::Applied).await;
            assert_eq!(
                state
                    .learning
                    .service
                    .as_ref()
                    .unwrap()
                    .snapshot()
                    .meta()
                    .seq,
                0
            );
        }
        let state = native_daemon(InputMode::PreeditPopup);
        let first = greeting(&state).await;
        let service = state.learning.service.as_ref().unwrap();
        service.set_paused(true);
        service.set_paused(false);
        confirm(&state, &first, Outcome::Applied).await;
        assert_eq!(service.snapshot().meta().seq, 0);

        let state = native_daemon(InputMode::PreeditPopup);
        let first = greeting(&state).await;
        let service = state.learning.service.as_ref().unwrap();
        let word = zeta_engine::LexemeKey::new(zeta_engine::Lang::Chinese, &["ni", "hao"], "你好")
            .unwrap();
        assert!(service.forget(word.clone()).accepted());
        confirm(&state, &first, Outcome::Applied).await;
        assert_eq!(service.snapshot().count(&word), 0);
    }
    #[tokio::test]
    async fn native_picker_append_starts_on_new_dictionary_but_confirms_old_edit() {
        let state = native_daemon(InputMode::StreamReplace);
        let first = greeting(&state).await;
        confirm(&state, &first, Outcome::Applied).await;
        let mut tab = key(7, ' ', Some("你好"));
        tab.key = KeyEvent::special(keysym::TAB, Default::default());
        send(&state, tab).await;
        let next = native_fixture::bundle("你号\tni hao\t5000\n");
        state.runtime.write().await.dictionary = Some(next.clone());
        let reply = send(&state, key(8, 'n', Some("你好"))).await;
        assert_eq!(reply.id.composition_id, first.id.composition_id);
        assert!(matches!(&reply.action, EngineAction::Commit { text, .. } if text == "拟好n"));
        {
            let sessions = state.sessions.lock().await;
            let e = &sessions["ime"].engine;
            assert_eq!(e.active_raw(), "n");
            assert_eq!(e.dictionary_digest(), Some(next.digest()));
            assert_eq!(
                e.edit_choice(&reply.id).unwrap().replaces.as_ref(),
                Some(&first.id)
            );
        }
        confirm(&state, &reply, Outcome::Applied).await;
        for (i, ch) in "ihao".chars().enumerate() {
            send(&state, key(9 + i as u64, ch, None)).await;
        }
        let result = send(&state, key(13, ' ', Some("拟好nihao"))).await;
        assert!(matches!(result.action,EngineAction::Commit{text,..} if text=="你号"));
        let snap = state.learning.service.as_ref().unwrap().snapshot();
        let word = zeta_engine::LexemeKey::new(zeta_engine::Lang::Chinese, &["ni", "hao"], "拟好")
            .unwrap();
        assert_eq!(snap.count(&word), 1);
    }

    #[tokio::test]
    async fn native_modifier_can_close_a_local_boundary_once() {
        let state = native_daemon(InputMode::StreamReplace);
        send(&state, key(1, 'n', None)).await;
        let mut modifier = key(2, ' ', None);
        modifier.key = KeyEvent::special(0xffe1, Default::default());
        modifier.focus_epoch = 5;
        modifier.evidence.completed_boundary = true;
        let first = send(&state, modifier.clone()).await;
        assert_eq!(first, send(&state, modifier).await);
        let mut next = key(3, 'n', Some(""));
        next.focus_epoch = 5;
        next.evidence.temporary_preedit = true;
        let result = send(&state, next).await;
        assert!(
            matches!(&result.action,EngineAction::UpdatePreedit{preedit,..} if preedit == "n"),
            "{:?}",
            result.action
        );
    }
}
