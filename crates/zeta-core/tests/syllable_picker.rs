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
            "nihao" => vec!["你好".into(), "拟好".into()],
            "linmo" => vec!["林墨".into(), "临摹".into()],
            "linyumo" => vec!["淋雨么".to_string()],
            "lin'yumo" => vec!["林榆蘑".to_string()],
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
    assert_eq!(e.composition().selected_readings(), ["xi", "an"]);
    assert_eq!(e.composition().selected_spans()[0].keys, 0..2);
    assert_eq!(e.composition().selected_spans()[1].keys, 3..5);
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
    assert!(e.composition().selected_spans().is_empty());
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

#[test]
fn picker_backtrack() {
    use zeta_core::engine::composition::{Origin, SelectedSpan};

    let (mut e, _) = engine(InputMode::StreamReplace);
    type_raw(&mut e, "linyumo");
    let first = page(press(&mut e, keysym::TAB), "");
    let second = page(pick(&mut e, &first, "林"), "");
    page(press(&mut e, '2' as u32), "");
    assert_eq!(e.composition().selected_readings(), ["lin", "yu"]);
    assert_eq!(page(press(&mut e, keysym::BACKSPACE), ""), second);
    assert_eq!(e.composition().selected_readings(), ["lin"]);
    for _ in 0..5 {
        page(press(&mut e, keysym::PAGE_DOWN), "");
    }
    assert!(e.recent_glossary(1).is_empty());
    let third = page(press(&mut e, '7' as u32), "");
    assert!(
        matches!(pick(&mut e, &third, "墨"), EngineAction::Commit { text, .. } if text == "林钰墨")
    );
    assert_eq!(e.composition().selected_readings(), ["lin", "yu", "mo"]);
    let expected = [(0..3, "林"), (3..5, "钰"), (5..7, "墨")];
    let spans = e.composition().selected_spans();
    assert_eq!(spans.len(), expected.len());
    for (i, (keys, text)) in expected.into_iter().enumerate() {
        assert_eq!(
            spans[i],
            SelectedSpan {
                keys,
                syllables: i..i + 1,
                text: text.into(),
                origin: Origin::Manual
            }
        );
    }
}

#[test]
fn reselecting_an_unchanged_first_character_preserves_its_span() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    type_raw(&mut e, "lin'yumo");
    assert!(
        matches!(press(&mut e, keysym::SPACE), EngineAction::Commit { text, .. } if text == "林榆蘑")
    );
    let first = page(press(&mut e, keysym::TAB), "");
    page(pick(&mut e, &first, "林"), "");
    for _ in 0..5 {
        page(press(&mut e, keysym::PAGE_DOWN), "");
    }
    let third = page(press(&mut e, '7' as u32), "");
    assert!(
        matches!(pick(&mut e, &third, "墨"), EngineAction::Commit { text, .. } if text == "林钰墨")
    );
    let spans = e.composition().selected_spans();
    assert_eq!(spans[0].text, "林");
    assert_eq!(spans[0].keys, 0..3);
    assert_eq!(spans[1].keys, 4..6);
    assert_eq!(spans[2].keys, 6..8);
    assert_eq!(e.composition().selected_readings(), ["lin", "yu", "mo"]);
}

#[test]
fn verified_post_commit_picker_cannot_replace_or_learn_without_echo() {
    let (mut e, _) = engine(InputMode::StreamReplace);
    type_raw(&mut e, "linyumo");
    press(&mut e, keysym::SPACE);
    let first = page(press(&mut e, keysym::TAB), "");
    let second = page(pick(&mut e, &first, "林"), "");
    assert_eq!(second[0].text, "雨墨");
    let action = e.process_verified_key(&KeyEvent::from_char(' '), 1, None);
    assert!(
        matches!(action, EngineAction::PassThrough { .. }),
        "{action:?}"
    );
    assert!(e.composition().selected_spans().is_empty());
    assert!(e.recent_glossary(1).is_empty());
}

#[test]
fn verified_manual_commit_exposes_the_trace_without_teaching_before_a_receipt() {
    for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
        let (mut e, _) = engine(mode);
        let raw = "linyumo";
        for ch in raw.chars() {
            e.process_verified_key(&KeyEvent::from_char(ch), 1, None);
        }
        let tab = KeyEvent::special(
            keysym::TAB,
            KeyModifiers {
                shift: true,
                ..Default::default()
            },
        );
        let visible = e.preedit().to_string();
        let first = page(e.process_verified_key(&tab, 1, Some(raw)), &visible);
        let selected = first.iter().position(|c| c.text == "林").unwrap();
        let next = KeyEvent::special('1' as u32 + selected as u32, KeyModifiers::none());
        page(e.process_verified_key(&next, 1, Some(raw)), &visible);
        let action = e.process_verified_key(&KeyEvent::from_char('1'), 1, Some(raw));
        assert!(matches!(action, EngineAction::Commit { text, .. } if text == "林雨墨"));
        assert_eq!(e.composition().selected_readings(), ["lin", "yu", "mo"]);
        assert_eq!(e.composition().selected_spans()[1].syllables, 1..3);
        assert!(e.recent_glossary(1).is_empty());
    }
}

