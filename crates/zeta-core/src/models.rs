use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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

/// Curated GGUF catalog for non-technical Windows / macOS / Linux users.
pub fn builtin_model_catalog() -> Vec<ModelCatalogEntry> {
    vec![
        ModelCatalogEntry {
            id: "qwen3-1.7b-q4".into(),
            display_name: "Qwen3 1.7B (Q4_K_M)".into(),
            filename: "Qwen3-1.7B-Q4_K_M.gguf".into(),
            size_mb: 1110,
            min_ram_gb: 8,
            tier: "standard".into(),
            description: "推荐：Apple Silicon / 独显 / 现代核显，~20-35ms，中英混排极准".into(),
            hf_repo: "Qwen/Qwen3-1.7B-GGUF".into(),
            hf_file: "Qwen3-1.7B-Q4_K_M.gguf".into(),
            recommended: true,
        },
        ModelCatalogEntry {
            id: "qwen3-0.6b-q4".into(),
            display_name: "Qwen3 0.6B (Q4_K_M)".into(),
            filename: "Qwen3-0.6B-Q4_K_M.gguf".into(),
            size_mb: 462,
            min_ram_gb: 4,
            tier: "lite".into(),
            description: "轻量：轻薄本 / 纯 CPU / 核显流畅运行，仅占 ~650MB 内存".into(),
            hf_repo: "Qwen/Qwen3-0.6B-GGUF".into(),
            hf_file: "Qwen3-0.6B-Q4_K_M.gguf".into(),
            recommended: false,
        },
        ModelCatalogEntry {
            id: "qwen2.5-0.5b-q4".into(),
            display_name: "Qwen2.5 0.5B Instruct (Q4_K_M)".into(),
            filename: "qwen2.5-0.5b-instruct-q4_k_m.gguf".into(),
            size_mb: 398,
            min_ram_gb: 4,
            tier: "ultra_lite".into(),
            description: "极速：超低延迟纯 CPU 兜底模型，体积 <400MB".into(),
            hf_repo: "Qwen/Qwen2.5-0.5B-Instruct-GGUF".into(),
            hf_file: "qwen2.5-0.5b-instruct-q4_k_m.gguf".into(),
            recommended: false,
        },
    ]
}

pub fn default_models_dir() -> PathBuf {
    if let Some(data) = dirs::data_local_dir() {
        return data.join("zeta/models");
    }
    PathBuf::from("/tmp/zeta-models")
}

pub fn resolve_model_file(cfg: &ManagedLocalConfig) -> Option<PathBuf> {
    if let Some(ref custom) = cfg.model_path {
        return Some(custom.clone());
    }
    let entry = builtin_model_catalog()
        .into_iter()
        .find(|m| m.id == cfg.model_id)?;
    Some(default_models_dir().join(entry.filename))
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
    if let Some(data) = dirs::data_local_dir() {
        candidates.push(data.join("zeta/bin").join(exe_name));
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".local/bin").join(exe_name));
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            candidates.push(dir.join(exe_name));
        }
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

    #[test]
    fn catalog_builds_mirror_and_hf_urls() {
        let cat = builtin_model_catalog();
        assert!(cat.len() >= 3);
        let first = &cat[0];
        assert!(first.download_url(DownloadMirror::HfMirror).starts_with("https://hf-mirror.com/"));
        assert!(first.download_url(DownloadMirror::HuggingFace).starts_with("https://huggingface.co/"));
    }
}
