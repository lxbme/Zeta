use crate::asset_paths;
use std::path::{Path, PathBuf};

pub use crate::{DownloadMirror, ModelCatalogEntry};
use serde::{Deserialize, Serialize};

/// Configuration for the optional self-hosted `llama-server` sidecar managed by `zeta-daemon`.
/// Zero impact when the user chooses external Ollama or offline mode.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ManagedLocalConfig {
    /// Catalog model ID (e.g. `"qwen3-1.7b-q4"`, `"qwen3-0.6b-q4"`, `"qwen2.5-0.5b-q4"`).
    pub model_id: String,
    /// Optional explicit path to a local `.gguf` file (overrides catalog default location).
    pub model_path: Option<PathBuf>,
    /// Optional explicit path to `llama-server` binary (auto-detected from PATH / ~/.local/share/zeta/bin).
    pub server_bin: Option<PathBuf>,
    /// Localhost bind port (`0` = pick a free ephemeral port automatically).
    pub port: u16,
    /// Number of GPU layers to offload (`-1` = auto/all, `0` = CPU only).
    pub gpu_layers: i32,
    /// Idle timeout (seconds) after which the sidecar unloads to save laptop battery/VRAM (`0` = never sleep).
    pub idle_sleep_secs: u64,
    /// Download source mirror for non-technical one-click GGUF downloads.
    pub mirror: DownloadMirror,
}

impl Default for ManagedLocalConfig {
    fn default() -> Self {
        Self {
            model_id: "qwen3-1.7b-q4".to_string(),
            model_path: None,
            server_bin: None,
            port: 0,
            gpu_layers: -1,
            idle_sleep_secs: 900,
            mirror: DownloadMirror::HfMirror,
        }
    }
}

/// Curated GGUF catalog for non-technical Windows / macOS / Linux users.
pub fn builtin_model_catalog() -> Vec<ModelCatalogEntry> {
    // Qwen's Qwen3 GGUF repos publish Q8_0. Keep the existing Q4_K_M
    // filenames and model IDs, using the corresponding Unsloth quantizations.
    vec![
        ModelCatalogEntry {
            id: "qwen3-1.7b-q4".into(),
            display_name: "Qwen3 1.7B (Q4_K_M)".into(),
            filename: "Qwen3-1.7B-Q4_K_M.gguf".into(),
            size_mb: 1056,
            min_ram_gb: 8,
            tier: "standard".into(),
            description: "推荐：Apple Silicon / 独显 / 现代核显，~20-35ms，中英混排极准".into(),
            hf_repo: "unsloth/Qwen3-1.7B-GGUF".into(),
            hf_file: "Qwen3-1.7B-Q4_K_M.gguf".into(),
            recommended: true,
        },
        ModelCatalogEntry {
            id: "qwen3-0.6b-q4".into(),
            display_name: "Qwen3 0.6B (Q4_K_M)".into(),
            filename: "Qwen3-0.6B-Q4_K_M.gguf".into(),
            size_mb: 378,
            min_ram_gb: 4,
            tier: "lite".into(),
            description: "轻量：轻薄本 / 纯 CPU / 核显流畅运行，仅占 ~650MB 内存".into(),
            hf_repo: "unsloth/Qwen3-0.6B-GGUF".into(),
            hf_file: "Qwen3-0.6B-Q4_K_M.gguf".into(),
            recommended: false,
        },
        ModelCatalogEntry {
            id: "qwen2.5-0.5b-q4".into(),
            display_name: "Qwen2.5 0.5B Instruct (Q4_K_M)".into(),
            filename: "qwen2.5-0.5b-instruct-q4_k_m.gguf".into(),
            size_mb: 469,
            min_ram_gb: 4,
            tier: "ultra_lite".into(),
            description: "轻量的纯 CPU 备选模型".into(),
            hf_repo: "Qwen/Qwen2.5-0.5B-Instruct-GGUF".into(),
            hf_file: "qwen2.5-0.5b-instruct-q4_k_m.gguf".into(),
            recommended: false,
        },
    ]
}

pub fn default_models_dir() -> PathBuf {
    asset_paths::destination("models", "zeta-models")
}

pub fn default_llama_runtime_dir() -> PathBuf {
    asset_paths::destination("runtime/llama.cpp", "zeta-llama-runtime")
}

/// Shared by the model catalog and the process that actually loads the GGUF.
pub fn catalog_model_path(entry: &ModelCatalogEntry) -> PathBuf {
    asset_paths::existing_or_default(default_models_dir().join(&entry.filename))
}

pub fn resolve_model_file(cfg: &ManagedLocalConfig) -> Option<PathBuf> {
    if let Some(ref custom) = cfg.model_path {
        return Some(custom.clone());
    }
    let entry = builtin_model_catalog()
        .into_iter()
        .find(|m| m.id == cfg.model_id)?;
    Some(catalog_model_path(&entry))
}