#[test]
fn post_commit_picker_starts_the_next_letter_in_the_queued_mode() {
    // The first fixture uses the alternative picker, the second has a character menu too.
    for (raw, original, alternative) in [("nihao", "你好", "拟好"), ("linmo", "林墨", "临摹")]
    {
        let (mut e, _) = engine(InputMode::StreamReplace);
        type_raw(&mut e, raw);
        assert!(
            matches!(press(&mut e, keysym::SPACE), EngineAction::Commit { text, .. } if text == original)
        );
        let picker = press(&mut e, keysym::TAB);
        assert!(
            matches!(&picker, EngineAction::UpdatePreedit { candidates, selected_index, .. } if candidates[*selected_index].text == alternative),
            "{picker:?}"
        );
        e.set_temporary_preedit(true);
        assert_eq!(e.effective_input_mode(), InputMode::StreamReplace);
        let action = e.process_verified_key(&KeyEvent::from_char('l'), 1, Some(original));
        assert!(
            matches!(&action, EngineAction::Commit { text, delete_before_chars: 2, .. } if text == alternative),
            "{action:?}"
        );
        assert_eq!(e.effective_input_mode(), InputMode::PreeditPopup);
        assert_eq!(e.stream_word(), "");
        assert_eq!(e.preedit(), "l");
        assert!(!e.candidates().is_empty());
        assert_eq!(e.ctx.line_buf.current_line(), alternative);
        let enter = KeyEvent::special(keysym::RETURN, KeyModifiers::none());
        assert!(matches!(
            e.process_verified_key(&enter, 1, Some(alternative)),
            EngineAction::Commit { text, delete_before_chars: 0, .. } if text == "l"
        ));
        assert_eq!(e.ctx.line_buf.current_line(), format!("{alternative}l"));
        assert!(e.active_raw().is_empty());
    }
}

#[test]
fn no_echo_picker_boundaries_request_fallback() {
    for key in [
        '1' as u32,
        keysym::RETURN,
        keysym::KP_ENTER,
        keysym::SPACE,
        ',' as u32,
    ] {
        let (mut e, _) = engine(InputMode::StreamReplace);
        type_raw(&mut e, "linyumo");
        let first = page(press(&mut e, keysym::TAB), "");
        let index = first.iter().position(|choice| choice.text == "林").unwrap();
        let select = KeyEvent::special('1' as u32 + index as u32, KeyModifiers::none());
        let second = page(e.process_verified_key(&select, 1, None), "");
        assert!(!e.preserved_boundary());
        assert_eq!(second[0].text, "雨墨");
        let boundary = KeyEvent::special(key, KeyModifiers::none());
        let action = e.process_verified_key(&boundary, 1, None);
        assert!(
            matches!(action, EngineAction::PassThrough { .. }),
            "{action:?}"
        );
        assert!(e.preserved_boundary(), "missing marker for {key:x}");
        assert!(e.active_raw().is_empty());
        assert!(e.composition().selected_spans().is_empty());
        assert!(e.recent_glossary(1).is_empty());
        e.set_temporary_preedit(e.preserved_boundary());
        e.process_verified_key(&KeyEvent::from_char('l'), 1, None);
        assert_eq!(e.preedit(), "l");
        assert!(!e.preserved_boundary());
    }
}

#[test]
fn modified_picker_digits_require_undo_evidence() {
    let lexicon = Arc::new(EnglishLexicon::new_builtin());
    for digit in ['9', '5'] {
        for echo in [None, Some("旧文"), Some("林墨")] {
            let (mut e, _) = engine(InputMode::StreamReplace);
            let mut config = e.config.clone();
            config.shortcuts.undo_flip = format!("Ctrl+{digit}");
            e.apply_hot_reload(config, lexicon.clone());
            type_raw(&mut e, "linmo");
            assert!(matches!(
                press(&mut e, keysym::SPACE),
                EngineAction::Commit { text, .. } if text == "林墨"
            ));
            let choices = page(press(&mut e, keysym::TAB), "");
            // Plain 9 is out of range and plain 5 selects a prefix.
            assert!(choices.len() < 9);
            assert_eq!(choices[4].raw_input, "lin");
            let shortcut = KeyEvent::special(
                digit as u32,
                KeyModifiers {
                    ctrl: true,
                    ..Default::default()
                },
            );
            let action = e.process_verified_key(&shortcut, 1, echo);
            if echo == Some("林墨") {
                assert!(
                    matches!(
                        &action,
                        EngineAction::Commit { text, delete_before_chars: 2, is_undo_flip: true, .. }
                            if text == "linmo"
                    ),
                    "{digit}: {action:?}"
                );
            } else {
                assert!(
                    matches!(action, EngineAction::PassThrough { .. }),
                    "{digit}: {action:?}"
                );
                assert_eq!(e.ctx.line_buf.current_line(), "林墨");
            }
            assert!(!e.preserved_boundary());
            assert!(e.recent_glossary(1).is_empty());
        }
    }
}
