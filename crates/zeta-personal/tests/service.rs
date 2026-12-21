mod common;

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use tempfile::tempdir;
use zeta_personal::{
    ApplyState, Batch, CollectSkip, Cursor, EventId, Exchange, Lang, LearningEvent, LearningSpan,
    LearningStore, LegacyCount, LexemeKey, Mutation, Page, PersonalService, PersonalView, Receipt,
    Reply, ServiceOptions, Snapshot, SqliteStore, StoreConfig, StoreError, StoreResult, SyncError,
    VolatileStore, open_store,
};

const TIMEOUT: Duration = Duration::from_secs(5);

fn name() -> LexemeKey {
    LexemeKey::new(Lang::Chinese, &["lin", "yu", "mo"], "林钰墨").unwrap()
}

fn teach(service: &PersonalService, id: u64) -> ApplyState {
    service.observe(&LearningEvent::new(
        EventId(id),
        service.view(),
        vec![LearningSpan::Selected(vec![name()])],
    ))
}

// Block exactly one batch after admission. The timeout bounds failure paths.
struct Slow {
    store: Box<dyn LearningStore>,
    gate: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
}

impl LearningStore for Slow {
    fn load(&mut self) -> StoreResult<Snapshot> {
        self.store.load()
    }
    fn apply(&mut self, batch: &Batch) -> StoreResult<Receipt> {
        if let Some((started, release)) = self.gate.take() {
            started.send(()).map_err(|_| StoreError::Io)?;
            release
                .recv_timeout(TIMEOUT * 2)
                .map_err(|_| StoreError::Io)?;
        }
        self.store.apply(batch)
    }
    fn export(&mut self, cursor: &Cursor, limit: usize) -> StoreResult<Page> {
        self.store.export(cursor, limit)
    }
    fn flush(&mut self) -> StoreResult<()> {
        self.store.flush()
    }
}

fn slow(store: impl LearningStore + 'static) -> (Slow, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (started, wait) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    (
        Slow {
            store: Box::new(store),
            gate: Some((started, gate)),
        },
        wait,
        release,
    )
}

#[test]
fn read_your_write() {
    let (store, started, release) = slow(VolatileStore::new().unwrap());
    let service = PersonalService::new(Box::new(store)).unwrap();
    let before = service.view();
    let submitted = teach(&service, 1);
    started.recv_timeout(TIMEOUT).unwrap();
    let visible_before_flush = service.snapshot().count(&name()) == 1;
    assert!(visible_before_flush);
    assert_eq!(before.snapshot().count(&name()), 0);
    assert!(matches!(submitted, ApplyState::Visible(_)));
    assert_eq!(service.status().saved.seq, 0);
    release.send(()).unwrap();
    service.flush().unwrap();
    assert_eq!(service.status().saved.seq, 1);
}

#[test]
fn delete_race() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("trial.db");
    let (store, started, release) = slow(SqliteStore::open(&path).unwrap());
    let service = PersonalService::new(Box::new(store)).unwrap();
    let k = name();
    assert!(teach(&service, 1).accepted());
    started.recv_timeout(TIMEOUT).unwrap();
    let old = service.view();
    let deletion = service.forget(k.clone());
    assert_eq!(service.snapshot().entry(&k), None);
    assert_eq!(old.snapshot().count(&k), 1);
    assert_eq!(service.collect(&old, k.clone()), ApplyState::Ignored);
    release.send(()).unwrap();
    assert_eq!(service.save(deletion).unwrap().seq, 2);
    service.shutdown().unwrap();
    assert!(matches!(service.poll(deletion), ApplyState::Saved(_)));
    assert_eq!(service.save(deletion).unwrap().seq, 2);
    let reopened = SqliteStore::open(&path).unwrap().load().unwrap();
    assert_eq!(reopened.entry(&k), None);
    assert_ne!(reopened.barrier(&k), 0);
}

