use serde::{Deserialize, Serialize};
use zeta_core::{Candidate, EngineAction, KeyModifiers};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DaemonRequest {
    Ping,
    Status,
    FocusIn {
        session_id: String,
        #[serde(default)]
        app_class: String,
        #[serde(default)]
        app_title: String,
    },
    SetContext {
        session_id: String,
        app_class: String,
        #[serde(default)]
        app_title: String,
    },
    KeyEvent {
        session_id: String,
        keyval: u32,
        #[serde(default)]
        modifiers: KeyModifiers,
        #[serde(default)]
        surrounding_before: Option<String>,
        #[serde(default)]
        app_class: Option<String>,
        #[serde(default)]
        app_title: Option<String>,
    },
    PollAsync {
        session_id: String,
        revision: u64,
    },
    Reset {
        session_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DaemonResponse {
    Pong {
        version: String,
        pinyin_engine: String,
        llm_profile: String,
    },
    Status {
        active_sessions: usize,
        hyprland_class: String,
        hyprland_title: String,
        pinyin_engine: String,
        llm_profile: String,
    },
    Action {
        action: EngineAction,
    },
    AsyncUpdate {
        revision: u64,
        preedit: String,
        candidates: Vec<Candidate>,
        selected_index: usize,
        mode_badge: String,
    },
    SemanticHint {
        revision: u64,
        hint: String,
        mode_badge: String,
    },
    AsyncCommit {
        revision: u64,
        text: String,
        delete_before_chars: usize,
        expected_suffix: String,
        mode_badge: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    NoUpdate,
    Ok,
    Error {
        message: String,
    },
}
