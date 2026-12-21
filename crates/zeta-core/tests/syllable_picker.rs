use std::sync::{Arc, LazyLock, Mutex};
use zeta_core::{
    Candidate, EngineAction, EnglishLexicon, InputMode, KeyEvent, KeyModifiers, MemoryStore,
    PinyinCandidate, PinyinEngine, ZetaConfig, ZetaEngine, keysym,
};

#[derive(Default)]
struct Dictionary {
    deep_queries: Mutex<Vec<String>>,
}

impl PinyinEngine for Dictionary {
    fn name(&self) -> &'static str {
        "test"
    }

    fn query(&self, raw: &str, limit: usize) -> Vec<PinyinCandidate> {
        if limit > 48 {
            self.deep_queries.lock().unwrap().push(raw.to_owned());
        }
        let words = match raw {
            "linyumo" => vec!["淋雨么".to_string()],
            "linyu" => vec!["淋雨".to_owned()],
            "yumo" => vec!["雨墨".to_owned()],
            "lin" => ["lin", "🌲", "树林", "临", "临", "林"]
                .map(String::from)
                .to_vec(),
            "yu" => (0x4e00..0x4e00 + 50)
                .map(|n| char::from_u32(n).unwrap().to_string())
                .chain(["钰".to_string()])
                .collect(),
            "mo" => vec!["莫".into(), "墨".into()],
            "xi" => vec!["希".into()],
            "an" => vec!["安".into()],
            "he" => vec!["贺".into()],
            "yi" => vec!["！".into(), "𠮷".into(), "祎".into()],
            _ => vec![],
        };
        words
            .into_iter()
            .take(limit)
            .map(|text| PinyinCandidate {
                text,
                score: 0.95,
                comment: None,
            })
            .collect()
    }
}

fn engine(mode: InputMode) -> (ZetaEngine, Arc<Dictionary>) {
    static LEXICON: LazyLock<Arc<EnglishLexicon>> =
        LazyLock::new(|| Arc::new(EnglishLexicon::new_builtin()));
    let mut config = ZetaConfig::default();
    config.general.input_mode = mode;
    let dict = Arc::new(Dictionary::default());
    let engine = ZetaEngine::new_with_lexicon(
        config,
        dict.clone(),
        LEXICON.clone(),
        Arc::new(MemoryStore::open_in_memory().unwrap()),
    );
    (engine, dict)
}

fn type_raw(engine: &mut ZetaEngine, raw: &str) {
    for ch in raw.chars() {
        engine.process_key(&KeyEvent::from_char(ch), None);
    }
}

fn press(engine: &mut ZetaEngine, key: u32) -> EngineAction {
    engine.process_key(&KeyEvent::special(key, KeyModifiers::none()), None)
}

fn page(action: EngineAction, raw: &str) -> Vec<Candidate> {
    let EngineAction::UpdatePreedit {
        preedit,
        candidates,
        llm_trigger: None,
        ..
    } = action
    else {
        panic!("expected a picker update, got {action:?}");
    };
    assert_eq!(preedit, raw);
    candidates
}

#[test]
fn stream_picks_one_syllable_at_a_time_and_reuses_the_result_at_a_boundary() {
    let (mut e, dict) = engine(InputMode::StreamReplace);
    type_raw(&mut e, "linyumo");
    assert!(dict.deep_queries.lock().unwrap().is_empty());
    let first = page(press(&mut e, keysym::TAB), "");
    assert_eq!(
        first.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        ["淋雨么", "淋雨", "临", "林"]
    );
    assert_eq!(*dict.deep_queries.lock().unwrap(), ["lin"]);
    let second = pick(&mut e, &first, "林");
    assert!(
        matches!(&second,EngineAction::UpdatePreedit{composition: Some(line), ..} if line == "林  yu mo")
    );
    assert_eq!(page(second, "")[0].text, "雨墨");
    for _ in 0..5 {
        page(press(&mut e, '=' as u32), "");
    }
    assert_eq!(page(press(&mut e, '9' as u32), "").len(), 7);
    page(press(&mut e, keysym::PAGE_UP), "");
    let late = page(press(&mut e, keysym::PAGE_DOWN), "");
    assert_eq!(late[6].text, "钰");
    let third = pick(&mut e, &late, "钰");
    assert!(
        matches!(&third,EngineAction::UpdatePreedit{composition: Some(line), ..} if line == "林钰  mo")
    );
    assert_eq!(page(third, "")[0].text, "莫");
    assert_eq!(e.stream_word(), "linyumo");
    assert!(e.recent_glossary(1).is_empty());
    page(press(&mut e, keysym::RIGHT), "");
    assert!(
        matches!(press(&mut e, keysym::SPACE), EngineAction::Commit {
        text, delete_before_chars: 7, ..
    } if text == "林钰墨")
    );
    assert_eq!(e.recent_glossary(1), ["linyumo->林钰墨"]);
    type_raw(&mut e, "linyumo");
    assert!(matches!(press(&mut e, ',' as u32), EngineAction::Commit {
        text, delete_before_chars: 7, ..
    } if text == "林钰墨，"));
    assert_eq!(*dict.deep_queries.lock().unwrap(), ["lin", "yu", "mo"]);
    assert!(!page(press(&mut e, keysym::TAB), "").is_empty());
}