#[test]
fn personal_forget_between_picker_validation_and_subrange_admission() {
    let service = PersonalService::new(Box::new(VolatileStore::new().unwrap())).unwrap();
    let original = name();
    let prefix = LexemeKey::new(Lang::Chinese, &["lin"], "林").unwrap();
    let view = service.view();
    // Freeze the picker just after reading the latest published snapshot.
    // A second connection can forget the source while the first connection
    // still owns its session lock. No sleep or scheduler ordering is needed.
    let checked = service.snapshot();
    assert_eq!(
        view.snapshot().barrier(&original),
        checked.barrier(&original)
    );
    let deletion = std::thread::scope(|scope| {
        scope
            .spawn(|| service.forget(original.clone()))
            .join()
            .unwrap()
    });
    assert!(deletion.accepted());
    assert_ne!(
        checked.barrier(&original),
        service.snapshot().barrier(&original)
    );
    assert_eq!(
        checked.barrier(&prefix),
        service.snapshot().barrier(&prefix)
    );
    let result = service.collect_checked(&view, Some(&original), prefix.clone());
    assert_eq!(result, Err(CollectSkip::Stale));
    assert!(service.snapshot().entry(&prefix).is_none());
    service.checkpoint(TIMEOUT).unwrap();
    assert_eq!(service.status().saved.seq, 1);

    // The same prefix is valid on a fresh offer. Even when already retained,
    // the expired original must never be acknowledged as a duplicate.
    let fresh = service.view();
    let collect = |origin| service.collect_checked(origin, Some(&original), prefix.clone());
    let receipt = service.save(collect(&fresh).unwrap()).unwrap();
    assert_eq!(collect(&fresh), Err(CollectSkip::AlreadyRetained(receipt)));
    assert_eq!(collect(&view), Err(CollectSkip::Stale));
    service.set_paused(true);
    assert_eq!(collect(&fresh), Err(CollectSkip::Stale));
    service.checkpoint(TIMEOUT).unwrap();
    assert_eq!(service.status().saved, receipt);
}

#[test]
fn slow_store() {
    let (store, started, release) = slow(VolatileStore::new().unwrap());
    let service = Arc::new(PersonalService::new(Box::new(store)).unwrap());
    assert!(teach(&service, 1).accepted());
    started.recv_timeout(TIMEOUT).unwrap();
    let (tx, rx) = mpsc::channel();
    let other = service.clone();
    let handle = std::thread::spawn(move || {
        let view = other.view();
        tx.send(common::score(view.as_ref(), &name())).unwrap();
    });
    let result = rx.recv_timeout(TIMEOUT);
    release.send(()).unwrap();
    assert_eq!(result.unwrap(), Some(4.0));
    handle.join().unwrap();
    service.shutdown().unwrap();
}

fn other() -> LexemeKey {
    LexemeKey::new(Lang::Chinese, &["li", "xiang"], "李想").unwrap()
}

fn selected(service: &PersonalService, id: u64, key: LexemeKey) -> LearningEvent {
    LearningEvent::new(
        EventId(id),
        service.view(),
        vec![LearningSpan::Selected(vec![key])],
    )
}

#[test]
fn weak_pressure_preserves_strong_slots_and_overflow_rejects_without_losing_undo() {
    let (store, started, release) = slow(VolatileStore::new().unwrap());
    let service = PersonalService::with_options(
        Box::new(store),
        ServiceOptions {
            strong_capacity: 1,
            weak_capacity: 1,
            mining_capacity: 0,
        },
    )
    .unwrap();
    let weak = |id| {
        LearningEvent::new(
            EventId(id),
            service.view(),
            vec![LearningSpan::Default(other())],
        )
    };
    assert!(service.observe(&weak(1)).accepted());
    started.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(service.checkpoint(Duration::ZERO), Err(StoreError::Busy));
    assert_eq!(
        service.observe(&weak(2)),
        ApplyState::Rejected(StoreError::Busy)
    );
    assert!(teach(&service, 3).accepted());
    let failed_undo = service.undo(EventId(3));
    assert_eq!(failed_undo, ApplyState::Rejected(StoreError::Busy));
    assert_eq!(service.save(failed_undo), Err(StoreError::Busy));
    assert_eq!(service.clear(), ApplyState::Rejected(StoreError::Busy));
    let status = service.status();
    assert!(status.read_only);
    assert_eq!((status.rejected_strong, status.dropped_weak), (2, 1));
    assert_eq!(
        (
            status.pending_writes,
            status.visible.seq,
            status.visible.generation
        ),
        (2, 2, 0)
    );
    assert_eq!(service.snapshot().count(&name()), 1);
    assert_eq!(service.snapshot().count(&other()), 1);
    release.send(()).unwrap();
    service.checkpoint(TIMEOUT).unwrap();
    assert!(!service.status().read_only);
    assert_eq!(service.undo(EventId(2)), ApplyState::Ignored);
    let undo = service.undo(EventId(3));
    assert_eq!(service.save(undo).unwrap().seq, 3);
    assert_eq!(service.snapshot().entry(&name()), None);
    assert_eq!(service.undo(EventId(3)), ApplyState::Ignored);
}

