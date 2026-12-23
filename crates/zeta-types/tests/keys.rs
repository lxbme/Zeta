use zeta_types::{KeyCombo, KeyModifiers, input::LogicalKey, keysym};

#[test]
fn layout_keys_and_shortcuts_preserve_v1_ids() {
    for code in [
        keysym::KP_ENTER,
        keysym::TAB,
        keysym::ISO_LEFT_TAB,
        keysym::BACKSPACE,
        keysym::PAGE_UP,
        0xffc5,
        b'a' as u32,
        0x01004e2d,
    ] {
        let key = LogicalKey::from_v1(code);
        assert_eq!(key.v1(), code);
    }
    assert_eq!(LogicalKey::from_v1(0x01004e2d), LogicalKey::Character('中'));
    assert_eq!(
        LogicalKey::from_v1(keysym::KP_ENTER),
        LogicalKey::KeypadEnter
    );
    assert!(KeyCombo::parse("Alt+Enter").unwrap().matches_logical(
        LogicalKey::KeypadEnter,
        KeyModifiers {
            alt: true,
            ..Default::default()
        }
    ));
    assert!(!LogicalKey::from_v1(0xffe1).is_input());
}
