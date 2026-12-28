//! Data used by interactive input. No settings RPCs or native handles.
use crate::{Candidate, EngineAction, KeyModifiers, keysym};
use serde::{Deserialize, Serialize};

/// Layout-independent key positions. Only platform adapters see scan codes.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum PhysicalKey {
    LeftCtrl,
    RightCtrl,
    LeftAlt,
    RightAlt,
    LeftShift,
    RightShift,
    LeftSuper,
    RightSuper,
    Escape,
    Enter,
    Space,
    Minus,
    Equal,
    BracketLeft,
    BracketRight,
    Semicolon,
    Quote,
    Backquote,
    Backslash,
    Comma,
    Period,
    Slash,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Alphanumeric(char),
    Function(u8),
    Unknown,
}

impl PhysicalKey {
    pub fn is_modifier(self) -> bool {
        use PhysicalKey::*;
        matches!(
            self,
            LeftCtrl
                | RightCtrl
                | LeftShift
                | RightShift
                | LeftAlt
                | RightAlt
                | LeftSuper
                | RightSuper
        )
    }
}

/// Commands within a dictation session. Closing the session cancels it.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCommand {
    Stop,
    Retry,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum VoiceEvent {
    Level { millis: u32, level: u8 },
    Preview { text: String },
    Transcribing,
    Retryable { message: String },
    Failed { message: String },
    Text { text: String, same_window: bool },
}

/// Stable semantic keys. Each reading item is a complete Mandarin syllable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonalLanguage {
    Chinese,
    English,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectionOffer {
    pub token: String,
    pub key: PersonalKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonalKey {
    pub lang: PersonalLanguage,
    pub reading: Vec<String>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonalResult {
    Ok,
    Saved,
    Pending,
    Unsaved,
    AlreadyRetained,
    Stale,
    Invalid,
    Rejected,
    Unavailable,
}

/// Layout-resolved key. Native frontends can send named keys and Unicode
/// without depending on XKB. Unrecognized v1 symbols retain their identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicalKey {
    Character(char),
    Backspace,
    Tab,
    BackTab,
    Enter,
    KeypadEnter,
    Escape,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Delete,
    Modifier,
    Unidentified,
    Other(u32),
}

impl LogicalKey {
    pub fn from_v1(code: u32) -> Self {
        use LogicalKey::*;
        match code {
            0 => Unidentified,
            keysym::BACKSPACE => Backspace,
            keysym::TAB => Tab,
            keysym::ISO_LEFT_TAB => BackTab,
            keysym::RETURN => Enter,
            keysym::KP_ENTER => KeypadEnter,
            keysym::ESCAPE => Escape,
            keysym::LEFT => Left,
            keysym::RIGHT => Right,
            keysym::UP => Up,
            keysym::DOWN => Down,
            keysym::HOME => Home,
            keysym::END => End,
            keysym::PAGE_UP => PageUp,
            keysym::PAGE_DOWN => PageDown,
            keysym::DELETE => Delete,
            0x20..=0x7e | 0xa0..=0xff => Character(code as u8 as char),
            0x01000100..=0x0110ffff => char::from_u32(code & 0xffffff)
                .map(Character)
                .unwrap_or(Other(code)),
            _ if keysym::is_modifier(code) => Modifier,
            _ => Other(code),
        }
    }

    /// V1 uses X11 numbers for special keys. Modifier-only events never go
    /// to the input engine.
    pub fn v1(self) -> u32 {
        use LogicalKey::*;
        match self {
            Character(c) if c as u32 <= 0xff => c as u32,
            Character(c) => 0x01000000 | c as u32,
            Backspace => keysym::BACKSPACE,
            Tab => keysym::TAB,
            BackTab => keysym::ISO_LEFT_TAB,
            Enter => keysym::RETURN,
            KeypadEnter => keysym::KP_ENTER,
            Escape => keysym::ESCAPE,
            Left => keysym::LEFT,
            Right => keysym::RIGHT,
            Up => keysym::UP,
            Down => keysym::DOWN,
            Home => keysym::HOME,
            End => keysym::END,
            Delete => keysym::DELETE,
            PageUp => keysym::PAGE_UP,
            PageDown => keysym::PAGE_DOWN,
            Modifier | Unidentified => 0,
            Other(code) => code,
        }
    }

    pub fn is_input(self) -> bool {
        !matches!(self, Self::Unidentified | Self::Modifier)
    }

    pub fn as_ascii_char(self) -> Option<char> {
        match self {
            Self::Character(c @ ' '..='~') => Some(c),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keystroke {
    pub logical: LogicalKey,
    pub physical: PhysicalKey,
    pub modifiers: KeyModifiers,
}

/// A password bypass preserves the engine reset and counter without exposing
/// any key or surrounding text to the transport.
pub enum KeyInput<'a> {
    Password,
    Key {
        logical: LogicalKey,
        modifiers: KeyModifiers,
        before: Option<&'a str>,
    },
}

pub struct KeyReply {
    pub picker_layout: Option<crate::TabPickerLayout>,
    pub action: EngineAction,
    pub learning_token: Option<String>,
    pub collection: Option<CollectionOffer>,
    pub virtual_backspace: bool,
}

/// Only session-scoped input updates may be applied to an editor.
pub enum Update {
    Candidates {
        revision: u64,
        preedit: String,
        candidates: Vec<Candidate>,
        selected_index: usize,
    },
    Hint {
        revision: u64,
        hint: String,
    },
    Commit {
        revision: u64,
        text: String,
        delete_before_chars: usize,
        expected_suffix: String,
        hint: Option<String>,
    },
}

/// Settings that affect interaction. Endpoints, credentials, and device
/// selection belong to the speech service and its transport adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceOptions {
    pub enabled: bool,
    pub hotkey: crate::voice::Hotkey,
    pub mode: crate::voice::Mode,
    pub max_duration_secs: u32,
    pub auto_commit: bool,
    pub local: bool,
}

impl VoiceOptions {
    fn from_config(config: &crate::voice::VoiceConfig, local: bool) -> Self {
        Self {
            enabled: config.enabled,
            hotkey: config.hotkey.clone(),
            mode: config.mode,
            max_duration_secs: config.max_duration_secs,
            auto_commit: config.auto_commit,
            local,
        }
    }
}

impl Default for VoiceOptions {
    fn default() -> Self {
        Self::from_config(&crate::voice::VoiceConfig::default(), false)
    }
}

#[cfg(feature = "config")]
impl From<&crate::voice::VoiceConfig> for VoiceOptions {
    fn from(config: &crate::voice::VoiceConfig) -> Self {
        Self::from_config(config, config.is_local())
    }
}
