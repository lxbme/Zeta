use std::path::PathBuf;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::RwLock;
use zeta_types::WindowInfo;

const I3_IPC_MAGIC: &[u8; 6] = b"i3-ipc";
const MSG_SUBSCRIBE: u32 = 2;
const MSG_GET_TREE: u32 = 4;
const EVENT_WINDOW: u32 = 0x8000_0003;

fn sway_socket_path() -> Option<PathBuf> {
    std::env::var_os("SWAYSOCK")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

async fn write_ipc_msg(
    stream: &mut UnixStream,
    msg_type: u32,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut header = [0u8; 14];
    header[..6].copy_from_slice(I3_IPC_MAGIC);
    header[6..10].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    header[10..14].copy_from_slice(&msg_type.to_le_bytes());
    stream.write_all(&header).await?;
    if !payload.is_empty() {
        stream.write_all(payload).await?;
    }
    stream.flush().await
}

async fn read_ipc_msg(stream: &mut UnixStream) -> std::io::Result<(u32, Vec<u8>)> {
    let mut header = [0u8; 14];
    stream.read_exact(&mut header).await?;
    if &header[..6] != I3_IPC_MAGIC {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid Sway/i3 IPC magic",
        ));
    }
    let len = u32::from_le_bytes([header[6], header[7], header[8], header[9]]) as usize;
    let msg_type = u32::from_le_bytes([header[10], header[11], header[12], header[13]]);
    // Guard against corrupted frames (> 16 MiB)
    if len > 16 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Sway IPC frame too large",
        ));
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut payload).await?;
    }
    Ok((msg_type, payload))
}

fn extract_container_window(container: &serde_json::Value) -> WindowInfo {
    let app_id = container
        .get("app_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            container
                .get("window_properties")
                .and_then(|wp| wp.get("class"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default()
        .to_string();
    let title = container
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    WindowInfo {
        app_class: app_id,
        app_title: title,
    }
}

pub fn parse_sway_tree_focused(tree: &serde_json::Value) -> Option<WindowInfo> {
    if tree.get("focused").and_then(|v| v.as_bool()) == Some(true) {
        let win = extract_container_window(tree);
        if !win.app_class.is_empty() || !win.app_title.is_empty() {
            return Some(win);
        }
    }
    for key in ["nodes", "floating_nodes"] {
        if let Some(children) = tree.get(key).and_then(|v| v.as_array()) {
            for child in children {
                if let Some(found) = parse_sway_tree_focused(child) {
                    return Some(found);
                }
            }
        }
    }
    None
}

pub fn parse_sway_window_event(val: &serde_json::Value) -> Option<WindowInfo> {
    let change = val.get("change").and_then(|v| v.as_str())?;
    let container = val.get("container")?;
    match change {
        "focus" => Some(extract_container_window(container)),
        "title" if container.get("focused").and_then(|v| v.as_bool()) == Some(true) => {
            Some(extract_container_window(container))
        }
        _ => None,
    }
}

async fn query_initial_sway_window(sock: &PathBuf) -> Option<WindowInfo> {
    let mut stream = UnixStream::connect(sock).await.ok()?;
    write_ipc_msg(&mut stream, MSG_GET_TREE, b"").await.ok()?;
    let (msg_type, payload) = read_ipc_msg(&mut stream).await.ok()?;
    if msg_type != MSG_GET_TREE {
        return None;
    }
    let tree: serde_json::Value = serde_json::from_slice(&payload).ok()?;
    parse_sway_tree_focused(&tree)
}

/// Spawns a background listener on Sway's IPC socket (`SWAYSOCK`) for `window` focus/title events.
pub fn spawn_sway_watcher(active_window: Arc<RwLock<WindowInfo>>) {
    tokio::spawn(async move {
        let Some(sock) = sway_socket_path() else {
            tracing::debug!("SWAYSOCK not set; skipping Sway window watcher");
            return;
        };

        if let Some(win) = query_initial_sway_window(&sock).await {
            tracing::info!(
                class = %win.app_class,
                title = %win.app_title,
                "initial Sway active window"
            );
            *active_window.write().await = win;
        }

        loop {
            match UnixStream::connect(&sock).await {
                Ok(mut stream) => {
                    if write_ipc_msg(&mut stream, MSG_SUBSCRIBE, br#"["window"]"#)
                        .await
                        .is_ok()
                    {
                        // Read subscribe ack
                        if read_ipc_msg(&mut stream).await.is_ok() {
                            tracing::info!(socket = %sock.display(), "connected Sway window watcher");
                            while let Ok((msg_type, payload)) = read_ipc_msg(&mut stream).await {
                                if msg_type == EVENT_WINDOW {
                                    if let Ok(val) =
                                        serde_json::from_slice::<serde_json::Value>(&payload)
                                    {
                                        if let Some(win) = parse_sway_window_event(&val) {
                                            *active_window.write().await = win;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::debug!(error = %e, "Sway IPC reconnect pending");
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
    fn parses_sway_tree_and_focus_events() {
        let tree: serde_json::Value = serde_json::json!({
            "name": "root",
            "focused": false,
            "nodes": [{
                "name": "workspace 1",
                "focused": false,
                "nodes": [{
                    "app_id": "kitty",
                    "name": "nvim README.md",
                    "focused": true
                }]
            }]
        });
        let win = parse_sway_tree_focused(&tree).expect("focused window");
        assert_eq!(win.app_class, "kitty");
        assert_eq!(win.app_title, "nvim README.md");

        let ev: serde_json::Value = serde_json::json!({
            "change": "focus",
            "container": {
                "app_id": null,
                "name": "Discord",
                "window_properties": { "class": "discord" }
            }
        });
        let w2 = parse_sway_window_event(&ev).expect("focus event");
        assert_eq!(w2.app_class, "discord");
        assert_eq!(w2.app_title, "Discord");
    }
}
