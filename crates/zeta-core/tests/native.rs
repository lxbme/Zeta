#[path = "native/fixture.rs"]
mod fixture;

use std::sync::{Arc, LazyLock};
use zeta_core::{
    DecoderKind, EditId, EngineAction, EnglishLexicon, InputMode, KeyEvent, MemoryStore, Outcome,
    PinyinCandidate, PinyinEngine, ZetaConfig, ZetaEngine,
};
use zeta_engine::{Bundle, EmptyView};

struct Standby;
impl PinyinEngine for Standby {
    fn name(&self) -> &'static str {
        "standby"
    }
    fn query(&self, _: &str, _: usize) -> Vec<PinyinCandidate> {
        panic!("native called legacy pinyin");
    }
}

static PACKAGE: LazyLock<Arc<Bundle>> = LazyLock::new(|| fixture::bundle(""));
static LEXICON: LazyLock<Arc<EnglishLexicon>> = LazyLock::new(|| {
    let mut lex = EnglishLexicon::new_builtin();
    lex.add_user_word("Qtix");
    Arc::new(lex)
});

fn engine(mode: InputMode) -> ZetaEngine {
    let mut cfg = ZetaConfig::default();
    assert_eq!(cfg.general.decoder, DecoderKind::Rime);
    cfg.general.input_mode = mode;
    cfg.general.decoder = DecoderKind::Native;
    cfg.llm.active_profile = "disabled".into();
    let mut engine = ZetaEngine::new_with_lexicon(
        cfg,
        Arc::new(Standby),
        LEXICON.clone(),
        Arc::new(MemoryStore::open_in_memory().unwrap()),
    );
    engine.set_native(PACKAGE.clone(), Arc::new(EmptyView));
    engine
}

fn type_raw(engine: &mut ZetaEngine, raw: &str) {
    for c in raw.chars() {
        engine.process_verified_key(&KeyEvent::from_char(c), 1, None);
    }
}

fn commit(engine: &mut ZetaEngine, raw: &str) -> EditId {
    let stream = !engine.stream_word().is_empty();
    let echo = if stream { raw } else { "" };
    let EngineAction::Commit {
        delete_before_chars,
        ..
    } = engine.process_verified_key(&KeyEvent::from_char(' '), 1, Some(echo))
    else {
        panic!("missing commit")
    };
    assert_eq!(delete_before_chars, echo.chars().count());
    bind_current(engine)
}

fn bind_current(engine: &mut ZetaEngine) -> EditId {
    let id = EditId {
        daemon_epoch: 7,
        session_id: "test".into(),
        focus_epoch: 1,
        composition_id: engine.composition().id(),
        revision: engine.revision(),
        op_seq: engine.revision(),
    };
    engine.bind_edit(&id);
    id
}

#[test]
fn native_preedit_version_digits() {
    let package = fixture::bundle("发布\tfa bu\t60\n");
    for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
        for (input, expected, expected_words) in [
            ("v1.2.3 ", "v1.2.3 ", &[][..]),
            ("V10.12.3 ", "V10.12.3 ", &[]),
            ("v21.0 ", "v21.0 ", &[]),
            ("v11.1.1 ", "v11.1.1 ", &[]),
            ("v0.1.1 ", "v0.1.1 ", &[]),
            ("v1.2.3 fabu ", "v1.2.3 发布", &["发布"]),
            ("let_x1=42", "let_x1=42", &[]),
            ("var_name11=17", "var_name11=17", &[]),
            ("foo-bar1=3", "foo-bar1=3", &[]),
        ] {
            let mut e = engine(mode);
            e.set_native(package.clone(), Arc::new(EmptyView));
            let mut body = String::new();
            let mut words = Vec::new();
            for c in input.chars() {
                match e.process_verified_key(&KeyEvent::from_char(c), 1, Some(&body)) {
                    EngineAction::PassThrough { .. } => body.push(c),
                    EngineAction::UpdatePreedit { .. } => {}
                    EngineAction::Commit {
                        text,
                        delete_before_chars,
                        ..
                    } => {
                        for _ in 0..delete_before_chars {
                            body.pop().unwrap();
                        }
                        body.push_str(&text);
                        let id = bind_current(&mut e);
                        if let Some(choice) = e.confirm_edit(&id, Outcome::Applied)
                            && let Some(path) = choice.chosen
                        {
                            for segment in path.segments {
                                if let Some(key) = segment.key {
                                    words.push(key.text().to_owned());
                                }
                            }
                        }
                    }
                }
            }
            assert_eq!(body, expected, "{mode:?} {input:?}");
            assert_eq!(words, expected_words, "{mode:?} {input:?}");
        }
    }
}

#[test]
fn native_preedit_version_backspace_and_escape() {
    use zeta_core::keysym;
    let mut e = engine(InputMode::PreeditPopup);
    type_raw(&mut e, "v");
    let action = e.process_verified_key(&KeyEvent::from_char('1'), 1, Some(""));
    assert!(
        matches!(action, EngineAction::UpdatePreedit { .. }),
        "{action:?}"
    );
    assert_eq!(e.preedit(), "v1");
    for (key, expected) in [(keysym::BACKSPACE, "v"), (keysym::ESCAPE, "")] {
        e.process_verified_key(&KeyEvent::special(key, Default::default()), 1, Some(""));
        assert_eq!(e.preedit(), expected);
    }
}

