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
    assert_eq!(first.len(), 2);
    assert!(first[0].text.contains("lin") && first[1].text.contains('林'));
    assert_eq!(*dict.deep_queries.lock().unwrap(), ["lin"]);
    let second = page(press(&mut e, '2' as u32), "");
    assert!(second[0].text.contains('林') && second[0].text.contains("yu"));
    assert!(second[0].text.contains("2/3"));
    for _ in 0..5 {
        page(press(&mut e, '=' as u32), "");
    }
    assert_eq!(page(press(&mut e, '9' as u32), "").len(), 6);
    page(press(&mut e, keysym::PAGE_UP), "");
    let late = page(press(&mut e, keysym::PAGE_DOWN), "");
    assert!(late[5].text.contains('钰'));
    let third = page(press(&mut e, '6' as u32), "");
    assert!(third[0].text.contains("林钰") && third[0].text.contains("mo"));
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
    assert_eq!(page(press(&mut e, keysym::BACKSPACE), "").len(), 2);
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
    assert!(next[0].text.contains("希安"));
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
