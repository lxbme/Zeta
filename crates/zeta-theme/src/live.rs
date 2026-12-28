//! A single background reader per active front end. Keep all filesystem and
//! PNG work off input callbacks, and publish only complete, valid snapshots.
use crate::{Snapshot, ThemeDocument};
use anyhow::Result;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};
use zeta_types::ThemeConfig;

#[derive(Default)]
struct Pending {
    ready: Option<Snapshot>,
    error: Option<anyhow::Error>,
}

pub struct LiveTheme {
    pub snapshot: Arc<Snapshot>,
    pending: Arc<Mutex<Pending>>,
    shutdown: mpsc::Sender<()>,
    reader: Option<JoinHandle<()>>,
}

fn modified(path: &Path) -> Option<(SystemTime, u64)> {
    let metadata = path.metadata().ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

fn fallback() -> Snapshot {
    Snapshot {
        doc: ThemeDocument::legacy(ThemeConfig::default()),
        assets: Default::default(),
    }
}

impl Default for LiveTheme {
    fn default() -> Self {
        Self::new(None, false)
    }
}

impl LiveTheme {
    /// Load eagerly during Wayland startup. An in-process TSF editor instead
    /// starts asynchronously and receives its first snapshot on the UI timer.
    pub fn new(path: Option<PathBuf>, eager: bool) -> Self {
        let path = path.or_else(ThemeConfig::default_theme_path);
        let (shutdown, stop) = mpsc::channel();
        let pending = Arc::new(Mutex::new(Pending::default()));
        let mut snapshot = fallback();
        let reader = path.and_then(|path| {
            let mut previous = None;
            if eager {
                previous = Some(modified(&path));
                snapshot = Snapshot::load(&path)
                    .or_else(|_| Snapshot::load_base(&path))
                    .unwrap_or_else(|_| fallback());
            }
            let publish = pending.clone();
            thread::Builder::new()
                .name("zeta-theme".into())
                .spawn(move || {
                    loop {
                        let current = modified(&path);
                        if previous != Some(current) {
                            let loaded = Snapshot::load(&path);
                            let base = if loaded.is_err() && previous.is_none() {
                                Snapshot::load_base(&path).ok()
                            } else {
                                None
                            };
                            let Ok(mut slot) = publish.lock() else { return };
                            match loaded {
                                Ok(theme) => {
                                    slot.ready = Some(theme);
                                    slot.error = None;
                                }
                                Err(e) => {
                                    if let Some(base) = base {
                                        slot.ready = Some(base);
                                    }
                                    slot.error = Some(e);
                                }
                            }
                            previous = Some(current);
                        }
                        if !matches!(
                            stop.recv_timeout(Duration::from_millis(500)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ) {
                            break;
                        }
                    }
                })
                .ok()
        });
        Self {
            snapshot: Arc::new(snapshot),
            pending,
            shutdown,
            reader,
        }
    }

    pub fn poll(&mut self) -> Result<bool> {
        let Ok(mut slot) = self.pending.try_lock() else {
            return Ok(false);
        };
        if let Some(ready) = slot.ready.take() {
            drop(slot);
            self.snapshot = Arc::new(ready);
            return Ok(true);
        }
        if let Some(error) = slot.error.take() {
            return Err(error);
        }
        Ok(false)
    }
}

impl Drop for LiveTheme {
    fn drop(&mut self) {
        // The worker must not outlive the TSF DLL.
        let _ = self.shutdown.send(());
        if let Some(task) = self.reader.take() {
            let _ = task.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn invalid_refresh_keeps_the_previous_snapshot_then_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("theme.toml");
        std::fs::write(&path, "font_size = 12.0").unwrap();
        let mut theme = LiveTheme::new(Some(path.clone()), true);
        assert_eq!(theme.snapshot.doc.base.font_size, 12.);
        let poll = |t: &mut LiveTheme| {
            let start = Instant::now();
            loop {
                match t.poll() {
                    Ok(false) if start.elapsed() < Duration::from_secs(5) => {
                        thread::sleep(Duration::from_millis(10))
                    }
                    result => break result,
                }
            }
        };
        std::fs::write(&path, "[bad").unwrap();
        assert!(poll(&mut theme).is_err());
        assert_eq!(theme.snapshot.doc.base.font_size, 12.);
        std::fs::write(&path, "font_size = 18.0").unwrap();
        assert!(poll(&mut theme).unwrap());
        assert_eq!(theme.snapshot.doc.base.font_size, 18.);
    }
}
