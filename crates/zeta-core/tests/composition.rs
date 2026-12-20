use std::sync::{Arc, LazyLock};
use zeta_core::{
    EngineAction, EnglishLexicon, InputMode, KeyEvent, KeyModifiers, MemoryStore, PinyinCandidate,
    PinyinEngine, ZetaConfig, ZetaEngine, keysym,
};

const RAW: &str = "womenyaozuodao";
const SPLIT: usize = 10;
static LEXICON: LazyLock<Arc<EnglishLexicon>> =
    LazyLock::new(|| Arc::new(EnglishLexicon::new_builtin()));

struct Dictionary;

impl PinyinEngine for Dictionary {
    fn name(&self) -> &'static str {
        "split-fixture"
    }

    fn query(&self, raw: &str, _: usize) -> Vec<PinyinCandidate> {
        let text = match raw {
            RAW => "我们要做到",
            "odao" => "哦到",
            _ => return vec![],
        };
        vec![PinyinCandidate {
            text: text.into(),
            score: 0.99,
            comment: None,
        }]
    }
}

fn engine() -> ZetaEngine {
    let mut config = ZetaConfig::default();
    config.general.input_mode = InputMode::StreamReplace;
    config.llm.active_profile = "disabled".into();
    ZetaEngine::new_with_lexicon(
        config,
        Arc::new(Dictionary),
        LEXICON.clone(),
        Arc::new(MemoryStore::open_in_memory().unwrap()),
    )
}

fn type_keys(e: &mut ZetaEngine, focus: u64, keys: &str) {
    for ch in keys.chars() {
        let action = e.process_verified_key(&KeyEvent::from_char(ch), focus, None);
        assert!(
            matches!(action, EngineAction::PassThrough { .. }),
            "{action:?}"
        );
    }
}

// Reproduce a soft reset with no echo arriving until the boundary itself.
fn replay(split: usize, echo: Option<&str>, boundary: char) -> String {
    let mut engine = engine();
    type_keys(&mut engine, 1, &RAW[..split]);
    let id = engine.composition().id();
    engine.reset();
    type_keys(&mut engine, 1, &RAW[split..]);
    if split > 0 {
        assert_eq!(engine.composition().id(), id);
    }
    assert_eq!(engine.active_raw(), RAW);
    let mut screen = RAW.to_string();
    match engine.process_verified_key(&KeyEvent::from_char(boundary), 1, echo) {
        EngineAction::Commit {
            text,
            delete_before_chars,
            ..
        } => {
            assert_eq!(delete_before_chars, RAW.len());
            screen.truncate(screen.len() - delete_before_chars);
            screen.push_str(&text);
        }
        EngineAction::PassThrough { .. } => screen.push(boundary),
        action => panic!("unexpected action {action:?}"),
    }
    assert!(engine.active_raw().is_empty());
    assert_eq!(engine.preserved_boundary(), screen.starts_with(RAW));
    assert!(engine.recent_glossary(1).is_empty());
    screen
}

#[test]
fn every_split() {
    for split in 0..=14 {
        let with_echo = replay(split, Some("前文🙂womenyaozuodao"), ' ');
        assert_eq!(with_echo, "我们要做到", "split {split}");
    }
}

#[test]
fn no_echo() {
    for split in 0..=14 {
        let without_echo = replay(split, None, ' ');
        assert_eq!(without_echo, "womenyaozuodao ", "split {split}");
    }
    assert_eq!(replay(SPLIT, Some("odao"), ' '), "womenyaozuodao ");
}

#[test]
fn focus_change_discards_prefix_and_rejects_late_echo() {
    let mut e = engine();
    type_keys(&mut e, 1, &RAW[..SPLIT]);
    let old_id = e.composition().id();
    e.reset();
    type_keys(&mut e, 2, &RAW[SPLIT..]);
    assert_eq!(e.active_raw(), "odao");
    assert_ne!(e.composition().id(), old_id);
    assert!(matches!(
        e.process_verified_key(&KeyEvent::from_char(' '), 2, Some(RAW)),
        EngineAction::PassThrough { .. }
    ));
    assert!(e.preserved_boundary());
    // The suffix really is a valid standalone word on the next composition.
    type_keys(&mut e, 2, "odao");
    assert!(!e.preserved_boundary());
    assert!(matches!(
        e.process_verified_key(&KeyEvent::from_char(' '), 2, Some("odao")),
        EngineAction::Commit { text, delete_before_chars: 4, .. } if text == "哦到"
    ));
}

