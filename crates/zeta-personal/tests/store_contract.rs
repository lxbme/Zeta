use zeta_personal::{Cursor, Flags, LearningStore, Mutation, Snapshot, VolatileStore};
use zeta_personal::{Lang, LexemeKey, PersonalHit, PersonalView, SYLLABLES, SyllableId};

const DAY: u32 = 600;

fn key(text: &str) -> LexemeKey {
    LexemeKey::new(Lang::Chinese, &["li"], text).unwrap()
}

fn word(k: &LexemeKey) -> Mutation {
    Mutation::Word {
        key: k.clone(),
        explicit: 1,
        ordinary: 0,
        last_day: DAY,
        flags: Flags::default(),
    }
}

fn pair(left: &LexemeKey, right: &LexemeKey, last_day: u32) -> Mutation {
    Mutation::Pair {
        left: left.clone(),
        right: right.clone(),
        count: 1,
        last_day,
    }
}

fn add(store: &mut dyn LearningStore, mutations: Vec<Mutation>) -> Snapshot {
    let batch = store.load().unwrap().meta().batch(mutations).unwrap();
    store.apply(&batch).unwrap();
    store.load().unwrap()
}

fn run_contract(make: impl Fn() -> Box<dyn LearningStore>) {
    let mut store = make();
    let mut other = make();
    let empty = store.load().unwrap();
    assert_eq!(empty.meta().seq, 0);
    assert!(empty.semantic_rows().is_empty());
    let page = store.export(&Cursor::default(), 2).unwrap();
    assert!(page.rows.is_empty() && page.done && page.next.is_none());
    assert!(store.export(&Cursor::default(), 0).is_err());
    assert!(LexemeKey::new(Lang::Chinese, &["invalid"], "李").is_err());
    let k = key("李");
    let batch = empty.meta().batch(vec![word(&k)]).unwrap();
    assert!(other.apply(&batch).is_err());
    let first = store.apply(&batch).unwrap();
    assert_eq!(store.apply(&batch).unwrap(), first);
    assert_eq!(store.load().unwrap().count(&k), 1);
    assert_eq!(empty.count(&k), 0);
    let mut conflict = batch.clone();
    conflict.mutations = vec![word(&key("里"))];
    assert!(store.apply(&conflict).is_err());
    let mut next = store.load().unwrap().meta().batch(vec![word(&k)]).unwrap();
    next.seq += 1;
    assert!(store.apply(&next).is_err());
    next.previous_seq += 1;
    assert!(store.apply(&next).is_err());
    let orphan = store
        .load()
        .unwrap()
        .meta()
        .batch(vec![word(&k), pair(&k, &key("里"), DAY)])
        .unwrap();
    assert!(store.apply(&orphan).is_err());
    assert_eq!(store.load().unwrap().count(&k), 1);

    let l = key("里");
    let r = key("理");
    let saved = add(
        &mut *store,
        vec![word(&r), word(&l), pair(&k, &l, DAY), pair(&r, &k, DAY)],
    );
    assert!(store.apply(&batch).is_err());
    let mut page = store.export(&Cursor::default(), 1).unwrap();
    let stale = page.next.clone().unwrap();
    assert!(other.export(&stale, 1).is_err());
    let mut rows = page.rows;
    let mut i = 0;
    while !page.done {
        i += 1;
        page = store.export(&page.next.unwrap(), 2).unwrap();
        assert_eq!(page.ordinal, i);
        assert_eq!(page.meta, *saved.meta());
        rows.extend(page.rows);
    }
    assert!(page.next.is_none());
    assert_eq!(rows, saved.semantic_rows());
    assert_eq!(rows.len(), 5);
    let removed = add(&mut *store, vec![Mutation::Forget(k.clone())]);
    assert!(store.export(&stale, 1).is_err());
    assert!(removed.entry(&k).is_none());
    assert!(removed.barrier(&k) > saved.key_version(&k));
    assert_eq!(removed.outgoing(&k).count(), 0);
    assert_eq!(removed.outgoing(&r).count(), 0);
    assert_eq!(saved.outgoing(&r).count(), 1);
    assert_eq!(removed.count(&r), 1);
    let weak = Mutation::Word {
        key: k.clone(),
        explicit: 0,
        ordinary: 1,
        last_day: DAY,
        flags: Flags::default(),
    };
    assert!(
        store
            .apply(&removed.meta().batch(vec![weak]).unwrap())
            .is_err()
    );
    let taught = add(&mut *store, vec![word(&k)]);
    assert!(taught.key_version(&k) > removed.barrier(&k));
    assert_eq!(taught.barrier(&k), removed.barrier(&k));

    let clear = taught.meta().batch(vec![Mutation::Clear]).unwrap();
    let receipt = store.apply(&clear).unwrap();
    assert_eq!(receipt.generation, clear.generation + 1);
    assert_eq!(receipt, store.apply(&clear).unwrap());
    let cleared = store.load().unwrap();
    assert!(cleared.semantic_rows().is_empty());
    assert!(cleared.meta().legacy_suppressed());
    let mut stale = cleared.meta().batch(vec![word(&k)]).unwrap();
    stale.generation = clear.generation;
    assert!(store.apply(&stale).is_err());
    assert!(store.apply(&batch).is_err());
    assert!(store.apply(&clear).is_ok());
    store.flush().unwrap();

    check_prefixes(&mut *store);
    check_pairs(&mut *store);
    check_undo_dates(&mut *other);
}

