use crate::KeyModifiers;
use crate::input::{PhysicalKey, PhysicalKey::*};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

/// The wire format stays a single string. Parse once, outside the keyboard path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hotkey {
    spec: String,
    key: PhysicalKey,
    modifiers: KeyModifiers,
}

impl From<Hotkey> for String {
    fn from(value: Hotkey) -> Self {
        value.spec
    }
}

impl Hotkey {
    pub fn key(&self) -> PhysicalKey {
        self.key
    }

    pub fn matches(&self, key: PhysicalKey, modifiers: KeyModifiers) -> bool {
        self.key == key && self.modifiers == modifiers
    }

    pub fn conflicts_with(&self, shortcut: &str) -> bool {
        Self::try_from(shortcut.to_owned())
            .is_ok_and(|other| self.matches(other.key, other.modifiers))
    }

    pub fn requires_modifier(&self, key: PhysicalKey) -> bool {
        match key {
            LeftCtrl | RightCtrl => self.modifiers.ctrl,
            LeftShift | RightShift => self.modifiers.shift,
            LeftAlt | RightAlt => self.modifiers.alt,
            LeftSuper | RightSuper => self.modifiers.super_key,
            _ => false,
        }
    }
}

impl TryFrom<String> for Hotkey {
    type Error = anyhow::Error;

    fn try_from(spec: String) -> Result<Self> {
        let mut parts = spec.split('+').map(str::trim);
        let name = parts.next_back().unwrap_or_default().to_ascii_lowercase();
        let mut modifiers = KeyModifiers::default();
        for part in parts {
            let flag = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => &mut modifiers.ctrl,
                "shift" => &mut modifiers.shift,
                "alt" => &mut modifiers.alt,
                "super" | "meta" => &mut modifiers.super_key,
                _ => bail!("无法识别录音快捷键修饰键 {part}"),
            };
            ensure!(!*flag, "录音快捷键包含重复修饰键");
            *flag = true;
        }
        let key = match name.as_str() {
            "leftctrl" => LeftCtrl,
            "rightctrl" => RightCtrl,
            "leftalt" => LeftAlt,
            "rightalt" => RightAlt,
            "leftshift" => LeftShift,
            "rightshift" => RightShift,
            "space" => Space,
            "minus" | "-" => Minus,
            "equal" | "=" => Equal,
            "bracketleft" | "[" => BracketLeft,
            "bracketright" | "]" => BracketRight,
            "semicolon" | ";" => Semicolon,
            "quote" | "'" => Quote,
            "backquote" | "`" => Backquote,
            "backslash" | "\\" => Backslash,
            "comma" | "," => Comma,
            "period" | "." => Period,
            "slash" | "/" => Slash,
            "insert" => Insert,
            "home" => Home,
            "end" => End,
            "pageup" => PageUp,
            "pagedown" => PageDown,
            s if s.len() == 1 && s.as_bytes()[0].is_ascii_alphanumeric() => {
                Alphanumeric(s.as_bytes()[0] as char)
            }
            s if s.starts_with('f') => match s[1..].parse::<u8>() {
                Ok(n @ 1..=24) => Function(n),
                _ => bail!("功能键范围为 F1–F24"),
            },
            _ => bail!("不支持的录音按键 {name}"),
        };
        if key.is_modifier() {
            ensure!(modifiers == KeyModifiers::none(), "请只选择一个独立修饰键");
        } else if !matches!(key, Function(_) | Insert | Home | End | PageUp | PageDown) {
            ensure!(
                modifiers.has_non_shift(),
                "普通按键需搭配 Ctrl、Alt 或 Super"
            );
        }
        Ok(Self {
            spec,
            key,
            modifiers,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::VoiceConfig;

    #[test]
    fn existing_and_custom_bindings_round_trip() {
        for spec in [
            "RightCtrl",
            "F8",
            "F9",
            "F10",
            "LeftCtrl",
            "RightAlt",
            "F12",
            "F24",
            "Ctrl+Alt+Space",
            "Ctrl+Shift+V",
            "Super+7",
            "Alt+F",
        ] {
            let voice: VoiceConfig = toml::from_str(&format!("hotkey = '{spec}'")).unwrap();
            assert_ne!(voice.hotkey.key(), Unknown);
            assert_eq!(serde_json::to_value(&voice).unwrap()["hotkey"], spec);
        }
    }

    #[cfg(feature = "config")]
    #[test]
    fn detects_existing_input_shortcuts() {
        let mut cfg = crate::ZetaConfig::default();
        cfg.voice.hotkey = "Ctrl+Period".to_owned().try_into().unwrap();
        assert!(cfg.validate().is_ok());
        cfg.voice.enabled = true;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn rejects_typing_and_reserved_shortcuts() {
        for spec in [
            "",
            "V",
            "Shift+A",
            "Space",
            "Ctrl+",
            "Ctrl++A",
            "Ctrl+Ctrl+V",
            "Ctrl+LeftAlt",
            "Esc",
            "Alt+Enter",
            "F25",
            "Fn",
        ] {
            assert!(Hotkey::try_from(spec.to_owned()).is_err(), "{spec}");
        }
    }
}
