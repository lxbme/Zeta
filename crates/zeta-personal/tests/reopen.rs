use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use rusqlite::Connection;
use zeta_engine::{Lang, LexemeKey, PersonalView, SYLLABLES, SyllableId};
use zeta_personal::{
    Batch, Entry, Flags, LearningStore, Mutation, Row, Snapshot, SqliteStore, StoreConfig,
    StoreError, fingerprint, open_store,
};

fn key(s: &str, reading: &[&str]) -> LexemeKey {
    LexemeKey::new(Lang::Chinese, reading, s).unwrap()
}

fn word(k: &LexemeKey) -> Mutation {
    Mutation::Word {
        key: k.clone(),
        explicit: 1,
        ordinary: 2,
        last_day: 600,
        flags: Flags {
            retained: true,
            mined: true,
            legacy: false,
        },
    }
}

fn pair(a: &LexemeKey, b: &LexemeKey) -> Mutation {
    Mutation::Pair {
        left: a.clone(),
        right: b.clone(),
        count: 3,
        last_day: 700,
    }
}

fn write(store: &mut dyn LearningStore, changes: Vec<Mutation>) -> (Batch, Snapshot) {
    let batch = store.load().unwrap().meta().batch(changes).unwrap();
    let receipt = store.apply(&batch).unwrap();
    let saved = store.load().unwrap();
    assert_eq!(saved.meta().receipt(), receipt);
    (batch, saved)
}

fn seed(path: &Path) -> (Batch, Snapshot) {
    let a = key("银行", &["yin", "hang"]);
    let b = key("行", &["xing"]);
    write(
        &mut SqliteStore::open(path).unwrap(),
        vec![word(&a), word(&b), pair(&a, &b), pair(&b, &a)],
    )
}

fn verify(path: &Path, batch: &Batch, saved: &Snapshot) -> SqliteStore {
    let mut store = SqliteStore::open(path).unwrap();
    let reopened = store.load().unwrap();
    assert_eq!(reopened.meta(), saved.meta());
    assert_eq!(reopened.semantic_rows(), saved.semantic_rows());
    assert_eq!(reopened.last_digest(), Some(batch.digest()));
    assert_eq!(store.apply(batch).unwrap(), saved.meta().receipt());
    store
}

#[test]
fn restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trial.db");
    let (batch, saved) = seed(&path);
    let mut store = verify(&path, &batch, &saved);
    let k = key("行", &["xing"]);
    assert_eq!(store.load().unwrap().entry(&k), saved.entry(&k));
    let mut conflict = batch.clone();
    conflict.mutations.reverse();
    assert_eq!(store.apply(&conflict), Err(StoreError::Sequence));
    let (update, saved) = write(&mut store, vec![word(&k)]);
    store.flush().unwrap();
    drop(store);
    let mut store = verify(&path, &update, &saved);
    assert_eq!(saved.outgoing(&k).count(), 1);
    let (deleted, after) = write(&mut store, vec![Mutation::Forget(k.clone())]);
    drop(store);
    let mut store = verify(&path, &deleted, &after);
    assert!(after.entry(&k).is_none());
    assert!(after.barrier(&k) > saved.key_version(&k));
    assert!(
        !after
            .semantic_rows()
            .iter()
            .any(|r| matches!(r, Row::Pair(_)))
    );
    let (clear, empty) = write(&mut store, vec![Mutation::Clear]);
    drop(store);
    let mut store = verify(&path, &clear, &empty);
    assert!(empty.semantic_rows().is_empty() && empty.meta().legacy_suppressed());
    assert_eq!(store.apply(&deleted), Err(StoreError::WrongGeneration));
}

#[test]
fn new_dictionary_resolves_spellings_and_preserves_polyphones() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trial.db");
    let walk = key("行", &["xing"]);
    let row = key("行", &["hang"]);
    let mut store = SqliteStore::open(&path).unwrap();
    let (batch, saved) = write(
        &mut store,
        vec![word(&walk), word(&row), word(&row), pair(&walk, &row)],
    );
    drop(store);
    let loaded = verify(&path, &batch, &saved).load().unwrap();
    let id = |s: &str| {
        Some(SyllableId(
            1000 + SYLLABLES.binary_search(&s).unwrap() as u16,
        ))
    };
    let remapped = loaded.remap(id).unwrap();
    for (s, k, count) in [("hang", &row, 6), ("xing", &walk, 3)] {
        let mut hits = vec![];
        remapped.visit(&[id(s).unwrap()], &mut |hit| {
            hits.push(hit.key().unwrap().clone())
        });
        assert_eq!(hits, std::slice::from_ref(k));
        assert_eq!(remapped.count(k), count);
    }
    assert_eq!(remapped.pair_entry(&walk, &row).unwrap().count, 3);
    assert!(remapped.pair_entry(&row, &walk).is_none());
}

