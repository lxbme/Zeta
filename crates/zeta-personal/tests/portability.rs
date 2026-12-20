use std::fs;
use std::sync::{Arc, OnceLock};

use tempfile::tempdir;
use zeta_engine::{
    Bundle, DecodeInput, Decoder, Lang, LexemeKey, Manifest, PathCandidate, PersonalView, compile,
};
use zeta_personal::{
    Batch, Cursor, Exchange, Flags, LearningStore, Mutation, Page, Receipt, Reply, Snapshot,
    SqliteStore, StoreError, StoreResult, SyncError, SyncResult, SyncTransport, VolatileStore,
    copy_verified, copy_verified_with_limit,
};

const DAY: u32 = 6_000;

fn key(text: &str, reading: &[&str]) -> LexemeKey {
    LexemeKey::new(Lang::Chinese, reading, text).unwrap()
}

fn word(k: &LexemeKey) -> Mutation {
    Mutation::Word {
        key: k.clone(),
        explicit: 1,
        ordinary: 2,
        last_day: DAY,
        flags: Flags::default(),
    }
}

fn write(store: &mut dyn LearningStore, changes: Vec<Mutation>) -> Snapshot {
    let batch = store.load().unwrap().meta().batch(changes).unwrap();
    store.apply(&batch).unwrap();
    store.load().unwrap()
}

fn seed(store: &mut dyn LearningStore) -> Snapshot {
    let name = key("李想", &["li", "xiang"]);
    let verb = key("我叫", &["wo", "jiao"]);
    write(store, vec![word(&name)]);
    write(store, vec![Mutation::Forget(name.clone())]);
    write(
        store,
        vec![
            word(&key("行", &["xing"])),
            word(&key("行", &["hang"])),
            word(&key("行", &["hang"])),
            word(&verb),
            Mutation::Word {
                key: name.clone(),
                explicit: 1,
                ordinary: 0,
                last_day: DAY - 1,
                flags: Flags {
                    retained: true,
                    ..Flags::default()
                },
            },
            Mutation::Pair {
                left: verb,
                right: name,
                count: 3,
                last_day: DAY,
            },
            Mutation::Forget(key("星", &["xing"])),
            Mutation::MarkLegacyImported,
        ],
    )
}

fn candidates(view: &Snapshot) -> Vec<PathCandidate> {
    static BUNDLE: OnceLock<Arc<Bundle>> = OnceLock::new();
    let bundle = BUNDLE.get_or_init(|| {
        let dir = tempdir().unwrap();
        let path = |name| dir.path().join(name);
        fs::write(
            path("words"),
            "我叫\two jiao\t20\n理想\tli xiang\t20\n李想\tli xiang\t5\n",
        )
        .unwrap();
        fs::write(
            path("manifest"),
            "[[sources]]\npath='words'\nformat='lexicon'\n",
        )
        .unwrap();
        let manifest = Manifest::load(&path("manifest")).unwrap();
        let report = compile(&manifest, &path("out")).unwrap();
        assert!(report.sources[0].rejected.is_empty());
        Arc::new(Bundle::open(&path("out")).unwrap())
    });
    Decoder::new(bundle.clone()).decode(&DecodeInput::new("wojiaolixiang"), &view.at_day(DAY))
}

