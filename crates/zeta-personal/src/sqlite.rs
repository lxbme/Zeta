use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior, params};

use crate::store::*;
use crate::{Lang, LexemeKey, Snapshot, VolatileStore};

const APPLICATION_ID: i32 = i32::from_be_bytes(*b"ZETP");

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreConfig {
    Volatile,
    Sqlite(PathBuf),
}

impl StoreConfig {
    /// Resolve this in the daemon using the local user's legacy database path.
    pub fn beside_legacy(legacy: &Path) -> StoreResult<Self> {
        const NAME: &str = "personal-v1.db";
        let name = legacy.file_name().ok_or(StoreError::InvalidStorage)?;
        // A dangling legacy symlink could start resolving to the new file.
        let source = existing_file(legacy)?
            .map(|_| legacy.metadata().map_err(|_| StoreError::Io))
            .transpose()?;
        // Reserve the database and SQLite's companion files even before creation.
        for suffix in ["", "-journal", "-wal", "-shm"] {
            let sibling = format!("{NAME}{suffix}");
            if name.eq_ignore_ascii_case(&sibling) {
                return Err(StoreError::InvalidStorage);
            }
            let path = legacy.with_file_name(sibling);
            let Some(target) = existing_file(&path)? else {
                continue;
            };
            if target.is_symlink() {
                return Err(StoreError::InvalidStorage);
            }
            let Some(source) = &source else { continue };
            #[cfg(unix)]
            let overlap = {
                use std::os::unix::fs::MetadataExt;
                source.dev() == target.dev() && source.ino() == target.ino()
            };
            #[cfg(not(unix))]
            let overlap = {
                let _ = source;
                legacy.canonicalize().map_err(|_| StoreError::Io)?
                    == path.canonicalize().map_err(|_| StoreError::Io)?
            };
            if overlap {
                return Err(StoreError::InvalidStorage);
            }
        }
        Ok(Self::Sqlite(legacy.with_file_name(NAME)))
    }
}

pub fn open_store(cfg: &StoreConfig) -> StoreResult<Box<dyn LearningStore>> {
    match cfg {
        StoreConfig::Volatile => Ok(Box::new(VolatileStore::new()?)),
        StoreConfig::Sqlite(path) => Ok(Box::new(SqliteStore::open(path)?)),
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        // Do not propagate paths or values embedded in SQLite diagnostics.
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Self::Busy,
            Some(
                ErrorCode::ReadOnly
                | ErrorCode::PermissionDenied
                | ErrorCode::SystemIoFailure
                | ErrorCode::DiskFull
                | ErrorCode::CannotOpen,
            ) => Self::Io,
            _ => Self::InvalidStorage,
        }
    }
}

pub struct SqliteStore {
    conn: Connection,
    snapshot: Snapshot,
    #[cfg(unix)]
    binding: FileBinding,
}

// POSIX permits replacing an open file. In exclusive mode SQLite can reuse a
// journal descriptor and never notice the rename. Verify the binding before
// writing and again before acknowledging durable work.
#[cfg(unix)]
struct FileBinding {
    path: PathBuf,
    device: u64,
    inode: u64,
}

#[cfg(unix)]
impl FileBinding {
    fn new(path: &Path, metadata: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            path: path.to_owned(),
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }

    fn check(&self) -> StoreResult<()> {
        use std::os::unix::fs::MetadataExt;
        let file = fs::symlink_metadata(&self.path).map_err(|_| StoreError::Io)?;
        if file.dev() != self.device || file.ino() != self.inode {
            return Err(StoreError::WrongStore);
        }
        Ok(())
    }
}

// The user's data directory may be a symlink. Resolve only the parent so
// SQLITE_OPEN_NOFOLLOW still protects the database filename.
fn database_path(path: &Path) -> StoreResult<PathBuf> {
    let name = path.file_name().ok_or(StoreError::Io)?;
    if path == Path::new(":memory:") {
        return Err(StoreError::Io);
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|_| StoreError::Io)?;
    #[cfg(unix)]
    let parent = parent.canonicalize().map_err(|_| StoreError::Io)?;
    #[cfg(unix)]
    if parent
        .metadata()
        .map_err(|_| StoreError::Io)?
        .permissions()
        .readonly()
    {
        return Err(StoreError::Io);
    }
    Ok(parent.join(name))
}

fn existing_file(path: &Path) -> StoreResult<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(StoreError::Io),
    }
}

