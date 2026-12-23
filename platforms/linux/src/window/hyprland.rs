use std::path::PathBuf;
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::RwLock;
use zeta_types::WindowInfo;

fn find_hypr_socket(filename: &str) -> Option<PathBuf> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
        let p = PathBuf::from(runtime)
            .join("hypr")
            .join(&sig)
            .join(filename);
        if p.exists() {
            return Some(p);
        }
    }
    let fallback = PathBuf::from("/tmp/hypr").join(&sig).join(filename);
    if fallback.exists() {
        return Some(fallback);
    }
    None
}

async fn query_initial_active_window() -> Option<WindowInfo> {
    let sock = find_hypr_socket(".socket.sock")?;
    let mut stream = UnixStream::connect(sock).await.ok()?;
    stream.write_all(b"j/activewindow").await.ok()?;
    stream.shutdown().await.ok()?;
    let mut buf = String::new();
    stream.read_to_string(&mut buf).await.ok()?;
    let val: serde_json::Value = serde_json::from_str(&buf).ok()?;
    let class = val.get("class")?.as_str().unwrap_or_default().to_string();
    let title = val.get("title")?.as_str().unwrap_or_default().to_string();
    Some(WindowInfo {
        app_class: class,
        app_title: title,
    })
}

/// Spawns a background listener on Hyprland's IPC event socket (`.socket2.sock`)
/// to keep `active_window` updated with <1ms latency and zero polling.
pub fn spawn_hyprland_watcher(active_window: Arc<RwLock<WindowInfo>>) {
    tokio::spawn(async move {
        if let Some(win) = query_initial_active_window().await {
            tracing::info!(
                class = %win.app_class,
                title = %win.app_title,
                "initial Hyprland active window"
            );
            *active_window.write().await = win;
        }

        let Some(sock_path) = find_hypr_socket(".socket2.sock") else {
            tracing::debug!("Hyprland IPC socket2 not found; relying on frontend app metadata");
            return;
        };

        tracing::info!(socket = %sock_path.display(), "connected Hyprland window watcher");
        loop {
            match UnixStream::connect(&sock_path).await {
                Ok(stream) => {
                    let mut lines = BufReader::new(stream).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Some(rest) = line.strip_prefix("activewindow>>") {
                            let (class, title) = rest.split_once(',').unwrap_or((rest, ""));
                            let mut guard = active_window.write().await;
                            guard.app_class = class.to_string();
                            guard.app_title = title.to_string();
                        }
                    }
                }
                Err(e) => {
                    tracing::debug!(error = %e, "Hyprland socket2 reconnect pending");
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    });
}