#[test]
fn saturated_import_releases_the_unpublished_batch_and_can_retry() {
    let (store, started, release) = slow(VolatileStore::new().unwrap());
    let service = PersonalService::with_options(
        Box::new(store),
        ServiceOptions {
            strong_capacity: 1,
            ..Default::default()
        },
    )
    .unwrap();
    let origin = service.view();
    let keys = BTreeMap::from([(
        other(),
        LegacyCount {
            explicit: 2,
            last_day: 1,
        },
    )]);
    assert!(teach(&service, 1).accepted());
    started.recv_timeout(TIMEOUT).unwrap();
    assert_eq!(service.import_legacy(&origin, &keys), Err(StoreError::Busy));
    assert_eq!(service.snapshot().entry(&other()), None);
    assert!(!service.snapshot().meta().legacy_imported);
    assert_eq!(service.status().rejected_strong, 1);
    release.send(()).unwrap();
    service.checkpoint(TIMEOUT).unwrap();
    let (count, receipt) = service.import_legacy(&origin, &keys).unwrap();
    assert_eq!((count, receipt.seq), (1, 2));
    assert_eq!(service.snapshot().count(&other()), 2);
}

#[test]
fn prepared_transitions_cannot_overwrite_newer_work_or_cross_service_lifetimes() {
    let dir = tempdir().unwrap();
    let cfg = StoreConfig::beside_legacy(&dir.path().join("old.db")).unwrap();
    let start = || PersonalService::new(open_store(&cfg).unwrap()).unwrap();
    let service = start();
    let e = selected(&service, 2, name());
    let delta = service.prepare(&e);
    let first = service.observe(&selected(&service, 1, other()));
    assert!(first.accepted());
    assert_eq!(
        service.submit(delta),
        ApplyState::Rejected(StoreError::Sequence)
    );
    // The observation itself can still use its original pinned view.
    let second = service.submit(service.prepare(&e));
    assert!(second.accepted());
    assert_eq!(service.observe(&e), ApplyState::Ignored);
    assert_eq!(service.snapshot().count(&other()), 1);
    let page = service.snapshot().export(&Cursor::Start, 1).unwrap();
    let copy = Reply {
        version: 1,
        request_id: 1,
        acknowledged: page.meta.receipt(),
        page,
    };
    let sent = Exchange::new(1, copy.acknowledged);
    let late = selected(&service, 5, name());
    let prepared = service.prepare(&late);
    let deletion = service.forget(name());
    assert!(teach(&service, 3).accepted());
    assert_eq!(service.observe(&late), ApplyState::Ignored);
    assert_eq!(
        service.submit(prepared),
        ApplyState::Rejected(StoreError::Sequence)
    );
    assert_eq!(service.snapshot().count(&name()), 1);
    assert_eq!(
        copy.check_ack(&sent, service.status().visible),
        Err(SyncError::Stale)
    );
    assert_eq!(
        service.snapshot().export(&copy.page.next.unwrap(), 1),
        Err(StoreError::InvalidCursor)
    );
    assert_eq!(service.save(deletion).unwrap().seq, 3);
    let saved = service.save(second).unwrap();
    assert_eq!(saved.seq, 2);
    let pending = selected(&service, 6, name());
    service.shutdown().unwrap();
    let fresh = start();
    assert_eq!(fresh.snapshot().count(&name()), 1);
    assert_eq!(fresh.save(first), Err(StoreError::WrongStore));
    assert_eq!(fresh.observe(&pending), ApplyState::Ignored);
    assert!(teach(&fresh, 1).accepted());
    assert_eq!(fresh.snapshot().count(&name()), 2);
}