#[test]
fn round_trip() {
    let dir = tempdir().unwrap();
    let old = dir.path().join("source.db");
    let new = dir.path().join("destination.db");
    let mut src = SqliteStore::open(&old).unwrap();
    let before = seed(&mut src);
    let mut memory = VolatileStore::new().unwrap();
    let first = copy_verified_with_limit(&mut src, &mut memory, 1).unwrap();
    assert_eq!(first.source, before.meta().receipt());
    assert_eq!(first.pages, 7);
    assert_eq!(first.rows, 7);
    assert_ne!(first.destination.store_id, first.source.store_id);
    let mut dst = SqliteStore::open(&new).unwrap();
    let second = copy_verified_with_limit(&mut memory, &mut dst, 3).unwrap();
    assert_eq!(second.source, first.destination);
    assert_eq!(second.pages, 3);
    assert_ne!(second.destination.store_id, first.source.store_id);
    drop(dst);
    let after = SqliteStore::open(&new).unwrap().load().unwrap();
    assert_eq!(before.semantic_rows(), after.semantic_rows());
    assert_eq!(after.meta().receipt(), second.destination);
    assert!(after.meta().legacy_imported);
    assert_ne!(before.last_digest(), after.last_digest());
    let name = key("李想", &["li", "xiang"]);
    assert!(after.entry(&name).unwrap().flags.retained);
    assert!(after.barrier(&name) > 0);
    assert_eq!(after.count(&key("行", &["hang"])), 6);
    assert_eq!(after.count(&key("行", &["xing"])), 3);
    assert_eq!(
        after.at_day(DAY).pair(&key("我叫", &["wo", "jiao"]), &name),
        2.
    );
    let ranked = candidates(&before);
    assert_eq!(ranked[0].text, "我叫李想");
    assert!(ranked.iter().any(|p| p.text == "我叫理想"));
    assert_eq!(ranked, candidates(&memory.load().unwrap()));
    assert_eq!(ranked, candidates(&after));
    drop(src);
    let reopened = SqliteStore::open(&old).unwrap().load().unwrap();
    assert_eq!(reopened.meta(), before.meta());
    assert_eq!(reopened.semantic_rows(), before.semantic_rows());
}

// The coordinator and transport implementations live only in this test.
// Disabled means no outstanding request and no deferred work.
#[derive(Default)]
struct Coordinator {
    transport: Option<Peer>,
    issued: u64,
    outstanding: Option<Exchange>,
}

impl Coordinator {
    fn poll(&mut self, local: &Snapshot) -> SyncResult<Option<Reply>> {
        self.outstanding = None;
        let Some(transport) = &mut self.transport else {
            return Ok(None);
        };
        self.issued += 1;
        let request = Exchange::new(self.issued, local.meta().receipt());
        let reply = transport.exchange(request)?;
        self.outstanding = Some(request);
        Ok(Some(reply))
    }

    fn acknowledge(&mut self, reply: &Reply, current: &Snapshot) -> SyncResult<()> {
        let sent = self.outstanding.take().ok_or(SyncError::InvalidReply)?;
        reply.check_ack(&sent, current.meta().receipt())
    }
}

struct Peer {
    remote: VolatileStore,
    calls: Vec<Exchange>,
    next: Option<SyncResult<Reply>>,
}

impl Peer {
    fn new() -> Self {
        let mut remote = VolatileStore::new().unwrap();
        seed(&mut remote);
        Self {
            remote,
            calls: vec![],
            next: None,
        }
    }
}

impl SyncTransport for Peer {
    fn exchange(&mut self, request: Exchange) -> SyncResult<Reply> {
        self.calls.push(request);
        self.next.take().unwrap_or_else(|| {
            Ok(Reply {
                version: request.version,
                request_id: request.request_id,
                acknowledged: request.local,
                page: self.remote.export(&Cursor::Start, 16).unwrap(),
            })
        })
    }
}

#[test]
fn offline() {
    let mut store = VolatileStore::new().unwrap();
    let mut peer = Peer::new();
    let mut coordinator = Coordinator::default();
    let view = seed(&mut store);
    assert!(coordinator.poll(&view).unwrap().is_none());
    assert!(coordinator.outstanding.is_none());
    peer.next = Some(Err(SyncError::Timeout));
    coordinator.transport = Some(peer);
    assert_eq!(candidates(&view)[0].text, "我叫李想");
    let calls_during_decode = coordinator.transport.as_ref().unwrap().calls.len();
    assert_eq!(calls_during_decode, 0);
    assert_eq!(coordinator.poll(&view), Err(SyncError::Timeout));
    assert!(coordinator.outstanding.is_none());
    assert_eq!(
        coordinator.transport.unwrap().calls,
        [Exchange::new(1, view.meta().receipt())]
    );
    assert_eq!(store.load().unwrap().semantic_rows(), view.semantic_rows());
    let saved = write(&mut store, vec![word(&key("林", &["lin"]))]);
    assert_eq!(saved.count(&key("林", &["lin"])), 3);
}

