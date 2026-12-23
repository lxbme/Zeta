//! Cross-platform NDJSON IPC transport between `zeta-daemon` and all frontends / CLI / GUI.
//!
//! - Unix (Linux / macOS): Unix Domain Socket (`$XDG_RUNTIME_DIR/zeta.sock`).
//! - Windows: Named Pipe (`\\.\pipe\zeta-daemon-...`).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::time::Duration;

use crate::{DaemonRequest, DaemonResponse};

#[cfg(windows)]
mod pipe;
#[cfg(windows)]
const ERROR_PIPE_BUSY: i32 = 231;

/// Synchronous bidirectional IPC stream (used by `zeta-gui`, `zeta-wayland`, and future native shells).
pub struct SyncIpcStream {
    #[cfg(unix)]
    inner: std::os::unix::net::UnixStream,
    #[cfg(windows)]
    inner: pipe::Pipe,
}

impl SyncIpcStream {
    pub fn connect(endpoint: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let stream = std::os::unix::net::UnixStream::connect(endpoint)?;
            Ok(Self { inner: stream })
        }
        #[cfg(windows)]
        {
            for attempt in 0..25 {
                match pipe::Pipe::open(endpoint) {
                    Ok(file) => return Ok(Self { inner: file }),
                    Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < 24 => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(e) => return Err(e),
                }
            }
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("named pipe busy: {}", endpoint.display()),
            ))
        }
    }

    /// The in-process input method cannot wait for a busy pipe. A later
    /// keystroke can open a new connection without replaying the previous one.
    #[cfg(windows)]
    pub fn try_connect(endpoint: &Path) -> io::Result<Self> {
        pipe::Pipe::open(endpoint).map(|inner| Self { inner })
    }

    #[cfg(windows)]
    pub fn set_deadline(&mut self, deadline: std::time::Instant) {
        self.inner.deadline = Some(deadline);
    }

    /// Switch a Windows event stream to nonblocking reads after its handshake.
    #[cfg(windows)]
    pub fn poll_reads(&mut self) {
        self.inner.deadline = None;
        self.inner.poll_reads = true;
    }

    pub fn set_read_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.inner.set_read_timeout(dur)
        }
        #[cfg(windows)]
        {
            self.inner.read_timeout(dur)
        }
    }

    pub fn set_write_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.inner.set_write_timeout(dur)
        }
        #[cfg(windows)]
        {
            self.inner.write_timeout(dur)
        }
    }
}

impl Read for SyncIpcStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for SyncIpcStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Sends a single NDJSON `DaemonRequest` and reads back one `DaemonResponse` synchronously.
pub fn sync_roundtrip(
    endpoint: &Path,
    req: &DaemonRequest,
    read_timeout: Option<Duration>,
    write_timeout: Option<Duration>,
) -> io::Result<DaemonResponse> {
    let mut stream = SyncIpcStream::connect(endpoint)?;
    let _ = stream.set_read_timeout(read_timeout);
    let _ = stream.set_write_timeout(write_timeout);

    let mut encoded =
        serde_json::to_string(req).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    encoded.push('\n');
    stream.write_all(encoded.as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "zeta-daemon closed connection",
        ));
    }
    serde_json::from_str::<DaemonResponse>(line.trim())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(feature = "tokio-ipc")]