#[test]
fn restore_keeps_independent_versions_and_suppression() {
    let dir = tempfile::tempdir().unwrap();
    let k = key("树", &["shu"]);
    let rows = vec![
        Row::Word(Entry {
            key: k.clone(),
            explicit: u32::MAX,
            ordinary: 0,
            last_day: u32::MAX,
            flags: Flags::default(),
            version: u64::MAX,
        }),
        Row::Barrier {
            fingerprint: fingerprint(&k),
            version: u64::MAX - 1,
        },
    ];
    for (name, image) in [("nonempty", rows), ("empty", vec![])] {
        let path = dir.path().join(name);
        let mut store = SqliteStore::open(&path).unwrap();
        let id = store.load().unwrap().meta().store_id;
        let (batch, saved) = write(
            &mut store,
            vec![Mutation::Restore {
                generation: u64::MAX - 1,
                legacy_imported: true,
                rows: image.clone(),
            }],
        );
        drop(store);
        let restored = verify(&path, &batch, &saved).load().unwrap();
        assert_eq!(restored.meta().store_id, id);
        assert_eq!(restored.meta().seq, 1);
        assert_eq!(restored.meta().generation, u64::MAX - 1);
        assert!(restored.meta().legacy_imported);
        assert_eq!(restored.semantic_rows(), image);
    }
}

#[test]
fn factory_rejects_overlapping_legacy_path_before_creation() {
    let dir = tempfile::tempdir().unwrap();
    let legacy = dir.path().join("personal-v1.db");
    assert!(StoreConfig::beside_legacy(&legacy).is_err());
    assert!(!legacy.exists());
    for suffix in ["-journal", "-shm", "-wal"] {
        let sidecar = dir.path().join(format!("personal-v1.db{suffix}"));
        assert!(StoreConfig::beside_legacy(&sidecar).is_err());
        assert!(!sidecar.exists());
    }
    fs::write(&legacy, b"synthetic legacy bytes").unwrap();
    assert!(StoreConfig::beside_legacy(&legacy).is_err());
    assert_eq!(fs::read(&legacy).unwrap(), b"synthetic legacy bytes");
}

#[cfg(unix)]
#[test]
fn factory_rejects_aliased_legacy_files() {
    let dir = tempfile::tempdir().unwrap();
    let legacy = dir.path().join("memory.db");
    let personal = dir.path().join("personal-v1.db");
    std::os::unix::fs::symlink(&personal, &legacy).unwrap();
    assert!(StoreConfig::beside_legacy(&legacy).is_err());
    assert!(!personal.exists());
    fs::write(&personal, b"synthetic legacy bytes").unwrap();
    assert!(StoreConfig::beside_legacy(&legacy).is_err());
    let alias = dir.path().join("old.db");
    fs::hard_link(&personal, &alias).unwrap();
    assert!(StoreConfig::beside_legacy(&alias).is_err());
    assert_eq!(fs::read(&personal).unwrap(), b"synthetic legacy bytes");
}

#[test]
fn factory_isolates_two_users_and_never_overwrites_legacy() {
    let (alice, bob) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let legacy = alice.path().join("memory.db");
    fs::write(&legacy, b"synthetic legacy bytes").unwrap();
    let cfg = StoreConfig::beside_legacy(&legacy).unwrap();
    let mut a = open_store(&cfg).unwrap();
    let cfg_b = StoreConfig::beside_legacy(&bob.path().join("memory.db")).unwrap();
    let mut b = open_store(&cfg_b).unwrap();
    let k = key("星辰", &["xing", "chen"]);
    let (batch, saved) = write(&mut *a, vec![word(&k)]);
    assert_eq!(b.apply(&batch), Err(StoreError::WrongStore));
    assert!(b.load().unwrap().semantic_rows().is_empty());
    assert!(matches!(open_store(&cfg), Err(StoreError::Busy)));
    drop(a);
    drop(b);
    verify(&alice.path().join("personal-v1.db"), &batch, &saved);
    assert!(
        SqliteStore::open(&bob.path().join("personal-v1.db"))
            .unwrap()
            .load()
            .unwrap()
            .semantic_rows()
            .is_empty()
    );
    assert_eq!(fs::read(&legacy).unwrap(), b"synthetic legacy bytes");
    let mut tmp = open_store(&StoreConfig::Volatile).unwrap();
    write(&mut *tmp, vec![word(&k)]);
    assert!(
        open_store(&StoreConfig::Volatile)
            .unwrap()
            .load()
            .unwrap()
            .semantic_rows()
            .is_empty()
    );
}

#[test]
fn second_writer_fails_fast_even_between_batches() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trial.db");
    let (batch, saved) = seed(&path);
    let mut primary = SqliteStore::open(&path).unwrap();
    let start = Instant::now();
    assert!(matches!(SqliteStore::open(&path), Err(StoreError::Busy)));
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(primary.apply(&batch).unwrap(), saved.meta().receipt());
    drop(primary);
    verify(&path, &batch, &saved);
    let external = Connection::open(&path).unwrap();
    external.execute_batch("BEGIN EXCLUSIVE;").unwrap();
    assert!(matches!(SqliteStore::open(&path), Err(StoreError::Busy)));
    drop(external);
    verify(&path, &batch, &saved);
}