#[test]
fn duplicate_and_late_replies_cannot_restore_a_deleted_word() {
    let mut local = VolatileStore::new().unwrap();
    let initial = seed(&mut local);
    let mut coordinator = Coordinator {
        transport: Some(Peer::new()),
        ..Coordinator::default()
    };
    let reply = coordinator.poll(&initial).unwrap().unwrap();
    let sent = coordinator.outstanding.unwrap();
    let receipt = initial.meta().receipt();
    assert_ne!(reply.page.meta.store_id, receipt.store_id);
    coordinator.acknowledge(&reply, &initial).unwrap();
    assert_eq!(
        coordinator.acknowledge(&reply, &initial),
        Err(SyncError::InvalidReply)
    );
    let mut incompatible = reply.clone();
    incompatible.version += 1;
    assert_eq!(
        incompatible.check_ack(&sent, receipt),
        Err(SyncError::InvalidReply)
    );
    let mut mismatched = reply.clone();
    mismatched.acknowledged.seq += 1;
    assert_eq!(
        mismatched.check_ack(&sent, receipt),
        Err(SyncError::InvalidReply)
    );
    let mut unknown = reply.clone();
    unknown.page.major += 1;
    assert_eq!(
        unknown.check_ack(&sent, receipt),
        Err(SyncError::InvalidReply)
    );
    coordinator.transport.as_mut().unwrap().next = Some(Ok(reply));
    let repeated = coordinator.poll(&initial).unwrap().unwrap();
    assert_eq!(
        coordinator.acknowledge(&repeated, &initial),
        Err(SyncError::InvalidReply)
    );
    let late = coordinator.poll(&initial).unwrap().unwrap();
    let k = key("李想", &["li", "xiang"]);
    assert!(
        late.page
            .rows
            .iter()
            .any(|row| matches!(row, zeta_personal::Row::Word(e) if e.key == k))
    );
    let deleted = write(&mut local, vec![Mutation::Forget(k.clone())]);
    assert_eq!(
        coordinator.acknowledge(&late, &deleted),
        Err(SyncError::Stale)
    );
    assert!(local.load().unwrap().entry(&k).is_none());
    assert!(local.load().unwrap().barrier(&k) > initial.barrier(&k));
    assert_eq!(local.load().unwrap().meta(), deleted.meta());
}

#[test]
fn subscription_changes_leave_local_learning_and_management_available() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("local.db");
    let mut local = SqliteStore::open(&path).unwrap();
    let before = seed(&mut local);
    let mut coordinator = Coordinator {
        transport: Some(Peer::new()),
        ..Coordinator::default()
    };
    let reply = coordinator.poll(&before).unwrap().unwrap();
    coordinator.acknowledge(&reply, &before).unwrap();
    coordinator.transport.as_mut().unwrap().next = Some(Err(SyncError::Unsubscribed));
    assert_eq!(coordinator.poll(&before), Err(SyncError::Unsubscribed));
    coordinator.transport = None;
    assert_eq!(local.load().unwrap().meta(), before.meta());
    assert_eq!(candidates(&local.load().unwrap()), candidates(&before));
    let k = key("航", &["hang"]);
    let saved = write(&mut local, vec![word(&k)]);
    assert_eq!(coordinator.poll(&saved), Ok(None));
    assert!(coordinator.outstanding.is_none());
    drop(local);
    let mut reopened = SqliteStore::open(&path).unwrap();
    assert_eq!(reopened.load().unwrap().count(&k), 3);
    let deleted = write(&mut reopened, vec![Mutation::Forget(k.clone())]);
    assert!(deleted.entry(&k).is_none());
    let cleared = write(&mut reopened, vec![Mutation::Clear]);
    drop(reopened);
    let durable = SqliteStore::open(&path).unwrap().load().unwrap();
    assert_eq!(durable.meta(), cleared.meta());
    assert!(durable.semantic_rows().is_empty());
}

#[test]
fn stale_transfer() {
    let mut src = VolatileStore::new().unwrap();
    seed(&mut src);
    let mut used = VolatileStore::new().unwrap();
    let before = write(&mut used, vec![word(&key("林", &["lin"]))]);
    let restore_into_nonempty = copy_verified(&mut src, &mut used);
    assert!(restore_into_nonempty.is_err());
    assert_eq!(used.load().unwrap().semantic_rows(), before.semantic_rows());
    let cleared = write(&mut used, vec![Mutation::Clear]);
    assert!(copy_verified(&mut src, &mut used).is_err());
    assert_eq!(used.load().unwrap().meta(), cleared.meta());
    assert!(used.load().unwrap().semantic_rows().is_empty());
    let restored = copy_verified(&mut used, &mut VolatileStore::new().unwrap()).unwrap();
    assert_eq!(restored.rows, 0);
    assert_eq!(restored.destination.generation, cleared.meta().generation);
}