#[test]
fn paused_and_replaced_events_are_scoped_to_the_original_view() {
    let service = PersonalService::new(open_store(&StoreConfig::Volatile).unwrap()).unwrap();
    assert!(teach(&service, 1).accepted());
    let replaced = service.replace(EventId(1), &selected(&service, 2, other()));
    assert_eq!(service.save(replaced).unwrap().seq, 2);
    assert_eq!(service.undo(EventId(1)), ApplyState::Ignored);
    assert_eq!(service.snapshot().entry(&name()), None);
    assert_eq!(service.snapshot().count(&other()), 1);
    let stale = selected(&service, 3, name());
    let prepared = service.prepare(&stale);
    service.set_paused(true);
    assert!(service.status().paused);
    assert_eq!(teach(&service, 4), ApplyState::Ignored);
    assert_eq!(service.undo(EventId(2)), ApplyState::Ignored);
    let manual = service.collect(&service.view(), name());
    assert_eq!(service.save(manual).unwrap().seq, 3);
    assert_eq!(
        service.collect(&service.view(), name()),
        ApplyState::Ignored
    );
    assert_eq!(service.snapshot().count(&name()), 0);
    assert!(service.snapshot().entry(&name()).unwrap().flags.retained);
    let paused = selected(&service, 5, name());
    service.set_paused(false);
    assert_eq!(service.observe(&stale), ApplyState::Ignored);
    assert_eq!(service.observe(&paused), ApplyState::Ignored);
    assert_eq!(
        service.submit(prepared),
        ApplyState::Rejected(StoreError::Sequence)
    );
    let prior = service.view();
    let clear = service.clear();
    assert_eq!(service.save(clear).unwrap().generation, 1);
    assert!(service.snapshot().semantic_rows().is_empty());
    assert_eq!(service.collect(&prior, name()), ApplyState::Ignored);
    assert!(service.collect(&service.view(), name()).accepted());
}

fn contexts() -> Vec<Vec<LexemeKey>> {
    let fixture: Vec<Vec<[String; 2]>> =
        serde_json::from_str(include_str!("fixtures/contexts.json")).unwrap();
    fixture
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|[text, reading]| {
                    LexemeKey::new(
                        Lang::Chinese,
                        &reading.split_whitespace().collect::<Vec<_>>(),
                        &text,
                    )
                    .unwrap()
                })
                .collect()
        })
        .collect()
}

#[test]
fn checkpoint_settles_background_promotions_and_disallows_late_revival() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("mining.db");
    let service = PersonalService::new(Box::new(SqliteStore::open(&path).unwrap())).unwrap();
    let view = service.view();
    let submit = |base| {
        for (offset, row) in contexts().into_iter().enumerate() {
            assert!(
                service
                    .observe(&LearningEvent::new(
                        EventId(base + offset as u64),
                        view.clone(),
                        row.into_iter().map(LearningSpan::Default).collect(),
                    ))
                    .accepted()
            );
        }
    };
    submit(1);
    service.checkpoint(TIMEOUT).unwrap();
    let status = service.status();
    assert_eq!(
        (
            status.pending_mining,
            status.pending_writes,
            status.dropped_mining
        ),
        (0, 0, 0)
    );
    assert_eq!(status.saved, status.visible);
    assert!(service.snapshot().entry(&name()).unwrap().flags.mined);
    service.save(service.forget(name())).unwrap();
    // The sources have no barriers, only the composite discovered on the miner does.
    submit(4);
    service.shutdown().unwrap();
    assert_eq!(service.status().pending_mining, 0);
    let reopened = SqliteStore::open(&path).unwrap().load().unwrap();
    assert_eq!(reopened.entry(&name()), None);
    assert_eq!(reopened.count(&contexts()[0][0]), 6);
}

