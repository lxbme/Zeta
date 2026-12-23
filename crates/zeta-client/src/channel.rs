use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::Duration;
use zeta_protocol::{DaemonRequest, DaemonResponse, ipc::SyncIpcStream};
/// Persistent synchronous NDJSON client to `zeta-daemon` with automatic fail-open reconnect.
pub(crate) struct Channel {
    pub(crate) socket_path: PathBuf,
    conn: Option<BufReader<SyncIpcStream>>,
    #[cfg(windows)]
    input: bool,
}

impl Channel {
    pub(crate) fn new(socket_path: PathBuf) -> Self {
        Self {
            socket_path,
            conn: None,
            #[cfg(windows)]
            input: false,
        }
    }

    #[cfg(feature = "input")]
    pub(crate) fn input(socket_path: PathBuf) -> Self {
        Self {
            #[cfg(windows)]
            input: true,
            ..Self::new(socket_path)
        }
    }

    fn ensure_connected(&mut self) -> Option<&mut BufReader<SyncIpcStream>> {
        if self.conn.is_none() {
            #[cfg(windows)]
            let stream = if self.input {
                SyncIpcStream::try_connect(&self.socket_path)
            } else {
                SyncIpcStream::connect(&self.socket_path)
            }
            .ok()?;
            #[cfg(unix)]
            let stream = SyncIpcStream::connect(&self.socket_path).ok()?;
            let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
            self.conn = Some(BufReader::new(stream));
        }
        self.conn.as_mut()
    }

    pub(crate) fn request(&mut self, req: &DaemonRequest) -> Option<DaemonResponse> {
        let mut encoded = serde_json::to_string(req).ok()?;
        encoded.push('\n');

        // These tokens belong to this daemon session only. A dropped
        // reply is ambiguous, so never reconnect and replay the operation.
        #[cfg(windows)]
        let interactive = self.input;
        #[cfg(unix)]
        let interactive = false;
        let attempts = if matches!(
            req,
            DaemonRequest::ConfirmLearning { .. } | DaemonRequest::CollectCandidate { .. }
        ) || (interactive && matches!(req, DaemonRequest::CloseSession { .. }))
        {
            self.conn.as_ref()?;
            1
        } else if interactive {
            // A lost reply doesn't tell us whether the daemon applied the key.
            // Let the next operation reconnect instead of replaying this one.
            1
        } else {
            2
        };
        for _attempt in 0..attempts {
            let reader = self.ensure_connected()?;
            #[cfg(windows)]
            if interactive {
                reader
                    .get_mut()
                    .set_deadline(std::time::Instant::now() + Duration::from_millis(80));
            }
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::ErrorKind;
    use std::os::unix::net::UnixListener;

    #[test]
    fn lost_learning_reply_never_opens_another_connection() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("token.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut client = Channel::new(socket);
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