mod async_ipc {
    use super::*;
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};

    /// Asynchronous IPC server listener (`UnixListener` on Unix, `NamedPipeServer` on Windows).
    pub struct AsyncIpcListener {
        #[cfg(unix)]
        inner: tokio::net::UnixListener,
        #[cfg(unix)]
        path: PathBuf,
        #[cfg(windows)]
        pipe_name: PathBuf,
        #[cfg(windows)]
        next: Option<tokio::net::windows::named_pipe::NamedPipeServer>,
    }

    impl AsyncIpcListener {
        pub fn bind(endpoint: &Path) -> io::Result<Self> {
            #[cfg(unix)]
            {
                if let Some(parent) = endpoint.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                if endpoint.exists() {
                    let _ = std::fs::remove_file(endpoint);
                }
                let inner = tokio::net::UnixListener::bind(endpoint)?;
                Ok(Self {
                    inner,
                    path: endpoint.to_path_buf(),
                })
            }
            #[cfg(windows)]
            {
                use tokio::net::windows::named_pipe::ServerOptions;
                let server = ServerOptions::new()
                    .first_pipe_instance(true)
                    .create(endpoint)?;
                Ok(Self {
                    pipe_name: endpoint.to_path_buf(),
                    next: Some(server),
                })
            }
        }

        pub async fn accept(&mut self) -> io::Result<AsyncIpcStream> {
            #[cfg(unix)]
            {
                let (stream, _) = self.inner.accept().await?;
                Ok(AsyncIpcStream { inner: stream })
            }
            #[cfg(windows)]
            {
                use tokio::net::windows::named_pipe::ServerOptions;
                let server = match self.next.take() {
                    Some(s) => s,
                    None => ServerOptions::new().create(&self.pipe_name)?,
                };
                server.connect().await?;
                // Immediately queue the next pipe instance so concurrent clients never hit ERROR_FILE_NOT_FOUND.
                self.next = Some(ServerOptions::new().create(&self.pipe_name)?);
                Ok(AsyncIpcStream {
                    inner: WinPipeStream::Server(server),
                })
            }
        }

        pub fn cleanup(&self) {
            #[cfg(unix)]
            {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

    #[cfg(windows)]
    enum WinPipeStream {
        Server(tokio::net::windows::named_pipe::NamedPipeServer),
        Client(tokio::net::windows::named_pipe::NamedPipeClient),
    }

    /// Asynchronous bidirectional IPC stream implementing Tokio's `AsyncRead` + `AsyncWrite`.
    pub struct AsyncIpcStream {
        #[cfg(unix)]
        inner: tokio::net::UnixStream,
        #[cfg(windows)]
        inner: WinPipeStream,
    }

    impl AsyncIpcStream {
        pub async fn connect(endpoint: &Path) -> io::Result<Self> {
            #[cfg(unix)]
            {
                let stream = tokio::net::UnixStream::connect(endpoint).await?;
                Ok(Self { inner: stream })
            }
            #[cfg(windows)]
            {
                use tokio::net::windows::named_pipe::ClientOptions;
                for attempt in 0..50 {
                    match ClientOptions::new().open(endpoint) {
                        Ok(client) => {
                            return Ok(Self {
                                inner: WinPipeStream::Client(client),
                            });
                        }
                        Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempt < 49 => {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        Err(e) => return Err(e),
                    }
                }
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("named pipe busy: {}", endpoint.display()),
                ))
            }
        }
    }

    impl AsyncRead for AsyncIpcStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            #[cfg(unix)]
            {
                Pin::new(&mut self.inner).poll_read(cx, buf)
            }
            #[cfg(windows)]
            {
                match &mut self.inner {
                    WinPipeStream::Server(s) => Pin::new(s).poll_read(cx, buf),
                    WinPipeStream::Client(c) => Pin::new(c).poll_read(cx, buf),
                }
            }
        }
    }

    impl AsyncWrite for AsyncIpcStream {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            #[cfg(unix)]
            {
                Pin::new(&mut self.inner).poll_write(cx, buf)
            }
            #[cfg(windows)]
            {
                match &mut self.inner {
                    WinPipeStream::Server(s) => Pin::new(s).poll_write(cx, buf),
                    WinPipeStream::Client(c) => Pin::new(c).poll_write(cx, buf),
                }
            }
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            #[cfg(unix)]
            {
                Pin::new(&mut self.inner).poll_flush(cx)
            }
            #[cfg(windows)]
            {
                match &mut self.inner {
                    WinPipeStream::Server(s) => Pin::new(s).poll_flush(cx),
                    WinPipeStream::Client(c) => Pin::new(c).poll_flush(cx),
                }
            }
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            #[cfg(unix)]
            {
                Pin::new(&mut self.inner).poll_shutdown(cx)
            }
            #[cfg(windows)]
            {
                match &mut self.inner {
                    WinPipeStream::Server(s) => Pin::new(s).poll_shutdown(cx),
                    WinPipeStream::Client(c) => Pin::new(c).poll_shutdown(cx),
                }
            }
        }
    }

    /// Sends a single NDJSON `DaemonRequest` and reads back one `DaemonResponse` asynchronously.
    pub async fn async_roundtrip(
        endpoint: &Path,
        req: &DaemonRequest,
    ) -> io::Result<DaemonResponse> {
        let stream = AsyncIpcStream::connect(endpoint).await?;
        let (reader, mut writer) = tokio::io::split(stream);
        let mut encoded = serde_json::to_string(req)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        encoded.push('\n');
        writer.write_all(encoded.as_bytes()).await?;
        writer.flush().await?;

        let mut line = String::new();
        let mut br = tokio::io::BufReader::new(reader);
        let n = br.read_line(&mut line).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "zeta-daemon closed connection",
            ));
        }
        serde_json::from_str::<DaemonResponse>(line.trim())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