#[test]
fn explicit_only_retires_mining_but_keeps_timed_partial_feedback() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let clock = Arc::new(AtomicU64::new(86_400));
    let now = clock.clone();
    let service = PersonalService::with_clock(
        open_store(&StoreConfig::Volatile).unwrap(),
        ServiceOptions {
            mining_capacity: 0,
            ..Default::default()
        },
        move || now.load(Ordering::Relaxed),
    )
    .unwrap();
    for (offset, row) in contexts().into_iter().enumerate() {
        let state = service.observe(&LearningEvent::new(
            EventId(offset as u64),
            service.view(),
            row.into_iter().map(LearningSpan::Partial).collect(),
        ));
        assert_eq!(state, ApplyState::Transient);
    }
    service.flush().unwrap();
    let status = service.status();
    assert_eq!(
        (
            status.pending_fragments,
            status.pending_mining,
            status.saved.seq
        ),
        (0, 0, 0)
    );
    let keys = &contexts()[0];
    let view = service.view();
    assert!(view.pair(&keys[0], &keys[1]) > 0.);
    assert_eq!(service.undo(EventId(1)), ApplyState::Transient);
    clock.fetch_add(1800, Ordering::Relaxed);
    assert_eq!(service.view().pair(&keys[0], &keys[1]), 0.);
    assert!(view.pair(&keys[0], &keys[1]) > 0.);
    assert_eq!(service.undo(EventId(0)), ApplyState::Ignored);
    assert!(service.snapshot().semantic_rows().is_empty());
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Failure {
    #[default]
    Healthy,
    Load,
    Before,
    After,
    WrongReceipt,
    Flush,
    Panic,
}

#[derive(Default)]
struct Control {
    failure: Failure,
    attempts: Vec<Batch>,
    flushes: usize,
}

struct Faulty {
    inner: SqliteStore,
    control: Arc<Mutex<Control>>,
}

impl LearningStore for Faulty {
    fn load(&mut self) -> StoreResult<Snapshot> {
        if self.control.lock().unwrap().failure == Failure::Load {
            return Err(StoreError::InvalidStorage);
        }
        self.inner.load()
    }

    fn apply(&mut self, batch: &Batch) -> StoreResult<Receipt> {
        let failure = {
            let mut c = self.control.lock().unwrap();
            c.attempts.push(batch.clone());
            c.failure
        };
        match failure {
            Failure::Before => Err(StoreError::Io),
            Failure::Panic => panic!("worker error"),
            Failure::After => {
                self.inner.apply(batch)?;
                Err(StoreError::Io)
            }
            Failure::WrongReceipt => {
                let mut ack = self.inner.apply(batch)?;
                ack.generation += 1;
                Ok(ack)
            }
            _ => self.inner.apply(batch),
        }
    }

    fn export(&mut self, cursor: &Cursor, limit: usize) -> StoreResult<Page> {
        self.inner.export(cursor, limit)
    }

    fn flush(&mut self) -> StoreResult<()> {
        let mut c = self.control.lock().unwrap();
        c.flushes += 1;
        if c.failure == Failure::Flush {
            return Err(StoreError::Io);
        }
        self.inner.flush()
    }
}

fn faulty(path: &std::path::Path) -> (PersonalService, Arc<Mutex<Control>>) {
    let control = Arc::new(Mutex::new(Control::default()));
    let store = Faulty {
        inner: SqliteStore::open(path).unwrap(),
        control: control.clone(),
    };
    (PersonalService::new(Box::new(store)).unwrap(), control)
}

#[test]
fn retry_of_an_uncertain_delete_stays_ahead_of_later_learning() {
    for failure in [Failure::Before, Failure::After, Failure::WrongReceipt] {
        let dir = tempdir().unwrap();
        let path = dir.path().join("failed.db");
        let (service, c) = faulty(&path);
        service.save(teach(&service, 1)).unwrap();
        c.lock().unwrap().failure = failure;
        let deleted = service.forget(name());
        let later = service.observe(&selected(&service, 2, other()));
        let err = if failure == Failure::WrongReceipt {
            StoreError::Sequence
        } else {
            StoreError::Io
        };
        assert_eq!(service.save(deleted), Err(err));
        assert_eq!(service.flush(), Err(err));
        assert_eq!(service.status().saved.seq, 1);
        assert_eq!(service.status().pending_writes, 2);
        assert_eq!(service.status().save_error, Some(err));
        assert!(matches!(service.poll(deleted), ApplyState::Unsaved(_,e) if e==err));
        assert!(matches!(service.poll(later), ApplyState::Unsaved(_,e) if e==err));
        assert_eq!(service.snapshot().entry(&name()), None);
        assert_eq!(service.snapshot().count(&other()), 1);
        {
            let mut control = c.lock().unwrap();
            let deletion = &control.attempts[1];
            assert_eq!(deletion.mutations, vec![Mutation::Forget(name())]);
            assert!(control.attempts[1..].iter().all(|b| b == deletion));
            control.failure = Failure::Healthy;
        }
        assert_eq!(service.save(deleted).unwrap().seq, 2);
        assert!(matches!(service.poll(deleted), ApplyState::Saved(_)));
        assert_eq!(service.save(later).unwrap().seq, 3);
        service.shutdown().unwrap();
        let reopened = SqliteStore::open(&path).unwrap().load().unwrap();
        assert_eq!(reopened.entry(&name()), None);
        assert_eq!(reopened.count(&other()), 1);
        assert_eq!(reopened.meta().seq, 3);
        assert_eq!(service.status().save_error, None);
    }
}