/// Locates `llama-server` binary from explicit config, `~/.local/share/zeta/bin`, `~/.local/bin`, or `PATH`.
pub fn find_llama_server_bin(cfg: &ManagedLocalConfig) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };

    if let Some(ref p) = cfg.server_bin {
        if p.exists() {
            return Some(p.clone());
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    // 1. Zeta-managed prebuilt runtime directory (~/.local/share/zeta/runtime/llama.cpp/)
    candidates.push(asset_paths::existing_or_default(
        default_llama_runtime_dir().join(exe_name),
    ));
    // 2. Legacy/custom local sidecar bin dir (~/.local/share/zeta/bin/)
    if let Some(data) = dirs::data_local_dir() {
        candidates.push(data.join("zeta").join("bin").join(exe_name));
    }
    // 3. Sibling of current executable (bundled install / Windows)
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            candidates.push(dir.join(exe_name));
        }
    }
    // 4. System PATH (e.g. Arch `llama.cpp` package)
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            candidates.push(dir.join(exe_name));
        }
    }
    // 5. User ~/.local/bin fallback
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".local").join("bin").join(exe_name));
    }
    candidates.into_iter().find(|p| is_executable_file(p))
}

fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

/// Detects rough system RAM (GB) so GUI onboarding recommends the best model tier automatically.
pub fn detect_system_ram_gb() -> u32 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
            for line in meminfo.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    if let Some(kb) = rest
                        .split_whitespace()
                        .next()
                        .and_then(|s| s.parse::<u64>().ok())
                    {
                        return ((kb / 1024 / 1024) as u32).max(2);
                    }
                }
            }
        }
    }
    16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn managed_downloads_follow_the_executable_and_not_the_working_directory() {
        let exe = std::env::current_exe().unwrap();
        let root = exe.parent().unwrap();
        assert_eq!(default_models_dir(), root.join("models"));
        assert_eq!(default_llama_runtime_dir(), root.join("runtime/llama.cpp"));
        assert_eq!(crate::config::default_rime_ice_dir(), root.join("rime-ice"));
    }

    #[cfg(windows)]
    #[test]
    fn saving_a_managed_dictionary_does_not_pin_the_drive_letter() {
        use crate::ZetaConfig;
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("settings.toml");
        let exe = std::env::current_exe().unwrap();
        let bundle = exe.parent().unwrap().join("rime-ice/versions/bundle-test");
        let mut cfg = ZetaConfig::default();
        cfg.general.rime_shared_data_dir = bundle.join("shared");
        cfg.general.rime_user_data_dir = Some(bundle.join("user"));
        cfg.llm.managed_local.model_path = Some(tmp.path().join("external.gguf"));
        cfg.llm.managed_local.server_bin =
            Some(default_llama_runtime_dir().join("llama-server.exe"));
        cfg.save_to(&file).unwrap();
        let raw: ZetaConfig = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert!(raw.general.rime_shared_data_dir.is_relative());
        assert!(raw.general.rime_user_data_dir.unwrap().is_relative());
        assert_eq!(
            raw.llm.managed_local.server_bin.unwrap(),
            Path::new("runtime/llama.cpp/llama-server.exe")
        );
        let loaded = ZetaConfig::load_or_default(Some(&file)).unwrap();
        assert_eq!(loaded.general.rime_shared_data_dir, bundle.join("shared"));
        assert_eq!(loaded.resolved_rime_user_dir(), bundle.join("user"));
        assert_eq!(
            loaded.llm.managed_local.server_bin,
            cfg.llm.managed_local.server_bin
        );
        assert_eq!(
            loaded.llm.managed_local.model_path,
            cfg.llm.managed_local.model_path
        );
    }

    #[test]
    fn catalog_points_to_published_q4_files_on_both_sources() {
        let cat = builtin_model_catalog();
        for (id, path) in [
            (
                "qwen3-1.7b-q4",
                "unsloth/Qwen3-1.7B-GGUF/resolve/main/Qwen3-1.7B-Q4_K_M.gguf",
            ),
            (
                "qwen3-0.6b-q4",
                "unsloth/Qwen3-0.6B-GGUF/resolve/main/Qwen3-0.6B-Q4_K_M.gguf",
            ),
            (
                "qwen2.5-0.5b-q4",
                "Qwen/Qwen2.5-0.5B-Instruct-GGUF/resolve/main/qwen2.5-0.5b-instruct-q4_k_m.gguf",
            ),
        ] {
            let model = cat.iter().find(|m| m.id == id).unwrap();
            assert_eq!(
                model.download_url(DownloadMirror::HfMirror),
                format!("https://hf-mirror.com/{path}")
            );
            assert_eq!(
                model.download_url(DownloadMirror::HuggingFace),
                format!("https://huggingface.co/{path}")
            );
        }
    }
}
