use serde::{Deserialize, Serialize};

/// High-level classification of the active application window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppCategory {
    Terminal,
    CodeEditor,
    MarkdownDoc,
    ChatWriting,
}

impl AppCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::CodeEditor => "code_editor",
            Self::MarkdownDoc => "markdown_doc",
            Self::ChatWriting => "chat_writing",
        }
    }
}

/// Fine-grained standalone typing sub-mode inferred from window + line buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubMode {
    /// Strict English pass-through (code logic, shell commands).
    CodePassThrough,
    /// Inside a code comment (`//`, `#`, `/*`, `--`).
    CommentBilingual,
    /// Inside a terminal quoted string or soft bilingual trigger.
    BilingualSoft,
    /// Natural bilingual writing / chat.
    BilingualAuto,
    /// Temporarily inside inline backticks or URL in writing mode.
    InlineCodePassThrough,
}

impl SubMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::CodePassThrough => "code_pass_through",
            Self::CommentBilingual => "comment_bilingual",
            Self::BilingualSoft => "bilingual_soft",
            Self::BilingualAuto => "bilingual_auto",
            Self::InlineCodePassThrough => "inline_code_pass_through",
        }
    }

    pub fn is_pass_through(&self) -> bool {
        matches!(self, Self::CodePassThrough | Self::InlineCodePassThrough)
    }

    pub fn badge(&self) -> &'static str {
        match self {
            Self::CodePassThrough => "EN·CODE",
            Self::CommentBilingual => "中/EN·注释",
            Self::BilingualSoft => "中/EN·软",
            Self::BilingualAuto => "中/EN",
            Self::InlineCodePassThrough => "EN·`",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateLang {
    Chinese,
    English,
    Mixed,
}

impl From<zeta_engine::Lang> for CandidateLang {
    fn from(lang: zeta_engine::Lang) -> Self {
        match lang {
            zeta_engine::Lang::Chinese => Self::Chinese,
            zeta_engine::Lang::English => Self::English,
        }
    }
}

impl CandidateLang {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Chinese => "chinese",
            Self::English => "english",
            Self::Mixed => "mixed",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "chinese" => Self::Chinese,
            "english" => Self::English,
            _ => Self::Mixed,
        }
    }

    pub fn opposite(&self) -> Self {
        match self {
            Self::Chinese => Self::English,
            Self::English => Self::Chinese,
            Self::Mixed => Self::English,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateSource {
    Memory,
    Rime,
    Native,
    PinyinCorrection,
    EnglishLexicon,
    SessionHotword,
    HybridSplit,
    LlmRerank,
    LlmRewrite,
    RawFallback,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub text: String,
    pub raw_input: String,
    pub lang: CandidateLang,
    pub score: f32,
    pub source: CandidateSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// Active window metadata collected from Fcitx5 / Hyprland IPC.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub app_class: String,
    pub app_title: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyModifiers {
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub super_key: bool,
}

impl KeyModifiers {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn has_non_shift(&self) -> bool {
        self.ctrl || self.alt || self.super_key
    }
}

/// Standard X11 keysym constants used by Fcitx5 and CLI alike.
pub mod keysym {
    pub const BACKSPACE: u32 = 0xff08;
    pub const TAB: u32 = 0xff09;
    pub const ISO_LEFT_TAB: u32 = 0xfe20;
    pub const RETURN: u32 = 0xff0d;
    pub const ESCAPE: u32 = 0xff1b;
    pub const SPACE: u32 = 0x0020;
    pub const LEFT: u32 = 0xff51;
    pub const UP: u32 = 0xff52;
    pub const RIGHT: u32 = 0xff53;
    pub const DOWN: u32 = 0xff54;
    pub const HOME: u32 = 0xff50;
    pub const END: u32 = 0xff57;
    pub const PAGE_UP: u32 = 0xff55;
    pub const PAGE_DOWN: u32 = 0xff56;
    pub const DELETE: u32 = 0xffff;
    pub const KP_ENTER: u32 = 0xff8d;

    /// Returns true for X11 modifier-only keysyms (Shift, Ctrl, Alt, Meta, Super, Hyper, CapsLock, AltGr).
    pub fn is_modifier(keyval: u32) -> bool {
        matches!(keyval, 0xffe1..=0xffee | 0xfe03)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEvent {
    pub keyval: u32,
    #[serde(default)]
    pub modifiers: KeyModifiers,
}

impl KeyEvent {
    pub fn from_char(ch: char) -> Self {
        let shift = ch.is_ascii_uppercase();
        Self {
            keyval: ch as u32,
            modifiers: KeyModifiers {
                shift,
                ..Default::default()
            },
        }
    }

    pub fn special(keyval: u32, modifiers: KeyModifiers) -> Self {
        Self { keyval, modifiers }
    }

    pub fn as_ascii_char(&self) -> Option<char> {
        if (0x20..=0x7e).contains(&self.keyval) {
            char::from_u32(self.keyval)
        } else {
            None
        }
    }
}

/// Optional LLM request metadata emitted synchronously when L1 detects ambiguity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmTrigger {
    pub revision: u64,
    pub prefix_context: String,
    pub raw_input: String,
    pub app_class: String,
    pub app_category: AppCategory,
    pub sub_mode: SubMode,
    pub candidates: Vec<Candidate>,
}

/// Snapshot of a recently committed token stored inside the session sliding semantic window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticTokenRecord {
    pub id: u64,
    pub raw_input: String,
    pub committed_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trailing_punct: Option<char>,
    pub candidates: Vec<String>,
    pub lang: CandidateLang,
}

/// Async high-intelligence sliding-window verification request emitted after a word/clause commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticVerifyTrigger {
    pub revision: u64,
    pub window_text: String,
    pub glossary: Vec<String>,
    pub editable_tokens: Vec<SemanticTokenRecord>,
    pub app_class: String,
    pub app_category: AppCategory,
    pub sub_mode: SubMode,
}

/// Actionable suggestion returned by the async semantic verifier (applied on Alt+Return or AutoApply).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticSuggestion {
    pub revision: u64,
    pub token_id: u64,
    pub original_text: String,
    pub replacement_text: String,
    pub raw_input: String,
    pub delete_before_chars: usize,
    pub expected_suffix: String,
    pub full_replacement: String,
    pub hint: String,
}

/// A single key decision and, for a commit, its application receipt.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EditId {
    pub daemon_epoch: u64,
    pub session_id: String,
    pub focus_epoch: u64,
    pub composition_id: u64,
    pub revision: u64,
    pub op_seq: u64,
}

