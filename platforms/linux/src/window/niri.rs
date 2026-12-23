use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::RwLock;
use zeta_types::WindowInfo;

fn niri_socket_path() -> Option<PathBuf> {
    std::env::var_os("NIRI_SOCKET")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[derive(Default)]
pub struct NiriWindowState {
    windows: HashMap<u64, WindowInfo>,
    focused_id: Option<u64>,
}

impl NiriWindowState {
    /// Applies a single JSON event line from Niri's `EventStream` and returns the updated
    /// active `WindowInfo` whenever the focused window or its title/app_id changed.
    pub fn apply_event(&mut self, val: &serde_json::Value) -> Option<WindowInfo> {
        if let Some(ev) = val.get("WindowsChanged") {
            self.windows.clear();
            self.focused_id = None;
            if let Some(arr) = ev.get("windows").and_then(|v| v.as_array()) {
                for w in arr {
                    if let Some((id, info, is_focused)) = parse_niri_window(w) {
                        self.windows.insert(id, info);
                        if is_focused {
                            self.focused_id = Some(id);
                        }
                    }
                }
            }
            return self
                .focused_id
                .and_then(|id| self.windows.get(&id).cloned())
                .or_else(|| Some(WindowInfo::default()));
        }

        if let Some(ev) = val.get("WindowOpenedOrChanged") {
            if let Some(w) = ev.get("window") {
                if let Some((id, info, is_focused)) = parse_niri_window(w) {
                    self.windows.insert(id, info.clone());
                    if is_focused {
                        self.focused_id = Some(id);
                        return Some(info);
                    } else if self.focused_id == Some(id) {
                        return Some(info);
                    }
                }
            }
            return None;
        }

        if let Some(ev) = val.get("WindowClosed") {
            if let Some(id) = ev.get("id").and_then(|v| v.as_u64()) {
                self.windows.remove(&id);
                if self.focused_id == Some(id) {
                    self.focused_id = None;
                    return Some(WindowInfo::default());
                }
            }
            return None;
        }

        if let Some(ev) = val.get("WindowFocusChanged") {
            self.focused_id = ev.get("id").and_then(|v| v.as_u64());
            return match self.focused_id {
                Some(id) => self.windows.get(&id).cloned(),
                None => Some(WindowInfo::default()),
            };
        }

        None
    }
}

fn parse_niri_window(w: &serde_json::Value) -> Option<(u64, WindowInfo, bool)> {
    let id = w.get("id")?.as_u64()?;
    let app_class = w
        .get("app_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let app_title = w
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let is_focused = w
        .get("is_focused")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Some((
        id,
        WindowInfo {
            app_class,
            app_title,
        },
        is_focused,
    ))
}

/// Spawns a background listener on Niri's IPC socket (`NIRI_SOCKET`) using `"EventStream"`.
pub fn spawn_niri_watcher(active_window: Arc<RwLock<WindowInfo>>) {
    tokio::spawn(async move {
        let Some(sock) = niri_socket_path() else {
            tracing::debug!("NIRI_SOCKET not set; skipping Niri window watcher");
            return;
        };

        loop {
            match UnixStream::connect(&sock).await {
                Ok(mut stream) => {
                    if stream.write_all(b"\"EventStream\"\n").await.is_ok()
                        && stream.flush().await.is_ok()
                    {
                        tracing::info!(socket = %sock.display(), "connected Niri window watcher");
                        let mut lines = BufReader::new(stream).lines();
                        let mut tracker = NiriWindowState::default();
                        while let Ok(Some(line)) = lines.next_line().await {
                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                                if let Some(win) = tracker.apply_event(&val) {
                                    *active_window.write().await = win;
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::debug!(error = %e, "Niri IPC reconnect pending");
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_niri_event_stream_focus_and_title_updates() {
        let mut st = NiriWindowState::default();

        let init: serde_json::Value = serde_json::json!({
            "WindowsChanged": {
                "windows": [
                    { "id": 1, "app_id": "foot", "title": "zsh", "is_focused": true },
                    { "id": 2, "app_id": "code", "title": "main.rs - VSCode", "is_focused": false }
                ]
            }
        });
        let w1 = st.apply_event(&init).expect("initial focused");
        assert_eq!(w1.app_class, "foot");
        assert_eq!(w1.app_title, "zsh");

        let focus: serde_json::Value = serde_json::json!({
            "WindowFocusChanged": { "id": 2 }
        });
        let w2 = st.apply_event(&focus).expect("focus changed");
        assert_eq!(w2.app_class, "code");
        assert_eq!(w2.app_title, "main.rs - VSCode");

        let retitled: serde_json::Value = serde_json::json!({
            "WindowOpenedOrChanged": {
                "window": { "id": 2, "app_id": "code", "title": "README.md - VSCode", "is_focused": true }
            }
        });
        let w3 = st.apply_event(&retitled).expect("title updated");
        assert_eq!(w3.app_title, "README.md - VSCode");
    }
}
