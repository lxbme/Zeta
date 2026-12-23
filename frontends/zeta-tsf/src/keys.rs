use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::Input::KeyboardAndMouse::*,
};
use zeta_types::{
    KeyModifiers,
    input::{Keystroke, LogicalKey as Key, PhysicalKey as Physical},
};

pub fn translate(w: WPARAM, l: LPARAM) -> Option<Keystroke> {
    let vk = VIRTUAL_KEY(w.0.try_into().ok()?);
    let mut state = [0; 256];
    unsafe {
        GetKeyboardState(&mut state).ok()?;
    }
    let down = |k: VIRTUAL_KEY| state[k.0 as usize] & 0x80 != 0;
    let modifiers = KeyModifiers {
        shift: down(VK_SHIFT) && vk != VK_SHIFT,
        ctrl: down(VK_CONTROL) && vk != VK_CONTROL,
        alt: (down(VK_MENU) || l.0 & (1 << 29) != 0) && vk != VK_MENU,
        super_key: down(VK_LWIN) || down(VK_RWIN),
    };
    if modifiers.super_key {
        return None;
    }
    let scan = (l.0 as u32 >> 16) & 0xff;
    let extended = l.0 & (1 << 24) != 0;
    let logical = match vk {
        VK_SPACE => Key::Character(' '),
        VK_INSERT => Key::Unidentified,
        VK_BACK => Key::Backspace,
        VK_TAB if modifiers.shift => Key::BackTab,
        VK_TAB => Key::Tab,
        VK_RETURN if extended => Key::KeypadEnter,
        VK_RETURN => Key::Enter,
        VK_ESCAPE => Key::Escape,
        VK_DELETE => Key::Delete,
        VK_LEFT => Key::Left,
        VK_RIGHT => Key::Right,
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_SHIFT | VK_CONTROL | VK_MENU => Key::Modifier,
        _ if (VK_F1.0..=VK_F24.0).contains(&vk.0) => Key::Unidentified,
        _ => {
            let mut chars = [0; 4];
            // Resolve the printable part of Ctrl shortcuts without consuming a dead key.
            state[VK_CONTROL.0 as usize] = 0;
            state[VK_MENU.0 as usize] = 0;
            let n = unsafe { ToUnicode(vk.0.into(), scan, Some(&state), &mut chars, 4) };
            if n != 1 || !(32..=126).contains(&chars[0]) {
                return None;
            }
            Key::Character(chars[0] as u8 as char)
        }
    };
    let physical = match vk {
        VK_SHIFT if scan == 0x36 => Physical::RightShift,
        VK_SHIFT => Physical::LeftShift,
        VK_CONTROL if extended => Physical::RightCtrl,
        VK_CONTROL => Physical::LeftCtrl,
        VK_MENU if extended => Physical::RightAlt,
        VK_MENU => Physical::LeftAlt,
        VK_ESCAPE => Physical::Escape,
        VK_RETURN => Physical::Enter,
        VK_SPACE => Physical::Space,
        VK_OEM_MINUS => Physical::Minus,
        VK_OEM_PLUS => Physical::Equal,
        VK_OEM_4 => Physical::BracketLeft,
        VK_OEM_6 => Physical::BracketRight,
        VK_OEM_1 => Physical::Semicolon,
        VK_OEM_7 => Physical::Quote,
        VK_OEM_3 => Physical::Backquote,
        VK_OEM_5 => Physical::Backslash,
        VK_OEM_COMMA => Physical::Comma,
        VK_OEM_PERIOD => Physical::Period,
        VK_OEM_2 => Physical::Slash,
        VK_INSERT => Physical::Insert,
        VK_HOME => Physical::Home,
        VK_END => Physical::End,
        VK_PRIOR => Physical::PageUp,
        VK_NEXT => Physical::PageDown,
        _ if (VK_F1.0..=VK_F24.0).contains(&vk.0) => Physical::Function((vk.0 - VK_F1.0 + 1) as u8),
        _ if (48..=57).contains(&vk.0) || (65..=90).contains(&vk.0) => {
            Physical::Alphanumeric((vk.0 as u8 as char).to_ascii_lowercase())
        }
        _ => Physical::Unknown,
    };
    Some(Keystroke {
        logical,
        physical,
        modifiers,
    })
}
