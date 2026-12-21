//! One ordered queue with independent strong and weak capacity. The in-flight
//! head retains its slot through apply, flush, and any ambiguous failure.
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use crate::{Batch, LearningStore, Receipt, StoreError, StoreResult};

struct Write {
    batch: Batch,
    expected: Receipt,
    strong: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Progress {
    pub saved: Receipt,
    pub strong: usize,
    pub weak: usize,
    pub read_only: bool,
    pub error: Option<StoreError>,
}

struct State {
    queue: VecDeque<Arc<Write>>,
    progress: Progress,
    retry: bool,
    idle_flush: bool,
    flushes: u64,
    stopping: bool,
}

pub(super) struct Writer {
    state: Mutex<State>,
    changed: Condvar,
    strong_capacity: usize,
    weak_capacity: usize,
}

impl Writer {
    pub fn start(
        store: Box<dyn LearningStore>,
        saved: Receipt,
        strong_capacity: usize,
        weak_capacity: usize,
    ) -> StoreResult<(Arc<Self>, JoinHandle<()>)> {
        let writer = Arc::new(Self {
            state: Mutex::new(State {
                queue: VecDeque::new(),
                progress: Progress {
                    saved,
                    strong: 0,
                    weak: 0,
                    read_only: false,
                    error: None,
                },
                retry: false,
                idle_flush: false,
                flushes: 0,
                stopping: false,
            }),
            changed: Condvar::new(),
            strong_capacity,
            weak_capacity,
        });
        let worker = writer.clone();
        let handle = thread::Builder::new()
            .name("personal-writer".into())
            .spawn(move || worker.run(store))
            .map_err(|_| StoreError::Io)?;
        Ok((writer, handle))
    }

    pub fn progress(&self) -> Progress {
        self.state.lock().unwrap().progress
    }

    /// The service serializes admission and publishes its staged learner only
    /// if this succeeds. No queue entry can be dropped or renumbered afterward.
    /// Return a rejected batch for disposal outside both critical sections.
    pub fn push(
        &self,
        batch: Batch,
        expected: Receipt,
        strong: bool,
    ) -> Result<Option<StoreError>, (StoreError, Batch)> {
        let mut s = self.state.lock().unwrap();
        if s.stopping {
            return Err((StoreError::Io, batch));
        }
        if s.progress.read_only {
            return Err((StoreError::Busy, batch));
        }
        if strong {
            if s.progress.strong == self.strong_capacity {
                s.progress.read_only = true;
                return Err((StoreError::Busy, batch));
            }
            s.progress.strong += 1;
        } else {
            if s.progress.weak == self.weak_capacity {
                return Err((StoreError::Busy, batch));
            }
            s.progress.weak += 1;
        }
        s.queue.push_back(Arc::new(Write {
            batch,
            expected,
            strong,
        }));
        self.changed.notify_all();
        Ok(s.progress.error)
    }

    fn run(&self, mut store: Box<dyn LearningStore>) {
        // On a flush failure the head has already committed. On an apply
        // failure it may have committed, so retry the exact original batch.
        let mut applied = false;
        let mut s = self.state.lock().unwrap();
        loop {
            if s.stopping {
                return;
            }
            if (s.progress.error.is_some() && !s.retry) || (!s.idle_flush && s.queue.is_empty()) {
                s = self.changed.wait(s).unwrap();
                continue;
            }
            let work = if s.idle_flush {
                None
            } else {
                s.queue.front().cloned()
            };
            drop(s);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Some(write) = &work
                    && !applied
                {
                    if store.apply(&write.batch)? != write.expected {
                        return Err(StoreError::Sequence);
                    }
                    applied = true;
                }
                store.flush()
            }));
            s = self.state.lock().unwrap();
            s.retry = false;
            self.changed.notify_all();
            match result {
                Err(_) => {
                    s.progress.error = Some(StoreError::Io);
                    s.progress.read_only = true;
                    s.stopping = true;
                    return;
                }
                Ok(Err(err)) => {
                    s.progress.error = Some(err);
                    continue;
                }
                Ok(Ok(())) => s.progress.error = None,
            }
            s.flushes += 1;
            if let Some(write) = work {
                s.queue.pop_front();
                s.progress.saved = write.expected;
                if write.strong {
                    s.progress.strong -= 1;
                    s.progress.read_only = false;
                } else {
                    s.progress.weak -= 1;
                }
                applied = false;
                // Drop a potentially large import outside the queue lock.
                drop(s);
                drop(write);
                s = self.state.lock().unwrap();
            } else {
                s.idle_flush = false;
            }
        }
    }

    /// A management caller waits for its own admitted sequence. A checkpoint
    /// (no ticket) captures a finite prefix and also flushes an idle store.
    /// Both may wake a stalled head. A new failure returns to the caller.
    pub fn wait(&self, ticket: Option<Receipt>, deadline: Option<Instant>) -> StoreResult<()> {
        let mut s = self.state.lock().unwrap();
        let seq = ticket
            .map(|r| r.seq)
            .or_else(|| s.queue.back().map(|w| w.expected.seq))
            .unwrap_or(s.progress.saved.seq);
        let idle = ticket.is_none() && s.queue.is_empty();
        let before = s.flushes;
        // A later failure or normal shutdown cannot revoke an earlier commit.
        if ticket.is_some() && s.progress.saved.seq >= seq {
            return Ok(());
        }
        if s.stopping {
            return Err(StoreError::Io);
        }
        s.idle_flush |= idle;
        s.retry = s.progress.error.is_some();
        self.changed.notify_all();
        while s.progress.saved.seq < seq || (idle && s.flushes == before) {
            if let Some(err) = s.progress.error
                && !s.retry
            {
                return Err(err);
            }
            if s.stopping {
                return Err(StoreError::Io);
            }
            s = match deadline {
                None => self.changed.wait(s).unwrap(),
                Some(end) => {
                    let remaining = end
                        .checked_duration_since(Instant::now())
                        .ok_or(StoreError::Busy)?;
                    self.changed.wait_timeout(s, remaining).unwrap().0
                }
            };
        }
        Ok(())
    }

    pub fn stop(&self) {
        self.state.lock().unwrap().stopping = true;
        self.changed.notify_all();
    }
}