#[test]
fn native_preedit_digit_shortcuts() {
    for (digit, expected) in [('1', "你好"), ('2', "拟好")] {
        let mut e = engine(InputMode::PreeditPopup);
        type_raw(&mut e, "nihao");
        let action = e.process_verified_key(&KeyEvent::from_char(digit), 1, Some(""));
        assert!(
            matches!(&action, EngineAction::Commit { text, .. } if text == expected),
            "{action:?}"
        );
        assert_eq!(e.preedit(), "");
    }
}

#[test]
fn native_modes() {
    let replay = |mode| {
        let mut e = engine(mode);
        type_raw(&mut e, "nihao");
        assert_eq!(e.native_paths()[0].text, "你好");
        let id = commit(&mut e, "nihao");
        e.confirm_edit(&id, Outcome::Applied).unwrap()
    };
    let stream = replay(InputMode::StreamReplace);
    let preedit = replay(InputMode::PreeditPopup);
    assert_eq!(stream.paths, preedit.paths);
    assert_eq!(stream.paths[0].text, "你好");
}

#[test]
fn native_isolation() {
    let mut first = engine(InputMode::PreeditPopup);
    let second = engine(InputMode::StreamReplace);
    type_raw(&mut first, "ni");
    assert_eq!(second.active_raw(), "");
    assert!(second.native_paths().is_empty());
    first.set_native(fixture::bundle("你号\tni hao\t6000\n"), Arc::new(EmptyView));
    type_raw(&mut first, "hao");
    assert_eq!(first.native_paths()[0].text, "你好");
    let old = commit(&mut first, "nihao");
    type_raw(&mut first, "nihao");
    assert_eq!(first.native_paths()[0].text, "你号");
    assert_eq!(
        first.confirm_edit(&old, Outcome::Applied).unwrap().paths[0].text,
        "你好"
    );
    assert!(first.confirm_edit(&old, Outcome::Applied).is_none());
    assert_eq!(second.active_raw(), "");
}

#[test]
fn native_mixed_uses_the_user_lexicon_and_keeps_raw_code() {
    for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
        for (raw, expected) in [
            ("chakanqtixrizhi", "查看 qtix 日志"),
            ("chakanlogrizhi", "查看 log 日志"),
            ("getUserName", "getUserName"),
        ] {
            let mut e = engine(mode);
            type_raw(&mut e, raw);
            assert_eq!(e.native_paths()[0].text, expected, "{mode:?} {raw}");
            if raw != expected {
                let id = commit(&mut e, raw);
                let selected = e
                    .confirm_edit(&id, Outcome::Applied)
                    .unwrap()
                    .chosen
                    .unwrap();
                assert_eq!(selected.text, expected);
                assert!(selected.segments[1].key.is_none());
            }
        }
    }
}

#[test]
fn native_rerank_binds_the_current_trace_and_ignores_late_models() {
    let mut e = engine(InputMode::PreeditPopup);
    type_raw(&mut e, "niha");
    let old = e.revision();
    type_raw(&mut e, "o");
    assert!(e.apply_llm_result(old, "错误".into(), true).is_none());
    assert!(
        e.apply_llm_result(e.revision(), "拟好".into(), false)
            .is_some()
    );
    assert_eq!(e.native_paths()[0].text, "拟好");
    let id = commit(&mut e, "nihao");
    let mut wrong = id.clone();
    wrong.op_seq += 10;
    assert!(e.confirm_edit(&wrong, Outcome::Applied).is_none());
    let selected = e
        .confirm_edit(&id, Outcome::Applied)
        .unwrap()
        .chosen
        .unwrap();
    assert_eq!(selected.segments[0].key.as_ref().unwrap().text(), "拟好");
    type_raw(&mut e, "nihao");
    assert!(e.apply_llm_result(old, "拟好".into(), false).is_none());
    assert_eq!(e.candidates()[0].text, "你好");
    let id = commit(&mut e, "nihao");
    e.set_password_field(true);
    assert!(e.confirm_edit(&id, Outcome::Applied).is_none());
    assert!(e.native_paths().is_empty());
}

#[test]
fn native_rejected_unknown_cancel_and_no_echo_cannot_confirm() {
    for outcome in [Outcome::Unknown, Outcome::Rejected] {
        let mut e = engine(InputMode::StreamReplace);
        type_raw(&mut e, "nihao");
        let id = commit(&mut e, "nihao");
        assert!(e.confirm_edit(&id, outcome).is_none());
        assert!(e.confirm_edit(&id, Outcome::Applied).is_none());
        type_raw(&mut e, "nihao");
        assert!(matches!(
            e.process_verified_key(&KeyEvent::from_char(' '), 1, None),
            EngineAction::PassThrough { .. }
        ));
        assert!(e.preserved_boundary());
        assert_eq!(e.active_raw(), "");
        type_raw(&mut e, "nihao");
        e.process_verified_key(
            &KeyEvent::special(zeta_core::keysym::ESCAPE, Default::default()),
            1,
            None,
        );
        assert!(e.native_paths().is_empty());
    }
}

