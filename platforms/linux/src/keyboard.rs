use zeta_types::input::PhysicalKey;

/// Translate evdev codes before matching shortcuts. Caps Lock and the current
/// text layout must not change the binding.
pub fn physical_key(code: u32) -> PhysicalKey {
    use PhysicalKey::*;
    match code {
        1 => Escape,
        28 => Enter,
        12 => Minus,
        13 => Equal,
        26 => BracketLeft,
        27 => BracketRight,
        29 => LeftCtrl,
        39 => Semicolon,
        40 => Quote,
        41 => Backquote,
        42 => LeftShift,
        43 => Backslash,
        51 => Comma,
        52 => Period,
        53 => Slash,
        54 => RightShift,
        56 => LeftAlt,
        57 => Space,
        97 => RightCtrl,
        100 => RightAlt,
        102 => Home,
        104 => PageUp,
        107 => End,
        109 => PageDown,
        110 => Insert,
        125 => LeftSuper,
        126 => RightSuper,

        2..=11 => Alphanumeric(b"1234567890"[(code - 2) as usize] as char),
        16..=25 => Alphanumeric(b"qwertyuiop"[(code - 16) as usize] as char),
        30..=38 => Alphanumeric(b"asdfghjkl"[(code - 30) as usize] as char),
        44..=50 => Alphanumeric(b"zxcvbnm"[(code - 44) as usize] as char),
        59..=68 => Function((code - 58) as u8),
        87..=88 => Function((code - 76) as u8),
        183..=194 => Function((code - 170) as u8),
        _ => Unknown,
    }
}