fn connect(path: &Path) -> StoreResult<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    conn.busy_timeout(Duration::ZERO)?;
    if conn.is_readonly(rusqlite::MAIN_DB)? {
        return Err(StoreError::Io);
    }
    conn.execute_batch(
        "PRAGMA foreign_keys=ON;
         PRAGMA trusted_schema=OFF;
         PRAGMA synchronous=FULL;
         PRAGMA secure_delete=ON;
         PRAGMA journal_size_limit=0;",
    )?;
    Ok(conn)
}

// A failed schema transaction must leave the destination absent. Close SQLite
// before publishing so the new name never depends on a temporary journal.
fn initialize(path: &Path, schema: &str) -> StoreResult<()> {
    let parent = path.parent().ok_or(StoreError::Io)?;
    let pending = tempfile::NamedTempFile::new_in(parent)
        .map_err(|_| StoreError::Io)?
        .into_temp_path();
    let mut conn = connect(&pending)?;
    let tx = conn.transaction()?;
    let meta = Meta::fresh()?;
    tx.execute_batch(schema)?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.pragma_update(None, "user_version", STORE_FORMAT)?;
    tx.execute(
        "INSERT INTO meta(id,format,store_id,generation,seq,legacy_imported) VALUES(1,?,?,?,?,?)",
        params![
            meta.format,
            meta.store_id,
            meta.generation.to_be_bytes(),
            meta.seq.to_be_bytes(),
            meta.legacy_imported,
        ],
    )?;
    tx.commit()?;
    conn.close().map_err(|(_, e)| StoreError::from(e))?;
    pending
        .persist_noclobber(path)
        .map_err(|e| match e.error.kind() {
            ErrorKind::AlreadyExists => StoreError::Busy,
            _ => StoreError::Io,
        })?;
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| StoreError::Io)?;
    Ok(())
}

impl SqliteStore {
    pub fn open(path: &Path) -> StoreResult<Self> {
        let resolved = database_path(path)?;
        let file = match existing_file(&resolved)? {
            Some(file) => file,
            None => {
                initialize(&resolved, include_str!("schema.sql"))?;
                existing_file(&resolved)?.ok_or(StoreError::Io)?
            }
        };
        if !file.is_file() || file.permissions().readonly() {
            return Err(StoreError::Io);
        }
        if file.len() == 0 {
            return Err(StoreError::InvalidStorage);
        }
        #[cfg(unix)]
        let binding = FileBinding::new(path, &file);
        let mut conn = connect(&resolved)?;
        // Acquire the lock now and retain it between batches. A competing
        // daemon must report unavailable storage instead of waiting or forking.
        conn.execute_batch("PRAGMA locking_mode=EXCLUSIVE;")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        #[cfg(unix)]
        binding.check()?;
        let snapshot = read_snapshot(&tx)?;
        tx.commit()?;
        Ok(Self {
            conn,
            snapshot,
            #[cfg(unix)]
            binding,
        })
    }

    fn check_binding(&self) -> StoreResult<()> {
        #[cfg(unix)]
        self.binding.check()?;
        Ok(())
    }
}

impl LearningStore for SqliteStore {
    fn is_persistent(&self) -> bool {
        true
    }

    fn load(&mut self) -> StoreResult<Snapshot> {
        self.check_binding()?;
        Ok(self.snapshot.clone())
    }

    fn apply(&mut self, batch: &Batch) -> StoreResult<Receipt> {
        self.check_binding()?;
        let (next, changes) = self.snapshot.stage(batch)?;
        if let Some(changes) = changes {
            let tx = self.conn.transaction()?;
            persist(&tx, &next, changes)?;
            tx.commit()?;
            self.snapshot = next;
            self.check_binding()?;
        }
        Ok(self.snapshot.meta().receipt())
    }

    fn export(&mut self, cursor: &Cursor, limit: usize) -> StoreResult<Page> {
        self.check_binding()?;
        self.snapshot.export(cursor, limit)
    }

    fn flush(&mut self) -> StoreResult<()> {
        self.conn.cache_flush()?;
        self.check_binding()
    }
}

fn read_key(row: &rusqlite::Row<'_>, start: usize) -> StoreResult<LexemeKey> {
    let lang = match row.get::<_, u8>(start)? {
        0 => Lang::Chinese,
        1 => Lang::English,
        _ => return Err(StoreError::InvalidStorage),
    };
    let reading: String = row.get(start + 1)?;
    let surface: String = row.get(start + 2)?;
    canonical_key(lang, &reading.split(' ').collect::<Vec<_>>(), &surface)
}

