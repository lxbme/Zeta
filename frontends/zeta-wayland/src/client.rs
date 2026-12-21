use std::io::{BufRead, BufReader, Write};
use std::os::unix::io::{AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use zeta_protocol::ipc::SyncIpcStream;
use zeta_protocol::{DaemonRequest, DaemonResponse};

/// Persistent synchronous NDJSON client to `zeta-daemon` with automatic fail-open reconnect.
pub struct DaemonClient {
    socket_path: PathBuf,
    conn: Option<BufReader<SyncIpcStream>>,
}

impl DaemonClient {
    pub fn new(socket_path: PathBuf) -> Self {
        Self {
            socket_path,
            conn: None,
        }
    }

    fn ensure_connected(&mut self) -> Option<&mut BufReader<SyncIpcStream>> {
        if self.conn.is_none() {
            if let Ok(stream) = SyncIpcStream::connect(&self.socket_path) {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                self.conn = Some(BufReader::new(stream));
            }
        }
        self.conn.as_mut()
    }

    pub fn request(&mut self, req: &DaemonRequest) -> Option<DaemonResponse> {
        let mut encoded = serde_json::to_string(req).ok()?;
        encoded.push('\n');

        // These tokens belong to this daemon session only. A dropped
        // reply is ambiguous, so never reconnect and replay the operation.
        let attempts = if matches!(
            req,
            DaemonRequest::ConfirmLearning { .. } | DaemonRequest::CollectCandidate { .. }
        ) {
            self.conn.as_ref()?;
            1
        } else {
            2
        };
        for _attempt in 0..attempts {
            let reader = self.ensure_connected()?;
            if reader.get_mut().write_all(encoded.as_bytes()).is_err()
                || reader.get_mut().flush().is_err()
            {
                self.conn = None;
                continue;
            }
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(n) if n > 0 => {
                    if let Ok(resp) = serde_json::from_str::<DaemonResponse>(line.trim()) {
                        return Some(resp);
                    }
                    self.conn = None;
                    return None;
                }
                _ => {
                    self.conn = None;
                }
            }
        }
        None
    }
}

/// Background server-push subscriber for a `zeta-wayland` session.
/// Wakes up the main Wayland `poll()` loop immediately via a self-pipe whenever
/// `AsyncUpdate`, `SemanticHint`, or `AsyncCommit` arrives from `zeta-daemon`.
pub struct PushSubscriber {
    rx: Receiver<DaemonResponse>,
    wake_read_fd: OwnedFd,
}

impl PushSubscriber {
    pub fn spawn(socket_path: PathBuf, session_id: String) -> anyhow::Result<Self> {
        let (wake_read_fd, wake_write_fd) = make_nonblocking_pipe()?;
        let (tx, rx) = mpsc::channel();

        std::thread::Builder::new()
            .name("zeta-push-sub".into())
            .spawn(move || {
                let write_fd = wake_write_fd;
                loop {
                    match SyncIpcStream::connect(&socket_path) {
                        Ok(mut stream) => {
                            let sub = DaemonRequest::Subscribe {
                                session_id: session_id.clone(),
                            };
                            if let Ok(mut encoded) = serde_json::to_string(&sub) {
                                encoded.push('\n');
                                if stream.write_all(encoded.as_bytes()).is_ok()
                                    && stream.flush().is_ok()
                                {
                                    let mut reader = BufReader::new(stream);
                                    let mut line = String::new();
                                    // Read initial Ok ack
                                    if reader.read_line(&mut line).is_ok() {
                                        loop {
                                            line.clear();
                                            match reader.read_line(&mut line) {
                                                Ok(0) | Err(_) => break,
                                                Ok(_) => {
                                                    if let Ok(resp) = serde_json::from_str::<
                                                        DaemonResponse,
                                                    >(
                                                        line.trim()
                                                    ) {
                                                        if tx.send(resp).is_err() {
                                                            return;
                                                        }
                                                        let byte = [1u8];
                                                        unsafe {
                                                            libc::write(
                                                                write_fd.as_raw_fd(),
                                                                byte.as_ptr() as *const libc::c_void,
                                                                1,
                                                            );
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        Err(_) => {}
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            })?;

        Ok(Self { rx, wake_read_fd })
    }

    pub fn wake_fd(&self) -> RawFd {
        self.wake_read_fd.as_raw_fd()
    }

    /// Drains the wakeup pipe and returns all pending pushed `DaemonResponse` messages.
    pub fn drain(&self) -> Vec<DaemonResponse> {
        let mut scratch = [0u8; 64];
        loop {
            let n = unsafe {
                libc::read(
                    self.wake_read_fd.as_raw_fd(),
                    scratch.as_mut_ptr() as *mut libc::c_void,
                    scratch.len(),
                )
            };
            if n <= 0 {
                break;
            }
        }
        let mut out = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            out.push(msg);
        }
        out
    }
}

pub(crate) fn make_nonblocking_pipe() -> anyhow::Result<(OwnedFd, OwnedFd)> {
    use std::os::unix::io::FromRawFd;
    let mut fds = [0 as libc::c_int; 2];
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) };
    if rc != 0 {
        anyhow::bail!("pipe2 failed: {}", std::io::Error::last_os_error());
    }
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    Ok((read_fd, write_fd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;
    use std::os::unix::net::UnixListener;

    #[test]
    fn lost_learning_reply_never_opens_another_connection() {
        let tmp = tempfile::tempdir().unwrap();
        let socket = tmp.path().join("daemon.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut client = DaemonClient::new(socket);
        let receipt = DaemonRequest::ConfirmLearning {
            session_id: "test".into(),
            token: "one".into(),
        };
        assert!(client.request(&receipt).is_none());
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);

        client.ensure_connected().unwrap();
        let stream = listener.accept().unwrap().0;
        let server = std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(stream).read_line(&mut line).unwrap();
            assert!(matches!(
                serde_json::from_str(&line),
                Ok(DaemonRequest::ConfirmLearning { .. })
            ));
        });
        assert!(client.request(&receipt).is_none());
        server.join().unwrap();
        assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
}