fn check_undo_dates(store: &mut dyn LearningStore) {
    let left = key("李");
    let right = key("理");
    add(
        store,
        vec![word(&left), word(&right), pair(&left, &right, DAY)],
    );
    let update = |by, last_day| {
        vec![
            Mutation::Pair {
                left: left.clone(),
                right: right.clone(),
                count: by,
                last_day,
            },
            Mutation::Word {
                key: left.clone(),
                explicit: by,
                ordinary: 0,
                last_day,
                flags: Flags::default(),
            },
        ]
    };
    let current = add(store, update(2, DAY + 90));
    assert_eq!(current.entry(&left).unwrap().last_day, DAY + 90);
    assert_eq!(
        current.pair_entry(&left, &right).unwrap().last_day,
        DAY + 90
    );
    let no_advance = add(store, update(-1, DAY + 120));
    assert_eq!(no_advance.entry(&left).unwrap().last_day, DAY + 90);
    assert_eq!(
        no_advance.pair_entry(&left, &right).unwrap().last_day,
        DAY + 90
    );
    let undo = no_advance.meta().batch(update(-1, DAY)).unwrap();
    let receipt = store.apply(&undo).unwrap();
    assert_eq!(store.apply(&undo).unwrap(), receipt);
    let conflicting = no_advance.meta().batch(update(-1, DAY + 1)).unwrap();
    assert!(store.apply(&conflicting).is_err());
    let restored = store.load().unwrap();
    assert_eq!(restored.entry(&left).unwrap().last_day, DAY);
    assert_eq!(restored.entry(&left).unwrap().explicit, 1);
    assert_eq!(restored.pair_entry(&left, &right).unwrap().last_day, DAY);
    assert_eq!(restored.pair_entry(&left, &right).unwrap().count, 1);
}

#[test]
fn volatile_contract() {
    run_contract(|| Box::new(VolatileStore::new().unwrap()));
}

#[test]
fn sqlite_contract() {
    let dir = tempfile::tempdir().unwrap();
    let stores = std::cell::Cell::new(0);
    run_contract(|| {
        let i = stores.get();
        stores.set(i + 1);
        Box::new(zeta_personal::SqliteStore::open(&dir.path().join(format!("{i}.db"))).unwrap())
    });
}

#[test]
fn wrong_generation() {
    let mut store = VolatileStore::new().unwrap();
    let mut stale = store
        .load()
        .unwrap()
        .meta()
        .batch(vec![word(&key("李"))])
        .unwrap();
    stale.generation += 1;
    assert!(store.apply(&stale).is_err());
}

#[test]
fn bounded_pairs() {
    check_pairs(&mut VolatileStore::new().unwrap());
}