#[test]
fn isolated_switch_rolls_back_a_failed_reopen_and_clears_managed_copies() {
    let dir = tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    let select = |name: &str| {
        fs::write(path("pending"), name).unwrap();
        fs::rename(path("pending"), path("active")).unwrap();
    };
    let open = || SqliteStore::open(&path(&fs::read_to_string(path("active")).unwrap()));
    select("old.db");
    let mut old = open().unwrap();
    let before = seed(&mut old);
    let name = key("李想", &["li", "xiang"]);
    old.flush().unwrap();
    let mut next = SqliteStore::open(&path("new.db")).unwrap();
    copy_verified(&mut old, &mut next).unwrap();
    assert_eq!(candidates(&before), candidates(&next.load().unwrap()));
    drop(old);
    drop(next);

    // Another writer holds the freshly staged database when the switch occurs.
    let lock = SqliteStore::open(&path("new.db")).unwrap();
    select("new.db");
    assert!(matches!(open(), Err(StoreError::Busy)));
    select("old.db");
    let mut old = open().unwrap();
    let recovered = old.load().unwrap();
    assert_eq!(recovered.meta(), before.meta());
    assert_eq!(recovered.semantic_rows(), before.semantic_rows());
    drop(lock);

    // Learning resumed on the original, so retry from a new snapshot and file.
    let resumed = write(&mut old, vec![word(&name)]);
    let stale_old = resumed.meta().batch(vec![word(&name)]).unwrap();
    old.flush().unwrap();
    fs::remove_file(path("new.db")).unwrap();
    let mut next = SqliteStore::open(&path("new.db")).unwrap();
    let report = copy_verified(&mut old, &mut next).unwrap();
    assert_eq!(candidates(&resumed), candidates(&next.load().unwrap()));
    drop(old);
    drop(next);
    select("new.db");
    let mut active = open().unwrap();
    assert_eq!(active.load().unwrap().meta().receipt(), report.destination);
    assert_eq!(active.load().unwrap().count(&name), 4);
    assert_eq!(active.apply(&stale_old), Err(StoreError::WrongStore));
    let learned = write(&mut active, vec![word(&key("林", &["lin"]))]);
    let stale_new = learned.meta().batch(vec![word(&name)]).unwrap();
    let mut backup = SqliteStore::open(&path("old.db")).unwrap();
    assert_eq!(
        backup.load().unwrap().semantic_rows(),
        resumed.semantic_rows()
    );
    for (store, stale) in [(&mut active, stale_new), (&mut backup, stale_old)] {
        let cleared = write(store, vec![Mutation::Clear]);
        assert_eq!(store.apply(&stale), Err(StoreError::WrongGeneration));
        assert!(cleared.meta().legacy_suppressed());
    }
    drop(active);
    drop(backup);
    for filename in ["old.db", "new.db"] {
        select(filename);
        let view = open().unwrap().load().unwrap();
        assert!(view.semantic_rows().is_empty());
        assert!(view.meta().legacy_suppressed());
    }
}

// A third-party backend may acknowledge the apply but fail verification.
#[derive(Clone, Copy)]
enum DestinationFault {
    SameIdentity(Receipt),
    WrongReceipt,
    Flush,
    MissingBarrier,
}

struct FaultyDestination(VolatileStore, DestinationFault);

impl LearningStore for FaultyDestination {
    fn load(&mut self) -> StoreResult<Snapshot> {
        let saved = self.0.load()?;
        match self.1 {
            DestinationFault::SameIdentity(source) => {
                let mut meta = *saved.meta();
                meta.store_id = source.store_id;
                Snapshot::from_rows(meta, None, [])
            }
            DestinationFault::MissingBarrier if saved.meta().seq > 0 => {
                let mut rows = saved.semantic_rows();
                rows.pop();
                Snapshot::from_rows(*saved.meta(), saved.last_digest(), rows)
            }
            _ => Ok(saved),
        }
    }

    fn apply(&mut self, batch: &Batch) -> StoreResult<Receipt> {
        let mut receipt = self.0.apply(batch)?;
        if matches!(self.1, DestinationFault::WrongReceipt) {
            receipt.seq += 1;
        }
        Ok(receipt)
    }

