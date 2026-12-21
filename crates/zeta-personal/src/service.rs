//! One service per local user. Only admitted transitions change the immutable
//! views. The writer reports durability and never publishes a replacement view.
use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::writer::Writer;
use crate::{
    Batch, CollectSkip, Delta, EventId, Learner, LearningEvent, LearningStore, LearningView,
    LegacyCount, LexemeKey, MiningJob, Mutation, Receipt, Snapshot, SnapshotId, StoreError,
    StoreResult,
};

#[derive(Clone, Copy, Debug)]
pub struct ServiceOptions {
    pub strong_capacity: usize,
    pub weak_capacity: usize,
    /// Zero retires mining tickets at admission (e.g. explicit-only replay).
    pub mining_capacity: usize,
}

impl Default for ServiceOptions {
    fn default() -> Self {
        Self {
            strong_capacity: 256,
            weak_capacity: 128,
            mining_capacity: 32,
        }
    }
}

/// A service-local proof of admission. A receipt alone cannot prove that a
/// particular command was accepted in this lifetime of the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveTicket {
    owner: SnapshotId,
    receipt: Receipt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum ApplyState {
    Ignored,
    Rejected(StoreError),
    /// Only ephemeral evidence changed. There is no durable batch to await.
    Transient,
    Visible(SaveTicket),
    Saved(SaveTicket),
    Unsaved(SaveTicket, StoreError),
}

impl ApplyState {
    pub fn accepted(self) -> bool {
        !matches!(self, Self::Ignored | Self::Rejected(_))
    }

