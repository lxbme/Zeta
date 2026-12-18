use crate::KeyModifiers;
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

/// The wire format stays a single string. Parse once, outside the keyboard path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hotkey {
    spec: String,
    key: u32,
    modifiers: KeyModifiers,
}

impl From<Hotkey> for String {
    fn from(value: Hotkey) -> Self {
        value.spec
    }
}

impl Hotkey {
    pub fn key(&self) -> u32 {
        self.key
    }

    pub fn matches(&self, key: u32, modifiers: KeyModifiers) -> bool {
        self.key == key && self.modifiers == modifiers
    }

    pub fn conflicts_with(&self, shortcut: &str) -> bool {
        Self::try_from(shortcut.to_owned())
            .is_ok_and(|other| self.matches(other.key, other.modifiers))
    }

    pub fn requires_modifier(&self, key: u32) -> bool {
        match key {
            29 | 97 => self.modifiers.ctrl,
            42 | 54 => self.modifiers.shift,
            56 | 100 => self.modifiers.alt,
            125 | 126 => self.modifiers.super_key,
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
        // Linux evdev keycodes correspond to KeyboardEvent.code, independent
        // of the selected text layout, Shift and Caps Lock.
        let key = match name.as_str() {
            "leftctrl" => 29,
            "rightctrl" => 97,
            "leftalt" => 56,
            "rightalt" => 100,
            "leftshift" => 42,
            "rightshift" => 54,
            "space" => 57,
            "minus" | "-" => 12,
            "equal" | "=" => 13,
            "bracketleft" | "[" => 26,
            "bracketright" | "]" => 27,
            "semicolon" | ";" => 39,
            "quote" | "'" => 40,
            "backquote" | "`" => 41,
            "backslash" | "\\" => 43,
            "comma" | "," => 51,
            "period" | "." => 52,
            "slash" | "/" => 53,
            "insert" => 110,
            "home" => 102,
            "end" => 107,
            "pageup" => 104,
            "pagedown" => 109,
            s if s.len() == 1 => {
                let (row, start) = [
                    ("1234567890", 2),
                    ("qwertyuiop", 16),
                    ("asdfghjkl", 30),
                    ("zxcvbnm", 44),
                ]
                .into_iter()
                .find(|(row, _)| row.contains(s))
                .ok_or_else(|| anyhow::anyhow!("不支持的录音按键 {s}"))?;
                start + row.find(s).unwrap() as u32
            }
            s if s.starts_with('f') => match s[1..].parse::<u32>() {
                Ok(n @ 1..=10) => 58 + n,
                Ok(n @ 11..=12) => 76 + n,
                Ok(n @ 13..=24) => 170 + n,
                _ => bail!("功能键范围为 F1–F24"),
            },
            _ => bail!("不支持的录音按键 {name}"),
        };
        if matches!(key, 29 | 97 | 42 | 54 | 56 | 100) {
            ensure!(modifiers == KeyModifiers::none(), "请只选择一个独立修饰键");
        } else if !matches!(key, 59..=68 | 87..=88 | 183..=194 | 110 | 102 | 107 | 104 | 109) {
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
        for (spec, key) in [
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
        ] {
            let voice: VoiceConfig = toml::from_str(&format!("hotkey = '{spec}'")).unwrap();
            assert_eq!(voice.hotkey.key(), key);
            assert_eq!(serde_json::to_value(&voice).unwrap()["hotkey"], spec);
        }
    }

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