#[cfg(unix)]
#[test]
fn user_data_directory_can_be_a_symlink_but_database_cannot() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fs::create_dir(&data).unwrap();
    let alias = dir.path().join("linked");
    symlink(&data, &alias).unwrap();
    let (batch, saved) = seed(&alias.join("trial.db"));
    let path = data.join("trial.db");
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    let other = data.join("another.db");
    symlink(&path, &other).unwrap();
    assert!(SqliteStore::open(&other).is_err());
    verify(&path, &batch, &saved);
}

#[cfg(unix)]
#[test]
fn replaced_database_never_acknowledges_a_write_to_the_old_file() {
    let dir = tempfile::tempdir().unwrap();
    let active = dir.path().join("active.db");
    let previous = dir.path().join("previous.db");
    let target = dir.path().join("replacement.db");
    let (target_batch, target_snapshot) = seed(&target);
    let mut stale = SqliteStore::open(&active).unwrap();
    let k = key("星", &["xing"]);
    let (batch, snapshot) = write(&mut stale, vec![word(&k)]);
    let next = snapshot.meta().batch(vec![word(&k)]).unwrap();
    fs::rename(&active, &previous).unwrap();
    fs::rename(&target, &active).unwrap();
    assert!(stale.apply(&next).is_err());
    assert!(stale.flush().is_err());
    drop(stale);
    verify(&previous, &batch, &snapshot);
    let mut replacement = verify(&active, &target_batch, &target_snapshot);
    assert_eq!(replacement.apply(&next), Err(StoreError::WrongStore));
}

#[cfg(unix)]
#[test]
fn read_only_directory_is_not_mistaken_for_durable_storage() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trial.db");
    let (batch, saved) = seed(&path);
    let prev = fs::metadata(dir.path()).unwrap().permissions();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
    let result = SqliteStore::open(&path);
    let new = SqliteStore::open(&dir.path().join("new.db"));
    fs::set_permissions(dir.path(), prev).unwrap();
    assert!(matches!(result, Err(StoreError::Io)));
    assert!(matches!(new, Err(StoreError::Io)));
    verify(&path, &batch, &saved);
}

#[test]
fn corrupt_newer_and_unrelated_databases_are_never_reinitialized() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trial.db");
    let (batch, saved) = seed(&path);
    let good = fs::read(&path).unwrap();
    for sql in [
        "PRAGMA user_version=99",
        "UPDATE meta SET format=99",
        "UPDATE entry SET reading='Xing' WHERE reading='xing'",
        "PRAGMA foreign_keys=OFF; DELETE FROM entry WHERE reading='xing'",
        "DELETE FROM meta",
    ] {
        Connection::open(&path).unwrap().execute_batch(sql).unwrap();
        let damaged = fs::read(&path).unwrap();
        assert_ne!(good, damaged);
        let expected = if sql.contains("99") {
            StoreError::UnsupportedFormat
        } else {
            StoreError::InvalidStorage
        };
        assert_eq!(
            open_store(&StoreConfig::Sqlite(path.clone())).err(),
            Some(expected)
        );
        assert_eq!(fs::read(&path).unwrap(), damaged);
        fs::write(&path, &good).unwrap();
        verify(&path, &batch, &saved);
    }
    for bad in [&b"not a database"[..], &[]] {
        fs::write(&path, bad).unwrap();
        assert!(SqliteStore::open(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), bad);
    }
    Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE legacy(body TEXT)")
        .unwrap();
    let old = fs::read(&path).unwrap();
    assert!(SqliteStore::open(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), old);
    fs::write(&path, &good).unwrap();
    verify(&path, &batch, &saved);
}

#[test]
fn privacy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trial.db");
    let sentence = "春风吹过山谷";
    let words = [
        key("春风", &["chun", "feng"]),
        key("吹过", &["chui", "guo"]),
        key("山谷", &["shan", "gu"]),
    ];
    assert_eq!(words.iter().map(|k| k.text()).collect::<String>(), sentence);
    let mut store = SqliteStore::open(&path).unwrap();
    let mut changes: Vec<_> = words.iter().map(word).collect();
    changes.extend(words.windows(2).map(|w| pair(&w[0], &w[1])));
    write(&mut store, changes);
    let contains = |s: &str| {
        fs::read_dir(dir.path()).unwrap().any(|f| {
            fs::read(f.unwrap().path())
                .unwrap()
                .windows(s.len())
                .any(|bytes| bytes == s.as_bytes())
        })
    };
    assert!(contains("山谷"));
    assert!(!contains(sentence));
    assert!(!contains("chunfengchuiguoshangu"));
    write(&mut store, vec![Mutation::Forget(words[2].clone())]);
    drop(store);
    assert!(!contains("山谷"));
    let db = Connection::open(&path).unwrap();
    let names: Vec<String> = db
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(names, ["barrier", "entry", "meta", "pair"]);
    let text_cols: Vec<String> = db
        .prepare(
            "SELECT m.name || '.' || p.name FROM sqlite_schema m, pragma_table_info(m.name) p
         WHERE m.type = 'table' AND p.type = 'TEXT' ORDER BY 1",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(text_cols, ["entry.reading", "entry.surface"]);
}
