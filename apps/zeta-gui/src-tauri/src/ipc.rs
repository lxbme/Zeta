use std::time::Duration;

use zeta_core::ZetaConfig;
use zeta_protocol::ipc::sync_roundtrip;
use zeta_protocol::{DaemonRequest, DaemonResponse};

/// Thin synchronous NDJSON IPC call from the Tauri v2 control center to `zeta-daemon`.
/// Uses Unix Domain Socket on Linux/macOS and Named Pipe on Windows via `zeta_protocol::ipc`.
pub fn call_daemon(req: &DaemonRequest) -> Result<DaemonResponse, String> {
    let cfg = ZetaConfig::load_or_default(None).map_err(|e| format!("config error: {e}"))?;
    let endpoint = cfg.resolved_socket_path();

    sync_roundtrip(
        &endpoint,
        req,
        Some(Duration::from_secs(6)),
        Some(Duration::from_secs(3)),
    )
    .map_err(|e| format!("无法连接 zeta-daemon ({}): {e}", endpoint.display()))
}