#[test]
fn backspace_invalidates_late_candidates_and_suffix_echoes() {
    let mut e = engine();
    type_keys(&mut e, 7, "womenyaozuox");
    let revision = e.revision();
    e.process_verified_key(
        &KeyEvent::special(keysym::BACKSPACE, KeyModifiers::none()),
        7,
        None,
    );
    assert!(e.revision() > revision);
    e.apply_llm_result(revision, "过期".into(), true);
    assert!(e.candidates().is_empty());
    e.reset();
    type_keys(&mut e, 7, "dao");
    assert!(matches!(
        e.process_verified_key(&KeyEvent::from_char(' '), 7, Some("odao")),
        EngineAction::PassThrough { .. }
    ));
}

#[test]
fn punctuation_and_enter_keep_application_semantics() {
    assert_eq!(replay(SPLIT, Some(RAW), ','), "我们要做到，");
    assert_eq!(replay(SPLIT, None, ','), "womenyaozuodao,");
    let mut e = engine();
    type_keys(&mut e, 1, RAW);
    let enter = KeyEvent::special(keysym::RETURN, KeyModifiers::none());
    assert!(matches!(
        e.process_verified_key(&enter, 1, Some(RAW)),
        EngineAction::PassThrough { .. }
    ));
    assert!(e.active_raw().is_empty());
}

#[test]
fn mode_is_pinned_until_each_composition_ends() {
    let mut e = engine();
    type_keys(&mut e, 1, &RAW[..SPLIT]);
    let mut cfg = e.config.clone();
    cfg.general.input_mode = InputMode::PreeditPopup;
    e.apply_hot_reload(cfg.clone(), LEXICON.clone());
    assert_eq!(e.effective_input_mode(), InputMode::StreamReplace);
    type_keys(&mut e, 1, &RAW[SPLIT..]);
    assert!(matches!(
        e.process_verified_key(&KeyEvent::from_char(' '), 1, Some(RAW)),
        EngineAction::Commit { text, delete_before_chars: 14, .. } if text == "我们要做到"
    ));
    assert_eq!(e.effective_input_mode(), InputMode::PreeditPopup);
    e.process_verified_key(&KeyEvent::from_char('o'), 1, None);
    cfg.general.input_mode = InputMode::StreamReplace;
    e.apply_hot_reload(cfg, LEXICON.clone());
    assert_eq!(e.effective_input_mode(), InputMode::PreeditPopup);
    for ch in "dao".chars() {
        e.process_verified_key(&KeyEvent::from_char(ch), 1, None);
    }
    assert_eq!(e.preedit(), "odao");
    assert!(matches!(
        e.process_verified_key(&KeyEvent::from_char(' '), 1, None),
        EngineAction::Commit { text, delete_before_chars: 0, .. } if text == "哦到"
    ));
    assert_eq!(e.effective_input_mode(), InputMode::StreamReplace);
}

#[test]
fn interrupted_retype_cannot_convert_just_the_suffix_in_the_new_field() {
    let mut e = engine();
    type_keys(&mut e, 3, "womenyaozux");
    let old_revision = e.revision();
    e.process_verified_key(
        &KeyEvent::special(keysym::BACKSPACE, KeyModifiers::none()),
        3,
        None,
    );
    e.reset();
    e.set_window(Default::default());
    assert!(e.active_raw().is_empty());
    type_keys(&mut e, 4, "odao");
    e.apply_llm_result(old_revision, "迟到".into(), true);
    assert!(e.candidates().is_empty());
    assert!(matches!(
        e.process_verified_key(&KeyEvent::from_char(','), 4, Some(RAW)),
        EngineAction::PassThrough { .. }
    ));
    assert!(e.recent_glossary(1).is_empty());
}