#[test]
fn cancel_keeps_the_raw_word_and_does_not_learn_or_consume_an_ordinary_tab() {
    let (mut e, dict) = engine(InputMode::StreamReplace);
    for word in ["he", "not_pinyin", "liny", "lin''mo"] {
        type_raw(&mut e, word);
        assert!(matches!(
            press(&mut e, keysym::TAB),
            EngineAction::PassThrough { .. }
        ));
    }
    assert!(dict.deep_queries.lock().unwrap().is_empty());
    type_raw(&mut e, "linyumo");
    page(press(&mut e, keysym::TAB), "");
    page(press(&mut e, '2' as u32), "");
    assert_eq!(page(press(&mut e, keysym::BACKSPACE), "").len(), 4);
    assert!(page(press(&mut e, keysym::ESCAPE), "").is_empty());
    assert_eq!(e.stream_word(), "linyumo");
    assert!(e.recent_glossary(1).is_empty());
    assert!(
        matches!(press(&mut e, keysym::SPACE), EngineAction::Commit {
        text, delete_before_chars: 7, ..
    } if text == "淋雨么")
    );
}

#[test]
fn popup_preserves_tab_and_respects_explicit_syllable_separators() {
    let (mut e, dict) = engine(InputMode::PreeditPopup);
    type_raw(&mut e, "xi'an");
    page(press(&mut e, keysym::TAB), "xi'an");
    assert!(dict.deep_queries.lock().unwrap().is_empty());
    let shift_tab = KeyEvent::special(
        keysym::ISO_LEFT_TAB,
        KeyModifiers {
            shift: true,
            ..Default::default()
        },
    );
    page(e.process_key(&shift_tab, None), "xi'an");
    let next = page(press(&mut e, keysym::SPACE), "xi'an");
    assert_eq!(next[0].text, "安");
    assert!(
        matches!(press(&mut e, keysym::RETURN), EngineAction::Commit {
        text, delete_before_chars: 0, ..
    } if text == "希安")
    );
    assert_eq!(*dict.deep_queries.lock().unwrap(), ["xi", "an"]);
    type_raw(&mut e, "xi'an");
    assert_eq!(e.candidates()[0].text, "希安");
}

#[test]
fn single_character_keeps_punctuation_and_undo_uses_only_the_committed_text() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    type_raw(&mut e, "yi");
    let choices = page(press(&mut e, keysym::TAB), "");
    assert_eq!(choices.len(), 2);
    assert!(
        e.apply_llm_result(e.revision(), "意".into(), true)
            .is_none()
    );
    assert!(matches!(press(&mut e, '.' as u32), EngineAction::Commit {
        text, delete_before_chars: 2, ..
    } if text == "𠮷。"));
    let undo = KeyEvent::special(
        keysym::BACKSPACE,
        KeyModifiers {
            alt: true,
            ..Default::default()
        },
    );
    assert!(matches!(e.process_key(&undo, None), EngineAction::Commit {
        text, delete_before_chars: 2, is_undo_flip: true, ..
    } if text == "yi."));
}

#[test]
fn missing_syllable_and_password_transition_never_commit_a_partial_choice() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    type_raw(&mut e, "linfeng");
    page(press(&mut e, keysym::TAB), "");
    assert!(page(press(&mut e, '2' as u32), "").is_empty());
    assert_eq!(e.stream_word(), "linfeng");
    assert!(e.recent_glossary(1).is_empty());
    page(press(&mut e, keysym::TAB), "");
    e.set_password_field(true);
    assert!(!e.is_stream_picker_active());
    assert!(e.active_raw().is_empty());
    assert!(matches!(
        press(&mut e, '1' as u32),
        EngineAction::PassThrough { .. }
    ));
}