#[test]
fn a_failed_flush_retries_only_flush_and_never_clears_later_learning() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("clear.db");
    let (service, c) = faulty(&path);
    service.save(teach(&service, 1)).unwrap();
    c.lock().unwrap().failure = Failure::Flush;
    let cleared = service.clear();
    assert_eq!(service.save(cleared), Err(StoreError::Io));
    assert_eq!(service.snapshot().meta().generation, 1);
    assert_eq!(service.snapshot().entry(&name()), None);
    assert!(teach(&service, 2).accepted());
    assert_eq!(service.save(cleared), Err(StoreError::Io));
    assert_eq!(c.lock().unwrap().attempts.len(), 2);
    c.lock().unwrap().failure = Failure::Healthy;
    let ack = service.save(cleared).unwrap();
    assert_eq!((ack.seq, ack.generation), (2, 1));
    assert_eq!(service.save(cleared), Ok(ack));
    service.shutdown().unwrap();
    let control = c.lock().unwrap();
    assert_eq!(control.attempts.len(), 3);
    assert!(control.flushes > 3);
    let reopened = SqliteStore::open(&path).unwrap().load().unwrap();
    assert_eq!(reopened.count(&name()), 1);
    assert_eq!(reopened.meta().generation, 1);
    assert!(reopened.meta().legacy_suppressed());
}

#[test]
fn delayed_migration_returns_the_admitted_count_and_waits_for_the_marker() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("legacy.db");
    let (service, c) = faulty(&path);
    let origin = service.view();
    let old = LegacyCount {
        explicit: 4,
        last_day: 2,
    };
    let keys = BTreeMap::from([(name(), old), (other(), old)]);
    assert!(service.forget(other()).accepted());
    assert!(teach(&service, 1).accepted());
    let (count, receipt) = service.import_legacy(&origin, &keys).unwrap();
    assert_eq!((count, receipt.seq), (1, 3));
    assert_eq!(service.snapshot().count(&name()), 5);
    assert!(service.snapshot().entry(&name()).unwrap().flags.legacy);
    assert_eq!(service.snapshot().entry(&other()), None);
    assert_eq!(service.import_legacy(&origin, &keys), Ok((0, receipt)));
    service.save(service.clear()).unwrap();
    assert_eq!(service.import_legacy(&origin, &keys).unwrap().0, 0);
    assert_eq!(service.snapshot().entry(&name()), None);
    service.shutdown().unwrap();
    assert_eq!(c.lock().unwrap().attempts.len(), 4);

    let path = dir.path().join("pending.db");
    let (service, c) = faulty(&path);
    let origin = service.view();
    c.lock().unwrap().failure = Failure::Flush;
    assert_eq!(service.import_legacy(&origin, &keys), Err(StoreError::Io));
    assert_eq!(service.import_legacy(&origin, &keys), Err(StoreError::Io));
    c.lock().unwrap().failure = Failure::Healthy;
    let (count, receipt) = service.import_legacy(&origin, &keys).unwrap();
    assert_eq!((count, receipt.seq), (0, 1));
    assert_eq!(service.snapshot().count(&name()), 4);
    assert_eq!(service.snapshot().count(&other()), 4);
    assert_eq!(c.lock().unwrap().attempts.len(), 1);
}