#[test]
fn temporary_mode_changes_wait_for_a_boundary_and_respect_app_exceptions() {
    let mut e = engine();
    type_keys(&mut e, 1, RAW);
    e.set_temporary_preedit(true);
    assert_eq!(e.effective_input_mode(), InputMode::StreamReplace);
    assert!(matches!(
        e.process_verified_key(&KeyEvent::from_char(' '), 1, None),
        EngineAction::PassThrough { .. }
    ));
    e.process_verified_key(&KeyEvent::from_char('o'), 1, None);
    e.set_temporary_preedit(false);
    assert_eq!(e.effective_input_mode(), InputMode::PreeditPopup);
    assert_eq!(e.preedit(), "o");
    e.process_verified_key(
        &KeyEvent::special(keysym::ESCAPE, KeyModifiers::none()),
        1,
        None,
    );
    assert_eq!(e.effective_input_mode(), InputMode::StreamReplace);
    e.config.general.stream_fallback_apps = vec!["fixture".into()];
    e.set_window(zeta_core::WindowInfo {
        app_class: "Fixture".into(),
        app_title: "".into(),
    });
    e.set_temporary_preedit(false);
    assert_eq!(e.effective_input_mode(), InputMode::PreeditPopup);
}

#[test]
fn legacy_reset_retains_the_full_key_log_until_the_boundary() {
    for echo in [None, Some(RAW)] {
        let mut e = engine();
        for (i, ch) in RAW.chars().enumerate() {
            if i == SPLIT {
                e.reset();
            }
            e.process_key(&KeyEvent::from_char(ch), None);
        }
        let action = e.process_key(&KeyEvent::from_char(' '), echo);
        if echo.is_some() {
            assert!(matches!(
                action,
                EngineAction::Commit { text, delete_before_chars: 14, .. } if text == "我们要做到"
            ));
        } else {
            assert!(matches!(action, EngineAction::PassThrough { .. }));
        }
    }
}

#[test]
fn legacy_reset_after_window_change_ignores_the_previous_fields_echo() {
    for echo_at_space in [None, Some(RAW), Some("odao")] {
        let mut e = engine();
        for ch in RAW[..SPLIT].chars() {
            e.process_key(&KeyEvent::from_char(ch), None);
        }
        e.set_window(Default::default());
        e.reset();
        for (offset, ch) in RAW[SPLIT..].chars().enumerate() {
            let stale = (offset == 0).then_some(&RAW[..SPLIT]);
            let action = e.process_key(&KeyEvent::from_char(ch), stale);
            assert!(matches!(action, EngineAction::PassThrough { .. }));
        }
        let tracked = e.stream_word().to_owned();
        let action = e.process_key(&KeyEvent::from_char(' '), echo_at_space);
        assert!(
            matches!(action, EngineAction::PassThrough { .. }),
            "{action:?}"
        );
        assert_eq!(tracked, "odao");
        assert_eq!(e.ctx.line_buf.current_line(), "odao ");
        assert!(e.preserved_boundary());
        assert!(e.stream_word().is_empty());
    }
}

#[test]
fn rejected_undo_shortcut_is_not_typed_text_or_a_boundary() {
    let mut e = engine();
    let mut config = e.config.clone();
    config.shortcuts.undo_flip = "Ctrl+9".into();
    e.apply_hot_reload(config, LEXICON.clone());
    type_keys(&mut e, 1, RAW);
    assert!(matches!(
        e.process_verified_key(&KeyEvent::from_char(' '), 1, Some(RAW)),
        EngineAction::Commit { text, .. } if text == "我们要做到"
    ));
    let undo = KeyEvent::special(
        '9' as u32,
        KeyModifiers {
            ctrl: true,
            ..Default::default()
        },
    );
    assert!(matches!(
        e.process_verified_key(&undo, 1, None),
        EngineAction::PassThrough { .. }
    ));
    assert!(!e.preserved_boundary());
    assert_eq!(e.ctx.line_buf.current_line(), "我们要做到");
}