#[test]
fn shifted_tab_can_pick_an_english_homograph_without_overriding_capitalized_input() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    type_raw(&mut e, "he");
    let key = KeyEvent::special(
        keysym::TAB,
        KeyModifiers {
            shift: true,
            ..Default::default()
        },
    );
    page(e.process_key(&key, None), "");
    assert!(matches!(press(&mut e, '1' as u32), EngineAction::Commit {
        text, delete_before_chars: 2, ..
    } if text == "贺"));
    type_raw(&mut e, "He");
    let result = press(&mut e, keysym::SPACE);
    assert!(
        matches!(result, EngineAction::PassThrough { .. }),
        "{result:?}"
    );
}

fn pick(e: &mut ZetaEngine, choices: &[Candidate], text: &str) -> EngineAction {
    let i = choices
        .iter()
        .position(|c| c.text == text)
        .unwrap_or_else(|| panic!("missing {text} in {choices:?}"));
    press(e, '1' as u32 + i as u32)
}

#[test]
fn tab_after_commit_accepts_words_and_characters_without_touching_the_editor_until_done() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    type_raw(&mut e, "linyumo");
    assert!(
        matches!(press(&mut e, ',' as u32), EngineAction::Commit {text, ..} if text == "淋雨么，")
    );
    let first = page(press(&mut e, keysym::TAB), "");
    assert!(e.is_stream_picker_active());
    let last = page(pick(&mut e, &first, "淋雨"), "");
    assert_eq!(last[1].text, "墨");
    let first = page(press(&mut e, keysym::BACKSPACE), "");
    let second = page(pick(&mut e, &first, "林"), "");
    assert!(second.iter().any(|c| c.text == "雨墨"));
    assert!(e.recent_glossary(1).is_empty());
    assert!(page(press(&mut e, keysym::ESCAPE), "").is_empty());
    assert!(!e.is_stream_picker_active());
    let first = page(press(&mut e, keysym::TAB), "");
    let second = page(pick(&mut e, &first, "林"), "");
    assert!(
        matches!(pick(&mut e, &second, "雨墨"), EngineAction::Commit {
        text, delete_before_chars: 4, ..} if text == "林雨墨，")
    );
    assert_eq!(e.recent_glossary(1), ["linyumo->林雨墨"]);
    type_raw(&mut e, "linyumo");
    assert!(
        matches!(press(&mut e, keysym::SPACE), EngineAction::Commit {text, ..} if text == "林雨墨")
    );
}

#[test]
fn raw_tab_can_select_a_prefix_word_and_then_a_character() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    type_raw(&mut e, "linyumo");
    let first = page(press(&mut e, keysym::TAB), "");
    let last = page(pick(&mut e, &first, "淋雨"), "");
    assert!(matches!(pick(&mut e, &last, "墨"), EngineAction::Commit {
        text, delete_before_chars: 7, ..} if text == "淋雨墨"));
}

#[test]
fn manual_composition_cannot_be_rewritten_by_the_semantic_verifier() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    let mut cfg = ZetaConfig::default();
    cfg.general.input_mode = InputMode::StreamReplace;
    cfg.llm.semantic_verifier.enabled = true;
    cfg.llm.semantic_verifier.profile = "test".into();
    e.apply_hot_reload(cfg, Arc::new(EnglishLexicon::new_builtin()));
    type_raw(&mut e, "linyumo");
    let first = page(press(&mut e, keysym::TAB), "");
    let second = page(pick(&mut e, &first, "林"), "");
    let action = pick(&mut e, &second, "雨墨");
    assert!(matches!(
        action,
        EngineAction::Commit {
            semantic_trigger: None,
            ..
        }
    ));
    assert!(
        e.prepare_semantic_suggestion(e.revision(), 1, "淋雨么".into())
            .is_none()
    );
}