#[cfg(feature = "tokio-ipc")]
pub use async_ipc::{AsyncIpcListener, AsyncIpcStream, async_roundtrip};

#[cfg(all(test, feature = "tokio-ipc"))]
mod tests {
    use super::*;
    use crate::PROTOCOL_VERSION;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    fn test_endpoint(tag: &str) -> std::path::PathBuf {
        let pid = std::process::id();
        #[cfg(unix)]
        {
            std::env::temp_dir().join(format!("zeta-ipc-test-{pid}-{tag}.sock"))
        }
        #[cfg(windows)]
        {
            std::path::PathBuf::from(format!(r"\\.\pipe\zeta-ipc-test-{pid}-{tag}"))
        }
    }

    #[tokio::test]
    async fn async_and_sync_ipc_roundtrip_works() {
        let endpoint = test_endpoint("roundtrip");
        let mut listener = AsyncIpcListener::bind(&endpoint).expect("bind IPC listener");

        let server_task = tokio::spawn(async move {
            for _ in 0..2 {
                let stream = listener.accept().await.expect("accept IPC client");
                let (reader, mut writer) = tokio::io::split(stream);
                let mut lines = tokio::io::BufReader::new(reader).lines();
                if let Ok(Some(line)) = lines.next_line().await {
                    let req: DaemonRequest = serde_json::from_str(&line).unwrap();
                    assert!(matches!(req, DaemonRequest::Ping));
                    let resp = DaemonResponse::Pong {
                        protocol_version: PROTOCOL_VERSION,
                        version: "test".into(),
                        pinyin_engine: "mock".into(),
                        llm_profile: "none".into(),
                    };
                    let mut out = serde_json::to_string(&resp).unwrap();
                    out.push('\n');
                    writer.write_all(out.as_bytes()).await.unwrap();
                    writer.flush().await.unwrap();
                }
            }
            listener.cleanup();
        });

        let resp1 = async_roundtrip(&endpoint, &DaemonRequest::Ping)
            .await
            .expect("async roundtrip");
        assert!(matches!(resp1, DaemonResponse::Pong { .. }));

        let ep2 = endpoint.clone();
        let resp2 = tokio::task::spawn_blocking(move || {
            sync_roundtrip(
                &ep2,
                &DaemonRequest::Ping,
                Some(Duration::from_secs(2)),
                Some(Duration::from_secs(2)),
            )
        })
        .await
        .unwrap()
        .expect("sync roundtrip");
        assert!(matches!(resp2, DaemonResponse::Pong { .. }));

        server_task.await.unwrap();
    }
}
