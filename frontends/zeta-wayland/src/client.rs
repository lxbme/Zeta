use std::os::unix::io::{AsRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use zeta_client::input::{Push, Subscription};

/// Background server-push subscriber for a `zeta-wayland` session.
/// Wakes up the main Wayland `poll()` loop immediately via a self-pipe whenever
/// `AsyncUpdate`, `SemanticHint`, or `AsyncCommit` arrives from `zeta-daemon`.
pub struct PushSubscriber {
    rx: Receiver<Push>,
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
                    if let Ok(mut stream) = Subscription::open(&socket_path, &session_id) {
                        while let Ok(push) = stream.read() {
                            if tx.send(push).is_err() {
                                return;
                            }
                            // SAFETY: the pipe remains owned by this thread.
                            unsafe {
                                libc::write(write_fd.as_raw_fd(), [1u8].as_ptr().cast(), 1);
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            })?;

        Ok(Self { rx, wake_read_fd })
    }

    pub fn wake_fd(&self) -> RawFd {
        self.wake_read_fd.as_raw_fd()
    }

    /// Drains the wakeup pipe and returns all pending pushed `Push` messages.
    pub fn drain(&self) -> Vec<Push> {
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