#[test]
fn unexpected_writer_exit_is_an_observable_read_only_failure() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("panic.db");
    let (service, c) = faulty(&path);
    let first = service.collect(&service.view(), other());
    let saved = service.save(first).unwrap();
    c.lock().unwrap().failure = Failure::Panic;
    let accepted = teach(&service, 1);
    assert_eq!(service.save(accepted), Err(StoreError::Io));
    assert!(matches!(service.poll(first), ApplyState::Saved(_)));
    assert_eq!(service.save(first), Ok(saved));
    assert!(service.status().read_only);
    assert_eq!(service.snapshot().count(&name()), 1);
    assert_eq!(service.clear(), ApplyState::Rejected(StoreError::Io));
    assert_eq!(service.shutdown(), Err(StoreError::Io));
    assert_eq!(service.shutdown(), Err(StoreError::Io));
    assert_eq!(
        SqliteStore::open(&path)
            .unwrap()
            .load()
            .unwrap()
            .entry(&name()),
        None
    );
}

#[test]
fn startup_failure_preserves_the_original_and_normal_drop_drains() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("old.db");
    {
        let service = PersonalService::new(Box::new(SqliteStore::open(&path).unwrap())).unwrap();
        for i in 1..=10 {
            assert!(teach(&service, i).accepted());
        }
    }
    let control = Arc::new(Mutex::new(Control {
        failure: Failure::Load,
        ..Default::default()
    }));
    let store = Faulty {
        inner: SqliteStore::open(&path).unwrap(),
        control: control.clone(),
    };
    let bytes = fs::read(&path).unwrap();
    assert!(matches!(
        PersonalService::new(Box::new(store)),
        Err(StoreError::InvalidStorage)
    ));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(control.lock().unwrap().attempts.is_empty());
    assert_eq!(
        SqliteStore::open(&path)
            .unwrap()
            .load()
            .unwrap()
            .count(&name()),
        10
    );
    assert_eq!(
        StoreConfig::beside_legacy(&dir.path().join("personal-v1.db")),
        Err(StoreError::InvalidStorage)
    );
}

#[test]
fn abnormal_exit_recovers_exactly_the_last_saved_version() {
    // A private test process exits with one write deterministically blocked.
    // The process owns a fresh directory and never connects to a daemon.
    const CHILD: &str = "ZETA_T13_CRASH_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        assert_eq!(
            fs::canonicalize(".").unwrap(),
            fs::canonicalize(root).unwrap()
        );
        let (store, started, _release) =
            slow(SqliteStore::open(std::path::Path::new("test.db")).unwrap());
        let service = PersonalService::new(Box::new(store)).unwrap();
        assert!(service.forget(name()).accepted());
        started.recv_timeout(TIMEOUT).unwrap();
        assert_eq!(service.snapshot().entry(&name()), None);
        assert_eq!(service.status().saved.seq, 1);
        std::process::exit(41);
    }
    let dir = tempdir().unwrap();
    let path = dir.path().join("test.db");
    let service = PersonalService::new(Box::new(SqliteStore::open(&path).unwrap())).unwrap();
    let saved = service.save(teach(&service, 1)).unwrap();
    service.shutdown().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .current_dir(dir.path())
        .env(CHILD, dir.path())
        .args([
            "--exact",
            "abnormal_exit_recovers_exactly_the_last_saved_version",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(41));
    let reopened = SqliteStore::open(&path).unwrap().load().unwrap();
    assert_eq!(reopened.count(&name()), 1);
    assert_eq!(reopened.meta().receipt(), saved);
}

