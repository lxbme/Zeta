pub mod voice;
pub mod config;
pub mod context;
pub mod engine;
pub mod hybrid;
pub mod lexicon;
pub mod memory;
pub mod models;
pub mod pinyin;
mod spelling;
pub mod telemetry;
pub mod theme;
pub mod types;

pub use config::{
    DecoderKind, InputMode, KeyCombo, LexiconConfig, LlmConfig, LlmProfile, LlmProviderKind, LlmStrategy,
    PrivacyConfig, SemanticApplyMode, SemanticVerifierConfig, ZetaConfig, auto_detect_rime_assets,
    default_rime_ice_dir, find_companion_binary,
};
pub use context::{
    ContextTracker, LineContextBuffer, SessionLexicon, classify_window, infer_sub_mode,
    line_in_inline_code_expr,
};
pub use engine::{ConfirmedChoice, ZetaEngine};
pub use hybrid::{FusionResult, fuse_candidates};
pub use lexicon::EnglishLexicon;
pub use memory::{MemoryEntry, MemoryRecord, MemoryStore};
pub use models::{
    DownloadMirror, ManagedLocalConfig, ModelCatalogEntry, builtin_model_catalog,
    default_llama_runtime_dir, default_models_dir, detect_system_ram_gb, find_llama_server_bin,
    resolve_model_file,
};
pub use pinyin::{MockPinyinEngine, PinyinCandidate, PinyinEngine, RawPinyinEngine};
pub use telemetry::{StatsSnapshot, TelemetryStore, current_utc_day_key, estimate_cloud_cost_usd};
pub use theme::{Rgba, TabPickerLayout, ThemeConfig};
pub use types::{
    AppCategory, Candidate, CandidateLang, CandidateSource, EditId, EngineAction, KeyEvent,
    KeyModifiers, LlmTrigger, Outcome, SemanticSuggestion, SemanticTokenRecord,
    SemanticVerifyTrigger, SubMode, WindowInfo, keysym,
};
