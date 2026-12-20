pub mod ipc;
pub mod replay;

use serde::{Deserialize, Serialize};
use zeta_core::voice::VoiceConfig;
use zeta_core::{
    Candidate, CandidateLang, DownloadMirror, EditId, EngineAction, InputMode, KeyEvent,
    KeyModifiers, LlmProviderKind, ModelCatalogEntry, Outcome, SemanticApplyMode, StatsSnapshot,
    ThemeConfig,
};

/// After VoiceStart this connection carries only voice commands/events. EOF cancels.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VoiceCommand {
    Stop,
    Retry,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum VoiceEvent {
    Level { millis: u32, level: u8 },
    Transcribing,
    Retryable { message: String },
    Failed { message: String },
    Text { text: String, same_window: bool },
}

/// Wire protocol version between `zeta-daemon` and all frontends / CLI / Phase 3 GUI.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum number of recent decisions and undelivered receipts per session.
pub const EDIT_WINDOW: usize = 64;

fn default_memory_limit() -> usize {
    50
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuntimeConfigPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_mode: Option<InputMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm_active_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_apply_mode: Option<SemanticApplyMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_idle_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_max_requests: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_max_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onboarding_completed: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSummary {
    #[serde(default)]
    pub voice: VoiceConfig,
    pub config_path: Option<String>,
    pub input_mode: InputMode,
    pub rime_schema: String,
    pub llm_active_profile: String,
    pub semantic_enabled: bool,
    pub semantic_profile: String,
    pub semantic_apply_mode: SemanticApplyMode,
    #[serde(default = "default_semantic_idle_ms")]
    pub semantic_idle_ms: u64,
    pub daily_max_requests: u32,
    pub daily_max_cost_usd: f64,
    #[serde(default)]
    pub onboarding_completed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reload_error: Option<String>,
    pub reload_count: u64,
}

fn default_semantic_idle_ms() -> u64 {
    700
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckSeverity {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    pub title: String,
    pub status: CheckSeverity,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub protocol_version: u32,
    pub daemon_version: String,
    pub checks: Vec<DoctorCheck>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntryDto {
    pub app_category: String,
    pub sub_mode: String,
    pub raw_input: String,
    pub preferred_text: String,
    pub preferred_lang: CandidateLang,
    pub count: u32,
    pub updated_at: i64,
}

/// Counts only. The migration plan and all lexical data stay inside the daemon.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
pub struct MigrationCounts {
    pub scanned: usize,
    pub trusted: usize,
    pub ambiguous: usize,
    pub sentence: usize,
    pub bilingual: usize,
    pub invalid: usize,
    pub duplicates: usize,
    pub suppressed: usize,
    pub eligible: usize,
    pub imported: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidecarState {
    Stopped,
    Starting,
    Running,
    Sleeping,
    MissingBinary,
    MissingModel,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgressDto {
    pub model_id: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelStatusDto {
    pub entry: ModelCatalogEntry,
    pub installed: bool,
    pub local_path: String,
    pub file_size_bytes: u64,
    pub active: bool,
}

/// Safe, non-secret projection of an `[llm.profiles.<name>]` entry for GUI / CLI display.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmProfileDto {
    pub name: String,
    pub kind: LlmProviderKind,
    pub base_url: String,
    pub model: String,
    pub has_api_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_masked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub api_key_env_present: bool,
    pub is_local: bool,
    pub timeout_ms: u64,
}

/// Payload for creating or updating an `[llm.profiles.<name>]` entry.
/// - `api_key == None`: preserve existing stored `api_key`
/// - `api_key == Some("")`: clear stored `api_key`
/// - `api_key == Some(val)`: overwrite stored `api_key`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmProfileUpsert {
    pub name: String,
    pub kind: LlmProviderKind,
    pub base_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub is_local: bool,
    #[serde(default = "default_upsert_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_upsert_timeout_ms() -> u64 {
    2500
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileProbeResult {
    pub name: String,
    pub ok: bool,
    pub detail: String,
    pub latency_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsOverviewDto {
    pub active_profile: String,
    pub system_ram_gb: u32,
    pub mirror: DownloadMirror,
    pub server_bin_found: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_bin_path: Option<String>,
    pub sidecar_state: SidecarState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidecar_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidecar_error: Option<String>,
    pub idle_sleep_secs: u64,
    pub models: Vec<ModelStatusDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_download: Option<DownloadProgressDto>,
    pub available_profiles: Vec<String>,
    #[serde(default)]
    pub profiles: Vec<LlmProfileDto>,
    #[serde(default)]
    pub semantic_enabled: bool,
    #[serde(default)]
    pub semantic_profile: String,
    #[serde(default)]
    pub semantic_apply_mode: SemanticApplyMode,
    #[serde(default = "default_semantic_idle_ms")]
    pub semantic_idle_ms: u64,
    #[serde(default)]
    pub daily_max_requests: u32,
    #[serde(default)]
    pub daily_max_cost_usd: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalBackendMode {
    ManagedLocal,
    ExternalOllama,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetInstallKind {
    RimeDict,
    LlamaRuntime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeBackend {
    Auto,
    Vulkan,
    Cpu,
}

impl Default for RuntimeBackend {
    fn default() -> Self {
        Self::Auto
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetTaskProgressDto {
    pub kind: AssetInstallKind,
    pub stage: String,
    pub message: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetStatusDto {
    pub rime_shared_dir: String,
    pub rime_schema: String,
    pub rime_schema_ready: bool,
    pub rime_ice_installed: bool,
    pub rime_ice_dir: String,
    pub wanxiang_gram_installed: bool,
    pub wanxiang_gram_path: String,
    pub llama_runtime_installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llama_runtime_path: Option<String>,
    pub llama_runtime_dir: String,
    pub active_pinyin_engine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_task: Option<AssetTaskProgressDto>,
}

/// The frontend must withhold the key and all text in sensitive fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditEvidence {
    /// Only fresh same-focus application text before a collapsed selection.
    /// None for predictions, external edits, stale or missing evidence.
    pub confirmed_before: Option<String>,
    #[serde(default)]
    pub temporary_preedit: bool,
    /// The frontend already forwarded a word boundary locally. Never replay it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub completed_boundary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditReceipt {
    pub id: EditId,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedKey {
    pub daemon_epoch: u64,
    pub session_id: String,
    pub focus_epoch: u64,
    pub seq: u64,
    pub key: KeyEvent,
    pub evidence: EditEvidence,
    #[serde(default)]
    pub receipts: Vec<EditReceipt>,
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
pub struct PersonalKey {
    pub lang: PersonalLanguage,
    pub reading: Vec<String>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PersonalCommand {
    List {
        #[serde(default = "default_memory_limit")]
        limit: usize,
        #[serde(default)]
        cursor: Option<String>,
    },
    Collect {
        key: PersonalKey,
        /// Only Wayland supplies this. The daemon verifies the original offer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        picker: Option<EditId>,
    },
    Forget {
        key: PersonalKey,
    },
    Clear,
    Pause {
        paused: bool,
    },
    Status {
        /// Retry admitted writes only. Never resubmit a deletion or clear.
        #[serde(default)]
        retry_save: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonalEntry {
    pub key: PersonalKey,
    pub explicit: u32,
    pub ordinary: u32,
    pub retained: bool,
    pub legacy: bool,
    pub mined: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonalStatus {
    /// Decimal strings preserve sequence numbers in JavaScript.
    pub visible: String,
    pub saved: String,
    pub pending_writes: usize,
    pub pending_mining: usize,
    pub paused: bool,
    pub read_only: bool,
    pub save_error: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonalReply {
    pub result: PersonalResult,
    pub status: Option<PersonalStatus>,
    pub entries: Vec<PersonalEntry>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditReply {
    pub id: EditId,
    pub action: EngineAction,
    /// A nonzero deletion requires this exact suffix at execution time.
    pub expected_suffix: Option<String>,
    pub preserved_boundary: bool,
    pub chromium_client: bool,
    /// A picker commit can also start the next popup composition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_preedit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collect: Option<PersonalKey>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DaemonRequest {
    VoiceStart { config: VoiceConfig },
    VoiceCommitted { session_id: String },
    Ping,
    VerifiedKey(VerifiedKey),
    EditReceipts {
        session_id: String,
        receipts: Vec<EditReceipt>,
    },
    Status,
    FocusIn {
        session_id: String,
        #[serde(default)]
        app_class: String,
        #[serde(default)]
        app_title: String,
        #[serde(default)]
        is_password: bool,
    },
    SetContext {
        session_id: String,
        app_class: String,
        #[serde(default)]
        app_title: String,
        #[serde(default)]
        is_password: bool,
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
        #[serde(default)]
        is_password: bool,
    },
    PollAsync {
        session_id: String,
        revision: u64,
    },
    /// Opens a long-lived server-push stream for async events (`AsyncUpdate`, `SemanticHint`, `AsyncCommit`).
    Subscribe {
        session_id: String,
    },
    Reset {
        session_id: String,
    },
    CloseSession {
        session_id: String,
    },
    GetStats,
    ResetStats,
    ReloadConfig,
    GetConfig,
    UpdateRuntimeConfig {
        patch: RuntimeConfigPatch,
        #[serde(default)]
        persist: bool,
    },
    Doctor,
    Personal {
        command: PersonalCommand,
    },
    ListMemory {
        #[serde(default = "default_memory_limit")]
        limit: usize,
    },
    ForgetMemory {
        raw: String,
    },
    ClearMemory,
    MigrateMemory {
        apply: bool,
    },
    GetTheme,
    UpdateTheme {
        theme: ThemeConfig,
        #[serde(default = "default_true")]
        persist: bool,
    },
    GetUserWords,
    SaveUserWords {
        content: String,
    },
    GetModels,
    DownloadModel {
        model_id: String,
        #[serde(default)]
        mirror: Option<DownloadMirror>,
    },
    SelectLocalBackend {
        mode: LocalBackendMode,
        #[serde(default)]
        model_id: Option<String>,
        #[serde(default)]
        ollama_profile: Option<String>,
        #[serde(default = "default_true")]
        persist: bool,
    },
    UpsertLlmProfile {
        profile: LlmProfileUpsert,
        #[serde(default = "default_true")]
        persist: bool,
    },
    DeleteLlmProfile {
        name: String,
        #[serde(default = "default_true")]
        persist: bool,
    },
    ProbeLlmProfile {
        name: String,
    },
    GetAssets,
    InstallRimeDict {
        #[serde(default = "default_true")]
        include_wanxiang: bool,
        #[serde(default)]
        mirror: Option<DownloadMirror>,
    },
    InstallLlamaRuntime {
        #[serde(default)]
        backend: Option<RuntimeBackend>,
    },
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DaemonResponse {
    VoiceSettings { config: VoiceConfig },
    Pong {
        protocol_version: u32,
        version: String,
        pinyin_engine: String,
        llm_profile: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        verified_edits_v1: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        daemon_epoch: Option<u64>,
    },
    EditReply(EditReply),
    Status {
        protocol_version: u32,
        active_sessions: usize,
        window_tracker: String,
        hyprland_class: String,
        hyprland_title: String,
        pinyin_engine: String,
        llm_profile: String,
        input_mode: InputMode,
        semantic_enabled: bool,
        semantic_apply_mode: SemanticApplyMode,
        cloud_budget_tripped: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last_reload_error: Option<String>,
    },
    Action {
        action: EngineAction,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        chromium_client: bool,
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
    Stats {
        stats: StatsSnapshot,
    },
    Config {
        config: ConfigSummary,
    },
    Reloaded {
        ok: bool,
        reload_count: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        config: ConfigSummary,
    },
    Doctor {
        report: DoctorReport,
    },
    Personal(PersonalReply),
    MemoryList {
        entries: Vec<MemoryEntryDto>,
    },
    MemoryMigration {
        counts: MigrationCounts,
    },
    MemoryModified {
        deleted: usize,
    },
    Theme {
        theme: ThemeConfig,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    UserWords {
        path: String,
        content: String,
    },
    Models {
        overview: ModelsOverviewDto,
    },
    DownloadStarted {
        model_id: String,
        url: String,
    },
    ProfileProbe {
        result: ProfileProbeResult,
    },
    Assets {
        status: AssetStatusDto,
    },
    AssetTaskStarted {
        kind: AssetInstallKind,
        detail: String,
    },
    NoUpdate,
    Ok {
        /// FocusIn can return a delivery hint without exposing the window title.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        chromium_client: bool,
    },
    Error {
        message: String,
    },
}

impl DaemonResponse {
    pub const OK: Self = Self::Ok { chromium_client: false };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_wire_is_additive_and_defaults_to_fifty() {
        let wire = r#"{"op":"personal","command":{"action":"list"}}"#;
        assert!(matches!(
            serde_json::from_str::<DaemonRequest>(wire).unwrap(),
            DaemonRequest::Personal {
                command: PersonalCommand::List {
                    limit: 50,
                    cursor: None
                }
            }
        ));
        for wire in [
            r#"{"op":"list_memory","limit":12}"#,
            r#"{"op":"get_user_words"}"#,
            r#"{"op":"forget_memory","raw":"ni"}"#,
            r#"{"op":"clear_memory"}"#,
        ] {
            let req: DaemonRequest = serde_json::from_str(wire).unwrap();
            assert_eq!(serde_json::to_string(&req).unwrap(), wire);
        }
        let wire = r#"{"op":"personal","command":{"action":"collect","key":{"lang":"chinese","text":"行","reading":["hang"]}}}"#;
        let command = serde_json::from_str::<DaemonRequest>(wire).unwrap();
        let DaemonRequest::Personal {
            command: PersonalCommand::Collect { key, picker: None },
        } = command
        else {
            panic!()
        };
        assert_eq!(key.reading, ["hang"]);
        assert!(serde_json::from_str::<DaemonRequest>(&wire.replace("chinese", "mixed")).is_err());
    }

    #[test]
    fn edit_v1_legacy() {
        let pong = r#"{"op":"pong","protocol_version":1,"version":"old","pinyin_engine":"mock","llm_profile":"none"}"#;
        let old_pong = serde_json::from_str::<DaemonResponse>(pong).unwrap();
        let DaemonResponse::Pong {
            verified_edits_v1,
            daemon_epoch,
            ..
        } = &old_pong
        else {
            panic!("expected pong")
        };
        assert!(!verified_edits_v1);
        assert_eq!(*daemon_epoch, None);
        assert_eq!(serde_json::to_string(&old_pong).unwrap(), pong);

        let previous = r#"{"confirmed_before":null,"temporary_preedit":true}"#;
        let evidence: EditEvidence = serde_json::from_str(previous).unwrap();
        assert!(!evidence.completed_boundary);
        assert_eq!(serde_json::to_string(&evidence).unwrap(), previous);
    }

    #[test]
    fn older_daemons_default_to_normal_wayland_delivery() {
        let ok = r#"{"op":"ok"}"#;
        let response = serde_json::from_str::<DaemonResponse>(ok).unwrap();
        assert!(matches!(
            response,
            DaemonResponse::Ok { chromium_client: false }
        ));
        assert_eq!(serde_json::to_string(&response).unwrap(), ok);

        let action = r#"{"op":"action","action":{"type":"pass_through","mode_badge":""}}"#;
        assert!(matches!(
            serde_json::from_str::<DaemonResponse>(action).unwrap(),
            DaemonResponse::Action { chromium_client: false, .. }
        ));
    }

    #[test]
    fn backwards_compatible_key_event_without_is_password_deserializes() {
        let json = r#"{"op":"key_event","session_id":"abc","keyval":97}"#;
        let req: DaemonRequest = serde_json::from_str(json).unwrap();
        match req {
            DaemonRequest::KeyEvent {
                session_id,
                keyval,
                is_password,
                ..
            } => {
                assert_eq!(session_id, "abc");
                assert_eq!(keyval, 97);
                assert!(!is_password);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn runtime_config_patch_roundtrips() {
        let req = DaemonRequest::UpdateRuntimeConfig {
            patch: RuntimeConfigPatch {
                input_mode: Some(InputMode::StreamReplace),
                semantic_enabled: Some(true),
                semantic_apply_mode: Some(SemanticApplyMode::AutoApply),
                ..Default::default()
            },
            persist: true,
        };
        let encoded = serde_json::to_string(&req).unwrap();
        let decoded: DaemonRequest = serde_json::from_str(&encoded).unwrap();
        assert!(matches!(decoded, DaemonRequest::UpdateRuntimeConfig { persist: true, .. }));
    }

    #[test]
    fn llm_profile_upsert_and_probe_roundtrip() {
        let req = DaemonRequest::UpsertLlmProfile {
            profile: LlmProfileUpsert {
                name: "deepseek_cloud".into(),
                kind: LlmProviderKind::OpenAiCompat,
                base_url: "https://api.deepseek.com/v1".into(),
                model: "deepseek-chat".into(),
                api_key: None,
                api_key_env: Some("DEEPSEEK_API_KEY".into()),
                is_local: false,
                timeout_ms: 3500,
            },
            persist: true,
        };
        let encoded = serde_json::to_string(&req).unwrap();
        let decoded: DaemonRequest = serde_json::from_str(&encoded).unwrap();
        match decoded {
            DaemonRequest::UpsertLlmProfile { profile, persist } => {
                assert!(persist);
                assert_eq!(profile.name, "deepseek_cloud");
                assert_eq!(profile.kind, LlmProviderKind::OpenAiCompat);
                assert_eq!(profile.api_key, None);
                assert_eq!(profile.api_key_env.as_deref(), Some("DEEPSEEK_API_KEY"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}