fn read_snapshot(conn: &Connection) -> StoreResult<Snapshot> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version != i64::from(STORE_FORMAT) {
        return Err(StoreError::UnsupportedFormat);
    }
    let app: i32 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let check: String = conn.pragma_query_value(None, "quick_check", |r| r.get(0))?;
    if app != APPLICATION_ID
        || check != "ok"
        || conn
            .prepare("SELECT 1 FROM sqlite_schema WHERE type='trigger'")?
            .exists([])?
    {
        return Err(StoreError::InvalidStorage);
    }
    let (meta, digest) = conn.query_row(
        "SELECT format,store_id,generation,seq,legacy_imported,last_digest FROM meta WHERE id=1",
        [],
        |r| {
            Ok((
                Meta {
                    format: r.get(0)?,
                    store_id: r.get(1)?,
                    generation: u64::from_be_bytes(r.get(2)?),
                    seq: u64::from_be_bytes(r.get(3)?),
                    legacy_imported: r.get(4)?,
                },
                r.get(5)?,
            ))
        },
    )?;
    let mut rows = vec![];
    let mut words = conn.prepare(
        "SELECT language,reading,surface,explicit,ordinary,last_day,retained,legacy,mined,version,fingerprint FROM entry"
    )?;
    let mut records = words.query([])?;
    while let Some(r) = records.next()? {
        let key = read_key(r, 0)?;
        if fingerprint(&key) != r.get::<_, Fingerprint>(10)? {
            return Err(StoreError::InvalidStorage);
        }
        rows.push(Row::Word(Entry {
            key,
            explicit: r.get(3)?,
            ordinary: r.get(4)?,
            last_day: r.get(5)?,
            flags: Flags {
                retained: r.get(6)?,
                legacy: r.get(7)?,
                mined: r.get(8)?,
            },
            version: u64::from_be_bytes(r.get(9)?),
        }));
    }
    // LEFT JOIN deliberately surfaces a missing endpoint as an invalid key.
    let mut pairs = conn.prepare(
        "SELECT l.language,l.reading,l.surface,r.language,r.reading,r.surface,p.count,p.last_day
         FROM pair p LEFT JOIN entry l ON l.fingerprint=p.left_id
                     LEFT JOIN entry r ON r.fingerprint=p.right_id",
    )?;
    let mut links = pairs.query([])?;
    while let Some(r) = links.next()? {
        rows.push(Row::Pair(Pair {
            left: read_key(r, 0)?,
            right: read_key(r, 3)?,
            count: r.get(6)?,
            last_day: r.get(7)?,
        }));
    }
    let mut barriers = conn.prepare("SELECT fingerprint,version FROM barrier")?;
    let mut deleted = barriers.query([])?;
    while let Some(r) = deleted.next()? {
        rows.push(Row::Barrier {
            fingerprint: r.get(0)?,
            version: u64::from_be_bytes(r.get(1)?),
        });
    }
    Snapshot::from_rows(meta, digest, rows)
}