fn check_pairs(store: &mut dyn LearningStore) {
    let left = key("李");
    let mut changes = vec![word(&left)];
    for i in 0..18 {
        let right = key(&format!("里{i}"));
        changes.push(word(&right));
        changes.push(pair(&left, &right, DAY + i));
    }
    let snapshot = add(store, changes);
    assert_eq!(snapshot.outgoing(&left).count(), 16);
    assert!(snapshot.pair_entry(&left, &key("里0")).is_none());
    assert!(snapshot.pair_entry(&left, &key("里1")).is_none());
    assert!(snapshot.pair_entry(&left, &key("里17")).is_some());
    let mut cursor = Cursor::default();
    let mut exported = Vec::new();
    loop {
        let page = store.export(&cursor, 3).unwrap();
        exported.extend(page.rows);
        if page.done {
            break;
        }
        cursor = page.next.unwrap();
    }
    assert_eq!(exported, snapshot.semantic_rows());
    let after = add(
        store,
        vec![Mutation::Forget(key("里0")), Mutation::Forget(key("里17"))],
    );
    assert_eq!(after.outgoing(&left).count(), 15);
}

fn id(s: &str) -> SyllableId {
    SyllableId(SYLLABLES.binary_search(&s).unwrap() as u16)
}

fn hits(snapshot: &Snapshot, ids: &[SyllableId]) -> Vec<(Option<String>, bool)> {
    let mut result = Vec::new();
    snapshot.visit(ids, &mut |hit| {
        result.push((hit.key().map(|k| k.text().to_owned()), hit.has_children()))
    });
    result
}

fn check_prefixes(store: &mut dyn LearningStore) {
    let cn = |text, spelling: &[&str]| LexemeKey::new(Lang::Chinese, spelling, text).unwrap();
    let walk = cn("行", &["xing"]);
    let row = cn("行", &["hang"]);
    let line = cn("航", &["hang"]);
    let sector = cn("行业", &["hang", "ye"]);
    let name = cn("林钰墨", &["lin", "yu", "mo"]);
    let s = add(
        store,
        [&walk, &row, &line, &sector, &name]
            .into_iter()
            .map(word)
            .collect(),
    );
    assert_eq!(
        hits(&s, &[id("hang")]),
        [(Some("航".into()), true), (Some("行".into()), true)]
    );
    assert_eq!(hits(&s, &[id("xing")]), [(Some("行".into()), false)]);
    assert_eq!(hits(&s, &[id("lin"), id("yu")]), [(None, true)]);
    assert!(hits(&s, &[id("lin"), id("ye")]).is_empty());
    let remap = |s: &str| Some(SyllableId(id(s).0 + 1000));
    let rebound = s.remap(remap).unwrap();
    assert_ne!(s.version(), rebound.version());
    assert!(s.remap(|_| Some(SyllableId(0))).is_err());
    assert!(s.remap(|_| None).is_err());
    assert!(hits(&rebound, &[id("xing")]).is_empty());
    assert_eq!(
        hits(&rebound, &[remap("hang").unwrap()]),
        hits(&s, &[id("hang")])
    );
    assert_eq!(s.semantic_rows(), rebound.semantic_rows());
    let forgotten = add(store, vec![Mutation::Forget(row.clone())]);
    assert!(forgotten.entry(&row).is_none());
    assert!(forgotten.entry(&walk).is_some());
    assert_eq!(hits(&forgotten, &[id("hang")]), [(Some("航".into()), true)]);
}

#[test]
fn log_evidence_decays_without_changing_counts() {
    let strong = key("李");
    let weak = key("里");
    let mut store = VolatileStore::new().unwrap();
    let s = add(
        &mut store,
        vec![
            word(&strong),
            Mutation::Word {
                key: weak.clone(),
                explicit: 0,
                ordinary: 1,
                last_day: DAY,
                flags: Flags::default(),
            },
            pair(&strong, &weak, DAY),
        ],
    )
    .at_day(DAY);
    fn evidence(s: &Snapshot, k: &LexemeKey) -> f32 {
        let mut score = 0.;
        s.visit(&[id("li")], &mut |hit| {
            if let PersonalHit::Word { key, evidence, .. } = hit
                && *key == k
            {
                score = *evidence;
            }
        });
        score
    }
    let old = s.at_day(DAY + 90);
    assert!((evidence(&s, &strong) - 4.).abs() < 0.001);
    assert!(evidence(&s, &weak) > 0. && evidence(&s, &weak) <= 1.);
    assert!(evidence(&old, &strong) < evidence(&s, &strong));
    assert!(s.pair(&strong, &weak) > old.pair(&strong, &weak));
    assert_eq!(old.semantic_rows(), s.semantic_rows());
    assert_ne!(old.version(), s.version());
}