    fn ticket(self) -> StoreResult<SaveTicket> {
        match self {
            Self::Visible(t) | Self::Saved(t) | Self::Unsaved(t, _) => Ok(t),
            Self::Rejected(e) => Err(e),
            _ => Err(StoreError::InvalidBatch),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ServiceStatus {
    pub visible: Receipt,
    pub saved: Receipt,
    pub save_error: Option<StoreError>,
    pub read_only: bool,
    pub paused: bool,
    pub closed: bool,
    pub pending_writes: usize,
    pub pending_mining: usize,
    pub pending_fragments: usize,
    pub rejected_strong: u64,
    pub dropped_weak: u64,
    pub dropped_mining: u64,
}

struct Front {
    jobs: VecDeque<MiningJob>,
    closing: bool,
    rejected_strong: u64,
    dropped_weak: u64,
    dropped_mining: u64,
}

impl Front {
    fn reject(&mut self, strong: bool, err: StoreError) -> ApplyState {
        if strong {
            self.rejected_strong += 1;
        } else {
            self.dropped_weak += 1;
        }
        ApplyState::Rejected(err)
    }
}

// Checkpoints never acquire the foreground mutex. A clock or mining
// callback can stall with that mutex held, even during timed wakeups.
#[derive(Default)]
struct Work {
    started: u64,
    completed: u64,
    issued: u64,
    finished: u64,
}

struct Core {
    owner: SnapshotId,
    // Writers serialize on front. Readers only clone the last publication,
    // even while a new transition is being computed.
    published: RwLock<Arc<Learner>>,
    front: Mutex<Front>,
    mining_capacity: usize,
    jobs_ready: Condvar,
    work: Mutex<Work>,
    settled: Condvar,
    writer: Arc<Writer>,
}

impl Core {
    fn learner(&self) -> Arc<Learner> {
        self.published.read().unwrap().clone()
    }

    fn ticket(&self, receipt: Receipt) -> SaveTicket {
        SaveTicket {
            owner: self.owner,
            receipt,
        }
    }

    fn update(&self, prepare: impl FnOnce(&mut Learner) -> Delta) -> ApplyState {
        let Ok(state) = self.try_update(|l| Ok::<_, Infallible>(prepare(l)));
        state
    }

    fn try_update<E>(
        &self,
        prepare: impl FnOnce(&mut Learner) -> Result<Delta, E>,
    ) -> Result<ApplyState, E> {
        let mut front = self.front.lock().unwrap();
        if front.closing {
            return Ok(ApplyState::Rejected(StoreError::Io));
        }
        self.work.lock().unwrap().started += 1;
        let mut next = (*self.learner()).clone();
        let state = prepare(&mut next).map(|delta| self.admit(&mut front, next, delta));
        self.work.lock().unwrap().completed += 1;
        self.settled.notify_all();
        state
    }

    fn admit(&self, front: &mut Front, mut next: Learner, mut delta: Delta) -> ApplyState {
        if delta.is_ignored() {
            return ApplyState::Ignored;
        }
        let strong = delta.is_strong();
        if self.mining_capacity == 0 {
            delta.skip_mining();
        }
        match next.accept(delta) {
            Ok((batch, job)) => self.publish(front, next, batch, job, strong),
            Err(err) => ApplyState::Rejected(err),
        }
    }

    /// Staging only mutates private tree branches. A failed reservation drops
    /// all tentative changes, including undo, recency and the event identity.
    fn publish(
        &self,
        front: &mut Front,
        next: Learner,
        batch: Option<Batch>,
        job: Option<MiningJob>,
        strong: bool,
    ) -> ApplyState {
        let receipt = next.snapshot().meta().receipt();
        // A fast writer can run as soon as push returns. Pinning a new view
        // must see the corresponding publication before any acknowledgement.
        let mut slot = self.published.write().unwrap();
        let state = if let Some(batch) = batch {
            let ticket = self.ticket(receipt);
            match self.writer.push(batch, receipt, strong) {
                Ok(Some(err)) => ApplyState::Unsaved(ticket, err),
                Ok(None) => ApplyState::Visible(ticket),
                Err((err, rejected)) => {
                    drop(slot);
                    // A rejected import may own many thousands of keys.
                    drop(rejected);
                    return front.reject(strong, err);
                }
            }
        } else if self.writer.progress().read_only {
            return front.reject(strong, StoreError::Busy);
        } else {
            ApplyState::Transient
        };
        let old = std::mem::replace(&mut *slot, Arc::new(next));
        // A clear can retire large trees. Release the publication lock first.
        drop(slot);
        drop(old);
        if let Some(job) = job {
            let mut work = self.work.lock().unwrap();
            if work.issued - work.finished < self.mining_capacity as u64 {
                front.jobs.push_back(job);
                work.issued += 1;
                self.jobs_ready.notify_one();
            } else {
                // Drop speculative work only. Its unusable ticket expires
                // with the bounded event record.
                front.dropped_mining += 1;
            }
        }
        state
    }

    fn mine(&self) {
        let mut front = self.front.lock().unwrap();
        loop {
            let Some(job) = front.jobs.pop_front() else {
                if front.closing {
                    return;
                }
                front = self.jobs_ready.wait(front).unwrap();
                continue;
            };
            drop(front);
            let result = job.run();
            front = self.front.lock().unwrap();
            // Validate the original ticket and barriers on the latest learner,
            // including work received after a deletion, pause or replacement.
            let mut next = (*self.learner()).clone();
            let delta = next.finish_mining(result);
            if let ApplyState::Rejected(_) = self.admit(&mut front, next, delta) {
                front.dropped_mining += 1;
            }
            self.work.lock().unwrap().finished += 1;
            self.settled.notify_all();
        }
    }

    fn drain(&self, deadline: Option<Instant>) -> StoreResult<()> {
        let mut work = self.work.lock().unwrap();
        let started = work.started;
        let mut issued = None;
        loop {
            // Include jobs issued by the current admission. Once it finishes,
            // freeze the mining watermark so new requests cannot starve us.
            if work.completed >= started && work.finished >= *issued.get_or_insert(work.issued) {
                break;
            }
            work = match deadline {
                None => self.settled.wait(work).unwrap(),
                Some(end) => {
                    let remaining = end
                        .checked_duration_since(Instant::now())
                        .ok_or(StoreError::Busy)?;
                    self.settled.wait_timeout(work, remaining).unwrap().0
                }
            };
        }
        drop(work);
        self.writer.wait(None, deadline)
    }
}

struct Workers {
    miner: JoinHandle<()>,
    writer: JoinHandle<()>,
}

pub struct PersonalService {
    persistent: bool,
    core: Arc<Core>,
    workers: Mutex<Option<Workers>>,
}

impl PersonalService {
    /// Propagate open/load errors. The caller decides whether to continue
    /// with learning disabled. Never substitute an empty store on failure.
    pub fn new(store: Box<dyn LearningStore>) -> StoreResult<Self> {
        Self::with_options(store, ServiceOptions::default())
    }

    pub fn with_options(
        store: Box<dyn LearningStore>,
        options: ServiceOptions,
    ) -> StoreResult<Self> {
        Self::start(store, options, Learner::new)
    }

    pub fn with_clock(
        store: Box<dyn LearningStore>,
        options: ServiceOptions,
        clock: impl Fn() -> u64 + Send + Sync + 'static,
    ) -> StoreResult<Self> {
        Self::start(store, options, |snapshot| {
            Learner::with_clock(snapshot, clock)
        })
    }

    fn start(
        mut store: Box<dyn LearningStore>,
        options: ServiceOptions,
        make: impl FnOnce(Arc<Snapshot>) -> Learner,
    ) -> StoreResult<Self> {
        if options.strong_capacity == 0 {
            return Err(StoreError::InvalidBatch);
        }
        let persistent = store.is_persistent();
        let learner = make(Arc::new(store.load()?));
        let (io, writer) = Writer::start(
            store,
            learner.snapshot().meta().receipt(),
            options.strong_capacity,
            options.weak_capacity,
        )?;
        let core = Arc::new(Core {
            owner: SnapshotId::new(),
            published: RwLock::new(Arc::new(learner)),
            front: Mutex::new(Front {
                jobs: VecDeque::new(),
                closing: false,
                rejected_strong: 0,
                dropped_weak: 0,
                dropped_mining: 0,
            }),
            mining_capacity: options.mining_capacity,
            jobs_ready: Condvar::new(),
            work: Mutex::new(Work::default()),
            settled: Condvar::new(),
            writer: io,
        });
        let shared = core.clone();
        let Ok(miner) = thread::Builder::new()
            .name("personal-miner".into())
            .spawn(move || shared.mine())
        else {
            core.writer.stop();
            let _ = writer.join();
            return Err(StoreError::Io);
        };
        Ok(Self {
            persistent,
            core,
            workers: Mutex::new(Some(Workers { miner, writer })),
        })
    }

    /// Whether the writer persists data across restarts. A migration must
    /// also wait for the save receipt before retiring any legacy rows.
    pub fn is_persistent(&self) -> bool {
        self.persistent
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.core.learner().snapshot()
    }

    /// Pin one view at composition start. Its snapshot has the same guards
    /// and uses the same clock as the short-lived evidence.
    pub fn view(&self) -> Arc<LearningView> {
        self.core.learner().view()
    }

    /// A prepared transition can race another admission. On Sequence,
    /// prepare again with the original event and its original pinned view.
    pub fn prepare(&self, event: &LearningEvent) -> Delta {
        (*self.core.learner()).clone().observe(event)
    }

    pub fn submit(&self, delta: Delta) -> ApplyState {
        self.core.update(|_| delta)
    }

    pub fn observe(&self, event: &LearningEvent) -> ApplyState {
        self.core.update(|l| l.observe(event))
    }

    pub fn replace(&self, old: EventId, event: &LearningEvent) -> ApplyState {
        self.core.update(|l| l.replace(old, event))
    }

    pub fn undo(&self, id: EventId) -> ApplyState {
        self.core.update(|l| l.undo(id))
    }

    pub fn set_paused(&self, paused: bool) {
        let front = self.core.front.lock().unwrap();
        let mut next = (*self.core.learner()).clone();
        if !front.closing && next.is_paused() != paused {
            next.set_paused(paused);
            let _old =
                std::mem::replace(&mut *self.core.published.write().unwrap(), Arc::new(next));
        }
    }

    pub fn collect(&self, origin: &LearningView, key: LexemeKey) -> ApplyState {
        self.collect_checked(origin, None, key)
            .unwrap_or(ApplyState::Ignored)
    }

    /// A picker must pass the full original offer even if the user selected
    /// a subrange or edited its reading. Management uses None. Both deletion
    /// barriers and duplicate status are checked under the same admission lock.
    pub fn collect_checked(
        &self,
        origin: &LearningView,
        original: Option<&LexemeKey>,
        key: LexemeKey,
    ) -> Result<ApplyState, CollectSkip> {
        self.core
            .try_update(|l| l.collect_checked(origin, original, key))
    }

    pub fn forget(&self, key: LexemeKey) -> ApplyState {
        self.core.update(|l| l.forget(key))
    }

    pub fn clear(&self) -> ApplyState {
        self.core.update(Learner::clear)
    }

    pub fn status(&self) -> ServiceStatus {
        let front = self.core.front.lock().unwrap();
        let learner = self.core.learner();
        let progress = self.core.writer.progress();
        let work = self.core.work.lock().unwrap();
        ServiceStatus {
            visible: learner.snapshot().meta().receipt(),
            saved: progress.saved,
            save_error: progress.error,
            read_only: front.closing || progress.read_only,
            paused: learner.is_paused(),
            closed: front.closing,
            pending_writes: progress.strong + progress.weak,
            pending_mining: (work.issued - work.finished) as usize,
            pending_fragments: learner.pending_fragments(),
            rejected_strong: front.rejected_strong,
            dropped_weak: front.dropped_weak,
            dropped_mining: front.dropped_mining,
        }
    }

    /// Nonblocking status of a specific admission. Earlier saved tickets
    /// remain valid through later clears in this service's ordered stream.
    pub fn poll(&self, state: ApplyState) -> ApplyState {
        let Ok(ticket) = state.ticket() else {
            return state;
        };
        if ticket.owner != self.core.owner {
            return ApplyState::Rejected(StoreError::WrongStore);
        }
        let progress = self.core.writer.progress();
        if progress.saved.seq >= ticket.receipt.seq {
            ApplyState::Saved(ticket)
        } else if let Some(err) = progress.error {
            ApplyState::Unsaved(ticket, err)
        } else {
            ApplyState::Visible(ticket)
        }
    }

    /// Blocking management completion. On failure retry with this same
    /// admission, without repeating the operation (in particular, Clear).
    pub fn save(&self, state: ApplyState) -> StoreResult<Receipt> {
        let ticket = self.poll(state).ticket()?;
        self.core.writer.wait(Some(ticket.receipt), None)?;
        Ok(ticket.receipt)
    }

    /// Stage validated aggregates outside the foreground lock. Return the
    /// actual admitted key count and receipt only after the batch is saved.
    /// Suppression on a repeated request still requires the marker to save.
    pub fn import_legacy(
        &self,
        origin: &LearningView,
        keys: &BTreeMap<LexemeKey, LegacyCount>,
    ) -> StoreResult<(usize, Receipt)> {
        let base = self.core.learner();
        let mut next = (*base).clone();
        let delta = next.import_legacy(origin, keys)?;
        if delta.is_ignored() {
            let meta = *base.snapshot().meta();
            if meta.store_id != origin.snapshot().meta().store_id {
                return Err(StoreError::WrongStore);
            }
            if !meta.legacy_suppressed() {
                return Err(StoreError::Sequence);
            }
            let receipt = meta.receipt();
            self.core.writer.wait(Some(receipt), None)?;
            return Ok((0, receipt));
        }
        let count = delta
            .mutations()
            .iter()
            .filter(|m| matches!(m, Mutation::Word { .. }))
            .count();
        let (batch, job) = next.accept(delta)?;
        let state = {
            let mut front = self.core.front.lock().unwrap();
            if front.closing || !Arc::ptr_eq(&self.core.learner(), &base) {
                return Err(StoreError::Sequence);
            }
            self.core.publish(&mut front, next, batch, job, true)
        };
        Ok((count, self.save(state)?))
    }

    /// Settle mining issued before this call, then flush the accepted prefix
    /// including its promotions. Never call this on the key path.
    pub fn flush(&self) -> StoreResult<()> {
        self.core.drain(None)
    }

    /// A bounded wait for offline checkpoints. Busy means the checkpoint did
    /// not finish in time. The worker and all admitted work remain live.
    pub fn checkpoint(&self, timeout: Duration) -> StoreResult<()> {
        self.core.drain(Some(
            Instant::now()
                .checked_add(timeout)
                .ok_or(StoreError::InvalidBatch)?,
        ))
    }

    /// Close admission, drain, and release the store even with other Arc
    /// owners. Call explicitly so the daemon can report a failed drain.
    pub fn shutdown(&self) -> StoreResult<()> {
        let mut workers = self.workers.lock().unwrap();
        let Some(Workers { miner, writer }) = workers.take() else {
            return self.core.writer.progress().error.map_or(Ok(()), Err);
        };
        self.core.front.lock().unwrap().closing = true;
        self.core.jobs_ready.notify_one();
        let mined = miner.join().map_err(|_| StoreError::Io);
        let saved = self.core.writer.wait(None, None);
        self.core.writer.stop();
        writer.join().map_err(|_| StoreError::Io)?;
        mined.and(saved)
    }
}

impl Drop for PersonalService {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
