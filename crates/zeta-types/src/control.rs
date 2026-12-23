use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticApplyMode {
    /// Show a non-intrusive hint with one-key accept (default: Alt+Return).
    Suggest,
    /// Automatically replace in-place when idle and cursor/revision matches (undoable via Alt+Backspace).
    AutoApply,
}

impl Default for SemanticApplyMode {
    fn default() -> Self {
        Self::Suggest
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LlmProviderKind {
    #[serde(rename = "local_llamacpp", alias = "local_llama_cpp")]
    LocalLlamaCpp,
    #[serde(rename = "ollama")]
    Ollama,
    #[serde(rename = "openai_compat", alias = "open_ai_compat")]
    OpenAiCompat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    /// Traditional IME preedit + candidate popup (Space commits selected candidate).
    PreeditPopup,
    /// English-default continuous typing: ASCII passes through uninterrupted, and Chinese/mixed
    /// words are replaced in-place at Space/punctuation boundaries.
    StreamReplace,
}

impl Default for InputMode {
    fn default() -> Self {
        Self::PreeditPopup
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCatalogEntry {
    pub id: String,
    pub display_name: String,
    pub filename: String,
    pub size_mb: u64,
    pub min_ram_gb: u32,
    pub tier: String,
    pub description: String,
    pub hf_repo: String,
    pub hf_file: String,
    pub recommended: bool,
}

impl ModelCatalogEntry {
    pub fn download_url(&self, mirror: DownloadMirror) -> String {
        let host = match mirror {
            DownloadMirror::HuggingFace => "https://huggingface.co",
            DownloadMirror::HfMirror | DownloadMirror::Auto => "https://hf-mirror.com",
        };
        format!("{host}/{}/resolve/main/{}", self.hf_repo, self.hf_file)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadMirror {
    /// Automatically prefer HuggingFace; fall back or switch cleanly to `hf-mirror.com`.
    Auto,
    HuggingFace,
    HfMirror,
}

impl Default for DownloadMirror {
    fn default() -> Self {
        Self::HfMirror
    }
}

/// Zero-plaintext runtime telemetry snapshot shared between `zeta-daemon`, `zeta-cli`, and GUI.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StatsSnapshot {
    pub uptime_secs: u64,
    pub day_key: String,
    pub total_keystrokes: u64,
    pub l0_passthrough: u64,
    pub l1_sync_evals: u64,
    pub l1_latency_p50_us: u64,
    pub l1_latency_p99_us: u64,
    pub stream_replaces: u64,
    pub tab_picks: u64,
    pub undo_flips: u64,
    pub l2_requests: u64,
    pub l2_errors: u64,
    pub l2_latency_p50_ms: u64,
    pub l2_latency_p99_ms: u64,
    pub semantic_triggers: u64,
    pub semantic_suggestions: u64,
    pub semantic_accepts: u64,
    pub semantic_auto_applies: u64,
    pub semantic_ignores: u64,
    pub semantic_undos: u64,
    pub semantic_errors: u64,
    pub semantic_latency_p50_ms: u64,
    pub semantic_latency_p99_ms: u64,
    pub privacy_password_blocks: u64,
    pub privacy_app_blocks: u64,
    pub privacy_secret_blocks: u64,
    pub cloud_daily_requests: u64,
    pub cloud_daily_prompt_tokens: u64,
    pub cloud_daily_completion_tokens: u64,
    pub cloud_daily_estimated_cost_usd: f64,
    pub cloud_budget_tripped: bool,
    pub daily_max_requests: u32,
    pub daily_max_cost_usd: f64,
}
