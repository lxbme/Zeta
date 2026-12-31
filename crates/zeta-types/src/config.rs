use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub use crate::KeyCombo;
use crate::asset_paths;
#[cfg(windows)]
pub use crate::asset_paths::current_user_sid;
use crate::models::ManagedLocalConfig;
#[cfg(test)]
use crate::types::{KeyEvent, KeyModifiers, keysym};
pub use crate::{InputMode, LlmProviderKind, SemanticApplyMode};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ZetaConfig {
    pub voice: crate::voice::VoiceConfig,
    // Never include credentials in VoiceSettings, VoiceStart or ConfigSummary.
    #[serde(skip_serializing_if = "crate::voice::VoiceKeys::is_empty")]
    pub voice_keys: crate::voice::VoiceKeys,
    pub general: GeneralConfig,
    pub shortcuts: ShortcutConfig,
    pub context: ContextConfig,
    pub lexicon: LexiconConfig,
    pub llm: LlmConfig,
}

impl Default for ZetaConfig {
    fn default() -> Self {
        Self {
            voice: Default::default(),
            voice_keys: Default::default(),
            general: GeneralConfig::default(),
            shortcuts: ShortcutConfig::default(),
            context: ContextConfig::default(),
            lexicon: LexiconConfig::default(),
            llm: LlmConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LexiconConfig {
    /// Insert automatic space between CJK and Latin tokens during unspaced mixed splitting
    /// (e.g. `查看 log 日志` when true, `查看log日志` when false).
    pub auto_space_cjk_latin: bool,
    /// Preserve exact user-typed letter casing for English tokens (e.g. `shangchuandaoGithub` -> `上传到 Github`).
    pub preserve_case: bool,
    /// Optional user custom word/phrase file (defaults to ~/.config/zeta/user_words.txt).
    pub user_words_path: Option<PathBuf>,
    /// Additional plain word-list files (one word per line) to merge into Tier 2/3.
    pub extra_word_files: Vec<PathBuf>,
    /// Additional phrase TSV files (`<spaced phrase>\t<optional compact>`) to load.
    pub extra_phrase_files: Vec<PathBuf>,
}

impl Default for LexiconConfig {
    fn default() -> Self {
        Self {
            auto_space_cjk_latin: true,
            preserve_case: true,
            user_words_path: None,
            extra_word_files: Vec::new(),
            extra_phrase_files: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub socket_path: Option<PathBuf>,
    pub memory_db_path: Option<PathBuf>,
    pub rime_schema: String,
    pub rime_shared_data_dir: PathBuf,
    pub rime_user_data_dir: Option<PathBuf>,
    /// Remember confirmed Tab picks and use personal words in Rime Ice sentences.
    /// Restart the daemon after changing this option.
    pub rime_manual_learning: bool,
    /// Interaction mode: `"preedit_popup"` or `"stream_replace"`.
    pub input_mode: InputMode,
    /// Apps that should fall back from `stream_replace` to `preedit_popup` if needed.
    pub stream_fallback_apps: Vec<String>,
    /// Window (ms) after an in-place stream replacement during which `Tab` cycles homophones.
    pub stream_cycle_window_ms: u64,
    /// Whether the first-run GUI onboarding wizard has been completed or dismissed.
    pub onboarding_completed: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        let (rime_shared_data_dir, rime_schema) = auto_detect_rime_assets();
        Self {
            socket_path: None,
            memory_db_path: None,
            rime_schema,
            rime_shared_data_dir,
            rime_user_data_dir: None,
            rime_manual_learning: true,
            input_mode: InputMode::PreeditPopup,
            stream_fallback_apps: Vec::new(),
            stream_cycle_window_ms: 4_000,
            onboarding_completed: false,
        }
    }
}

pub fn default_rime_ice_dir() -> PathBuf {
    asset_paths::destination("rime-ice", "zeta-rime-ice")
}

/// Auto-detects the best installed Rime dictionary directory and schema:
/// 1. Zeta-managed dictionary (`rime_ice`)
/// 2. System `/usr/share/rime-data` (`rime_ice` if installed, else `pinyin_simp`)
/// 3. Fallback default path (`pinyin_simp`)
pub fn auto_detect_rime_assets() -> (PathBuf, String) {
    let ice = asset_paths::existing_or_default(default_rime_ice_dir().join("rime_ice.schema.yaml"));
    if ice.is_file() {
        return (ice.parent().unwrap().to_owned(), "rime_ice".to_string());
    }
    let sys_dir = default_rime_shared_data_dir();
    if sys_dir.join("rime_ice.schema.yaml").exists() {
        return (sys_dir, "rime_ice".to_string());
    }
    if sys_dir.join("pinyin_simp.schema.yaml").exists() {
        return (sys_dir, "pinyin_simp".to_string());
    }
    (sys_dir, "pinyin_simp".to_string())
}

fn default_rime_shared_data_dir() -> PathBuf {
    #[cfg(unix)]
    {
        PathBuf::from("/usr/share/rime-data")
    }
    #[cfg(windows)]
    {
        // Only the installer writes the bundled, offline dictionary.
        let dir = asset_paths::binary_dir()
            .map(|root| root.join("rime-data"))
            .unwrap_or_else(|| asset_paths::destination("rime-data", "zeta-rime-data"));
        if !dir.is_dir()
            && let Some(old) = asset_paths::data_dir().map(|data| data.join("rime-data"))
            && old.is_dir()
        {
            return old;
        }
        dir
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutConfig {
    pub undo_flip: String,
    pub toggle_candidate_lang: String,
    pub commit_raw_english: String,
    /// Toggles forced half-width ASCII punctuation mode (default: `"Ctrl+."`).
    pub toggle_ascii_punct: String,
    pub undo_window_ms: u64,
}

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self {
            undo_flip: "Alt+Backspace".to_string(),
            toggle_candidate_lang: "Tab".to_string(),
            commit_raw_english: "Return".to_string(),
            toggle_ascii_punct: "Ctrl+.".to_string(),
            undo_window_ms: 10_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextConfig {
    pub terminal_apps: Vec<String>,
    pub editor_apps: Vec<String>,
    pub markdown_apps: Vec<String>,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            terminal_apps: vec![
                "kitty",
                "alacritty",
                "foot",
                "ghostty",
                "wezterm",
                "konsole",
                "gnome-terminal",
                "windowsterminal.exe",
                "xterm",
                "tmux",
                "st",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            editor_apps: vec![
                "code",
                "cursor",
                "zed",
                "nvim",
                "neovim",
                "vim",
                "helix",
                "sublime",
                "jetbrains",
                "idea",
                "clion",
                "rustrover",
                "pycharm",
                "goland",
                "emacs",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            markdown_apps: vec!["obsidian", "typora", "logseq", "notion"]
                .into_iter()
                .map(String::from)
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmStrategy {
    Rerank,
    Rewrite,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrivacyConfig {
    pub cloud_deny_apps: Vec<String>,
    pub allow_lan_for_denied_apps: bool,
    pub block_secret_patterns: bool,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            cloud_deny_apps: vec![
                "keepassxc",
                "1password",
                "bitwarden",
                "kitty",
                "alacritty",
                "foot",
                "ghostty",
                "wezterm",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            allow_lan_for_denied_apps: false,
            block_secret_patterns: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmProfile {
    pub kind: LlmProviderKind,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub is_local: bool,
    #[serde(default = "default_profile_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_profile_timeout_ms() -> u64 {
    600
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SemanticVerifierConfig {
    pub enabled: bool,
    /// Profile name from `[llm.profiles.*]` dedicated to async high-intelligence semantic checks.
    pub profile: String,
    /// `"suggest"` (轻提示一键采纳) or `"auto_apply"` (停顿无感回改).
    pub apply_mode: SemanticApplyMode,
    /// Idle pause after committing a word/clause before calling the semantic verifier (ms).
    pub idle_ms: u64,
    /// Maximum recent context characters sent in the sliding semantic window.
    pub window_chars: usize,
    /// Maximum recent committed tokens exposed as editable targets (1..=5).
    pub max_editable_tokens: usize,
    /// Shortcut to accept a pending semantic suggestion (default: `"Alt+Return"`).
    pub accept_shortcut: String,
    /// Soft daily cap on cloud semantic requests (0 = unlimited).
    pub daily_max_requests: u32,
    /// Soft daily cap on estimated cloud USD spend (0.0 = unlimited).
    pub daily_max_cost_usd: f64,
}

impl Default for SemanticVerifierConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            profile: "openrouter".to_string(),
            apply_mode: SemanticApplyMode::Suggest,
            idle_ms: 700,
            window_chars: 200,
            max_editable_tokens: 3,
            accept_shortcut: "Alt+Return".to_string(),
            daily_max_requests: 1500,
            daily_max_cost_usd: 0.50,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmConfig {
    pub active_profile: String,
    pub strategy: LlmStrategy,
    pub debounce_ms: u64,
    pub timeout_ms: u64,
    pub max_context_chars: usize,
    pub privacy: PrivacyConfig,
    pub semantic_verifier: SemanticVerifierConfig,
    pub managed_local: ManagedLocalConfig,
    pub profiles: HashMap<String, LlmProfile>,
}

impl Default for LlmConfig {
    fn default() -> Self {
        let mut profiles = HashMap::new();
        profiles.insert(
            "local_llamacpp".to_string(),
            LlmProfile {
                kind: LlmProviderKind::LocalLlamaCpp,
                base_url: "http://127.0.0.1:8080/v1".to_string(),
                model: "qwen2.5-0.5b-instruct".to_string(),
                api_key: None,
                api_key_env: None,
                is_local: true,
                timeout_ms: 250,
            },
        );
        profiles.insert(
            "remote_ollama".to_string(),
            LlmProfile {
                kind: LlmProviderKind::Ollama,
                base_url: "http://192.168.1.100:11434".to_string(),
                model: "qwen2.5:1.5b".to_string(),
                api_key: None,
                api_key_env: None,
                is_local: false,
                timeout_ms: 800,
            },
        );
        profiles.insert(
            "openrouter".to_string(),
            LlmProfile {
                kind: LlmProviderKind::OpenAiCompat,
                base_url: "https://openrouter.ai/api/v1".to_string(),
                model: "qwen/qwen-2.5-7b-instruct".to_string(),
                api_key: None,
                api_key_env: Some("OPENROUTER_API_KEY".to_string()),
                is_local: false,
                timeout_ms: 2500,
            },
        );
        Self {
            active_profile: "disabled".to_string(),
            strategy: LlmStrategy::Rerank,
            debounce_ms: 90,
            timeout_ms: 600,
            max_context_chars: 160,
            privacy: PrivacyConfig::default(),
            semantic_verifier: SemanticVerifierConfig::default(),
            managed_local: ManagedLocalConfig::default(),
            profiles,
        }
    }
}

fn read_settings<T: serde::de::DeserializeOwned + Default>(path: Option<&Path>) -> Result<T> {
    let Some(path) = path
        .map(Path::to_owned)
        .or_else(ZetaConfig::default_config_path)
    else {
        return Ok(T::default());
    };
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
        Err(err) => return Err(err).with_context(|| format!("reading config {}", path.display())),
    };
    toml::from_str(&raw).with_context(|| format!("parsing config {}", path.display()))
}

/// Only the daemon validates the full configuration. An invalid profile must
/// not prevent clients from contacting the running daemon to repair it.
pub fn load_socket_path(path: Option<&Path>) -> Result<PathBuf> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Endpoint {
        general: General,
    }
    #[derive(Default, Deserialize)]
    struct General {
        socket_path: Option<PathBuf>,
    }
    let endpoint: Endpoint = read_settings(path)?;
    Ok(endpoint
        .general
        .socket_path
        .unwrap_or_else(default_socket_path))
}

fn default_socket_path() -> PathBuf {
    #[cfg(unix)]
    {
        if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
            return PathBuf::from(runtime).join("zeta.sock");
        }
        std::env::temp_dir().join("zeta.sock")
    }
    #[cfg(windows)]
    {
        let suffix = std::env::var("USERNAME")
            .ok()
            .map(|u| {
                u.chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());
        match suffix {
            Some(user) => PathBuf::from(format!(r"\\.\pipe\zeta-daemon-{user}")),
            None => PathBuf::from(r"\\.\pipe\zeta-daemon"),
        }
    }
}

impl ZetaConfig {
    pub fn default_config_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("zeta/config.toml"))
    }

    pub fn load_or_default(path: Option<&Path>) -> Result<Self> {
        let mut config: Self = read_settings(path)?;
        if let (Some(binaries), Some(downloads)) =
            (asset_paths::binary_dir(), asset_paths::install_dir())
        {
            config.visit_asset_paths(|path| {
                asset_paths::map_settings_path(path, &binaries, &downloads, false)
            });
            // Older copies saved the absolute path of the bundled dictionary.
            // Recover it only when the previous installation is gone.
            let shared = &mut config.general.rime_shared_data_dir;
            if config.general.rime_schema == "rime_ice"
                && shared.ends_with("Zeta/rime-data")
                && !shared.exists()
                && binaries.join("rime-data/rime_ice.schema.yaml").is_file()
            {
                *shared = binaries.join("rime-data");
            }
        }
        config.validate()?;
        Ok(config)
    }

    // Resolve managed relative paths against the install directory even when
    // launched from a shortcut, a different working directory or another drive.
    fn visit_asset_paths(&mut self, visit: impl Fn(&mut PathBuf)) {
        let general = &mut self.general;
        let local = &mut self.llm.managed_local;
        for path in [
            Some(&mut general.rime_shared_data_dir),
            general.rime_user_data_dir.as_mut(),
            local.model_path.as_mut(),
            local.server_bin.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            visit(path);
        }
    }

    /// Validates shortcut syntax and profile references before applying or hot-reloading.
    pub fn validate(&self) -> Result<()> {
        self.voice.validate()?;
        if self.voice.enabled {
            for shortcut in [
                &self.shortcuts.undo_flip,
                &self.shortcuts.toggle_candidate_lang,
                &self.shortcuts.commit_raw_english,
                &self.shortcuts.toggle_ascii_punct,
                &self.llm.semantic_verifier.accept_shortcut,
            ] {
                if self.voice.hotkey.conflicts_with(shortcut) {
                    anyhow::bail!("录音快捷键与输入法快捷键 {shortcut} 冲突，请换一个按键");
                }
            }
        }
        KeyCombo::parse(&self.shortcuts.undo_flip).with_context(|| {
            format!("invalid shortcuts.undo_flip '{}'", self.shortcuts.undo_flip)
        })?;
        KeyCombo::parse(&self.shortcuts.toggle_candidate_lang).with_context(|| {
            format!(
                "invalid shortcuts.toggle_candidate_lang '{}'",
                self.shortcuts.toggle_candidate_lang
            )
        })?;
        KeyCombo::parse(&self.shortcuts.commit_raw_english).with_context(|| {
            format!(
                "invalid shortcuts.commit_raw_english '{}'",
                self.shortcuts.commit_raw_english
            )
        })?;
        KeyCombo::parse(&self.shortcuts.toggle_ascii_punct).with_context(|| {
            format!(
                "invalid shortcuts.toggle_ascii_punct '{}'",
                self.shortcuts.toggle_ascii_punct
            )
        })?;
        KeyCombo::parse(&self.llm.semantic_verifier.accept_shortcut).with_context(|| {
            format!(
                "invalid llm.semantic_verifier.accept_shortcut '{}'",
                self.llm.semantic_verifier.accept_shortcut
            )
        })?;
        if self.llm.active_profile != "disabled"
            && self.llm.active_profile != "managed_local"
            && !self.llm.profiles.contains_key(&self.llm.active_profile)
        {
            anyhow::bail!(
                "llm.active_profile '{}' not found in [llm.profiles]",
                self.llm.active_profile
            );
        }
        if self.llm.semantic_verifier.enabled
            && self.llm.semantic_verifier.profile != "disabled"
            && !self
                .llm
                .profiles
                .contains_key(&self.llm.semantic_verifier.profile)
        {
            anyhow::bail!(
                "llm.semantic_verifier.profile '{}' not found in [llm.profiles]",
                self.llm.semantic_verifier.profile
            );
        }
        Ok(())
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating config dir {}", parent.display()))?;
        }
        let body = if let (Some(binaries), Some(downloads)) =
            (asset_paths::binary_dir(), asset_paths::install_dir())
        {
            let mut portable = self.clone();
            portable.visit_asset_paths(|path| {
                asset_paths::map_settings_path(path, &binaries, &downloads, true)
            });
            toml::to_string_pretty(&portable)
        } else {
            toml::to_string_pretty(self)
        }
        .context("serializing ZetaConfig to TOML")?;
        // The configuration may include API keys. Create it private from the first byte.
        use std::io::Write;
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(body.as_bytes())?;
        tmp.persist(path)
            .with_context(|| format!("atomically saving config {}", path.display()))?;
        Ok(())
    }

    pub fn resolved_stats_path(&self) -> PathBuf {
        if let Some(data_dir) = dirs::data_local_dir() {
            return data_dir.join("zeta").join("stats.json");
        }
        std::env::temp_dir().join("zeta-stats.json")
    }

    pub fn resolved_socket_path(&self) -> PathBuf {
        self.general
            .socket_path
            .clone()
            .unwrap_or_else(default_socket_path)
    }

    pub fn resolved_memory_db_path(&self) -> PathBuf {
        if let Some(ref p) = self.general.memory_db_path {
            return p.clone();
        }
        if let Some(data_dir) = dirs::data_local_dir() {
            return data_dir.join("zeta").join("memory.db");
        }
        std::env::temp_dir().join("zeta-memory.db")
    }

    pub fn resolved_user_words_path(&self) -> PathBuf {
        if let Some(ref p) = self.lexicon.user_words_path {
            return p.clone();
        }
        if let Some(cfg_dir) = dirs::config_dir() {
            return cfg_dir.join("zeta").join("user_words.txt");
        }
        std::env::temp_dir().join("zeta-user-words.txt")
    }

    pub fn resolved_rime_user_dir(&self) -> PathBuf {
        if let Some(ref p) = self.general.rime_user_data_dir {
            return p.clone();
        }
        if let Some(data_dir) = dirs::data_local_dir() {
            return data_dir.join("zeta").join("rime-user");
        }
        std::env::temp_dir().join("zeta-rime-user")
    }
}

/// Locates a companion Zeta executable (e.g. `zeta-gui`, `zeta-wayland`, `zeta-daemon`)
/// using a consistent package-friendly order:
/// 1. Same directory as the currently running executable (`/usr/bin`, Windows install dir, etc.)
/// 2. `PATH`
/// 3. `~/.local/bin` (user tarball install)
pub fn find_companion_binary(name: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) && !name.ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            candidates.push(dir.join(&exe_name));
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            candidates.push(dir.join(&exe_name));
        }
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".local").join("bin").join(&exe_name));
    }
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_learning_defaults_on_and_respects_explicit_opt_out() {
        assert!(ZetaConfig::default().general.rime_manual_learning);
        let existing: ZetaConfig = toml::from_str("[general]\nrime_schema = 'rime_ice'").unwrap();
        assert!(existing.general.rime_manual_learning);
        let disabled: ZetaConfig =
            toml::from_str("[general]\nrime_manual_learning = false").unwrap();
        assert!(!disabled.general.rime_manual_learning);
    }

    #[test]
    fn parse_default_undo_shortcut() {
        let combo = KeyCombo::parse("Alt+Backspace").unwrap();
        let ev = KeyEvent::special(
            keysym::BACKSPACE,
            KeyModifiers {
                alt: true,
                ..Default::default()
            },
        );
        assert!(combo.matches(&ev));
        assert!(!combo.matches(&KeyEvent::special(keysym::BACKSPACE, KeyModifiers::none())));
    }

    #[test]
    fn parse_custom_shortcut() {
        let combo = KeyCombo::parse("Ctrl+Shift+U").unwrap();
        let ev = KeyEvent::special(
            'u' as u32,
            KeyModifiers {
                ctrl: true,
                shift: true,
                ..Default::default()
            },
        );
        assert!(combo.matches(&ev));
    }

    #[test]
    fn parse_toggle_ascii_punct_shortcut() {
        let dot_combo = KeyCombo::parse("Ctrl+.").unwrap();
        let period_combo = KeyCombo::parse("Ctrl+period").unwrap();
        let ev = KeyEvent::special(
            '.' as u32,
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        assert!(dot_combo.matches(&ev));
        assert!(period_combo.matches(&ev));
        assert!(!dot_combo.matches(&KeyEvent::from_char('.')));
    }
}
