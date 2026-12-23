#![cfg(target_os = "linux")]
use zeta_linux::physical_key;
use zeta_types::voice::Hotkey;

#[test]
fn saved_bindings_follow_physical_keys_across_layouts() {
    for (spec, code) in [
        ("RightCtrl", 97),
        ("F8", 66),
        ("F9", 67),
        ("F10", 68),
        ("LeftCtrl", 29),
        ("RightAlt", 100),
        ("F12", 88),
        ("F24", 194),
        ("Ctrl+Alt+Space", 57),
        ("Ctrl+Shift+V", 47),
        ("Super+7", 8),
        ("Alt+F", 33),
        ("Alt+;", 39),
        ("Super+Backslash", 43),
        ("PageDown", 109),
    ] {
        let hk = Hotkey::try_from(spec.to_owned()).unwrap();
        assert_eq!(physical_key(code), hk.key(), "{spec}");
    }
    let hk = Hotkey::try_from("Ctrl+Alt+Space".to_owned()).unwrap();
    assert!(hk.requires_modifier(physical_key(97)));
    assert!(!hk.requires_modifier(physical_key(42)));
    assert!(!hk.requires_modifier(physical_key(9999)));
}