#[test]
fn changed_retry_fields_and_counter_overflow_do_not_modify_state() {
    let mut store = VolatileStore::new().unwrap();
    let left = key("梨");
    let right = key("丽");
    let initial = store.load().unwrap();
    let batch = initial
        .meta()
        .batch(vec![word(&left), word(&right), pair(&left, &right, DAY)])
        .unwrap();
    let saved = store.apply(&batch).unwrap();
    let snapshot = store.load().unwrap();
    assert!(snapshot.snapshot_id().is_some());
    assert_ne!(snapshot.snapshot_id(), initial.snapshot_id());
    let mut changed = batch.clone();
    changed.previous_seq = 5;
    assert!(store.apply(&changed).is_err());
    changed = batch.clone();
    changed.mutations.swap(0, 1);
    assert!(store.apply(&changed).is_err());
    changed = batch.clone();
    if let Mutation::Pair { last_day, .. } = &mut changed.mutations[2] {
        *last_day += 1;
    }
    assert!(store.apply(&changed).is_err());
    changed = batch.clone();
    if let Mutation::Word { flags, .. } = &mut changed.mutations[0] {
        flags.mined = true;
    }
    assert!(store.apply(&changed).is_err());
    for delta in [i64::MAX, i64::MIN, u32::MAX as i64, -2] {
        let too_much = Mutation::Word {
            key: left.clone(),
            explicit: delta,
            ordinary: 0,
            last_day: DAY,
            flags: Flags::default(),
        };
        let update = snapshot.meta().batch(vec![word(&right), too_much]).unwrap();
        assert!(store.apply(&update).is_err());
    }
    assert_eq!(store.apply(&batch).unwrap(), saved);
    let final_view = store.load().unwrap();
    assert_eq!(final_view.semantic_rows(), snapshot.semantic_rows());
    assert_eq!(final_view.snapshot_id(), snapshot.snapshot_id());
}

#[test]
fn restore_reconstructs_only_valid_rows_on_a_fresh_store() {
    use zeta_personal::{Row, canonical_key};
    assert!(canonical_key(Lang::Chinese, &["Li"], "李").is_err());
    assert!(canonical_key(Lang::Chinese, &["li"], "李").is_ok());
    let mut store = VolatileStore::new().unwrap();
    let k = key("李");
    let r = key("里");
    let source = add(
        &mut store,
        vec![
            Mutation::Forget(k.clone()),
            word(&k),
            word(&r),
            pair(&k, &r, DAY),
            Mutation::MarkLegacyImported,
        ],
    );
    let rows = source.semantic_rows();
    let reconstruct = |data| Snapshot::from_rows(*source.meta(), source.last_digest(), data);
    assert!(Snapshot::from_rows(*source.meta(), None, rows.clone()).is_err());
    assert!(reconstruct(vec![rows[0].clone(), rows[0].clone()]).is_err());
    assert!(reconstruct(vec![rows[2].clone()]).is_err());
    let mut stale = rows.clone();
    if let Some(Row::Barrier { version, .. }) = stale.last_mut() {
        *version = u64::MAX;
    }
    assert!(reconstruct(stale).is_err());
    let reloaded = reconstruct(rows.clone()).unwrap();
    assert_eq!(reloaded.semantic_rows(), rows);
    assert_ne!(reloaded.snapshot_id(), source.snapshot_id());
    let restore = Mutation::Restore {
        generation: source.meta().generation,
        legacy_imported: true,
        rows,
    };
    let mut dst = VolatileStore::new().unwrap();
    let copied = add(&mut dst, vec![restore.clone()]);
    assert_ne!(copied.meta().store_id, source.meta().store_id);
    assert_eq!(copied.semantic_rows(), source.semantic_rows());
    assert!(copied.meta().legacy_suppressed());
    let mut cursor = Cursor::default();
    let mut all = Vec::new();
    loop {
        let page = dst.export(&cursor, 1).unwrap();
        all.extend(page.rows);
        if page.done {
            break;
        }
        cursor = page.next.unwrap();
    }
    assert_eq!(all, copied.semantic_rows());
    let cleared = add(&mut dst, vec![Mutation::Clear]);
    let batch = cleared.meta().batch(vec![restore]).unwrap();
    assert!(dst.apply(&batch).is_err());
}

