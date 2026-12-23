#![cfg(all(windows, feature = "tokio-ipc"))]
use std::{
    io::{ErrorKind, Read, Write},
    path::PathBuf,
    time::{Duration, Instant},
};
use zeta_protocol::ipc::{AsyncIpcListener, SyncIpcStream};

// Keep the peer alive and silent well past the deadline. Close it eventually
// so that a regression fails the test instead of hanging the CI worker.
async fn stalled_pipe(write: bool) {
    let name = PathBuf::from(format!(
        r"\\.\pipe\zeta-stall-{}-{write}",
        std::process::id()
    ));
    let mut server = AsyncIpcListener::bind(&name).unwrap();
    let client = tokio::task::spawn_blocking(move || {
        let mut stream = SyncIpcStream::connect(&name).unwrap();
        let timeout = Some(Duration::from_millis(80));
        stream.set_read_timeout(timeout).unwrap();
        stream.set_write_timeout(timeout).unwrap();
        let start = Instant::now();
        let err = if write {
            stream.write_all(&vec![0; 4 * 1024 * 1024]).unwrap_err()
        } else {
            stream.read_exact(&mut [0]).unwrap_err()
        };
        (start.elapsed(), err.kind())
    });
    let peer = server.accept().await.unwrap();
    let watchdog = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        drop(peer);
    });
    let (elapsed, kind) = client.await.unwrap();
    watchdog.abort();
    println!("write={write} elapsed={elapsed:?} result={kind:?}");
    assert_eq!(kind, ErrorKind::TimedOut);
    assert!(elapsed < Duration::from_secs(1));
}

#[tokio::test]
async fn silent_peer_does_not_block_read() {
    stalled_pipe(false).await;
}

#[tokio::test]
async fn full_pipe_does_not_block_write() {
    stalled_pipe(true).await;
}