    fn export(&mut self, cursor: &Cursor, limit: usize) -> StoreResult<Page> {
        self.0.export(cursor, limit)
    }

    fn flush(&mut self) -> StoreResult<()> {
        if matches!(self.1, DestinationFault::Flush) {
            return Err(StoreError::Io);
        }
        self.0.flush()
    }
}

#[test]
fn failed_destination_verification_never_reports_a_successful_copy() {
    let mut src = VolatileStore::new().unwrap();
    let original = seed(&mut src);
    for (fault, error) in [
        (
            DestinationFault::SameIdentity(original.meta().receipt()),
            StoreError::WrongStore,
        ),
        (DestinationFault::WrongReceipt, StoreError::InvalidStorage),
        (DestinationFault::Flush, StoreError::Io),
        (DestinationFault::MissingBarrier, StoreError::InvalidStorage),
    ] {
        let mut dst = FaultyDestination(VolatileStore::new().unwrap(), fault);
        assert_eq!(copy_verified(&mut src, &mut dst), Err(error));
        assert_eq!(src.load().unwrap().meta(), original.meta());
        assert_eq!(
            src.load().unwrap().semantic_rows(),
            original.semantic_rows()
        );
    }
}

#[derive(Debug, Clone, Copy)]
enum Fault {
    Major,
    Minor,
    Repeated,
    Truncated,
    Cursor,
    MissingEnd,
    Changed,
    ChangedAfterLastPage,
    Interrupted,
}

struct FaultySource {
    store: VolatileStore,
    fault: Fault,
}

impl LearningStore for FaultySource {
    fn load(&mut self) -> StoreResult<Snapshot> {
        self.store.load()
    }

    fn apply(&mut self, _: &Batch) -> StoreResult<Receipt> {
        panic!("transfer wrote to the source")
    }

    fn export(&mut self, cursor: &Cursor, limit: usize) -> StoreResult<Page> {
        let mut page = self.store.export(cursor, limit)?;
        if page.ordinal == 1 {
            match self.fault {
                Fault::Major => page.major += 1,
                Fault::Minor => page.minor += 1,
                Fault::Repeated => return self.store.export(&Cursor::Start, limit),
                Fault::Truncated => {
                    page.rows.pop();
                    page.next = None;
                    page.done = true;
                }
                Fault::Cursor => page.next = Some(Cursor::Start),
                Fault::Changed => {
                    write(&mut self.store, vec![Mutation::Clear]);
                }
                Fault::Interrupted => return Err(StoreError::Io),
                _ => {}
            }
        }
        if page.done {
            match self.fault {
                Fault::MissingEnd => page.done = false,
                Fault::ChangedAfterLastPage => {
                    write(&mut self.store, vec![Mutation::Clear]);
                }
                _ => {}
            }
        }
        Ok(page)
    }

    fn flush(&mut self) -> StoreResult<()> {
        self.store.flush()
    }
}

#[test]
fn invalid_or_interrupted_exports_never_install_partial_rows() {
    for fault in [
        Fault::Major,
        Fault::Minor,
        Fault::Repeated,
        Fault::Truncated,
        Fault::Cursor,
        Fault::MissingEnd,
        Fault::Changed,
        Fault::ChangedAfterLastPage,
        Fault::Interrupted,
    ] {
        let mut src = FaultySource {
            store: VolatileStore::new().unwrap(),
            fault,
        };
        seed(&mut src.store);
        let temp = tempdir().unwrap();
        let path = temp.path().join("staging.db");
        let mut dst = SqliteStore::open(&path).unwrap();
        let fresh = dst.load().unwrap();
        let err = copy_verified_with_limit(&mut src, &mut dst, 2).unwrap_err();
        match fault {
            Fault::Major | Fault::Minor => assert_eq!(err, StoreError::UnsupportedFormat),
            Fault::Interrupted => assert_eq!(err, StoreError::Io),
            _ => assert_eq!(err, StoreError::InvalidCursor, "{fault:?}"),
        }
        drop(dst);
        let reopened = SqliteStore::open(&path).unwrap().load().unwrap();
        assert_eq!(reopened.meta(), fresh.meta(), "{fault:?}");
        assert!(reopened.semantic_rows().is_empty());
        temp.close().unwrap();
        assert!(!path.exists());
    }
}
