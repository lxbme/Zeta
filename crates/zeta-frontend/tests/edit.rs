use zeta_frontend::{EditorState, Session};

#[test]
fn changing_focus_retires_pending_results_even_if_the_text_matches() {
    let mut session = Session::default();
    session.set_revision(14);
    let original = session.focus();
    assert!(session.allows_edit(14, Some("写代码"), "代码"));
    session.change_focus();
    assert_ne!(original, session.focus());
    assert!(!session.allows_edit(14, Some("写代码"), "代码"));
}

#[test]
fn a_required_suffix_needs_positive_confirmation() {
    let mut session = Session::default();
    session.set_revision(9);
    assert!(!session.allows_edit(8, Some("你好"), "好"));
    assert!(!session.allows_edit(9, Some("你们"), "好"));
    assert!(!session.allows_edit(9, None, "好"));
    assert!(session.allows_edit(9, None, ""));
}

#[test]
fn a_selection_or_unconfirmed_context_cannot_be_collected() {
    let mut field = EditorState {
        active: true,
        ordinary_text: true,
        has_surrounding: true,
        surrounding_text: "林".into(),
        surrounding_anchor: 3,
        surrounding_cursor: 3,
        ..Default::default()
    };
    assert!(field.can_collect(Some("林"), false));
    assert!(!field.can_collect(Some("林"), true));
    assert!(!field.can_collect(Some("李"), false));
    field.surrounding_anchor = 0;
    assert!(!field.can_collect(Some("林"), false));
}

#[test]
fn clear_and_retype_after_undo_cannot_reuse_the_old_prefix() {
    use zeta_frontend::TextContext;
    use zeta_types::{KeyModifiers, input::LogicalKey};
    let mut text = TextContext::default();
    text.observe(Some("林钰墨".into()), false);
    text.replace(Some("林钰墨".into()), 3, "linyumo");
    text.observe(Some("linyumo".into()), false);
    text.forward(
        LogicalKey::Character('a'),
        KeyModifiers {
            ctrl: true,
            ..Default::default()
        },
        false,
    );
    text.forward(LogicalKey::Backspace, KeyModifiers::none(), false);
    // Writer emits no empty snapshot when the whole document is cleared.
    for (index, key) in "linyumo".bytes().enumerate() {
        text.forward(
            LogicalKey::Character(key.into()),
            KeyModifiers::none(),
            false,
        );
        text.observe(Some("linyumo"[..=index].into()), false);
    }
    assert_eq!(text.before.as_deref(), Some("linyumo"));
    assert!(!text.is_predicted());
}