#[test]
fn deletion_barriers_survive_undo_and_explicit_relearning() {
    let k = key("梨");
    let mut store = VolatileStore::new().unwrap();
    let old = add(&mut store, vec![word(&k), word(&k), word(&k)]);
    let minus = Mutation::Word {
        key: k.clone(),
        explicit: -3,
        ordinary: 0,
        last_day: DAY,
        flags: Flags::default(),
    };
    let undone = add(&mut store, vec![minus]);
    assert!(undone.entry(&k).is_none());
    assert_eq!(undone.barrier(&k), old.barrier(&k));
    let deleted = add(&mut store, vec![Mutation::Forget(k.clone())]);
    let legacy = Mutation::Word {
        key: k.clone(),
        explicit: 1,
        ordinary: 0,
        last_day: DAY,
        flags: Flags {
            legacy: true,
            ..Flags::default()
        },
    };
    assert!(
        store
            .apply(&deleted.meta().batch(vec![legacy]).unwrap())
            .is_err()
    );
    let current = add(&mut store, vec![word(&k)]);
    assert_eq!(current.barrier(&k), deleted.barrier(&k));
    assert_ne!(old.barrier(&k), current.barrier(&k));
    assert_eq!(current.count(&k), 1);
}

#[test]
fn staged_changes_include_all_cascades_and_allow_durable_clear_retries() {
    let mut store = VolatileStore::new().unwrap();
    let a = key("李");
    let b = key("里");
    let c = key("礼");
    let saved = add(
        &mut store,
        vec![
            word(&a),
            word(&b),
            word(&c),
            pair(&a, &b, DAY),
            pair(&b, &b, DAY),
            pair(&b, &c, DAY),
            pair(&c, &a, DAY),
        ],
    );
    let batch = saved
        .meta()
        .batch(vec![Mutation::Forget(b.clone())])
        .unwrap();
    let (next, changes) = saved.stage(&batch).unwrap();
    let changes = changes.unwrap();
    assert_eq!(changes.pair_lefts, [a.clone(), b.clone()].into());
    assert_eq!(changes.entries, [b.clone()].into());
    assert_eq!(changes.barriers, [zeta_personal::fingerprint(&b)].into());
    assert!(next.pair_entry(&c, &a).is_some());
    assert_eq!(next.outgoing(&b).count(), 0);
    assert_eq!(saved.outgoing(&b).count(), 2);
    let clear = next.meta().batch(vec![Mutation::Clear]).unwrap();
    let (empty, changes) = next.stage(&clear).unwrap();
    assert!(changes.unwrap().clear);
    let reopened = Snapshot::from_rows(*empty.meta(), empty.last_digest(), []).unwrap();
    let (retried, changes) = reopened.stage(&clear).unwrap();
    assert!(changes.is_none());
    assert_eq!(retried.meta(), empty.meta());
}

#[test]
fn retention_is_idempotent_and_language_is_part_of_the_identity() {
    let mut store = VolatileStore::new().unwrap();
    let english = LexemeKey::new(Lang::English, &["li"], "Li").unwrap();
    let chinese = key("Li");
    let retain = Mutation::Word {
        key: english.clone(),
        explicit: 0,
        ordinary: 0,
        last_day: DAY,
        flags: Flags {
            retained: true,
            ..Flags::default()
        },
    };
    let s = add(
        &mut store,
        vec![word(&english), word(&chinese), retain.clone(), retain],
    );
    assert_eq!(s.count(&english), 1);
    assert_eq!(s.entry(&english).unwrap().evidence(DAY + 900), 4.);
    assert!(!s.entry(&chinese).unwrap().flags.retained);
    assert_eq!(hits(&s, &[id("li")]).len(), 2);
    let removed = add(&mut store, vec![Mutation::Forget(chinese.clone())]);
    assert_eq!(removed.count(&chinese), 0);
    assert_eq!(removed.count(&english), 1);
    assert_eq!(removed.barrier(&english), 0);
}