fn persist(tx: &Transaction<'_>, next: &Snapshot, changes: Changes) -> StoreResult<()> {
    if changes.clear {
        tx.execute_batch("DELETE FROM entry; DELETE FROM barrier;")?;
    }
    // Update existing words in place. REPLACE would cascade into untouched links.
    let mut upsert = tx.prepare_cached(
        "INSERT INTO entry(fingerprint,language,reading,surface,explicit,ordinary,last_day,retained,legacy,mined,version)
         VALUES(?,?,?,?,?,?,?,?,?,?,?)
         ON CONFLICT(fingerprint) DO UPDATE SET explicit=excluded.explicit, ordinary=excluded.ordinary,
             last_day=excluded.last_day, retained=excluded.retained, legacy=excluded.legacy,
             mined=excluded.mined, version=excluded.version"
    )?;
    for key in changes.entries {
        let id = fingerprint(&key);
        if let Some(e) = next.entry(&key) {
            let language = match key.lang() {
                Lang::Chinese => 0,
                Lang::English => 1,
            };
            upsert.execute(params![
                id,
                language,
                key.reading().join(" "),
                key.text(),
                e.explicit,
                e.ordinary,
                e.last_day,
                e.flags.retained,
                e.flags.legacy,
                e.flags.mined,
                e.version.to_be_bytes()
            ])?;
        } else {
            tx.execute("DELETE FROM entry WHERE fingerprint=?", [id])?;
        }
    }
    let mut unlink = tx.prepare_cached("DELETE FROM pair WHERE left_id=?")?;
    let mut link =
        tx.prepare_cached("INSERT INTO pair(left_id,right_id,count,last_day) VALUES(?,?,?,?)")?;
    for left in changes.pair_lefts {
        let id = fingerprint(&left);
        unlink.execute([id])?;
        for p in next.outgoing(&left) {
            link.execute(params![id, fingerprint(&p.right), p.count, p.last_day])?;
        }
    }
    for id in changes.barriers {
        tx.execute(
            "INSERT INTO barrier(fingerprint,version) VALUES(?,?)
             ON CONFLICT(fingerprint) DO UPDATE SET version=excluded.version",
            params![id, next.barrier_by_digest(&id).to_be_bytes()],
        )?;
    }
    let meta = next.meta();
    let updated = tx.execute(
        "UPDATE meta SET generation=?,seq=?,legacy_imported=?,last_digest=? WHERE id=1 AND store_id=?",
        params![
            meta.generation.to_be_bytes(),
            meta.seq.to_be_bytes(),
            meta.legacy_imported,
            next.last_digest(),
            meta.store_id,
        ],
    )?;
    if updated != 1 {
        return Err(StoreError::InvalidStorage);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::{Flags, LearningStore, Mutation, SqliteStore};
    use crate::{Lang, LexemeKey};

    #[test]
    fn failed_initialization_can_be_retried_without_clobbering_another_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trial.db");
        // A partial schema causes the metadata insertion to fail.
        assert!(super::initialize(&path, "CREATE TABLE entry(id INTEGER)").is_err());
        assert!(!path.exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        let id = SqliteStore::open(&path)
            .unwrap()
            .load()
            .unwrap()
            .meta()
            .store_id;
        let before = fs::read(&path).unwrap();
        // A racing opener already published its initialized file.
        assert!(super::initialize(&path, include_str!("schema.sql")).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(
            SqliteStore::open(&path)
                .unwrap()
                .load()
                .unwrap()
                .meta()
                .store_id,
            id
        );
        let unknown = dir.path().join("empty.db");
        fs::write(&unknown, []).unwrap();
        assert!(SqliteStore::open(&unknown).is_err());
        assert_eq!(fs::metadata(&unknown).unwrap().len(), 0);
    }

    #[test]
    fn rollback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trial.db");
        let mut store = SqliteStore::open(&path).unwrap();
        let a = LexemeKey::new(Lang::Chinese, &["li"], "梨").unwrap();
        let b = LexemeKey::new(Lang::Chinese, &["shu"], "树").unwrap();
        let word = |key: &LexemeKey| Mutation::Word {
            key: key.clone(),
            explicit: 1,
            ordinary: 0,
            last_day: 23,
            flags: Flags::default(),
        };
        let seed = store.load().unwrap().meta().batch(vec![word(&a)]).unwrap();
        let receipt = store.apply(&seed).unwrap();
        let before = store.load().unwrap();
        let batch = before
            .meta()
            .batch(vec![
                word(&a),
                word(&b),
                Mutation::Pair {
                    left: a.clone(),
                    right: b.clone(),
                    count: 4,
                    last_day: 24,
                },
                Mutation::MarkLegacyImported,
            ])
            .unwrap();
        // Inject a failure only after the changes have reached both tables.
        store
            .conn
            .execute_batch(
                "CREATE TEMP TRIGGER fail_late BEFORE UPDATE ON meta
             WHEN (SELECT count(*) FROM entry) = 2 AND (SELECT count(*) FROM pair) = 1
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
            )
            .unwrap();
        assert!(store.apply(&batch).is_err());
        assert_eq!(
            store.load().unwrap().semantic_rows(),
            before.semantic_rows()
        );
        assert_eq!(store.load().unwrap().meta(), before.meta());
        drop(store);

        let mut store = SqliteStore::open(&path).unwrap();
        let after = store.load().unwrap();
        assert_eq!(after.semantic_rows(), before.semantic_rows());
        assert_eq!(after.meta(), before.meta());
        assert_eq!(after.last_digest(), before.last_digest());
        assert_eq!(store.apply(&seed).unwrap(), receipt);
        let committed = store.apply(&batch).unwrap();
        drop(store);
        let mut store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.apply(&batch).unwrap(), committed);
        let saved = store.load().unwrap();
        assert_eq!(saved.count(&a), 2);
        assert_eq!(saved.pair_entry(&a, &b).unwrap().count, 4);
        assert!(saved.meta().legacy_imported);
    }
}