#[test]
fn a_reader_can_pin_the_previous_view_during_an_unpublished_transition() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (entered, staged) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let gate = Mutex::new(gate);
    let block = Arc::new(AtomicBool::new(false));
    let worker = block.clone();
    let service = Arc::new(
        PersonalService::with_clock(
            open_store(&StoreConfig::Volatile).unwrap(),
            ServiceOptions::default(),
            move || {
                if worker.swap(false, Ordering::Relaxed) {
                    entered.send(()).unwrap();
                    gate.lock().unwrap().recv_timeout(TIMEOUT * 2).unwrap();
                }
                0
            },
        )
        .unwrap(),
    );
    let event = selected(&service, 1, name());
    block.store(true, Ordering::Relaxed);
    let updater = service.clone();
    let submission = std::thread::spawn(move || updater.observe(&event));
    staged.recv_timeout(TIMEOUT).unwrap();
    let reader = service.clone();
    let (read, pinned) = mpsc::channel();
    let lookup = std::thread::spawn(move || {
        read.send((reader.snapshot().count(&name()), reader.view()))
            .unwrap();
    });
    let checking = service.clone();
    let (send, receive) = mpsc::channel();
    let check = std::thread::spawn(move || {
        send.send((
            checking.checkpoint(Duration::ZERO),
            checking.checkpoint(Duration::from_millis(1)),
        ))
        .unwrap();
    });
    let before = pinned.recv_timeout(TIMEOUT);
    let timed = receive.recv_timeout(TIMEOUT);
    release.send(()).unwrap();
    assert!(submission.join().unwrap().accepted());
    check.join().unwrap();
    assert_eq!(timed, Ok((Err(StoreError::Busy), Err(StoreError::Busy))));
    lookup.join().unwrap();
    let (count, pinned) = before.unwrap();
    assert_eq!(count, 0);
    assert_eq!(pinned.snapshot().count(&name()), 0);
    assert_eq!(service.snapshot().count(&name()), 1);
}

#[test]
fn checkpoint_deadline_includes_a_stalled_mining_callback() {
    let (entered, mining) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let gate = Mutex::new(Some(gate));
    let observer = std::thread::current().id();
    let service = Arc::new(
        PersonalService::with_clock(
            open_store(&StoreConfig::Volatile).unwrap(),
            ServiceOptions::default(),
            move || {
                if std::thread::current().id() != observer
                    && let Some(gate) = gate.lock().unwrap().take()
                {
                    entered.send(()).unwrap();
                    gate.recv_timeout(TIMEOUT * 2).unwrap();
                }
                0
            },
        )
        .unwrap(),
    );
    let event = LearningEvent::new(
        EventId(1),
        service.view(),
        contexts()
            .remove(0)
            .into_iter()
            .map(LearningSpan::Default)
            .collect(),
    );
    assert!(service.observe(&event).accepted());
    mining.recv_timeout(TIMEOUT).unwrap();
    let checking = service.clone();
    let (send, receive) = mpsc::channel();
    let check = std::thread::spawn(move || {
        send.send(checking.checkpoint(Duration::from_millis(1)))
            .unwrap();
    });
    let timed = receive.recv_timeout(TIMEOUT);
    release.send(()).unwrap();
    check.join().unwrap();
    assert_eq!(timed, Ok(Err(StoreError::Busy)));
    service.checkpoint(TIMEOUT).unwrap();
    assert_eq!(service.status().pending_mining, 0);
    assert!(service.status().pending_fragments > 0);
}

#[test]
fn admission_behind_a_known_failure_immediately_reports_unsaved() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("pending.db");
    let (service, c) = faulty(&path);
    c.lock().unwrap().failure = Failure::Before;
    assert_eq!(service.save(teach(&service, 1)), Err(StoreError::Io));
    let second = teach(&service, 2);
    assert!(matches!(second, ApplyState::Unsaved(_, StoreError::Io)));
    assert_eq!(service.snapshot().count(&name()), 2);
    c.lock().unwrap().failure = Failure::Healthy;
    assert_eq!(service.save(second).unwrap().seq, 2);
}

#[test]
fn migration_distinguishes_durable_storage_and_replays_live_keys_in_order() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("personal.db");
    let ram = PersonalService::new(Box::new(VolatileStore::new().unwrap())).unwrap();
    assert!(!ram.is_persistent());
    let open = || PersonalService::new(Box::new(SqliteStore::open(&path).unwrap())).unwrap();
    let service = open();
    assert!(service.is_persistent());
    let removed = LexemeKey::new(Lang::Chinese, &["lin"], "林").unwrap();
    let mut expected = [name(), other()];
    expected.sort();
    for key in expected.iter().rev().chain([&removed]) {
        service
            .save(service.collect(&service.view(), key.clone()))
            .unwrap();
    }
    service.save(service.forget(removed)).unwrap();
    service.shutdown().unwrap();
    drop(service);
    let reopened = open();
    let snapshot = reopened.snapshot();
    assert!(snapshot.entries().map(|e| &e.key).eq(expected.iter()));
}
