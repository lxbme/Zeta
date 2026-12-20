use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::io::{AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zeta_core::{EditId, KeyEvent};
use zeta_protocol::ipc::SyncIpcStream;
use zeta_protocol::{
    DaemonRequest, DaemonResponse, EDIT_WINDOW, EditEvidence, EditReceipt, EditReply, VerifiedKey,
};

const IO_TIMEOUT: Duration = Duration::from_millis(250);

struct Connection {
    reader: BufReader<SyncIpcStream>,
    // Capabilities belong to a single connection, even if the path is unchanged.
    epoch: Option<u64>,
}

impl Connection {
    fn exchange(&mut self, req: &DaemonRequest) -> Option<DaemonResponse> {
        let mut encoded = serde_json::to_vec(req).ok()?;
        encoded.push(b'\n');
        self.reader.get_mut().write_all(&encoded).ok()?;
        self.reader.get_mut().flush().ok()?;
        let mut line = String::new();
        self.reader.read_line(&mut line).ok()?;
        serde_json::from_str(&line).ok()
    }
}

/// Persistent synchronous NDJSON client. A fresh connection always negotiates
/// before sending an edit or a receipt, including on the idle worker.
pub struct DaemonClient {
    socket_path: PathBuf,
    conn: Option<Connection>,
    seq: u64,
    delivered: VecDeque<EditId>,
    receipts: Option<ReceiptDrain>,
}

impl DaemonClient {
    pub fn new(socket_path: PathBuf) -> Self {
        Self {
            socket_path,
            conn: None,
            seq: 0,
            delivered: VecDeque::new(),
            receipts: None,
        }
    }

    fn exchange(&mut self, req: &DaemonRequest) -> Option<DaemonResponse> {
        if self.conn.is_none() {
            let stream = SyncIpcStream::connect(&self.socket_path).ok()?;
            stream.set_read_timeout(Some(IO_TIMEOUT)).ok()?;
            stream.set_write_timeout(Some(IO_TIMEOUT)).ok()?;
            self.conn = Some(Connection {
                reader: BufReader::new(stream),
                epoch: None,
            });
        }
        let response = self.conn.as_mut()?.exchange(req);
        if response.is_none() {
            self.conn = None;
        }
        response
    }

    pub fn request(&mut self, req: &DaemonRequest) -> Option<DaemonResponse> {
        // A lost legacy reply does not prove that the daemon missed the request.
        match req {
            DaemonRequest::VerifiedKey(_) | DaemonRequest::EditReceipts { .. } => None,
            DaemonRequest::Ping | DaemonRequest::Status => {
                self.exchange(req).or_else(|| self.exchange(req))
            }
            // A focus notification may discard the old ledger immediately.
            // Serialize its final outcomes before revoking the target. A
            // concurrent idle flush is harmless because IDs resolve once.
            DaemonRequest::FocusIn { session_id, .. }
            | DaemonRequest::SetContext { session_id, .. }
            | DaemonRequest::Reset { session_id }
            | DaemonRequest::VoiceCommitted { session_id }
            | DaemonRequest::CloseSession { session_id } => {
                if let Some(queue) = &self.receipts {
                    let pending = Arc::clone(&queue.pending);
                    ReceiptDrain::flush(&pending, self, Some(session_id));
                }
                self.exchange(req)
            }
            _ => self.exchange(req),
        }
    }

    fn negotiate(&mut self) -> Option<u64> {
        if let Some(epoch) = self.conn.as_ref().and_then(|conn| conn.epoch) {
            return Some(epoch);
        }
        let DaemonResponse::Pong {
            verified_edits_v1: true,
            daemon_epoch: Some(epoch),
            ..
        } = self.request(&DaemonRequest::Ping)?
        else {
            return None;
        };
        self.conn.as_mut()?.epoch = Some(epoch);
        Some(epoch)
    }

    fn send_verified(&mut self, epoch: u64, req: &DaemonRequest) -> Option<DaemonResponse> {
        for _ in 0..2 {
            if self.negotiate()? != epoch {
                return None;
            }
            if let Some(response) = self.exchange(req) {
                return Some(response);
            }
        }
        None
    }

    /// None leaves the application key untouched. Never submit it via KeyEvent
    /// as a fallback, because the daemon could have already handled this key.
    pub fn verified_key(
        &mut self,
        session_id: &str,
        focus_epoch: u64,
        key: KeyEvent,
        evidence: EditEvidence,
    ) -> Option<EditReply> {
        let daemon_epoch = self.negotiate()?;
        self.seq = self.seq.checked_add(1)?;
        let receipts = self
            .receipts
            .as_ref()
            .map_or_else(Vec::new, |queue| queue.batch(session_id, daemon_epoch));
        let request = DaemonRequest::VerifiedKey(VerifiedKey {
            daemon_epoch,
            session_id: session_id.to_owned(),
            focus_epoch,
            seq: self.seq,
            key,
            evidence,
            receipts: receipts.clone(),
        });
        let DaemonResponse::EditReply(reply) = self.send_verified(daemon_epoch, &request)? else {
            return None;
        };
        let id = &reply.id;
        // Only this still-outstanding sequence may reach the editor. Older
        // replies stay invalid even after leaving the bounded receipt window.
        if id.daemon_epoch != daemon_epoch
            || id.session_id != session_id
            || id.focus_epoch != focus_epoch
            || id.op_seq != self.seq
        {
            self.conn = None;
            return None;
        }
        if let Some(queue) = &self.receipts {
            ReceiptDrain::acknowledge(&queue.pending, &receipts);
        }
        if self.delivered.len() == EDIT_WINDOW {
            self.delivered.pop_front();
        }
        self.delivered.push_back(id.clone());
        Some(reply)
    }

    pub fn queue_receipt(&mut self, receipt: EditReceipt) {
        let Some(index) = self.delivered.iter().position(|id| *id == receipt.id) else {
            return;
        };
        self.delivered.remove(index);
        let queue = self
            .receipts
            .get_or_insert_with(|| ReceiptDrain::new(self.socket_path.clone()));
        queue.push(receipt);
    }
}

type Pending = Arc<Mutex<VecDeque<EditReceipt>>>;

/// Keep receipts until an acknowledgement. An idle flush may race the next
/// key. Both carry the same receipts and the daemon consumes each ID once.
struct ReceiptDrain {
    pending: Pending,
    wake: mpsc::SyncSender<()>,
}

impl ReceiptDrain {
    fn new(path: PathBuf) -> Self {
        let pending = Pending::default();
        let (wake, rx) = mpsc::sync_channel(1);
        let worker_pending = Arc::clone(&pending);
        if let Err(error) = std::thread::Builder::new()
            .name("zeta-receipts".into())
            .spawn(move || {
                let mut client = DaemonClient::new(path);
                while rx.recv().is_ok() {
                    while rx.recv_timeout(Duration::from_millis(20)).is_ok() {}
                    Self::flush(&worker_pending, &mut client, None);
                    // A lost idle acknowledgement must not strand the last
                    // receipt. Retry only while idle, with a bounded backoff.
                    for delay in [50, 200, 800] {
                        if worker_pending.lock().unwrap().is_empty() {
                            break;
                        }
                        match rx.recv_timeout(Duration::from_millis(delay)) {
                            Ok(()) => {}
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                        }
                        Self::flush(&worker_pending, &mut client, None);
                    }
                }
            })
        {
            tracing::warn!(%error, "idle receipt worker unavailable");
        }
        Self { pending, wake }
    }

    fn flush(pending: &Pending, client: &mut DaemonClient, session: Option<&str>) {
        // Snapshot under the lock. No I/O can block a concurrent key.
        let mut batches = BTreeMap::new();
        for receipt in pending.lock().unwrap().iter() {
            let id = &receipt.id;
            if session.is_none_or(|sid| sid == id.session_id) {
                batches
                    .entry((id.daemon_epoch, id.session_id.clone()))
                    .or_insert_with(Vec::new)
                    .push(receipt.clone());
            }
        }
        for ((epoch, session_id), receipts) in batches {
            let request = DaemonRequest::EditReceipts {
                session_id,
                receipts: receipts.clone(),
            };
            if matches!(
                client.send_verified(epoch, &request),
                Some(DaemonResponse::Ok { .. })
            ) {
                Self::acknowledge(pending, &receipts);
            }
        }
    }

    fn push(&self, receipt: EditReceipt) {
        let mut pending = self.pending.lock().unwrap();
        if pending.len() == EDIT_WINDOW {
            pending.pop_front();
        }
        pending.push_back(receipt);
        let _ = self.wake.try_send(());
    }

    fn batch(&self, session_id: &str, epoch: u64) -> Vec<EditReceipt> {
        let mut pending = self.pending.lock().unwrap();
        pending.retain(|r| r.id.daemon_epoch == epoch);
        pending
            .iter()
            .filter(|r| r.id.session_id == session_id)
            .cloned()
            .collect()
    }

    fn acknowledge(pending: &Pending, receipts: &[EditReceipt]) {
        pending.lock().unwrap().retain(|r| !receipts.contains(r));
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
                                                    if let Ok(resp) =
                                                        serde_json::from_str::<DaemonResponse>(
                                                            line.trim(),
                                                        )
                                                    {
                                                        if tx.send(resp).is_err() {
                                                            return;
                                                        }
                                                        let byte = [1u8];
                                                        unsafe {
                                                            libc::write(
                                                                write_fd.as_raw_fd(),
                                                                byte.as_ptr()
                                                                    as *const libc::c_void,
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
    use std::os::unix::net::{UnixListener, UnixStream};
    use zeta_core::{EditId, KeyEvent, Outcome};
    use zeta_protocol::{EditEvidence, EditReceipt, VerifiedKey};

    fn socket() -> (tempfile::TempDir, DaemonClient, UnixListener) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.sock");
        let listener = UnixListener::bind(&path).unwrap();
        (dir, DaemonClient::new(path), listener)
    }

    fn receive(peer: &mut BufReader<UnixStream>) -> DaemonRequest {
        let mut line = String::new();
        peer.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn handshake(listener: &UnixListener, epoch: Option<u64>) -> BufReader<UnixStream> {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut peer = BufReader::new(stream);
        assert!(matches!(receive(&mut peer), DaemonRequest::Ping));
        let pong = DaemonResponse::Pong {
            protocol_version: 1,
            version: "test".into(),
            pinyin_engine: "mock".into(),
            llm_profile: String::new(),
            verified_edits_v1: epoch.is_some(),
            daemon_epoch: epoch,
        };
        writeln!(peer.get_mut(), "{}", serde_json::to_string(&pong).unwrap()).unwrap();
        peer
    }

    fn reply(peer: &mut BufReader<UnixStream>, key: &VerifiedKey) -> EditId {
        let id = EditId {
            daemon_epoch: key.daemon_epoch,
            session_id: key.session_id.clone(),
            focus_epoch: key.focus_epoch,
            composition_id: 42,
            revision: 7,
            op_seq: key.seq,
        };
        let decision = serde_json::json!({
            "op": "edit_reply", "id": id, "preserved_boundary": false, "chromium_client": false,
            "action": {"type": "commit", "text": "你好", "delete_before_chars": 5, "mode_badge": ""},
            "expected_suffix": "nihao"
        });
        writeln!(peer.get_mut(), "{decision}").unwrap();
        id
    }

    fn press(client: &mut DaemonClient) -> Option<zeta_protocol::EditReply> {
        client.verified_key(
            "ime",
            7,
            KeyEvent::from_char(' '),
            EditEvidence {
                confirmed_before: Some("nihao".into()),
                ..Default::default()
            },
        )
    }

    #[test]
    fn edit_v1_old_daemon_gets_only_ping() {
        let (_dir, mut client, listener) = socket();
        let server = std::thread::spawn(move || {
            let mut peer = handshake(&listener, None);
            assert_eq!(peer.read_line(&mut String::new()).unwrap(), 0);
        });
        assert!(press(&mut client).is_none());
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn edit_v1_retry_renegotiates_and_retains_exact_request() {
        let (_dir, mut client, listener) = socket();
        let server = std::thread::spawn(move || {
            let mut peer = handshake(&listener, Some(9));
            let DaemonRequest::VerifiedKey(first) = receive(&mut peer) else {
                panic!()
            };
            drop(peer);
            let mut peer = handshake(&listener, Some(9));
            let DaemonRequest::VerifiedKey(retry) = receive(&mut peer) else {
                panic!()
            };
            assert_eq!(first, retry);
            assert_eq!(first.evidence.confirmed_before.as_deref(), Some("nihao"));
            let id = reply(&mut peer, &retry);
            let DaemonRequest::VerifiedKey(second) = receive(&mut peer) else {
                panic!()
            };
            assert!(second.seq > first.seq);
            // A stale daemon response must not reach the editor again.
            reply(&mut peer, &first);
            id
        });
        let decision = press(&mut client).unwrap();
        assert!(press(&mut client).is_none());
        assert_eq!(decision.id, server.join().unwrap());
    }

    #[test]
    fn edit_v1_restarted_daemon_never_gets_old_key() {
        let (_dir, mut client, listener) = socket();
        let server = std::thread::spawn(move || {
            let mut peer = handshake(&listener, Some(9));
            assert!(matches!(receive(&mut peer), DaemonRequest::VerifiedKey(_)));
            drop(peer);
            let mut peer = handshake(&listener, Some(10));
            assert_eq!(peer.read_line(&mut String::new()).unwrap(), 0);
        });
        assert!(press(&mut client).is_none());
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn edit_v1_focus_transitions_flush_receipts_before_discarding_session() {
        let session_id = "ime".to_owned();
        for request in [
            DaemonRequest::FocusIn {
                session_id: session_id.clone(),
                app_class: String::new(),
                app_title: String::new(),
                is_password: false,
            },
            DaemonRequest::Reset {
                session_id: session_id.clone(),
            },
            DaemonRequest::SetContext {
                session_id: session_id.clone(),
                app_class: String::new(),
                app_title: String::new(),
                is_password: true,
            },
            DaemonRequest::VoiceCommitted {
                session_id: session_id.clone(),
            },
            DaemonRequest::CloseSession { session_id },
        ] {
            let expected = serde_json::to_value(&request).unwrap();
            let (_dir, mut client, listener) = socket();
            let server = std::thread::spawn(move || {
                let mut peer = handshake(&listener, Some(9));
                let DaemonRequest::VerifiedKey(first) = receive(&mut peer) else {
                    panic!()
                };
                let id = reply(&mut peer, &first);
                let DaemonRequest::EditReceipts { receipts, .. } = receive(&mut peer) else {
                    panic!("context invalidated before final receipt")
                };
                assert_eq!(
                    receipts,
                    [EditReceipt {
                        id,
                        outcome: Outcome::Applied
                    }]
                );
                writeln!(peer.get_mut(), r#"{{"op":"ok"}}"#).unwrap();
                assert_eq!(serde_json::to_value(receive(&mut peer)).unwrap(), expected);
                writeln!(peer.get_mut(), r#"{{"op":"ok"}}"#).unwrap();
            });
            let id = press(&mut client).unwrap().id;
            client.queue_receipt(EditReceipt {
                id,
                outcome: Outcome::Applied,
            });
            let closed = client.request(&request);
            server.join().unwrap();
            assert!(matches!(closed, Some(DaemonResponse::Ok { .. })));
        }
    }

    #[test]
    fn edit_v1_next_key_attaches_pending_receipt_and_acknowledges_it() {
        let (_dir, mut client, listener) = socket();
        let server = std::thread::spawn(move || {
            let mut peer = handshake(&listener, Some(9));
            let DaemonRequest::VerifiedKey(first) = receive(&mut peer) else {
                panic!()
            };
            let id = reply(&mut peer, &first);
            let DaemonRequest::VerifiedKey(second) = receive(&mut peer) else {
                panic!()
            };
            assert_eq!(
                second.receipts,
                [EditReceipt {
                    id,
                    outcome: Outcome::Applied
                }]
            );
            reply(&mut peer, &second);
            let DaemonRequest::VerifiedKey(third) = receive(&mut peer) else {
                panic!()
            };
            assert!(third.receipts.is_empty());
            reply(&mut peer, &third);
        });
        let id = press(&mut client).unwrap().id;
        client.queue_receipt(EditReceipt {
            id,
            outcome: Outcome::Applied,
        });
        press(&mut client).unwrap();
        press(&mut client).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn edit_v1_idle_drains_only_first_outcome_without_another_key() {
        let (_dir, mut client, listener) = socket();
        let (tx, rx) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut peer = handshake(&listener, Some(9));
            let DaemonRequest::VerifiedKey(first) = receive(&mut peer) else {
                panic!()
            };
            let id = reply(&mut peer, &first);
            let mut drain = handshake(&listener, Some(9));
            let DaemonRequest::EditReceipts {
                session_id,
                receipts,
            } = receive(&mut drain)
            else {
                panic!()
            };
            assert_eq!(session_id, "ime");
            assert_eq!(
                receipts,
                [EditReceipt {
                    id,
                    outcome: Outcome::Unknown
                }]
            );
            writeln!(drain.get_mut(), r#"{{"op":"ok"}}"#).unwrap();
            tx.send(()).unwrap();
        });
        let id = press(&mut client).unwrap().id;
        for outcome in [Outcome::Unknown, Outcome::Applied] {
            client.queue_receipt(EditReceipt {
                id: id.clone(),
                outcome,
            });
        }
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn delivery_idle_recovers_after_failed_receipt_flush_without_new_keys() {
        let (_dir, mut client, listener) = socket();
        let (tx, rx) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut peer = handshake(&listener, Some(9));
            let DaemonRequest::VerifiedKey(first) = receive(&mut peer) else {
                panic!()
            };
            let id = reply(&mut peer, &first);
            // Both attempts of the initial send lose their acknowledgement.
            for attempt in 0..3 {
                let mut drain = handshake(&listener, Some(9));
                let DaemonRequest::EditReceipts { receipts, .. } = receive(&mut drain) else {
                    panic!()
                };
                assert_eq!(
                    receipts,
                    [EditReceipt {
                        id: id.clone(),
                        outcome: Outcome::Applied
                    }]
                );
                if attempt == 2 {
                    writeln!(drain.get_mut(), r#"{{"op":"ok"}}"#).unwrap();
                    tx.send(()).unwrap();
                }
            }
        });
        let id = press(&mut client).unwrap().id;
        client.queue_receipt(EditReceipt {
            id,
            outcome: Outcome::Applied,
        });
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn edit_v1_legacy_side_effect_is_never_retried_after_lost_reply() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(listener.accept().unwrap().0)
                .read_line(&mut line)
                .unwrap();
            assert!(matches!(
                serde_json::from_str(&line).unwrap(),
                DaemonRequest::Reset { .. }
            ));
            listener
        });
        let mut client = DaemonClient::new(path);
        assert!(
            client
                .request(&DaemonRequest::Reset {
                    session_id: "ime".into(),
                })
                .is_none()
        );
        let listener = server.join().unwrap();
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
