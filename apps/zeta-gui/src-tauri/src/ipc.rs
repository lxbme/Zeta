use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use zeta_core::ZetaConfig;
use zeta_protocol::{DaemonRequest, DaemonResponse};

/// Thin synchronous NDJSON IPC call from the Tauri v2 control center to `zeta-daemon`.
/// Linux/macOS uses Unix Domain Socket; Windows will swap in a Named Pipe transport here.
pub fn call_daemon(req: &DaemonRequest) -> Result<DaemonResponse, String> {
    let cfg = ZetaConfig::load_or_default(None).map_err(|e| format!("config error: {e}"))?;
    let sock = cfg.resolved_socket_path();

    let mut stream = UnixStream::connect(&sock)
        .map_err(|e| format!("无法连接 zeta-daemon ({}): {e}", sock.display()))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(6)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

    let mut encoded = serde_json::to_string(req).map_err(|e| e.to_string())?;
    encoded.push('\n');
    stream.write_all(encoded.as_bytes()).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("zeta-daemon closed connection".into());
    }
    serde_json::from_str::<DaemonResponse>(line.trim()).map_err(|e| e.to_string())
}