/// Only a verified application echo or platform confirmation is Applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Applied,
    Rejected,
    Unknown,
}

/// Action returned by `ZetaEngine::process_key`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EngineAction {
    /// Forward keystroke directly to the target application (<1ms path).
    /// In `stream_replace` mode, may also carry a silent background `llm_trigger` to pre-score
    /// the active word before the user presses Space, or a `semantic_trigger` after word boundary.
    PassThrough {
        mode_badge: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        llm_trigger: Option<LlmTrigger>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        semantic_trigger: Option<SemanticVerifyTrigger>,
    },
    /// Update IME preedit and candidate popup (when `preedit` is empty and `candidates` is non-empty,
    /// renders a candidate picker bar without modifying client preedit).
    UpdatePreedit {
        revision: u64,
        preedit: String,
        /// Only shown in the candidate panel. Never sent to the editor.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        composition: Option<String>,
        cursor: usize,
        candidates: Vec<Candidate>,
        selected_index: usize,
        mode_badge: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        llm_trigger: Option<LlmTrigger>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    /// Commit text (optionally deleting characters before cursor for StreamReplace / Undo & Flip).
    Commit {
        text: String,
        delete_before_chars: usize,
        mode_badge: String,
        #[serde(default)]
        is_undo_flip: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        candidates: Vec<Candidate>,
        #[serde(default)]
        selected_index: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        semantic_trigger: Option<SemanticVerifyTrigger>,
    },
}