#[test]
fn native_legacy_input_is_not_a_receipt() {
    let mut e = engine(InputMode::PreeditPopup);
    for c in "nihao2".chars() {
        e.process_key(&KeyEvent::from_char(c), None);
    }
    assert!(e.recent_glossary(1).is_empty());
    assert!(e.decoder_idle());
    type_raw(&mut e, "nihao");
    assert_eq!(e.native_paths()[0].text, "你好");
}

#[test]
fn native_mode_changes_during_the_picker_take_effect_after_it() {
    let mut e = engine(InputMode::StreamReplace);
    type_raw(&mut e, "nihao");
    let first = commit(&mut e, "nihao");
    e.confirm_edit(&first, Outcome::Applied).unwrap();
    let tab = KeyEvent::special(zeta_core::keysym::TAB, Default::default());
    assert!(matches!(
        e.process_verified_key(&tab, 1, Some("你好")),
        EngineAction::UpdatePreedit { .. }
    ));
    assert!(!e.decoder_idle());
    let next = fixture::bundle("你号\tni hao\t6000\n");
    e.set_native(next.clone(), Arc::new(EmptyView));
    assert_eq!(e.dictionary_digest(), Some(PACKAGE.digest()));
    e.set_temporary_preedit(true);
    let result = e.process_verified_key(&KeyEvent::from_char('n'), 1, Some("你好"));
    assert!(
        matches!(&result, EngineAction::Commit{text,..} if text == "拟好"),
        "{result:?}"
    );
    assert_eq!(e.preedit(), "n");
    assert_eq!(e.dictionary_digest(), Some(next.digest()));
    type_raw(&mut e, "ihao");
    assert_eq!(e.native_paths()[0].text, "你号");
}

#[test]
fn native_unavailable_standby_is_literal_passthrough() {
    let mut e = ZetaEngine::new_with_lexicon(
        ZetaConfig::default(),
        Arc::new(zeta_core::RawPinyinEngine),
        LEXICON.clone(),
        Arc::new(MemoryStore::open_in_memory().unwrap()),
    );
    for ch in "nihao ,".chars() {
        assert!(matches!(
            e.process_verified_key(&KeyEvent::from_char(ch), 1, None),
            EngineAction::PassThrough { .. }
        ));
    }
    assert!(e.decoder_idle());
    assert_eq!(e.decoder_name(), "raw");
}

#[test]
fn native_highlight_uses_a_verified_word_or_picker_prefix() {
    for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
        let mut e = engine(mode);
        type_raw(&mut e, "nihao");
        let key = e.highlighted_key().unwrap();
        assert_eq!(key.text(), "你好");
        assert_eq!(key.reading(), ["ni", "hao"]);
        let mut e = engine(mode);
        type_raw(&mut e, "linyumo");
        assert!(e.highlighted_key().is_none());
        let action = e.process_verified_key(
            &KeyEvent::special(zeta_core::keysym::ISO_LEFT_TAB, Default::default()),
            1,
            Some("linyumo"),
        );
        assert!(matches!(action, EngineAction::UpdatePreedit { .. }));
        let revision = e.revision();
        let key = e.highlighted_key().unwrap();
        assert_eq!(key.text(), "林");
        assert_eq!(key.reading(), ["lin"]);
        assert_eq!(e.revision(), revision);
        assert_eq!(e.active_raw(), "linyumo");
        e.process_verified_key(&KeyEvent::from_char('1'), 1, Some("linyumo"));
        assert_eq!(e.highlighted_key().unwrap().reading(), ["yu"]);
        e.set_password_field(true);
        assert!(e.highlighted_key().is_none());
    }
    let mut legacy = engine(InputMode::PreeditPopup);
    for ch in "nihao".chars() {
        legacy.process_key(&KeyEvent::from_char(ch), None);
    }
    assert!(legacy.highlighted_key().is_none());
}

#[test]
fn native_original_picker_item_can_start_another_mode_without_replacing() {
    let mut e = engine(InputMode::StreamReplace);
    type_raw(&mut e, "nihao");
    let first = commit(&mut e, "nihao");
    e.confirm_edit(&first, Outcome::Applied).unwrap();
    for key in [zeta_core::keysym::TAB, zeta_core::keysym::LEFT] {
        e.process_verified_key(&KeyEvent::special(key, Default::default()), 1, Some("你好"));
    }
    let next = fixture::bundle("你号\tni hao\t5000\n");
    e.set_native(next.clone(), Arc::new(EmptyView));
    e.set_temporary_preedit(true);
    let action = e.process_verified_key(&KeyEvent::from_char('n'), 1, Some("你好"));
    assert!(matches!(&action,EngineAction::UpdatePreedit{preedit,..} if preedit=="n"));
    assert_eq!(e.dictionary_digest(), Some(next.digest()));
    type_raw(&mut e, "ihao");
    assert_eq!(e.native_paths()[0].text, "你号");
}