#[test]
fn undoing_a_deep_selection_restores_the_exact_page_and_highlight() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    type_raw(&mut e, "linyumo");
    press(&mut e, keysym::SPACE);
    let first = page(press(&mut e, keysym::TAB), "");
    let mut second = page(pick(&mut e, &first, "林"), "");
    for _ in 0..5 {
        second = page(press(&mut e, keysym::PAGE_DOWN), "");
    }
    page(pick(&mut e, &second, "钰"), "");
    let undo = press(&mut e, keysym::BACKSPACE);
    assert!(
        matches!(&undo, EngineAction::UpdatePreedit {selected_index, candidates, ..} if candidates[*selected_index].text == "钰")
    );
    assert_eq!(page(undo, ""), second);
    page(press(&mut e, keysym::SPACE), "");
    assert!(matches!(press(&mut e, '2' as u32), EngineAction::Commit {
        text, delete_before_chars: 3, ..} if text == "林钰墨"));
}

fn undo(e: &mut ZetaEngine, before: &str) -> EngineAction {
    let key = KeyEvent::special(
        keysym::BACKSPACE,
        KeyModifiers {
            alt: true,
            ..Default::default()
        },
    );
    e.process_key(&key, Some(before))
}

fn pick_lin_mo(e: &mut ZetaEngine, lin: &str, last: u32) -> EngineAction {
    let first = page(press(e, keysym::TAB), "");
    let second = page(pick(e, &first, lin), "");
    assert_eq!(second[0].text, "莫");
    assert!(e.take_manual_edit().is_none());
    press(e, last)
}

#[test]
fn managed_edit_tracks_each_commit_by_id_and_excludes_punctuation() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    e.use_managed_manual_learning();
    type_raw(&mut e, "linmo");
    assert!(matches!(pick_lin_mo(&mut e, "林", ',' as u32),
        EngineAction::Commit { text, .. } if text == "林莫，"));
    let first = e.take_manual_edit().unwrap();
    assert_eq!(first.replaces, None);
    assert_eq!(first.expected_suffix, "linmo");
    let word = first.word.unwrap();
    assert_eq!(word.syllables, ["lin", "mo"]);
    assert_eq!(word.text, "林莫");
    assert!(e.take_manual_edit().is_none());
    assert!(e.recent_glossary(1).is_empty());

    assert!(matches!(pick_lin_mo(&mut e, "临", '2' as u32),
        EngineAction::Commit { text, delete_before_chars: 3, .. } if text == "临墨，"));
    let second = e.take_manual_edit().unwrap();
    assert!(second.id > first.id);
    assert_eq!(second.replaces, Some(first.id));
    assert_eq!(second.expected_suffix, "林莫，");
    assert_eq!(second.word.unwrap().text, "临墨");

    assert!(matches!(
        undo(&mut e, "临墨，"),
        EngineAction::Commit {
            is_undo_flip: true,
            ..
        }
    ));
    let third = e.take_manual_edit().unwrap();
    assert!(third.id > second.id);
    assert_eq!(third.replaces, Some(second.id));
    assert_eq!(third.expected_suffix, "临墨，");
    assert_eq!(third.word, None);
    assert!(e.recent_glossary(1).is_empty());
}

#[test]
fn managed_popup_uses_the_picked_reading_and_never_writes_legacy_undo() {
    let memory = Arc::new(MemoryStore::open_in_memory().unwrap());
    let mut cfg = ZetaConfig::default();
    cfg.general.input_mode = InputMode::PreeditPopup;
    let mut e = ZetaEngine::new_with_lexicon(
        cfg,
        Arc::new(Dictionary::default()),
        Arc::new(EnglishLexicon::new_builtin()),
        memory.clone(),
    );
    e.use_managed_manual_learning();
    type_raw(&mut e, "xi'an");
    page(press(&mut e, keysym::ISO_LEFT_TAB), "xi'an");
    page(press(&mut e, keysym::SPACE), "xi'an");
    assert!(e.take_manual_edit().is_none());
    assert!(matches!(press(&mut e, keysym::RETURN),
        EngineAction::Commit { text, .. } if text == "希安"));
    let edit = e.take_manual_edit().unwrap();
    assert!(edit.expected_suffix.is_empty());
    assert_eq!(edit.word.unwrap().syllables, ["xi", "an"]);
    assert!(
        e.prepare_semantic_suggestion(e.revision(), 1, "xi'an".into())
            .is_none()
    );
    let EngineAction::Commit { text, .. } = undo(&mut e, "希安") else {
        panic!("expected undo");
    };
    assert_eq!(e.take_manual_edit().unwrap().replaces, Some(edit.id));
    assert!(matches!(undo(&mut e, &text), EngineAction::Commit { .. }));
    assert!(e.take_manual_edit().is_none());
    assert!(memory.list_entries(10).unwrap().is_empty());
    assert!(e.recent_glossary(1).is_empty());
}

