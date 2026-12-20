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
    pub(crate) fn pending_commit(&self) -> bool {
        self.recent
            .iter()
            .any(|d| d.outcome.is_none() && matches!(d.reply.action, EngineAction::Commit { .. }))
    }

    pub(crate) fn invalidate_focus(&mut self) {
        // Legacy focus notifications have no epoch and may be repeated.
        // Invalidate the last observed target only once.
        if !self.recent.is_empty() {
            self.recent.clear();
            self.focus = self.focus.map(|epoch| epoch.saturating_add(1));
        }
    }

    pub(crate) fn replay(&self, key: &VerifiedKey) -> Result<Option<EditReply>, &'static str> {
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
        Ok(None)
    }

    pub(crate) fn process(&mut self, engine: &mut ZetaEngine, input: &VerifiedKey) -> EditReply {
        // Only advance after request validation and the exact terminal
        // receipts piggybacked on this key. A cursor jump can advance the
        // epoch before the idle drainer has seen a confirmed prior edit.
        if self.focus != Some(input.focus_epoch) {
            self.recent.clear();
            self.focus = Some(input.focus_epoch);
        }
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
        let collect = match &action {
            EngineAction::UpdatePreedit {
                candidates,
                selected_index,
                ..
            }
            | EngineAction::Commit {
                candidates,
                selected_index,
                ..
            } => candidates
                .get(*selected_index)
                .and_then(|c| engine.collection_key().filter(|k| k.text() == c.text))
                .as_ref()
                .map(crate::personal_key),
            EngineAction::PassThrough { .. } => None,
        };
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
            collect,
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

    pub(crate) fn offered(&self, id: &EditId) -> Option<&zeta_protocol::PersonalKey> {
        let reply = &self.recent.back()?.reply;
        (&reply.id == id).then_some(reply.collect.as_ref())?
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

    use zeta_protocol::{PersonalCommand, PersonalKey, PersonalLanguage, PersonalReply, PersonalResult};

    async fn manage(state: &Arc<DaemonState>, command: PersonalCommand) -> PersonalReply {
        let result = dispatch_request(DaemonRequest::Personal { command }, state).await;
        let DaemonResponse::Personal(reply) = result else {
            panic!("unexpected personal response")
        };
        reply
    }

    #[tokio::test]
    async fn personal_collect() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let state = native_daemon(mode);
            let picker = select_menu(&state, mode).await;
            let word = picker.collect.clone().unwrap();
            assert_eq!(word.text, "你好");
            let action = PersonalCommand::Collect {
                key: word,
                picker: Some(picker.id.clone()),
            };
            let mut extra_commits = 0;
            for _ in 0..2 {
                let response = dispatch_request(
                    DaemonRequest::Personal {
                        command: action.clone(),
                    },
                    &state,
                )
                .await;
                extra_commits += usize::from(matches!(
                    response,
                    DaemonResponse::EditReply(_) | DaemonResponse::Action { .. }
                ));
                assert!(matches!(response, DaemonResponse::Personal(_)));
            }
            let snap = state.learning.service.as_ref().unwrap().snapshot();
            let rows = snap.semantic_rows().len();
            assert_eq!((rows, extra_commits), (1, 0));
            let [zeta_personal::Row::Word(word)] = &snap.semantic_rows()[..] else {
                panic!()
            };
            assert!(word.flags.retained);
            assert_eq!((word.explicit, word.ordinary), (0, 0));
            assert_eq!(
                state.sessions.lock().await["ime"].engine.revision(),
                picker.id.revision
            );
            let first = send(&state, key(7, ' ', Some("nihao"))).await;
            assert!(
                matches!(first.action, EngineAction::Commit { ref text, .. } if text == "你好")
            );
            assert_eq!(manage(&state, action).await.result, PersonalResult::Stale);
        }
    }

    async fn select_menu(state: &Arc<DaemonState>, mode: InputMode) -> EditReply {
        for (i, ch) in "nihao".chars().enumerate() {
            send(state, key(i as u64 + 1, ch, None)).await;
        }
        let mut open = key(6, ' ', Some("nihao"));
        open.key = KeyEvent::special(
            if mode == InputMode::PreeditPopup {
                keysym::ISO_LEFT_TAB
            } else {
                keysym::TAB
            },
            Default::default(),
        );
        send(state, open).await
    }

    #[tokio::test]
    async fn personal_pause() {
        let state = native_daemon(InputMode::StreamReplace);
        let service = state.learning.service.as_ref().unwrap();
        assert!(
            manage(&state, PersonalCommand::Pause { paused: true })
                .await
                .status
                .unwrap()
                .paused
        );
        let counts_before = service.snapshot().semantic_rows();
        let reply = greeting(&state).await;
        confirm(&state, &reply, Outcome::Applied).await;
        let counts_after = service.snapshot().semantic_rows();
        assert_eq!(counts_before, counts_after);
        let command = PersonalCommand::Collect {
            key: PersonalKey {
                text: "你好".into(),
                reading: vec!["NI".into(), "hao".into()],
                lang: PersonalLanguage::Chinese,
            },
            picker: None,
        };
        assert_eq!(manage(&state, command).await.result, PersonalResult::Saved);
        assert_eq!(service.snapshot().semantic_rows().len(), 1);
        assert!(
            !manage(&state, PersonalCommand::Pause { paused: false })
                .await
                .status
                .unwrap()
                .paused
        );
    }

    #[tokio::test]
    async fn personal_forget() {
        let state = native_daemon(InputMode::StreamReplace);
        for (i, ch) in "wojiao".chars().enumerate() {
            send(&state, key(i as u64 + 1, ch, None)).await;
        }
        let commit = send(&state, key(7, ' ', Some("wojiao"))).await;
        confirm(&state, &commit, Outcome::Applied).await;
        let service = state.learning.service.as_ref().unwrap();
        let wo = zeta_engine::LexemeKey::new(zeta_engine::Lang::Chinese, &["wo"], "我").unwrap();
        assert!(service.snapshot().outgoing(&wo).next().is_some());
        let action = PersonalCommand::Forget {
            key: PersonalKey {
                text: "叫".into(),
                reading: vec!["jiao".into()],
                lang: PersonalLanguage::Chinese,
            },
        };
        assert_eq!(manage(&state, action).await.result, PersonalResult::Saved);
        let snap = service.snapshot();
        let related_pairs: Vec<_> = snap.outgoing(&wo).collect();
        assert!(related_pairs.is_empty());
        assert!(snap.entry(&wo).is_some());
    }

    fn chinese(text: &str, reading: &[&str]) -> PersonalKey {
        PersonalKey {
            text: text.to_owned(),
            reading: reading.iter().map(|s| s.to_string()).collect(),
            lang: PersonalLanguage::Chinese,
        }
    }

    #[tokio::test]
    async fn personal_english_reading_survives_native_restart_and_rime_fallback() {
        use zeta_core::{CandidateLang, DecoderKind};
        use zeta_personal::{PersonalService, SqliteStore};
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("personal-v1.db");
        let word = PersonalKey {
            lang: PersonalLanguage::English,
            ..chinese("Alice", &["ai", "li", "si"])
        };
        for fresh in [true, false] {
            let mut state = native_daemon(InputMode::PreeditPopup);
            Arc::get_mut(&mut state).unwrap().learning = learning::Learning::new(
                PersonalService::new(Box::new(SqliteStore::open(&db).unwrap())).unwrap(),
            );
            if fresh {
                let cmd = PersonalCommand::Collect {
                    key: word.clone(),
                    picker: None,
                };
                assert_eq!(manage(&state, cmd).await.result, PersonalResult::Saved);
            }
            let page = manage(
                &state,
                PersonalCommand::List {
                    limit: 10,
                    cursor: None,
                },
            )
            .await;
            assert_eq!(page.entries.len(), 1);
            assert_eq!(page.entries[0].key, word);
            for (session, decoder) in [
                ("native", DecoderKind::Native),
                ("rime", DecoderKind::Rime),
                ("fallback", DecoderKind::Rime),
            ] {
                {
                    let mut runtime = state.runtime.write().await;
                    runtime.config.general.decoder = decoder;
                    if session == "fallback" {
                        runtime.dictionary = None;
                    }
                }
                let input = |seq, ch| VerifiedKey {
                    session_id: session.into(),
                    ..key(seq, ch, Some(""))
                };
                for (i, ch) in "ailis".chars().enumerate() {
                    send(&state, input(i as u64 + 1, ch)).await;
                }
                let menu = send(&state, input(6, 'i')).await;
                let EngineAction::UpdatePreedit { candidates, .. } = menu.action else {
                    panic!("missing menu for {session}")
                };
                let slot = candidates
                    .iter()
                    .position(|c| c.text == "Alice")
                    .unwrap_or_else(|| panic!("missing Alice for {session}: {candidates:?}"));
                assert_eq!(candidates[slot].lang, CandidateLang::English, "{session}");
                if slot == 0 {
                    assert_eq!(menu.collect.as_ref(), Some(&word));
                }
                let edit = send(&state, input(7, (b'1' + slot as u8) as char)).await;
                assert!(
                    matches!(&edit.action, EngineAction::Commit { text, .. } if text == "Alice")
                );
                {
                    let sessions = state.sessions.lock().await;
                    let chosen = sessions[session]
                        .engine
                        .edit_choice(&edit.id)
                        .unwrap()
                        .chosen
                        .as_ref()
                        .unwrap();
                    assert_eq!(chosen.segments.len(), 1);
                    assert_eq!(chosen.segments[0].key, checked_key(&word));
                }
                confirm(&state, &edit, Outcome::Applied).await;
                if decoder == DecoderKind::Native {
                    for (i, ch) in "woailisi".chars().enumerate() {
                        let mut next = key(i as u64 + 1, ch, Some(""));
                        next.session_id = "mixed".into();
                        send(&state, next).await;
                    }
                    let sessions = state.sessions.lock().await;
                    assert!(
                        sessions["mixed"]
                            .engine
                            .candidates()
                            .iter()
                            .any(|c| c.text == "我 Alice" && c.lang == CandidateLang::Mixed)
                    );
                }
            }
            state.learning.service.as_ref().unwrap().shutdown().unwrap();
        }
    }

    #[tokio::test]
    async fn migration_english_reading_stays_out_of_legacy_import_and_duplicate_bias() {
        use zeta_core::{CandidateLang, hybrid::RimeView};
        let state = native_daemon(InputMode::PreeditPopup);
        old_word(&state, "ailisi", "Alice", CandidateLang::English);
        let report = migrate(&state, true).await;
        assert_eq!((report.bilingual, report.imported), (1, 0));
        let word = LexemeKey::new(Lang::English, &["ai", "li", "si"], "Alice").unwrap();
        let service = state.learning.service.as_ref().unwrap();
        let legacy = state.memory.cached_preference(
            zeta_core::AppCategory::ChatWriting,
            zeta_core::SubMode::BilingualAuto,
            "ailisi",
        );
        assert!(legacy.is_some());
        service
            .save(service.collect(&service.view(), word.clone()))
            .unwrap();
        let view = backend::Compatibility {
            dictionary: None,
            view: service.view(),
        };
        let matches = view.lookup("ailisi", legacy);
        assert!(matches.legacy.is_none());
        assert_eq!(matches.words.len(), 1);
        assert_eq!(matches.words[0].0, word);
    }

    #[tokio::test]
    async fn personal_pages_and_exact_reading_survive_restart() {
        use zeta_personal::{PersonalService, SqliteStore};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("personal-v1.db");
        let open = || {
            let mut state = daemon();
            Arc::get_mut(&mut state).unwrap().learning = learning::Learning::new(
                PersonalService::new(Box::new(SqliteStore::open(&path).unwrap())).unwrap(),
            );
            state
        };
        let state = open();
        let a = chinese("行", &["hang"]);
        let b = chinese("行", &["xing"]);
        let list = |cursor| PersonalCommand::List { limit: 1, cursor };
        for key in [a.clone(), b.clone()] {
            assert_eq!(
                manage(&state, PersonalCommand::Collect { key, picker: None })
                    .await
                    .result,
                PersonalResult::Saved
            );
        }
        let page = manage(&state, list(None)).await;
        assert_eq!(page.entries[0].key, a);
        let next = manage(&state, list(page.next.clone())).await;
        assert_eq!(next.entries[0].key, b);
        assert!(next.next.is_none());
        assert_eq!(
            manage(&state, PersonalCommand::Forget { key: a.clone() })
                .await
                .result,
            PersonalResult::Saved
        );
        assert_eq!(
            manage(&state, list(page.next)).await.result,
            PersonalResult::Stale
        );
        state.learning.service.as_ref().unwrap().shutdown().unwrap();
        let reopened = open();
        let page = manage(&reopened, list(None)).await;
        assert_eq!(page.entries[0].key, b);
        assert!(page.next.is_none());
        assert!(
            reopened
                .learning
                .service
                .as_ref()
                .unwrap()
                .snapshot()
                .barrier(&checked_key(&a).unwrap())
                > 0
        );
        assert_eq!(
            manage(&reopened, PersonalCommand::Clear).await.result,
            PersonalResult::Saved
        );
        reopened
            .learning
            .service
            .as_ref()
            .unwrap()
            .shutdown()
            .unwrap();
        assert!(manage(&open(), list(None)).await.entries.is_empty());
    }

    #[tokio::test]
    async fn personal_picker_preserves_barriers_while_paused() {
        let state = native_daemon(InputMode::StreamReplace);
        manage(&state, PersonalCommand::Pause { paused: true }).await;
        let picker = select_menu(&state, InputMode::StreamReplace).await;
        let mut action = PersonalCommand::Collect {
            key: picker.collect.unwrap(),
            picker: Some(picker.id.clone()),
        };
        let mut old = picker.id;
        old.focus_epoch += 1;
        assert_eq!(
            manage(
                &state,
                PersonalCommand::Collect {
                    key: chinese("你", &["ni"]),
                    picker: Some(old)
                }
            )
            .await
            .result,
            PersonalResult::Stale
        );
        assert!(matches!(
            manage(&state, action.clone()).await.result,
            PersonalResult::Pending | PersonalResult::Saved
        ));
        let word = chinese("你好", &["ni", "hao"]);
        assert_eq!(
            manage(&state, PersonalCommand::Forget { key: word })
                .await
                .result,
            PersonalResult::Saved
        );
        assert_eq!(
            manage(&state, action.clone()).await.result,
            PersonalResult::Stale
        );
        // An old, deleted offer also expires for a changed subrange.
        if let PersonalCommand::Collect { key, .. } = &mut action {
            *key = chinese("你", &["ni"]);
        }
        assert_eq!(
            manage(&state, action.clone()).await.result,
            PersonalResult::Stale
        );
        if let PersonalCommand::Collect { key, .. } = &mut action {
            *key = chinese("行", &["xing"]);
        }
        assert_eq!(manage(&state, action).await.result, PersonalResult::Stale);
        assert!(
            manage(
                &state,
                PersonalCommand::List {
                    limit: 50,
                    cursor: None
                }
            )
            .await
            .entries
            .is_empty()
        );
    }

    #[tokio::test]
    async fn personal_expired_subrange_is_not_an_already_retained_duplicate() {
        let state = native_daemon(InputMode::StreamReplace);
        let picker = select_menu(&state, InputMode::StreamReplace).await;
        let key = chinese("你", &["ni"]);
        let action = PersonalCommand::Collect {
            key: key.clone(),
            picker: Some(picker.id),
        };
        assert!(matches!(
            manage(&state, action.clone()).await.result,
            PersonalResult::Pending | PersonalResult::Saved
        ));
        let service = state.learning.service.as_ref().unwrap();
        service.flush().unwrap();
        assert_eq!(
            manage(&state, action.clone()).await.result,
            PersonalResult::AlreadyRetained
        );

        // The full candidate is unchanged, but another client has removed
        // and re-taught the selected prefix since the picker opened.
        let forget = PersonalCommand::Forget { key: key.clone() };
        assert_eq!(manage(&state, forget).await.result, PersonalResult::Saved);
        let teach = PersonalCommand::Collect { key, picker: None };
        assert_eq!(manage(&state, teach).await.result, PersonalResult::Saved);
        let before = service.snapshot().meta().receipt();
        assert_eq!(manage(&state, action).await.result, PersonalResult::Stale);
        assert_eq!(service.snapshot().meta().receipt(), before);
    }

    #[tokio::test]
    async fn personal_failed_save_retry_does_not_clear_again() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use zeta_personal::*;
        struct FailingStore(VolatileStore, Arc<AtomicBool>);
        impl LearningStore for FailingStore {
            fn load(&mut self) -> StoreResult<Snapshot> {
                self.0.load()
            }
            fn apply(&mut self, batch: &Batch) -> StoreResult<Receipt> {
                self.0.apply(batch)
            }
            fn flush(&mut self) -> StoreResult<()> {
                if self.1.load(Ordering::Relaxed) {
                    Err(StoreError::Io)
                } else {
                    self.0.flush()
                }
            }
            fn export(&mut self, cursor: &Cursor, limit: usize) -> StoreResult<Page> {
                self.0.export(cursor, limit)
            }
        }
        let mut state = daemon();
        let fail = Arc::new(AtomicBool::new(true));
        let store = FailingStore(VolatileStore::new().unwrap(), fail.clone());
        Arc::get_mut(&mut state).unwrap().learning =
            learning::Learning::new(PersonalService::new(Box::new(store)).unwrap());
        let failed = manage(&state, PersonalCommand::Clear).await;
        assert_eq!(failed.result, PersonalResult::Unsaved);
        assert!(failed.status.unwrap().save_error);
        let key = chinese("行", &["xing"]);
        assert_eq!(
            manage(
                &state,
                PersonalCommand::Collect {
                    key: key.clone(),
                    picker: None
                }
            )
            .await
            .result,
            PersonalResult::Unsaved
        );
        assert_eq!(
            manage(
                &state,
                PersonalCommand::Collect {
                    key: key.clone(),
                    picker: None
                }
            )
            .await
            .result,
            PersonalResult::Unsaved
        );
        fail.store(false, Ordering::Relaxed);
        let status = manage(&state, PersonalCommand::Status { retry_save: true })
            .await
            .status
            .unwrap();
        assert_eq!((status.visible.as_str(), status.saved.as_str()), ("2", "2"));
        assert!(!status.save_error);
        let snapshot = state.learning.service.as_ref().unwrap().snapshot();
        assert_eq!(snapshot.meta().generation, 1);
        assert!(
            snapshot
                .entry(&checked_key(&key).unwrap())
                .unwrap()
                .flags
                .retained
        );
    }

    #[tokio::test]
    async fn personal_list_rejects_overflow_and_stale_pages() {
        let state = native_daemon(InputMode::PreeditPopup);
        for word in ["林", "琳", "临"] {
            manage(
                &state,
                PersonalCommand::Collect {
                    key: chinese(word, &["lin"]),
                    picker: None,
                },
            )
            .await;
        }
        let first = manage(
            &state,
            PersonalCommand::List {
                limit: 1,
                cursor: None,
            },
        )
        .await;
        let mut token: serde_json::Value = serde_json::from_str(&first.next.unwrap()).unwrap();
        token[3] = serde_json::json!(u64::MAX);
        let bad = manage(
            &state,
            PersonalCommand::List {
                limit: 1,
                cursor: Some(token.to_string()),
            },
        )
        .await;
        assert_eq!(bad.result, PersonalResult::Stale);
        assert!(bad.entries.is_empty());
    }

    #[tokio::test]
    async fn personal_doctor_distinguishes_unreadable_legacy_from_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.db");
        drop(MemoryStore::open(&path).unwrap());
        let mut state = native_daemon(InputMode::StreamReplace);
        let st = Arc::get_mut(&mut state).unwrap();
        st.memory = Arc::new(MemoryStore::open_legacy(&path).unwrap());
        st.runtime.get_mut().config.general.memory_db_path = Some(path.clone());
        let before = state.run_doctor().await;
        assert_eq!(
            before
                .checks
                .iter()
                .find(|c| c.id == "memory_db")
                .unwrap()
                .status,
            CheckSeverity::Ok
        );
        std::fs::write(&path, b"bad database").unwrap();
        let after = state.run_doctor().await;
        assert_eq!(
            after
                .checks
                .iter()
                .find(|c| c.id == "memory_db")
                .unwrap()
                .status,
            CheckSeverity::Warn
        );
    }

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
            rime_assets: None,
            memory: Arc::new(MemoryStore::open_in_memory().unwrap()),
            legacy_error: None,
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

    #[cfg(unix)]
    async fn subscribe(
        state: &Arc<DaemonState>,
        id: &str,
    ) -> (
        BufReader<AsyncIpcStream>,
        tokio::task::JoinHandle<Result<()>>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub.sock");
        let mut listener = AsyncIpcListener::bind(&path).unwrap();
        let mut stream = AsyncIpcStream::connect(&path).await.unwrap();
        let handler = tokio::spawn(handle_connection(
            listener.accept().await.unwrap(),
            state.clone(),
        ));
        let sub = DaemonRequest::Subscribe {
            session_id: id.to_owned(),
        };
        let mut line = serde_json::to_vec(&sub).unwrap();
        line.push(b'\n');
        stream.write_all(&line).await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut response = String::new();
        reader.read_line(&mut response).await.unwrap();
        assert!(matches!(
            serde_json::from_str(&response).unwrap(),
            DaemonResponse::Ok { .. }
        ));
        (reader, handler)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn edit_v1_reap_preserves_composition_and_replay_with_or_without_subscription() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            for subscribed in [false, true] {
                let state = native_daemon(mode);
                let mut sub = if subscribed {
                    Some(subscribe(&state, "ime").await)
                } else {
                    None
                };
                send(&state, key(1, 'n', Some(""))).await;
                let second = key(2, 'i', Some("n"));
                let displayed = send(&state, second.clone()).await;
                state
                    .sessions
                    .lock()
                    .await
                    .get_mut("ime")
                    .unwrap()
                    .last_active -= SESSION_IDLE_TTL + Duration::from_secs(1);
                assert_eq!(state.reap_stale_sessions().await, 0);
                if let Some((_, handler)) = sub.take() {
                    handler.abort();
                    sub = Some(subscribe(&state, "ime").await);
                }
                let before = state.telemetry.snapshot(0, 0.0).total_keystrokes;
                assert_eq!(send(&state, second).await, displayed);
                assert_eq!(state.telemetry.snapshot(0, 0.0).total_keystrokes, before);
                for (i, ch) in "hao".chars().enumerate() {
                    let reply = send(&state, key(3 + i as u64, ch, Some(&"nihao"[..i + 2]))).await;
                    assert_eq!(
                        state.sessions.lock().await["ime"].engine.active_raw(),
                        &"nihao"[..i + 3]
                    );
                    if mode == InputMode::PreeditPopup {
                        assert!(
                            matches!(reply.action, EngineAction::UpdatePreedit { ref preedit, .. }
                                         if preedit == &"nihao"[..i+3])
                        );
                    }
                }
                let original = send(&state, key(6, ' ', Some("nihao"))).await;
                assert!(
                    matches!(original.action, EngineAction::Commit {ref text, ..} if text == "你好")
                );
                if let Some((_, handler)) = sub {
                    handler.abort();
                }
            }
        }
    }

    #[tokio::test]
    async fn edit_v1_reap_capacity_only_reclaims_idle_entries() {
        let state = native_daemon(InputMode::PreeditPopup);
        let first = send(&state, key(1, 'n', None)).await;
        let mut idle = key(1, ' ', None);
        idle.session_id = "idle".into();
        send(&state, idle).await;
        for i in 1..MAX_ACTIVE_SESSIONS {
            let mut input = key(1, 'n', None);
            input.session_id = format!("busy-{i}");
            send(&state, input).await;
        }
        state.reap_stale_sessions().await;
        {
            let sessions = state.sessions.lock().await;
            assert_eq!(sessions.len(), MAX_ACTIVE_SESSIONS);
            assert!(!sessions.contains_key("idle"));
        }
        let mut extra = key(1, 'x', None);
        extra.session_id = "extra".into();
        rejected(&state, extra.clone()).await;
        assert_eq!(send(&state, key(1, 'n', None)).await, first);
        let reply = send(&state, key(2, 'i', None)).await;
        assert!(
            matches!(reply.action, EngineAction::UpdatePreedit {ref preedit, ..} if preedit == "ni")
        );
        let commit = send(&state, key(3, ' ', Some(""))).await;
        rejected(&state, extra.clone()).await;
        confirm(&state, &commit, Outcome::Applied).await;
        send(&state, extra).await;
        {
            let sessions = state.sessions.lock().await;
            assert_eq!(sessions.len(), MAX_ACTIVE_SESSIONS);
            assert!(!sessions.contains_key("ime"));
        }
        let mut finish = key(2, ' ', Some(""));
        finish.session_id = "extra".into();
        send(&state, finish).await;
        state
            .sessions
            .lock()
            .await
            .get_mut("extra")
            .unwrap()
            .last_active -= SESSION_IDLE_TTL + Duration::from_secs(1);
        assert_eq!(state.reap_stale_sessions().await, 1);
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
    async fn edit_v1_cursor_change_resolves_prior_terminal_receipts_before_revocation() {
        for outcome in [Outcome::Applied, Outcome::Rejected, Outcome::Unknown] {
            let state = native_daemon(InputMode::PreeditPopup);
            for (i, ch) in "nihao".chars().enumerate() {
                send(&state, key(i as u64 + 1, ch, None)).await;
            }
            let commit = send(&state, key(6, ' ', Some(""))).await;
            let word = homophone("你好");
            let count = || {
                state
                    .learning
                    .service
                    .as_ref()
                    .unwrap()
                    .snapshot()
                    .count(&word)
            };
            let applied = EditReceipt {
                id: commit.id.clone(),
                outcome: Outcome::Applied,
            };
            let mut next = key(7, 'n', Some(""));
            next.focus_epoch -= 1;
            next.receipts.push(applied.clone());
            rejected(&state, next.clone()).await;
            assert_eq!(count(), 0, "expired request");
            next.focus_epoch += 2;
            next.receipts = vec![
                EditReceipt {
                    id: EditId {
                        revision: commit.id.revision + 1,
                        ..commit.id.clone()
                    },
                    outcome: Outcome::Applied,
                },
                EditReceipt {
                    id: commit.id.clone(),
                    outcome,
                },
                applied.clone(),
            ];
            let new = send(&state, next.clone()).await;
            assert_eq!(count(), u64::from(outcome == Outcome::Applied));
            assert_eq!(new, send(&state, next).await);
            confirm(&state, &commit, Outcome::Applied).await;
            assert_eq!(count(), u64::from(outcome == Outcome::Applied));
            rejected(&state, key(6, ' ', Some(""))).await;
        }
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

    #[tokio::test]
    async fn native_full_paths_page_and_learn_the_selected_reading_once() {
        use zeta_engine::{DecodeInput, Decoder, EmptyView, Lang, LexemeKey};
        let words = "师诗史式使士市十时食示事世室石是视拾实适识失施释始驶试势仕湿";
        let bundle = native_fixture::bundle(
            &words
                .chars()
                .enumerate()
                .map(|(i, ch)| format!("{ch}好\tshi hao\t{}\n", 100 - i))
                .collect::<String>(),
        );
        for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
            let state = native_daemon(mode);
            state.runtime.write().await.dictionary = Some(bundle.clone());
            let stream = mode == InputMode::StreamReplace;
            let raw = if stream { "shihao" } else { "woshihao" };
            let original = Decoder::new(bundle.clone()).decode(&DecodeInput::new(raw), &EmptyView);
            assert_eq!(original.len(), 9);
            assert!(original[8].is_literal());
            let mut seq = 0;
            let mut next = || {
                seq += 1;
                seq
            };
            let mut page = None;
            for (i, ch) in raw.char_indices() {
                let before = if stream { &raw[..i] } else { "" };
                page = Some(send(&state, key(next(), ch, Some(before))).await);
            }
            let echo = if stream {
                original[0].text.as_str()
            } else {
                ""
            };
            let first = if stream {
                let committed = send(&state, key(next(), ' ', Some(raw))).await;
                assert!(
                    matches!(&committed.action, EngineAction::Commit { text, .. } if text == echo)
                );
                confirm(&state, &committed, Outcome::Applied).await;
                send(&state, special(next(), keysym::TAB, false, echo)).await
            } else {
                page.unwrap()
            };
            let page_text = |reply: &EditReply| {
                let EngineAction::UpdatePreedit { candidates, .. } = &reply.action else {
                    panic!("expected a menu, got {:?}", reply.action)
                };
                assert_eq!(candidates.len(), 9);
                candidates
                    .iter()
                    .map(|c| c.text.clone())
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                page_text(&first),
                original.iter().map(|p| p.text.clone()).collect::<Vec<_>>()
            );
            let second = send(&state, key(next(), '=', Some(echo))).await;
            let third = send(&state, special(next(), keysym::PAGE_DOWN, false, echo)).await;
            let second_again = send(&state, key(next(), '-', Some(echo))).await;
            assert_eq!(page_text(&second_again), page_text(&second));
            let first_again = send(&state, special(next(), keysym::PAGE_UP, false, echo)).await;
            assert_eq!(page_text(&first_again), page_text(&first));
            let second = send(&state, key(next(), '=', Some(echo))).await;
            let all = [page_text(&first), page_text(&second), page_text(&third)].concat();
            assert_eq!(
                all.iter().collect::<std::collections::HashSet<_>>().len(),
                27
            );
            assert!(
                all[9..]
                    .iter()
                    .all(|t| t.ends_with('好') && t.starts_with('我') != stream)
            );
            if stream {
                assert_eq!(second.collect, Some(chinese(&all[9], &["shi", "hao"])));
            }
            let press = key(next(), '2', Some(echo));
            let reply = send(&state, press.clone()).await;
            assert_eq!(reply, send(&state, press).await);
            assert!(matches!(&reply.action, EngineAction::Commit { text, .. } if text == &all[10]));
            let selected = LexemeKey::new(
                Lang::Chinese,
                &["shi", "hao"],
                all[10].trim_start_matches('我'),
            )
            .unwrap();
            {
                let sessions = state.sessions.lock().await;
                let engine = &sessions["ime"].engine;
                let choice = engine.edit_choice(&reply.id).unwrap();
                assert!(choice.explicit);
                assert_eq!(choice.paths.len(), 27);
                assert_eq!(choice.chosen.as_ref(), Some(&choice.paths[10]));
                assert_eq!(
                    choice.paths[10].segments.last().unwrap().key.as_ref(),
                    Some(&selected)
                );
                assert_eq!(choice.replaces.is_some(), stream);
                let screen = engine.decision_page(reply.id.revision, raw).unwrap();
                assert!(screen.iter().map(|c| &c.text).eq(all[..9].iter()));
            }
            let service = state.learning.service.as_ref().unwrap();
            assert_eq!(service.snapshot().count(&selected), 0);
            for _ in 0..2 {
                confirm(&state, &reply, Outcome::Applied).await;
            }
            let snap = service.snapshot();
            assert_eq!(snap.count(&selected), 1);
            assert_eq!(snap.entry(&selected).unwrap().explicit, 1);
        }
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

    async fn cross_segment_choice(
        mode: InputMode,
        raw: &str,
        selected: &[&str],
        expected_base: &[&str],
    ) -> (Arc<DaemonState>, EditReply) {
        let state = native_daemon(mode);
        state.runtime.write().await.dictionary = Some(native_fixture::bundle(
            "淋浴\tlin yu\t30\n魔\tmo\t25\n王\twang\t20\n丝荣\tsi rong\t30\n思\tsi\t1\n蓉\trong\t1\n",
        ));
        let reply = select_words(&state, mode, raw, selected).await;
        {
            let sessions = state.sessions.lock().await;
            let choice = sessions["ime"].engine.edit_choice(&reply.id).unwrap();
            let base = &choice.paths[0].segments;
            assert!(
                base.iter()
                    .map(|s| s.text.as_str())
                    .eq(expected_base.iter().copied()),
                "{base:?}"
            );
            let picked = &choice.chosen.as_ref().unwrap().segments;
            assert_eq!(picked.len(), selected.len());
            assert!(
                picked
                    .iter()
                    .all(|s| s.source == zeta_engine::SegmentSource::Fixed)
            );
        }
        (state, reply)
    }

    async fn check_cross_segment_transfer(state: &Arc<DaemonState>, raw: &str, expected: &str) {
        default_choice(state, "new-field", raw, expected).await;
    }

    async fn default_choice(
        state: &Arc<DaemonState>,
        session: &str,
        raw: &str,
        expected: &str,
    ) -> EditReply {
        let request = |i: usize, ch| {
            let mut request = key(i as u64 + 1, ch, Some(&raw[..i]));
            request.session_id = session.into();
            request
        };
        for (i, ch) in raw.char_indices() {
            send(state, request(i, ch)).await;
        }
        let reply = send(state, request(raw.len(), ' ')).await;
        assert!(
            matches!(&reply.action, EngineAction::Commit { text, .. } if text == expected),
            "{:?}",
            reply.action
        );
        reply
    }

    mod default_evidence {
        use super::*;
        use zeta_engine::{Lang, LexemeKey, PersonalView};

        const MODES: [InputMode; 2] = [InputMode::PreeditPopup, InputMode::StreamReplace];
        const SUPPORT: [(&str, &str); 3] = [
            ("woquyunzhouge", "我去云舟阁"),
            ("yunzhougelaile", "云舟阁来了"),
            ("kanyunzhouge", "看云舟阁"),
        ];

        fn word(text: &str, reading: &str) -> LexemeKey {
            LexemeKey::new(
                Lang::Chinese,
                &reading.split_whitespace().collect::<Vec<_>>(),
                text,
            )
            .unwrap()
        }

        fn fixture(mode: InputMode, extra: &str) -> Arc<DaemonState> {
            let mut state = native_daemon(mode);
            let bundle = native_fixture::bundle(&format!(
                "我去\two qu\t20\n看\tkan\t20\n我喜欢\two xi huan\t20\n云\tyun\t20\n舟\tzhou\t20\n阁\tge\t20\n{extra}"
            ));
            assert!(bundle.word_id(&word("云舟阁", "yun zhou ge")).is_none());
            Arc::get_mut(&mut state)
                .unwrap()
                .runtime
                .get_mut()
                .dictionary = Some(bundle);
            state
        }

        async fn accept(state: &Arc<DaemonState>, session: &str, (raw, text): (&str, &str)) {
            let reply = default_choice(state, session, raw, text).await;
            confirm(state, &reply, Outcome::Applied).await;
            confirm(state, &reply, Outcome::Applied).await;
            state.learning.service.as_ref().unwrap().flush().unwrap();
        }

        #[tokio::test]
        async fn native_default_agreement_mines_across_contexts() {
            let term = word("云舟阁", "yun zhou ge");
            for mode in MODES {
                let state = fixture(mode, "");
                let service = state.learning.service.as_ref().unwrap();
                for (i, support) in SUPPORT.into_iter().enumerate() {
                    assert_eq!(service.snapshot().count(&term), 0);
                    accept(&state, &format!("field-{i}"), support).await;
                }
                let snapshot = service.snapshot();
                assert_eq!(snapshot.count(&term), 1);
                assert_eq!(snapshot.entry(&term).unwrap().explicit, 0);
                for key in [word("云", "yun"), word("舟", "zhou"), word("阁", "ge")] {
                    let entry = snapshot.entry(&key).unwrap();
                    assert_eq!((entry.ordinary, entry.explicit), (3, 0));
                }
                for key in [
                    word("云舟", "yun zhou"),
                    word("舟阁", "zhou ge"),
                    word("我去云舟阁", "wo qu yun zhou ge"),
                ] {
                    assert_eq!(snapshot.count(&key), 0);
                }
                let bundle = state.runtime.read().await.dictionary.clone().unwrap();
                let ids = term
                    .reading()
                    .iter()
                    .map(|s| bundle.syllable(s).unwrap())
                    .collect::<Vec<_>>();
                let mut found = false;
                service
                    .view()
                    .visit(&ids, &mut |hit| found |= hit.key() == Some(&term));
                assert!(found);
                check_cross_segment_transfer(&state, "woxihuanyunzhouge", "我喜欢云舟阁").await;
                // Three first Applied receipts own exactly three events, despite the retries.
                assert!(service.undo(zeta_personal::EventId(3)).accepted());
                service.flush().unwrap();
                assert_eq!(service.snapshot().count(&term), 0);
                assert_eq!(service.snapshot().count(&word("云", "yun")), 2);
            }
        }

        #[tokio::test]
        async fn native_default_agreement_repetition_is_not_a_boundary() {
            for mode in MODES {
                let state = fixture(mode, "");
                for session in ["one", "two", "three"] {
                    accept(&state, session, SUPPORT[0]).await;
                }
                let snapshot = state.learning.service.as_ref().unwrap().snapshot();
                assert_eq!(snapshot.count(&word("云", "yun")), 3);
                for key in [
                    word("云舟", "yun zhou"),
                    word("云舟阁", "yun zhou ge"),
                    word("我去云舟阁", "wo qu yun zhou ge"),
                ] {
                    assert_eq!(snapshot.count(&key), 0);
                }
            }
        }

        #[tokio::test]
        async fn native_default_agreement_does_not_learn_a_personal_winner() {
            for mode in MODES {
                let state = fixture(mode, "芸\tyun\t22\n");
                for (i, (raw, expected)) in SUPPORT.into_iter().enumerate() {
                    let reply = default_choice(
                        &state,
                        &format!("cold-{i}"),
                        raw,
                        &expected.replace('云', "芸"),
                    )
                    .await;
                    confirm(&state, &reply, Outcome::Rejected).await;
                }
                let reply = select_words(&state, mode, "yun", &["云"]).await;
                confirm(&state, &reply, Outcome::Applied).await;
                for (i, support) in SUPPORT.into_iter().enumerate() {
                    accept(&state, &format!("trained-{i}"), support).await;
                }
                let snapshot = state.learning.service.as_ref().unwrap().snapshot();
                let cloud = word("云", "yun");
                let entry = snapshot.entry(&cloud).unwrap();
                assert_eq!((entry.explicit, entry.ordinary), (1, 0));
                assert!(snapshot.pair_entry(&cloud, &word("舟", "zhou")).is_none());
                assert_eq!(snapshot.count(&word("云舟阁", "yun zhou ge")), 0);
            }
        }

        #[tokio::test]
        async fn native_default_agreement_checks_reading_even_when_surface_matches() {
            for mode in MODES {
                let state = fixture(mode, "方案\tfang an\t30\n方案\tfan gan\t20\n");
                let service = state.learning.service.as_ref().unwrap();
                let alternate = word("方案", "fan gan");
                for (session, expected) in [
                    ("cold", word("方案", "fang an")),
                    ("trained", alternate.clone()),
                ] {
                    let reply = default_choice(&state, session, "fangan", "方案").await;
                    {
                        let sessions = state.sessions.lock().await;
                        let choice = sessions[session].engine.edit_choice(&reply.id).unwrap();
                        assert_eq!(choice.paths[0].segments[0].key.as_ref(), Some(&expected));
                        assert!(!choice.base_agrees);
                    }
                    if session == "cold" {
                        confirm(&state, &reply, Outcome::Rejected).await;
                        assert!(
                            service
                                .collect(&service.view(), alternate.clone())
                                .accepted()
                        );
                    } else {
                        confirm(&state, &reply, Outcome::Applied).await;
                        assert_eq!(service.snapshot().entry(&alternate).unwrap().ordinary, 0);
                    }
                }
            }
        }

        fn prefer_pair(state: &DaemonState, left: &LexemeKey, right: &LexemeKey) {
            use zeta_personal::{EventId, LearningEvent, LearningSpan::Partial};
            let service = state.learning.service.as_ref().unwrap();
            let event = LearningEvent::new(
                EventId(0),
                service.view(),
                vec![Partial(left.clone()), Partial(right.clone())],
            );
            assert!(service.observe(&event).accepted());
        }

        #[tokio::test]
        async fn native_default_agreement_rejects_pair_driven_cuts() {
            for mode in MODES {
                let state = fixture(mode, "芸\tyun\t22\n");
                let service = state.learning.service.as_ref().unwrap();
                let (raw, expected) = SUPPORT[0];
                let cold = default_choice(&state, "cold", raw, "我去芸舟阁").await;
                confirm(&state, &cold, Outcome::Rejected).await;
                let cloud = word("云", "yun");
                let boat = word("舟", "zhou");
                prefer_pair(&state, &cloud, &boat);
                let reply = default_choice(&state, "trained", raw, expected).await;
                {
                    let sessions = state.sessions.lock().await;
                    let choice = sessions["trained"].engine.edit_choice(&reply.id).unwrap();
                    let path = &choice.paths[0].segments;
                    assert_eq!(path[1].personal_score, 0.);
                    assert!(path[2].personal_score > 0.);
                    assert!(!choice.base_agrees);
                }
                confirm(&state, &reply, Outcome::Applied).await;
                let snap = service.snapshot();
                assert_eq!(snap.count(&cloud), 0);
                assert_eq!(snap.count(&boat), 0);
                assert!(snap.pair_entry(&cloud, &boat).is_none());
            }
        }

        #[tokio::test]
        async fn native_default_agreement_rejects_pair_driven_alternative() {
            check_pair_driven_alternative(InputMode::PreeditPopup).await;
        }

        #[tokio::test]
        async fn native_default_agreement_rejects_pair_driven_replacement() {
            check_pair_driven_alternative(InputMode::StreamReplace).await;
        }

        async fn check_pair_driven_alternative(mode: InputMode) {
            // Changing the last word retains the bonus on 舟. Changing 舟
            // itself removes the only scored edge from the chosen path.
            for alternate in ["我去云舟格", "我去云州阁"] {
                let state = fixture(mode, "芸\tyun\t22\n格\tge\t15\n州\tzhou\t18\n");
                let service = state.learning.service.as_ref().unwrap();
                let cloud = word("云", "yun");
                let boat = word("舟", "zhou");
                prefer_pair(&state, &cloud, &boat);

                // Direct selection in preedit, replacement of an Applied default in stream.
                let (raw, expected) = SUPPORT[0];
                let mut seq = raw.len() as u64 + 1;
                let menu = if mode == InputMode::StreamReplace {
                    let first = default_choice(&state, "ime", raw, expected).await;
                    confirm(&state, &first, Outcome::Applied).await;
                    seq += 1;
                    let menu = send(&state, special(seq, keysym::TAB, false, expected)).await;
                    seq += 1;
                    menu
                } else {
                    let mut last = None;
                    for (i, ch) in raw.char_indices() {
                        last = Some(send(&state, key(i as u64 + 1, ch, Some(""))).await);
                    }
                    last.unwrap()
                };
                let EngineAction::UpdatePreedit { candidates, .. } = &menu.action else {
                    panic!("missing alternatives: {:?}", menu.action);
                };
                let pos = candidates.iter().position(|c| c.text == alternate).unwrap();
                let echo = if mode == InputMode::StreamReplace {
                    expected
                } else {
                    ""
                };
                let reply = send(&state, key(seq, (b'1' + pos as u8) as char, Some(echo))).await;
                {
                    let sessions = state.sessions.lock().await;
                    let choice = sessions["ime"].engine.edit_choice(&reply.id).unwrap();
                    assert!(choice.explicit);
                    assert_eq!(choice.replaces.is_some(), mode == InputMode::StreamReplace);
                    let chosen = choice.chosen.as_ref().unwrap();
                    assert_eq!(chosen.text, alternate);
                    assert_eq!(
                        chosen.segments.iter().any(|s| s.personal_score > 0.),
                        alternate == "我去云舟格"
                    );
                    assert_eq!(choice.paths[0].text, expected);
                    assert_eq!(choice.paths[0].segments[1].personal_score, 0.);
                    assert!(choice.paths[0].segments[2].personal_score > 0.);
                    assert!(!choice.base_agrees);
                }
                confirm(&state, &reply, Outcome::Applied).await;
                let snap = service.snapshot();
                assert_eq!(snap.count(&cloud), 0);
                assert_eq!(snap.count(&boat), 0);
                assert!(snap.pair_entry(&word("我去", "wo qu"), &cloud).is_none());
            }
        }

        #[tokio::test]
        async fn native_default_agreement_rejects_pair_driven_picker_neighbor() {
            for mode in MODES {
                let state = fixture(mode, "云舟\tyun zhou\t20\n芸舟\tyun zhou\t22\n格\tge\t15\n");
                let service = state.learning.service.as_ref().unwrap();
                let ship = word("云舟", "yun zhou");
                prefer_pair(&state, &ship, &word("阁", "ge"));
                let reply = select_words(&state, mode, SUPPORT[0].0, &["我去", "云舟", "格"]).await;
                {
                    let sessions = state.sessions.lock().await;
                    let choice = sessions["ime"].engine.edit_choice(&reply.id).unwrap();
                    assert_eq!(choice.paths[0].text, SUPPORT[0].1);
                    let context = choice.neighbors[1].as_ref().unwrap();
                    assert_eq!(context.key.as_ref(), Some(&ship));
                    assert_eq!(context.personal_score, 0.);
                    assert!(choice.paths[0].segments[2].personal_score > 0.);
                    assert!(!choice.base_agrees);
                }
                confirm(&state, &reply, Outcome::Applied).await;
                let snap = service.snapshot();
                let picked = word("格", "ge");
                assert_eq!(snap.entry(&picked).unwrap().explicit, 1);
                assert_eq!(snap.count(&ship), 0);
                assert!(snap.pair_entry(&ship, &picked).is_none());
            }
        }

        #[tokio::test]
        async fn native_default_agreement_binds_to_confirmed_edit() {
            for mode in MODES {
                let state = fixture(mode, "");
                let service = state.learning.service.as_ref().unwrap();
                accept(&state, "first", SUPPORT[0]).await;
                let (raw, expected) = SUPPORT[1];
                for (session, outcome) in [
                    ("rejected", Outcome::Rejected),
                    ("unknown", Outcome::Unknown),
                ] {
                    let reply = default_choice(&state, session, raw, expected).await;
                    confirm(&state, &reply, outcome).await;
                    confirm(&state, &reply, Outcome::Applied).await;
                }
                let reply = default_choice(&state, "paused", raw, expected).await;
                service.set_paused(true);
                service.set_paused(false);
                confirm(&state, &reply, Outcome::Applied).await;
                let cloud = word("云", "yun");
                assert_eq!(service.snapshot().count(&cloud), 1);
                let reply = default_choice(&state, "late", raw, expected).await;
                assert!(service.clear().accepted());
                confirm(&state, &reply, Outcome::Applied).await;
                assert_eq!(service.snapshot().count(&cloud), 0);
            }
        }

        #[tokio::test]
        async fn native_explicit_long_boundary_is_preserved() {
            for mode in MODES {
                let state = fixture(mode, "芸州隔楼\tyun zhou ge lou\t100\n楼\tlou\t15\n");
                let reply =
                    select_words(&state, mode, "yunzhougelou", &["云", "舟", "阁", "楼"]).await;
                let term = word("云舟阁楼", "yun zhou ge lou");
                confirm(&state, &reply, Outcome::Applied).await;
                let snapshot = state.learning.service.as_ref().unwrap().snapshot();
                assert_eq!(snapshot.entry(&term).unwrap().explicit, 1);
                assert_eq!(snapshot.count(&word("云", "yun")), 0);
                check_cross_segment_transfer(&state, "kanyunzhougelou", "看云舟阁楼").await;
            }
        }
    }

    #[tokio::test]
    async fn native_cross_segment_first_use() {
        use zeta_engine::{Lang, LexemeKey};
        let name = LexemeKey::new(Lang::Chinese, &["lin", "yu", "mo"], "林钰墨").unwrap();
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            for outcome in [Outcome::Rejected, Outcome::Unknown, Outcome::Applied] {
                let (state, reply) =
                    cross_segment_choice(mode, "linyumo", &["林", "钰", "墨"], &["淋浴", "魔"])
                        .await;
                let service = state.learning.service.as_ref().unwrap();
                assert_eq!(service.snapshot().meta().seq, 0);
                confirm(&state, &reply, outcome).await;
                confirm(&state, &reply, Outcome::Applied).await;
                let snap = service.snapshot();
                if outcome != Outcome::Applied {
                    assert_eq!(snap.meta().seq, 0);
                    continue;
                }
                assert_eq!(snap.count(&name), 1);
                assert_eq!(snap.entry(&name).unwrap().explicit, 1);
                assert_eq!(snap.semantic_rows().len(), 1);
                check_cross_segment_transfer(&state, "wojiaolinyumo", "我叫林钰墨").await;
            }
        }
    }

    #[tokio::test]
    async fn native_cross_segment_alternate_boundary() {
        use zeta_engine::{Lang, LexemeKey};
        let name = LexemeKey::new(Lang::Chinese, &["wang", "si", "rong"], "王思蓉").unwrap();
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let (state, reply) = cross_segment_choice(
                mode,
                "nihaowangsirong",
                &["你好", "王", "思", "蓉"],
                &["你好", "王", "丝荣"],
            )
            .await;
            confirm(&state, &reply, Outcome::Applied).await;
            let snap = state.learning.service.as_ref().unwrap().snapshot();
            assert_eq!(snap.count(&name), 1);
            assert_eq!(snap.entry(&name).unwrap().explicit, 1);
            let sentence = LexemeKey::new(
                Lang::Chinese,
                &["ni", "hao", "wang", "si", "rong"],
                "你好王思蓉",
            )
            .unwrap();
            assert_eq!(snap.count(&sentence), 0);
            for (syllable, text) in [("wang", "王"), ("si", "思"), ("rong", "蓉")] {
                assert_eq!(
                    snap.count(&LexemeKey::new(Lang::Chinese, &[syllable], text).unwrap()),
                    0
                );
            }
            check_cross_segment_transfer(&state, "wangsironglaile", "王思蓉来了").await;
        }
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
    #[tokio::test]
    async fn native_manual_singles_need_word_evidence() {
        use zeta_engine::{Lang, LexemeKey};
        for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
            for (raw, words, reading, surface) in [
                (
                    "linjiaowo",
                    &["林", "叫", "我"][..],
                    &["lin", "jiao", "wo"][..],
                    "林叫我",
                ),
                (
                    "nihaolinyumoyumo",
                    &["你好", "林", "钰", "墨", "钰", "墨"][..],
                    &["lin", "yu", "mo", "yu", "mo"][..],
                    "林钰墨钰墨",
                ),
            ] {
                let state = native_daemon(mode);
                let first = select_words(&state, mode, raw, words).await;
                confirm(&state, &first, Outcome::Applied).await;
                let snap = state.learning.service.as_ref().unwrap().snapshot();
                let clause = LexemeKey::new(Lang::Chinese, reading, surface).unwrap();
                assert_eq!(snap.count(&clause), 0, "{mode:?} {surface}");
            }
        }
    }

    fn special(seq: u64, keyval: u32, alt: bool, before: &str) -> VerifiedKey {
        let mut request = key(seq, ' ', Some(before));
        request.key = KeyEvent::special(
            keyval,
            zeta_core::KeyModifiers {
                alt,
                ..Default::default()
            },
        );
        request
    }

    #[tokio::test]
    async fn native_reordered_replacements_keep_only_the_active_contribution() {
        use zeta_engine::{Lang, LexemeKey};
        let original = LexemeKey::new(Lang::Chinese, &["ni", "hao"], "你好").unwrap();
        let alternate = LexemeKey::new(Lang::Chinese, &["ni", "hao"], "拟好").unwrap();
        for (mid, last) in [
            (Outcome::Applied, Outcome::Applied),
            (Outcome::Rejected, Outcome::Applied),
            (Outcome::Applied, Outcome::Rejected),
            (Outcome::Unknown, Outcome::Rejected),
        ] {
            let state = native_daemon(InputMode::StreamReplace);
            let service = state.learning.service.as_ref().unwrap();
            let a = greeting(&state).await;
            confirm(&state, &a, Outcome::Applied).await;
            send(&state, special(7, keysym::TAB, false, "你好")).await;
            let b = send(&state, key(8, '2', Some("你好"))).await;
            assert!(matches!(&b.action, EngineAction::Commit{text,..} if text=="拟好"));
            send(&state, special(9, keysym::TAB, false, "拟好")).await;
            let c = send(&state, key(10, '1', Some("拟好"))).await;
            assert!(matches!(&c.action, EngineAction::Commit{text,..} if text=="你好"));
            confirm(&state, &c, last).await;
            confirm(&state, &b, mid).await;
            confirm(&state, &a, Outcome::Applied).await;
            let snap = service.snapshot();
            let keep_b = last != Outcome::Applied && mid == Outcome::Applied;
            assert_eq!(
                snap.count(&original),
                u64::from(!keep_b),
                "{mid:?} {last:?}"
            );
            assert_eq!(snap.count(&alternate), u64::from(keep_b));
        }
    }

    #[tokio::test]
    async fn native_semantic_undo_restores_only_the_target_with_suffix() {
        use zeta_engine::{Lang, LexemeKey};
        for extra in [false, true] {
            let state = native_daemon(InputMode::StreamReplace);
            let service = state.learning.service.as_ref().unwrap();
            for (i, ch) in "nihao".chars().enumerate() {
                send(&state, key(i as u64 + 1, ch, None)).await;
            }
            let a = send(&state, key(6, ',', Some("nihao"))).await;
            assert!(matches!(&a.action, EngineAction::Commit{text,..} if text=="你好，"));
            confirm(&state, &a, Outcome::Applied).await;
            let tail = if extra {
                for (i, ch) in "chakan".chars().enumerate() {
                    send(&state, key(i as u64 + 7, ch, None)).await;
                }
                let b = send(&state, key(13, ' ', Some("你好，chakan"))).await;
                assert!(matches!(&b.action, EngineAction::Commit{text,..} if text=="查看"));
                confirm(&state, &b, Outcome::Applied).await;
                "查看"
            } else {
                ""
            };
            {
                let mut sessions = state.sessions.lock().await;
                let e = &mut sessions.get_mut("ime").unwrap().engine;
                assert!(
                    e.prepare_semantic_suggestion(e.revision(), 1, "拟好".into())
                        .is_some()
                );
            }
            let before = format!("你好，{tail}");
            let after = format!("拟好，{tail}");
            let changed = send(&state, special(14, keysym::RETURN, true, &before)).await;
            assert!(matches!(&changed.action, EngineAction::Commit{text,..} if text==&after));
            confirm(&state, &changed, Outcome::Applied).await;
            let original = LexemeKey::new(Lang::Chinese, &["ni", "hao"], "你好").unwrap();
            let alternate = LexemeKey::new(Lang::Chinese, &["ni", "hao"], "拟好").unwrap();
            assert_eq!(service.snapshot().count(&original), 0);
            assert_eq!(service.snapshot().count(&alternate), 1);
            let undo = send(&state, special(15, keysym::BACKSPACE, true, &after)).await;
            assert!(matches!(&undo.action, EngineAction::Commit{text,..} if text==&before));
            assert_eq!(service.snapshot().count(&alternate), 1);
            confirm(&state, &undo, Outcome::Applied).await;
            assert_eq!(service.snapshot().count(&original), 1);
            let trailing = LexemeKey::new(Lang::Chinese, &["cha", "kan"], "查看").unwrap();
            assert_eq!(service.snapshot().count(&trailing), u64::from(extra));
            assert_eq!(service.snapshot().count(&alternate), 0);
        }
    }

    #[tokio::test]
    async fn native_picker_dismissal_activates_new_dictionary_and_view() {
        let state = native_daemon(InputMode::StreamReplace);
        let a = greeting(&state).await;
        confirm(&state, &a, Outcome::Applied).await;
        send(&state, special(7, keysym::TAB, false, "你好")).await;
        send(&state, special(8, keysym::LEFT, false, "你好")).await;
        let next = native_fixture::bundle("你号\tni hao\t5000\n");
        state.runtime.write().await.dictionary = Some(next.clone());
        let n = send(&state, key(9, 'n', Some("你好"))).await;
        assert!(matches!(n.action, EngineAction::PassThrough { .. }));
        {
            let sessions = state.sessions.lock().await;
            let s = &sessions["ime"];
            assert_eq!(s.engine.active_raw(), "n");
            assert_eq!(s.engine.dictionary_digest(), Some(next.digest()));
        }
        for (i, ch) in "ihao".chars().enumerate() {
            send(&state, key(i as u64 + 10, ch, None)).await;
        }
        let d = send(&state, key(14, ' ', Some("你好nihao"))).await;
        assert!(matches!(&d.action, EngineAction::Commit{text,..} if text=="你号"));
    }

    #[tokio::test]
    async fn native_literal_restore_only_reverses_after_applied() {
        use zeta_engine::{Lang, LexemeKey};
        let original = LexemeKey::new(Lang::Chinese, &["ni", "hao"], "你好").unwrap();
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            for outcome in [Outcome::Applied, Outcome::Rejected, Outcome::Unknown] {
                let state = native_daemon(mode);
                let service = state.learning.service.as_ref().unwrap();
                let mut seq = 0;
                let mut visible = String::new();
                for (raw, adapted) in [("nihao", "你好。"), ("chakan", "查看。")] {
                    for ch in raw.chars() {
                        seq += 1;
                        send(&state, key(seq, ch, Some(&visible))).await;
                        if mode == InputMode::StreamReplace {
                            visible.push(ch);
                        }
                    }
                    seq += 1;
                    let first = send(&state, key(seq, '.', Some(&visible))).await;
                    assert!(
                        matches!(&first.action, EngineAction::Commit{text,..} if text==adapted),
                        "{:?}",
                        first.action
                    );
                    if mode == InputMode::StreamReplace {
                        visible.truncate(visible.len() - raw.len());
                    }
                    visible.push_str(adapted);
                    confirm(&state, &first, Outcome::Applied).await;
                }
                // "co" already disambiguates the TLD before the final m.
                seq += 1;
                send(&state, key(seq, 'c', Some(&visible))).await;
                if mode == InputMode::StreamReplace {
                    visible.push('c');
                }
                let restored = send(&state, key(seq + 1, 'o', Some(&visible))).await;
                assert!(
                    matches!(&restored.action,EngineAction::Commit{text,..} if text=="nihao.chakan.co"),
                    "{:?}",
                    restored.action
                );
                let other = LexemeKey::new(Lang::Chinese, &["cha", "kan"], "查看").unwrap();
                assert_eq!(service.snapshot().count(&original), 1);
                assert_eq!(service.snapshot().count(&other), 1);
                confirm(&state, &restored, outcome).await;
                confirm(&state, &restored, Outcome::Applied).await;
                assert_eq!(
                    service.snapshot().count(&original),
                    u64::from(outcome != Outcome::Applied)
                );
                assert_eq!(
                    service.snapshot().count(&other),
                    u64::from(outcome != Outcome::Applied)
                );
            }
        }
    }

    #[tokio::test]
    async fn native_english_pair_reverses_the_first_homophone() {
        use zeta_engine::{Lang, LexemeKey};
        let state = native_daemon(InputMode::StreamReplace);
        state.runtime.write().await.dictionary = Some(native_fixture::bundle("和\the\t500\n"));
        let service = state.learning.service.as_ref().unwrap();
        let original = LexemeKey::new(Lang::Chinese, &["he"], "和").unwrap();
        send(&state, key(1, 'h', Some(""))).await;
        send(&state, key(2, 'e', Some("h"))).await;
        let first = send(&state, key(3, ' ', Some("he"))).await;
        assert!(
            matches!(&first.action, EngineAction::Commit{text,..} if text=="和"),
            "{:?}",
            first.action
        );
        confirm(&state, &first, Outcome::Applied).await;
        send(&state, key(4, 'i', Some("和"))).await;
        send(&state, key(5, 's', Some("和i"))).await;
        let restored = send(&state, key(6, ' ', Some("和is"))).await;
        assert!(
            matches!(&restored.action, EngineAction::Commit{text,..} if text=="he is "),
            "{:?}",
            restored.action
        );
        assert_eq!(service.snapshot().count(&original), 1);
        confirm(&state, &restored, Outcome::Applied).await;
        assert_eq!(service.snapshot().count(&original), 0);
        let sessions = state.sessions.lock().await;
        assert!(sessions["ime"].engine.edit_choice(&restored.id).is_some());
    }
    #[tokio::test]
    async fn native_verified_auto_apply_stays_a_confirmable_suggestion() {
        let state = native_daemon(InputMode::StreamReplace);
        let first = greeting(&state).await;
        confirm(&state, &first, Outcome::Applied).await;
        {
            let mut sessions = state.sessions.lock().await;
            let entry = sessions.get_mut("ime").unwrap();
            let revision = entry.engine.revision();
            let suggestion = entry
                .engine
                .prepare_semantic_suggestion(revision, 1, "拟好".into())
                .unwrap();
            entry.deliver_semantic(
                suggestion,
                SemanticApplyMode::AutoApply,
                true,
                &state.telemetry,
                1,
            );
            assert!(matches!(
                entry.async_update,
                Some(DaemonResponse::SemanticHint { .. })
            ));
            assert_eq!(entry.engine.revision(), revision);
            assert!(entry.engine.pending_suggestion().is_some());
        }
        let accept = send(&state, special(7, keysym::RETURN, true, "你好")).await;
        assert!(matches!(&accept.action,EngineAction::Commit{text,..} if text=="拟好"));
        let service = state.learning.service.as_ref().unwrap();
        let alternate =
            zeta_engine::LexemeKey::new(zeta_engine::Lang::Chinese, &["ni", "hao"], "拟好")
                .unwrap();
        assert_eq!(service.snapshot().count(&alternate), 0);
        confirm(&state, &accept, Outcome::Applied).await;
        assert_eq!(service.snapshot().count(&alternate), 1);
    }

    #[tokio::test]
    async fn native_retired_resource_is_destroyed_off_the_input_thread() {
        use tokio::sync::oneshot;
        struct Probe(Option<oneshot::Sender<std::thread::ThreadId>>);
        impl Drop for Probe {
            fn drop(&mut self) {
                let _ = self.0.take().unwrap().send(std::thread::current().id());
            }
        }
        let (tx, rx) = oneshot::channel();
        let guard = Arc::new(Probe(Some(tx)));
        retire_resource(guard.clone());
        tokio::task::yield_now().await;
        let input = std::thread::current().id();
        drop(guard);
        let dropped = tokio::time::timeout(Duration::from_secs(3), rx)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(input, dropped);
    }

    #[tokio::test]
    async fn native_after_backspace_requires_an_exact_echo() {
        for (prefix, suffix) in [("nihap", "o"), ("ni", "ihao")] {
            for (echo, interrupted) in [
                (Some("nihao"), false),
                (Some("nihap"), false),
                (None, false),
                (Some("nihao"), true),
            ] {
                let state = native_daemon(InputMode::StreamReplace);
                let mut seq = 0;
                for ch in prefix.chars() {
                    seq += 1;
                    send(&state, key(seq, ch, None)).await;
                }
                seq += 1;
                send(&state, special(seq, keysym::BACKSPACE, false, prefix)).await;
                let next = |seq, ch, echo: Option<&str>| {
                    let mut input = key(seq, ch, echo);
                    input.focus_epoch += u64::from(interrupted);
                    input
                };
                for ch in suffix.chars() {
                    seq += 1;
                    send(&state, next(seq, ch, None)).await;
                }
                let result = send(&state, next(seq + 1, ' ', echo)).await;
                if echo == Some("nihao") && !interrupted {
                    assert!(
                        matches!(&result.action,EngineAction::Commit{text,delete_before_chars:5,..} if text=="你好")
                    );
                    assert_eq!(result.expected_suffix.as_deref(), echo);
                    assert!(!result.preserved_boundary);
                } else {
                    assert!(matches!(&result.action, EngineAction::PassThrough { .. }));
                    assert!(result.preserved_boundary);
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
            }
        }
    }

    #[tokio::test]
    async fn native_domain_restore_blocks_late_original_confirmation() {
        let state = native_daemon(InputMode::StreamReplace);
        for (i, ch) in "nihao".chars().enumerate() {
            send(&state, key(i as u64 + 1, ch, None)).await;
        }
        let first = send(&state, key(6, '.', Some("nihao"))).await;
        assert!(matches!(&first.action,EngineAction::Commit{text,..} if text=="你好。"));
        send(&state, key(7, 'c', Some("你好。"))).await;
        let restored = send(&state, key(8, 'o', Some("你好。c"))).await;
        assert!(matches!(&restored.action,EngineAction::Commit{text,..} if text=="nihao.co"));
        confirm(&state, &restored, Outcome::Applied).await;
        confirm(&state, &first, Outcome::Applied).await;
        let end = send(&state, key(9, 'm', Some("nihao.co"))).await;
        assert!(matches!(end.action, EngineAction::PassThrough { .. }));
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

    // The legacy picker requires a single-character result to open.
    struct PickerPinyin;
    impl PinyinEngine for PickerPinyin {
        fn query(&self, raw: &str, limit: usize) -> Vec<zeta_core::PinyinCandidate> {
            MockPinyinEngine::default().query(raw, limit)
        }

        fn query_characters(&self, syllable: &str) -> Vec<char> {
            match syllable {
                "ni" => vec!['你', '拟'],
                "hao" => vec!['好'],
                _ => vec![],
            }
        }

        fn name(&self) -> &'static str {
            "mock"
        }
    }

    fn picker_state(native: bool) -> Arc<DaemonState> {
        let mut state = native_daemon(InputMode::StreamReplace);
        if !native {
            let st = Arc::get_mut(&mut state).unwrap();
            st.pinyin = Arc::new(PickerPinyin);
            st.runtime.get_mut().config.general.decoder = zeta_core::DecoderKind::Rime;
        }
        state
    }

    async fn suggest_first(state: &DaemonState, text: &str) {
        let mut sessions = state.sessions.lock().await;
        let engine = &mut sessions.get_mut("ime").unwrap().engine;
        assert!(
            engine
                .prepare_semantic_suggestion(engine.revision(), 1, text.to_owned())
                .is_some()
        );
    }

    #[tokio::test]
    async fn migration_semantic_picker_preserves_suffix() {
        for native in [true, false] {
            for tail in ["", "查看"] {
                for letter in [false, true] {
                    let state = picker_state(native);
                    for (i, ch) in "nihao".chars().enumerate() {
                        send(&state, key(i as u64 + 1, ch, None)).await;
                    }
                    let first = send(&state, key(6, ',', Some("nihao"))).await;
                    confirm(&state, &first, Outcome::Applied).await;
                    if !tail.is_empty() {
                        for (i, ch) in "chakan".chars().enumerate() {
                            send(&state, key(7 + i as u64, ch, None)).await;
                        }
                        let second = send(&state, key(13, ' ', Some("你好，chakan"))).await;
                        confirm(&state, &second, Outcome::Applied).await;
                    }
                    suggest_first(&state, "拟好").await;
                    let before = format!("你好，{tail}");
                    let after = format!("拟好，{tail}");
                    let changed = send(&state, special(14, keysym::RETURN, true, &before)).await;
                    assert!(
                        matches!(&changed.action,EngineAction::Commit{text,..} if text==&after)
                    );
                    confirm(&state, &changed, Outcome::Applied).await;
                    let picker = send(&state, special(15, keysym::TAB, false, &after)).await;
                    let EngineAction::UpdatePreedit { candidates, .. } = picker.action else {
                        panic!("expected picker")
                    };
                    assert_eq!(
                        candidates.iter().map(|c| &c.text).collect::<Vec<_>>(),
                        [&after, &before]
                    );
                    let commit = send(
                        &state,
                        key(16, if letter { 'n' } else { '2' }, Some(&after)),
                    )
                    .await;
                    assert_eq!(commit.expected_suffix.as_ref(), Some(&after));
                    let expected = if letter { format!("{before}n") } else { before };
                    assert!(
                        matches!(&commit.action, EngineAction::Commit{text,delete_before_chars,..}
                        if text==&expected && *delete_before_chars==after.chars().count())
                    );
                    confirm(&state, &commit, Outcome::Applied).await;
                }
            }
        }
    }

    #[tokio::test]
    async fn migration_accepted_suggestion_is_explicit_even_if_it_was_a_default() {
        for native in [true, false] {
            let state = picker_state(native);
            let service = state.learning.service.as_ref().unwrap();
            let a = greeting(&state).await;
            confirm(&state, &a, Outcome::Applied).await;
            send(&state, special(7, keysym::TAB, false, "你好")).await;
            let b = send(&state, key(8, '2', Some("你好"))).await;
            assert!(matches!(&b.action,EngineAction::Commit{text,..} if text=="拟好"));
            confirm(&state, &b, Outcome::Applied).await;
            for (i, ch) in "chakan".chars().enumerate() {
                send(&state, key(9 + i as u64, ch, None)).await;
            }
            let tail = send(&state, key(15, ' ', Some("拟好chakan"))).await;
            confirm(&state, &tail, Outcome::Applied).await;
            suggest_first(&state, "你好").await;
            let changed = send(&state, special(16, keysym::RETURN, true, "拟好查看")).await;
            assert!(matches!(&changed.action,EngineAction::Commit{text,..} if text=="你好查看"));
            confirm(&state, &changed, Outcome::Applied).await;
            confirm(&state, &changed, Outcome::Applied).await;
            let snapshot = service.snapshot();
            let chosen = snapshot.entry(&homophone("你好")).unwrap();
            assert_eq!((chosen.explicit, chosen.ordinary), (1, 0));
            assert_eq!(snapshot.count(&homophone("拟好")), 0);
            let tail =
                zeta_engine::LexemeKey::new(zeta_engine::Lang::Chinese, &["cha", "kan"], "查看")
                    .unwrap();
            assert_eq!(snapshot.count(&tail), 1);
            let undo = send(&state, special(17, keysym::BACKSPACE, true, "你好查看")).await;
            assert!(matches!(&undo.action,EngineAction::Commit{text,..} if text=="拟好查看"));
            confirm(&state, &undo, Outcome::Applied).await;
            let snapshot = service.snapshot();
            assert_eq!(snapshot.entry(&homophone("拟好")).unwrap().explicit, 1);
            assert_eq!(snapshot.count(&homophone("你好")), 0);
            assert_eq!(snapshot.count(&tail), 1);
        }
    }

    fn homophone(text: &str) -> zeta_engine::LexemeKey {
        zeta_engine::LexemeKey::new(zeta_engine::Lang::Chinese, &["ni", "hao"], text).unwrap()
    }
    #[tokio::test]
    async fn migration_twice() {
        let state = native_daemon(InputMode::StreamReplace);
        seed_legacy(&state);
        let preview = migrate(&state, false).await;
        assert_eq!((preview.eligible, preview.imported), (1, 0));
        let service = state.learning.service.as_ref().unwrap();
        assert_eq!(service.snapshot().meta().seq, 0);
        assert_eq!(migrate(&state, true).await.imported, 1);
        let second = migrate(&state, true).await;
        assert_eq!(second.imported, 0);
        let snapshot = service.snapshot();
        let entry = snapshot.entry(&homophone("拟好")).unwrap();
        assert!(entry.flags.legacy);
        assert_eq!(
            (entry.explicit, entry.ordinary, snapshot.meta().seq),
            (4, 0, 1)
        );
    }

    #[tokio::test]
    async fn migration_forget() {
        let state = native_daemon(InputMode::StreamReplace);
        seed_legacy(&state);
        assert_eq!(migrate(&state, true).await.imported, 1);
        let service = state.learning.service.as_ref().unwrap();
        service.save(service.forget(homophone("拟好"))).unwrap();
        state.runtime.write().await.config.general.decoder = zeta_core::DecoderKind::Rime;
        let reply = greeting(&state).await;
        let present_after_fallback =
            matches!(reply.action,EngineAction::Commit{ref text,..} if text=="拟好");
        assert!(!present_after_fallback);
        assert!(matches!(reply.action,EngineAction::Commit{ref text,..} if text=="你好"));
        assert_eq!(migrate(&state, true).await.imported, 0);
        assert_ne!(service.snapshot().barrier(&homophone("拟好")), 0);
        assert_eq!(state.memory.list_entries(20).unwrap()[0].count, 4);
    }

    #[tokio::test]
    async fn migration_late() {
        let state = native_daemon(InputMode::StreamReplace);
        send(&state, key(1, 'n', None)).await;
        let old_kind = state.sessions.lock().await["ime"].engine.decoder_name();
        assert_eq!(old_kind, "native");
        state.runtime.write().await.config.general.decoder = zeta_core::DecoderKind::Rime;
        send(&state, key(2, 'i', None)).await;
        let active_during_edit = state.sessions.lock().await["ime"].engine.decoder_name();
        assert_eq!(active_during_edit, old_kind);
        let mut other = key(1, 'n', None);
        other.session_id = "other".into();
        send(&state, other).await;
        assert_eq!(
            state.sessions.lock().await["other"].engine.decoder_name(),
            "mock"
        );
        for (i, c) in "hao ".chars().enumerate() {
            send(&state, key(3 + i as u64, c, Some("nihao"))).await;
        }
        send(&state, key(7, 'n', None)).await;
        assert_eq!(
            state.sessions.lock().await["ime"].engine.decoder_name(),
            "mock"
        );
    }

    fn seed_legacy(state: &DaemonState) {
        for _ in 0..4 {
            state
                .memory
                .record_correction(
                    zeta_core::AppCategory::ChatWriting,
                    zeta_core::SubMode::BilingualAuto,
                    "nihao",
                    "拟好",
                    zeta_core::CandidateLang::Chinese,
                )
                .unwrap();
        }
    }
    async fn migrate(state: &Arc<DaemonState>, apply: bool) -> zeta_protocol::MigrationCounts {
        match dispatch_request(DaemonRequest::MigrateMemory { apply }, state).await {
            DaemonResponse::MemoryMigration { counts } => counts,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn migration_fallback_pinned_lookups_and_clear() {
        let state = picker_state(false);
        seed_legacy(&state);
        for _ in 0..4 {
            state
                .memory
                .record_correction(
                    zeta_core::AppCategory::ChatWriting,
                    zeta_core::SubMode::BilingualAuto,
                    "pr",
                    "PR",
                    zeta_core::CandidateLang::English,
                )
                .unwrap();
        }
        let service = state.learning.service.as_ref().unwrap();
        let old = state.memory.list_entries(30).unwrap();
        assert_eq!(migrate(&state, true).await.imported, 1);
        // Simulate loss of the base dictionary: the personal exact reading is sufficient.
        state.runtime.write().await.dictionary = None;
        for (session, raw, expected) in [
            ("one", "nihao", "拟好"),
            ("two", "pr", "PR"),
            ("three", "nihao", "你好"),
            ("four", "pr", "pr"),
        ] {
            if session == "three" {
                service.save(service.clear()).unwrap();
            }
            for (i, c) in raw.chars().chain([' ']).enumerate() {
                let mut event = key(i as u64 + 1, c, Some(raw));
                event.session_id = session.into();
                let reply = send(&state, event).await;
                if c == ' ' {
                    let text = match &reply.action {
                        EngineAction::Commit { text, .. } => text.trim(),
                        EngineAction::PassThrough { .. } if expected == raw => raw,
                        other => panic!("{other:?}"),
                    };
                    assert_eq!(text, expected);
                }
            }
        }
        assert_eq!(state.memory.list_entries(30).unwrap(), old);
    }

    #[tokio::test]
    async fn migration_fallback_learning_uses_only_verified_choices() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let state = picker_state(false);
            state.runtime.write().await.config.general.input_mode = mode;
            let service = state.learning.service.as_ref().unwrap();
            let picked = select_words(&state, mode, "nihao", &["拟", "好"]).await;
            assert_eq!(service.snapshot().meta().seq, 0);
            confirm(&state, &picked, Outcome::Applied).await;
            confirm(&state, &picked, Outcome::Applied).await;
            let snapshot = service.snapshot();
            assert_eq!(snapshot.entry(&homophone("拟好")).unwrap().explicit, 1);
            assert_eq!(snapshot.meta().seq, 1);
            assert!(state.memory.list_entries(20).unwrap().is_empty());
            state.runtime.write().await.config.general.decoder = zeta_core::DecoderKind::Native;
            for (i, ch) in "nihao ".chars().enumerate() {
                let mut event = key(i as u64 + 1, ch, Some("nihao"));
                event.session_id = "native".into();
                let reply = send(&state, event).await;
                if ch == ' ' {
                    assert!(
                        matches!(reply.action,EngineAction::Commit{ref text,..} if text=="拟好")
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn migration_broken_package_or_missing_rime_preserves_raw_input() {
        for requested in [zeta_core::DecoderKind::Native, zeta_core::DecoderKind::Rime] {
            let mut state = native_daemon(InputMode::StreamReplace);
            let st = Arc::get_mut(&mut state).unwrap();
            if requested == zeta_core::DecoderKind::Rime {
                st.pinyin = Arc::new(zeta_core::RawPinyinEngine);
            }
            st.runtime.get_mut().dictionary = None;
            st.runtime.get_mut().config.general.decoder = requested;
            let decision = st.runtime.get_mut().decision(st.pinyin.as_ref());
            assert_eq!(decision.name, "raw");
            assert!(decision.reason.is_some());
            for (i, ch) in "nihao, ".chars().enumerate() {
                let reply = send(&state, key(i as u64 + 1, ch, None)).await;
                assert!(
                    matches!(reply.action, EngineAction::PassThrough { .. }),
                    "{:?}",
                    reply.action
                );
            }
            assert_eq!(
                state.sessions.lock().await["ime"].engine.decoder_name(),
                "raw"
            );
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
    }

    #[tokio::test]
    async fn migration_invalid_config_and_corrupt_reload_keep_last_verified_package() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut state = native_daemon(InputMode::StreamReplace);
        let st = Arc::get_mut(&mut state).unwrap();
        st.config_path = Some(path.clone());
        let current = st.runtime.get_mut().dictionary.clone().unwrap();
        std::fs::write(&path, "[general]\n decoder='secret-invalid-value'").unwrap();
        assert!(load_configuration(Some(&path)).is_err());
        let (ok, _, reason) = state.reload_from_disk().await;
        assert!(!ok);
        assert!(!reason.unwrap().contains("secret-invalid"));
        let bad = dir.path().join("bad.zet");
        std::fs::write(&bad, b"invalid").unwrap();
        std::fs::write(
            &path,
            format!(
                "[general]\n decoder='native'\n dictionary_path='{}'",
                bad.display()
            ),
        )
        .unwrap();
        let (ok, _, reason) = state.reload_from_disk().await;
        assert!(!ok);
        assert!(reason.unwrap().contains("dictionary"));
        let rt = state.runtime.read().await;
        assert!(Arc::ptr_eq(rt.dictionary.as_ref().unwrap(), &current));
        assert_eq!(rt.backend(state.pinyin.as_ref()), "native");
    }

    #[tokio::test]
    async fn migration_rime_without_bundle_can_still_learn_explicit_single() {
        let state = picker_state(false);
        state.runtime.write().await.dictionary = None;
        let picked = select_words(&state, InputMode::StreamReplace, "ni", &["拟"]).await;
        let service = state.learning.service.as_ref().unwrap();
        confirm(&state, &picked, Outcome::Applied).await;
        let key = zeta_engine::LexemeKey::new(zeta_engine::Lang::Chinese, &["ni"], "拟").unwrap();
        assert_eq!(service.snapshot().entry(&key).map(|e| e.explicit), Some(1));
    }

    #[tokio::test]
    async fn migration_homophones_preserve_relative_evidence_after_fallback() {
        let state = picker_state(false);
        seed_legacy(&state);
        state
            .memory
            .record_correction(
                zeta_core::AppCategory::ChatWriting,
                zeta_core::SubMode::BilingualAuto,
                "ni'hao",
                "你好",
                zeta_core::CandidateLang::Chinese,
            )
            .unwrap();
        assert_eq!(migrate(&state, true).await.imported, 2);
        let reply = greeting(&state).await;
        assert!(matches!(reply.action, EngineAction::Commit {ref text, ..} if text == "拟好"));
    }

    #[tokio::test]
    async fn migration_invalid_controls_never_reach_rime_compatibility() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.db");
        let store = MemoryStore::open(&path).unwrap();
        for (raw, text) in [
            ("test", "Test\0Null"),
            ("pr", "P\r\nR"),
            ("next", "N\text"),
            ("raw\n", "R"),
            ("empty", "  "),
        ] {
            store
                .record_correction(
                    zeta_core::AppCategory::ChatWriting,
                    zeta_core::SubMode::BilingualAuto,
                    raw,
                    text,
                    zeta_core::CandidateLang::English,
                )
                .unwrap();
        }
        drop(store);
        let mut state = picker_state(false);
        Arc::get_mut(&mut state).unwrap().memory =
            Arc::new(MemoryStore::open_legacy(&path).unwrap());
        let counts = migrate(&state, true).await;
        for raw in ["test", "pr", "next", "empty", "raw\n"] {
            assert!(
                state
                    .memory
                    .cached_preference(
                        zeta_core::AppCategory::ChatWriting,
                        zeta_core::SubMode::BilingualAuto,
                        raw,
                    )
                    .is_none()
            );
        }
        assert_eq!((counts.invalid, counts.imported), (5, 0));
        for (i, c) in "test ".chars().enumerate() {
            let reply = send(&state, key(i as u64 + 1, c, Some("test"))).await;
            if let EngineAction::Commit { text, .. } = reply.action {
                assert!(!text.chars().any(char::is_control));
            }
        }
    }

    #[tokio::test]
    async fn migration_raw_recovery_requires_a_real_word_boundary() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            for external in [true, false] {
                let state = native_daemon(mode);
                let package = state.runtime.write().await.dictionary.take();
                for (i, ch) in "women".chars().enumerate() {
                    let reply = send(&state, key(i as u64 + 1, ch, None)).await;
                    assert!(matches!(reply.action, EngineAction::PassThrough { .. }));
                }
                state.runtime.write().await.dictionary = package;
                for (i, ch) in "chakan ".chars().enumerate() {
                    let before = if external {
                        &"women chakan"[..6 + i]
                    } else {
                        &"womenchakan"[..5 + i]
                    };
                    let mut next = key(i as u64 + 6, ch, Some(before));
                    next.evidence.completed_boundary = external && i == 0;
                    let reply = send(&state, next).await;
                    if !external {
                        assert!(
                            matches!(reply.action, EngineAction::PassThrough { .. }),
                            "{:?}",
                            reply.action
                        );
                    } else if ch == ' ' {
                        assert!(
                            matches!(reply.action, EngineAction::Commit { ref text, .. } if text == "查看")
                        );
                    }
                }
                send(&state, key(13, 'n', Some("womenchakan "))).await;
                let sessions = state.sessions.lock().await;
                assert_eq!(sessions["ime"].engine.decoder_name(), "native");
                assert_eq!(sessions["ime"].engine.active_raw(), "n");
            }
        }
    }

    fn old_word(state: &DaemonState, raw: &str, text: &str, lang: zeta_core::CandidateLang) {
        for _ in 0..4 {
            state
                .memory
                .record_correction(
                    zeta_core::AppCategory::ChatWriting,
                    zeta_core::SubMode::BilingualAuto,
                    raw,
                    text,
                    lang,
                )
                .unwrap();
        }
    }

    async fn old_choice(state: &Arc<DaemonState>, session: &str, raw: &str) -> String {
        for (i, c) in raw.chars().chain([' ']).enumerate() {
            let mut event = key(i as u64 + 1, c, Some(raw));
            event.session_id = session.into();
            let reply = send(state, event).await;
            if c == ' ' {
                return match reply.action {
                    EngineAction::Commit { text, .. } => text.trim().to_owned(),
                    EngineAction::PassThrough { .. } => raw.to_owned(),
                    other => panic!("{other:?}"),
                };
            }
        }
        unreachable!()
    }

    #[tokio::test]
    async fn migration_legacy_english_forget_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("personal-v1.db");
        let key = zeta_engine::LexemeKey::new(zeta_engine::Lang::English, &["li"], "Li").unwrap();
        for initial in [true, false] {
            let mut state = picker_state(false);
            let service = zeta_personal::PersonalService::new(Box::new(
                zeta_personal::SqliteStore::open(&path).unwrap(),
            ))
            .unwrap();
            Arc::get_mut(&mut state).unwrap().learning = learning::Learning::new(service);
            let service = state.learning.service.as_ref().unwrap();
            old_word(&state, "li", "Li", zeta_core::CandidateLang::English);
            old_word(&state, "pr", "PR", zeta_core::CandidateLang::English);
            old_word(&state, "ma", "Ma", zeta_core::CandidateLang::English);
            if initial {
                assert_eq!(old_choice(&state, "old", "li").await, "Li");
                service
                    .save(service.collect(&service.view(), key.clone()))
                    .unwrap();
                service.save(service.forget(key.clone())).unwrap();
            }
            assert_ne!(old_choice(&state, "forgotten", "li").await, "Li");
            assert_eq!(old_choice(&state, "other", "pr").await, "PR");
            assert_eq!(old_choice(&state, "other-valid", "ma").await, "Ma");
            service.shutdown().unwrap();
        }
    }

    #[tokio::test]
    async fn migration_legacy_without_package_uses_only_relevant_deletions() {
        let state = picker_state(false);
        state.runtime.write().await.dictionary = None;
        seed_legacy(&state);
        old_word(&state, "pr", "PR", zeta_core::CandidateLang::English);
        let service = state.learning.service.as_ref().unwrap();
        let picked = select_words(&state, InputMode::StreamReplace, "ni", &["拟"]).await;
        confirm(&state, &picked, Outcome::Applied).await;
        assert_eq!(old_choice(&state, "after-learning", "nihao").await, "拟好");
        service.save(service.forget(homophone("你好"))).unwrap();
        assert_eq!(
            old_choice(&state, "after-unrelated-delete", "nihao").await,
            "拟好"
        );
        service.save(service.forget(homophone("拟好"))).unwrap();
        assert_eq!(old_choice(&state, "forgotten", "nihao").await, "你好");
        assert_eq!(old_choice(&state, "english", "pr").await, "PR");
        service.save(service.clear()).unwrap();
        assert_eq!(old_choice(&state, "cleared", "pr").await, "pr");
    }

    #[tokio::test]
    async fn migration_legacy_admin_unavailable_is_an_error() {
        let mut state = daemon();
        Arc::get_mut(&mut state).unwrap().legacy_error = Some(LegacyIssue::Unavailable(
            "legacy database unreadable or invalid",
        ));
        for request in [
            DaemonRequest::ListMemory { limit: 10 },
            DaemonRequest::ForgetMemory { raw: "test".into() },
            DaemonRequest::ClearMemory,
        ] {
            assert!(matches!(
                dispatch_request(request, &state).await,
                DaemonResponse::Error { .. }
            ));
        }
    }

    #[tokio::test]
    async fn migration_legacy_admin_missing_is_empty_until_profile_appears() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.db");
        let mut state = daemon();
        let st = Arc::get_mut(&mut state).unwrap();
        st.runtime.get_mut().config.general.memory_db_path = Some(path.clone());
        st.legacy_error = Some(LegacyIssue::Missing);
        assert!(
            matches!(dispatch_request(DaemonRequest::ListMemory{limit:10},&state).await,
            DaemonResponse::MemoryList{entries} if entries.is_empty())
        );
        assert!(matches!(
            dispatch_request(DaemonRequest::ClearMemory, &state).await,
            DaemonResponse::MemoryModified { deleted: 0 }
        ));
        assert!(!path.exists());
        std::fs::write(&path, b"corrupt").unwrap();
        assert!(matches!(
            dispatch_request(DaemonRequest::ClearMemory, &state).await,
            DaemonResponse::Error { .. }
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt");
    }
}
