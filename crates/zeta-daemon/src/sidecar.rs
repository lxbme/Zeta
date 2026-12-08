use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::Client;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use zeta_core::{
    DownloadMirror, LlmProfile, LlmProviderKind, ManagedLocalConfig, builtin_model_catalog,
    default_models_dir, find_llama_server_bin, resolve_model_file,
};
use zeta_protocol::{DownloadProgressDto, SidecarState};

struct SidecarInner {
    child: Option<Child>,
    state: SidecarState,
    port: Option<u16>,
    active_model_path: Option<PathBuf>,
    last_used: Instant,
    last_error: Option<String>,
}

/// Manages an optional self-hosted `llama-server` child process for zero-setup Windows/macOS/Linux users.
/// Completely inactive unless `llm.active_profile == "managed_local"`.
pub struct ManagedLlamaSidecar {
    inner: Mutex<SidecarInner>,
    download: Mutex<Option<DownloadProgressDto>>,
    http: Client,
}

impl ManagedLlamaSidecar {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(SidecarInner {
                child: None,
                state: SidecarState::Stopped,
                port: None,
                active_model_path: None,
                last_used: Instant::now(),
                last_error: None,
            }),
            download: Mutex::new(None),
            http: Client::builder()
                .timeout(Duration::from_secs(300))
                .build()
                .expect("reqwest client"),
        }
    }

    /// Synchronizes sidecar lifecycle with current config:
    /// - If `enabled == false` (user selected Ollama / OpenRouter / Disabled), cleanly stops any running sidecar.
    /// - If `enabled == true`, verifies binary + GGUF model and starts `llama-server` on localhost.
    /// Returns a synthesized `LlmProfile` pointing at the running sidecar if ready.
    pub async fn sync_with_config(
        &self,
        enabled: bool,
        cfg: &ManagedLocalConfig,
    ) -> Option<LlmProfile> {
        if !enabled {
            self.stop().await;
            return None;
        }
        self.ensure_running(cfg).await
    }

    pub async fn ensure_running(&self, cfg: &ManagedLocalConfig) -> Option<LlmProfile> {
        let Some(bin) = find_llama_server_bin(cfg) else {
            let mut g = self.inner.lock().await;
            g.state = SidecarState::MissingBinary;
            g.last_error = Some(
                "llama-server binary not found (install llama.cpp or place llama-server in ~/.local/share/zeta/bin/)"
                    .into(),
            );
            return None;
        };
        let Some(model_path) = resolve_model_file(cfg) else {
            let mut g = self.inner.lock().await;
            g.state = SidecarState::MissingModel;
            g.last_error = Some(format!("unknown catalog model '{}'", cfg.model_id));
            return None;
        };
        if !model_path.exists() {
            let mut g = self.inner.lock().await;
            g.state = SidecarState::MissingModel;
            g.last_error = Some(format!(
                "GGUF model not downloaded yet ({})",
                model_path.display()
            ));
            return None;
        }

        // Check if already running with the same model
        {
            let mut g = self.inner.lock().await;
            let same_model = g.active_model_path.as_deref() == Some(model_path.as_path());
            let existing_port = g.port;
            if let Some(mut child) = g.child.take() {
                if matches!(child.try_wait(), Ok(None)) && same_model && existing_port.is_some() {
                    g.child = Some(child);
                    g.last_used = Instant::now();
                    g.state = SidecarState::Running;
                    return Some(make_sidecar_profile(existing_port.unwrap(), &cfg.model_id));
                }
                let _ = child.kill().await;
                g.port = None;
            }
            g.state = SidecarState::Starting;
            g.last_error = None;
        }

        let port = if cfg.port != 0 {
            cfg.port
        } else {
            pick_free_local_port().unwrap_or(18421)
        };

        let mut cmd = Command::new(&bin);
        if let Some(bin_dir) = bin.parent() {
            cmd.current_dir(bin_dir);
            #[cfg(target_os = "linux")]
            {
                let mut val = bin_dir.as_os_str().to_os_string();
                if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH") {
                    if !existing.is_empty() {
                        val.push(":");
                        val.push(existing);
                    }
                }
                cmd.env("LD_LIBRARY_PATH", val);
            }
            #[cfg(target_os = "macos")]
            {
                let mut val = bin_dir.as_os_str().to_os_string();
                if let Some(existing) = std::env::var_os("DYLD_LIBRARY_PATH") {
                    if !existing.is_empty() {
                        val.push(":");
                        val.push(existing);
                    }
                }
                cmd.env("DYLD_LIBRARY_PATH", val);
            }
            #[cfg(windows)]
            {
                let mut val = bin_dir.as_os_str().to_os_string();
                if let Some(existing) = std::env::var_os("PATH") {
                    if !existing.is_empty() {
                        val.push(";");
                        val.push(existing);
                    }
                }
                cmd.env("PATH", val);
            }
        }
        cmd.arg("--model")
            .arg(&model_path)
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("--ctx-size")
            .arg("1024")
            .arg("--n-gpu-layers")
            .arg(cfg.gpu_layers.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        match cmd.spawn() {
            Ok(child) => {
                tracing::info!(
                    bin = %bin.display(),
                    model = %model_path.display(),
                    port,
                    "spawned managed llama-server sidecar"
                );
                {
                    let mut g = self.inner.lock().await;
                    g.child = Some(child);
                    g.port = Some(port);
                    g.active_model_path = Some(model_path);
                    g.last_used = Instant::now();
                    g.state = SidecarState::Running;
                    g.last_error = None;
                }
                Some(make_sidecar_profile(port, &cfg.model_id))
            }
            Err(e) => {
                tracing::warn!(error = %e, "failed to spawn llama-server sidecar");
                let mut g = self.inner.lock().await;
                g.state = SidecarState::Error;
                g.last_error = Some(format!("spawn failed: {e}"));
                None
            }
        }
    }

    pub async fn mark_used(&self) {
        let mut g = self.inner.lock().await;
        g.last_used = Instant::now();
    }

    /// Unloads idle sidecar to free laptop VRAM/RAM when no typing happened for `idle_sleep_secs`.
    pub async fn maybe_sleep_if_idle(&self, idle_sleep_secs: u64) {
        if idle_sleep_secs == 0 {
            return;
        }
        let mut g = self.inner.lock().await;
        if g.child.is_some() && g.last_used.elapsed() >= Duration::from_secs(idle_sleep_secs) {
            if let Some(mut child) = g.child.take() {
                let _ = child.kill().await;
            }
            g.port = None;
            g.state = SidecarState::Sleeping;
            tracing::info!(
                idle_sleep_secs,
                "put managed llama-server sidecar to sleep to save RAM/battery"
            );
        }
    }

    pub async fn stop(&self) {
        let mut g = self.inner.lock().await;
        if let Some(mut child) = g.child.take() {
            let _ = child.kill().await;
            tracing::info!("stopped managed llama-server sidecar");
        }
        g.port = None;
        g.active_model_path = None;
        g.state = SidecarState::Stopped;
        g.last_error = None;
    }

    pub async fn status(&self) -> (SidecarState, Option<u16>, Option<String>) {
        let mut g = self.inner.lock().await;
        if let Some(ref mut child) = g.child {
            if let Ok(Some(exit)) = child.try_wait() {
                g.child = None;
                g.port = None;
                g.state = SidecarState::Error;
                g.last_error = Some(format!("llama-server exited unexpectedly ({exit})"));
            }
        }
        (g.state, g.port, g.last_error.clone())
    }

    pub async fn active_download(&self) -> Option<DownloadProgressDto> {
        self.download.lock().await.clone()
    }

    /// Starts an asynchronous resumable GGUF download from HuggingFace or domestic `hf-mirror.com`
    /// without blocking typing or daemon RPCs.
    pub async fn start_download(
        self: &Arc<Self>,
        model_id: &str,
        mirror: DownloadMirror,
    ) -> anyhow::Result<String> {
        let entry = builtin_model_catalog()
            .into_iter()
            .find(|m| m.id == model_id)
            .ok_or_else(|| anyhow::anyhow!("unknown model_id '{model_id}'"))?;

        {
            let guard = self.download.lock().await;
            if let Some(ref cur) = *guard {
                if cur.status == "downloading" {
                    anyhow::bail!("a download is already in progress ({})", cur.model_id);
                }
            }
        }

        let url = entry.download_url(mirror);
        let dest_dir = default_models_dir();
        std::fs::create_dir_all(&dest_dir)?;
        let final_path = dest_dir.join(&entry.filename);
        let part_path = dest_dir.join(format!("{}.part", entry.filename));

        {
            let mut guard = self.download.lock().await;
            *guard = Some(DownloadProgressDto {
                model_id: entry.id.clone(),
                downloaded_bytes: 0,
                total_bytes: entry.size_mb * 1024 * 1024,
                status: "downloading".into(),
                error: None,
            });
        }

        let me = self.clone();
        let url_clone = url.clone();
        let mid = entry.id.clone();
        tokio::spawn(async move {
            let res = me
                .run_download_task(&mid, &url_clone, &part_path, &final_path)
                .await;
            if let Err(e) = res {
                let mut guard = me.download.lock().await;
                if let Some(ref mut dp) = *guard {
                    dp.status = "failed".into();
                    dp.error = Some(format!("{e:#}"));
                }
                tracing::warn!(model = %mid, error = %e, "GGUF model download failed");
            }
        });

        Ok(url)
    }

    async fn run_download_task(
        &self,
        model_id: &str,
        url: &str,
        part_path: &PathBuf,
        final_path: &PathBuf,
    ) -> anyhow::Result<()> {
        let existing_len = std::fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
        let mut req = self.http.get(url);
        if existing_len > 0 {
            req = req.header("Range", format!("bytes={existing_len}-"));
        }
        let mut resp = req.send().await?.error_for_status()?;
        let is_resumed = resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        let content_len = resp.content_length().unwrap_or(0);
        let total = if is_resumed {
            existing_len + content_len
        } else {
            content_len
        };

        let mut file = if is_resumed {
            tokio::fs::OpenOptions::new()
                .append(true)
                .open(part_path)
                .await?
        } else {
            tokio::fs::File::create(part_path).await?
        };
        let mut downloaded = if is_resumed { existing_len } else { 0 };

        while let Some(chunk) = resp.chunk().await? {
            file.write_all(&chunk).await?;
            downloaded += chunk.len() as u64;
            let mut guard = self.download.lock().await;
            if let Some(ref mut dp) = *guard {
                dp.downloaded_bytes = downloaded;
                if total > 0 {
                    dp.total_bytes = total;
                }
            }
        }
        file.flush().await?;
        drop(file);

        tokio::fs::rename(part_path, final_path).await?;
        let mut guard = self.download.lock().await;
        if let Some(ref mut dp) = *guard {
            dp.downloaded_bytes = downloaded;
            dp.total_bytes = downloaded;
            dp.status = "completed".into();
            dp.error = None;
        }
        tracing::info!(model = %model_id, path = %final_path.display(), bytes = downloaded, "completed GGUF model download");
        Ok(())
    }
}

fn make_sidecar_profile(port: u16, model_id: &str) -> LlmProfile {
    LlmProfile {
        kind: LlmProviderKind::LocalLlamaCpp,
        base_url: format!("http://127.0.0.1:{port}/v1"),
        model: model_id.to_string(),
        api_key: None,
        api_key_env: None,
        is_local: true,
        timeout_ms: 400,
    }
}

fn pick_free_local_port() -> Option<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    Some(listener.local_addr().ok()?.port())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sidecar_disabled_stays_stopped_and_missing_binary_reports_cleanly() {
        let sc = ManagedLlamaSidecar::new();
        let cfg = ManagedLocalConfig {
            server_bin: Some(PathBuf::from("/nonexistent/llama-server-missing")),
            ..Default::default()
        };
        assert!(sc.sync_with_config(false, &cfg).await.is_none());
        assert_eq!(sc.status().await.0, SidecarState::Stopped);

        // When enabled without binary, fails gracefully without panicking
        let _ = sc.sync_with_config(true, &cfg).await;
        let st = sc.status().await.0;
        assert!(matches!(
            st,
            SidecarState::MissingBinary | SidecarState::MissingModel
        ));
    }
}