#[test]
fn managed_learning_excludes_ordinary_and_incomplete_selections() {
    for keys in [
        &[][..],
        &['1' as u32],
        &['2' as u32, '2' as u32],
        &['4' as u32, keysym::ESCAPE],
    ] {
        let (mut e, _) = engine(InputMode::StreamReplace);
        e.use_managed_manual_learning();
        type_raw(&mut e, "linyumo");
        if !keys.is_empty() {
            page(press(&mut e, keysym::TAB), "");
        }
        for key in keys {
            press(&mut e, *key);
            assert!(e.take_manual_edit().is_none());
        }
        if !e.active_raw().is_empty() {
            press(&mut e, keysym::SPACE);
            assert!(e.take_manual_edit().is_none());
        }
    }
    let (mut e, _) = engine(InputMode::StreamReplace);
    e.use_managed_manual_learning();
    type_raw(&mut e, "linmo");
    page(press(&mut e, keysym::TAB), "");
    page(press(&mut e, '2' as u32), "");
    e.set_password_field(true);
    press(&mut e, '2' as u32);
    assert!(e.take_manual_edit().is_none());
}

#[test]
fn managed_proposals_expire_and_never_undo_an_unrelated_target() {
    for change in 0..5 {
        let (mut e, _) = engine(InputMode::StreamReplace);
        e.use_managed_manual_learning();
        type_raw(&mut e, "linmo");
        pick_lin_mo(&mut e, "林", '2' as u32);
        match change {
            0 => e.reset(),
            1 => e.set_password_field(true),
            2 => type_raw(&mut e, "lin"),
            3 => {
                press(&mut e, keysym::BACKSPACE);
            }
            _ => {
                undo(&mut e, "other text");
            }
        }
        assert!(e.take_manual_edit().is_none());
        undo(&mut e, "林墨");
        assert!(e.take_manual_edit().is_none());
    }
}

#[test]
fn managed_reselect_preserves_undo_and_ordinary_candidates_only_withdraw() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    e.use_managed_manual_learning();
    type_raw(&mut e, "linmo");
    pick_lin_mo(&mut e, "林", '2' as u32);
    let first = e.take_manual_edit().unwrap();
    pick_lin_mo(&mut e, "林", '2' as u32);
    assert!(e.take_manual_edit().is_none());
    let alts = page(press(&mut e, keysym::TAB), "");
    assert!(matches!(
        pick(&mut e, &alts, "linmo"),
        EngineAction::Commit { .. }
    ));
    let edit = e.take_manual_edit().unwrap();
    assert_eq!(edit.replaces, Some(first.id));
    assert_eq!(edit.expected_suffix, "林墨");
    assert!(edit.word.is_none());
}

#[test]
fn managed_selection_keeps_spacing_before_following_english_word() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    e.use_managed_manual_learning();
    type_raw(&mut e, "linmo");
    pick_lin_mo(&mut e, "林", '2' as u32);
    for (ch, before) in [('b', "林墨"), ('u', "林墨b"), ('g', "林墨bu")] {
        e.process_key(&KeyEvent::from_char(ch), Some(before));
    }
    let action = e.process_key(&KeyEvent::from_char(' '), Some("林墨bug"));
    assert!(matches!(action, EngineAction::Commit {text, ..} if text == " bug "));
    assert!(e.take_manual_edit().is_none());
}

#[test]
fn collection_tracks_selected_prefix_and_respects_custom_shortcuts() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    type_raw(&mut e, "linyumo");
    assert!(e.collection_key().is_none());
    let first = page(press(&mut e, keysym::TAB), "");
    assert_eq!(e.collection_key().unwrap().text(), "淋雨么");
    pick(&mut e, &first, "林");
    let key = e.collection_key().unwrap();
    assert_eq!(key.text(), "林雨墨");
    assert_eq!(key.reading(), ["lin", "yu", "mo"]);
    let mut config = ZetaConfig::default();
    config.general.input_mode = InputMode::StreamReplace;
    config.shortcuts.undo_flip = ZetaEngine::COLLECT_SHORTCUT.into();
    e.apply_hot_reload(config, Arc::new(EnglishLexicon::new_builtin()));
    e.reset();
    type_raw(&mut e, "linyumo");
    page(press(&mut e, keysym::TAB), "");
    assert!(e.collection_key().is_none());
}
