use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use crate::types::{AppCategory, CandidateLang, SubMode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    pub preferred_text: String,
    pub preferred_lang: CandidateLang,
    pub count: u32,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryRecord {
    pub app_category: String,
    pub sub_mode: String,
    pub raw_input: String,
    pub preferred_text: String,
    pub preferred_lang: CandidateLang,
    pub count: u32,
    pub updated_at: i64,
}

fn usable_legacy_text(raw: &str, preferred: &str) -> bool {
    !raw.trim().is_empty()
        && !preferred.trim().is_empty()
        && !raw.chars().any(char::is_control)
        && !preferred.chars().any(char::is_control)
}

impl MemoryRecord {
    /// Invalid legacy values cannot be imported or offered as editable text.
    pub fn usable(&self) -> bool {
        self.count != 0
            && self.updated_at >= 0
            && u32::try_from(self.updated_at / 86_400).is_ok()
            && usable_legacy_text(&self.raw_input, &self.preferred_text)
    }
}

impl MemoryEntry {
    /// Returns a recency decay factor in (0.4, 1.0] based on entry age.
    pub fn recency_factor(&self) -> f32 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let age_secs = now.saturating_sub(self.updated_at);
        if age_secs <= 86_400 {
            1.0
        } else if age_secs <= 7 * 86_400 {
            0.75
        } else {
            0.45
        }
    }
}

type Preferences = HashMap<(String, String), Vec<(String, MemoryEntry)>>;

/// Local SQLite correction & preference memory (`(app_category, sub_mode, raw_input) -> preference`).
pub struct MemoryStore {
    conn: Mutex<Connection>,
    preferences: RwLock<Preferences>,
    read_only_path: Option<PathBuf>,
}

impl MemoryStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating memory db dir {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("opening sqlite db {}", path.display()))?;
        let store = Self {
            conn: Mutex::new(conn),
            preferences: RwLock::default(),
            read_only_path: None,
        };
        store.init_schema()?;
        store.index_preferences()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn: Mutex::new(conn),
            preferences: RwLock::default(),
            read_only_path: None,
        };
        store.init_schema()?;
        Ok(store)
    }

    /// No directory creation, schema initialization or repair on daemon start.
    pub fn open_legacy(path: &Path) -> Result<Self> {
        let store = Self {
            conn: Mutex::new(Self::read_only(path)?),
            preferences: RwLock::default(),
            read_only_path: Some(path.to_owned()),
        };
        store.index_preferences()?;
        Ok(store)
    }

    /// Only a missing path is an empty profile. A broken link, denial or
    /// unsupported schema must be reported to the administrator.
    pub fn open_legacy_if_present(path: &Path) -> Result<Option<Self>> {
        match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
            Ok(_) => Self::open_legacy(path).map(Some),
        }
    }

    fn read_only(path: &Path) -> rusqlite::Result<Connection> {
        Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
    }

    /// One consistent statement, with no UI pagination or lossy language conversion.
    pub fn scan_legacy(&self, visit: impl FnMut(MemoryRecord) -> Result<()>) -> Result<()> {
        if let Some(path) = &self.read_only_path {
            // A preview must not bind a later apply to a removed or replaced file.
            Self::scan(&Self::read_only(path)?, visit)
        } else {
            Self::scan(&self.conn.lock().unwrap(), visit)
        }
    }

    fn scan(conn: &Connection, mut visit: impl FnMut(MemoryRecord) -> Result<()>) -> Result<()> {
        let mut stmt = conn.prepare(
            "SELECT app_category,sub_mode,raw_input,preferred_text,preferred_lang,count,updated_at
             FROM corrections",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            visit(Self::record(row)?)?;
        }
        Ok(())
    }

    fn record(row: &rusqlite::Row<'_>) -> Result<MemoryRecord> {
        let lang: String = row.get(4)?;
        let preferred_lang = CandidateLang::from_str_lossy(&lang);
        anyhow::ensure!(preferred_lang.as_str() == lang, "invalid legacy language");
        Ok(MemoryRecord {
            app_category: row.get(0)?,
            sub_mode: row.get(1)?,
            raw_input: row.get(2)?,
            preferred_text: row.get(3)?,
            preferred_lang,
            count: row.get(5)?,
            updated_at: row.get(6)?,
        })
    }

    fn index_preferences(&self) -> Result<()> {
        let mut index = Preferences::new();
        Self::scan(&self.conn.lock().unwrap(), |record| {
            if record.usable() {
                index
                    .entry((record.app_category, record.raw_input))
                    .or_default()
                    .push((
                        record.sub_mode,
                        MemoryEntry {
                            preferred_text: record.preferred_text,
                            preferred_lang: record.preferred_lang,
                            count: record.count,
                            updated_at: record.updated_at,
                        },
                    ));
            }
            Ok(())
        })?;
        *self.preferences.write().unwrap() = index;
        Ok(())
    }

    /// Managed sessions never wait for SQLite, including during a migration.
    pub fn cached_preference(
        &self,
        app: AppCategory,
        mode: SubMode,
        raw: &str,
    ) -> Option<MemoryEntry> {
        let index = self.preferences.read().ok()?;
        let items = index.get(&(app.as_str().into(), raw.to_ascii_lowercase()))?;
        items
            .iter()
            .max_by_key(|(m, e)| (m == mode.as_str(), e.count, e.updated_at))
            .map(|(_, e)| e.clone())
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS corrections (
                app_category TEXT NOT NULL,
                sub_mode TEXT NOT NULL,
                raw_input TEXT NOT NULL,
                preferred_text TEXT NOT NULL,
                preferred_lang TEXT NOT NULL,
                count INTEGER NOT NULL DEFAULT 1,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (app_category, sub_mode, raw_input)
            );
            CREATE INDEX IF NOT EXISTS idx_corrections_raw ON corrections (raw_input);",
        )?;
        Ok(())
    }

    pub fn record_correction(
        &self,
        app_category: AppCategory,
        sub_mode: SubMode,
        raw_input: &str,
        preferred_text: &str,
        preferred_lang: CandidateLang,
    ) -> Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let conn = self.conn.lock().unwrap();
        let count: u32 = conn.query_row(
            "INSERT INTO corrections (app_category, sub_mode, raw_input, preferred_text, preferred_lang, count, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)
             ON CONFLICT(app_category, sub_mode, raw_input) DO UPDATE SET
                preferred_text = excluded.preferred_text,
                preferred_lang = excluded.preferred_lang,
                count = CASE
                    WHEN corrections.preferred_text = excluded.preferred_text THEN corrections.count + 1
                    ELSE 1
                END,
                updated_at = excluded.updated_at RETURNING count",
            params![
                app_category.as_str(),
                sub_mode.as_str(),
                raw_input.to_ascii_lowercase(),
                preferred_text,
                preferred_lang.as_str(),
                now
            ],
            |row| row.get(0),
        )?;
        let key = (
            app_category.as_str().to_owned(),
            raw_input.to_ascii_lowercase(),
        );
        let mut index = self.preferences.write().unwrap();
        let items = index.entry(key).or_default();
        items.retain(|(mode, _)| mode != sub_mode.as_str());
        if !usable_legacy_text(raw_input, preferred_text) {
            return Ok(());
        }
        items.push((
            sub_mode.as_str().to_owned(),
            MemoryEntry {
                preferred_text: preferred_text.to_owned(),
                preferred_lang,
                count,
                updated_at: now,
            },
        ));
        Ok(())
    }

    pub fn lookup(
        &self,
        app_category: AppCategory,
        sub_mode: SubMode,
        raw_input: &str,
    ) -> Option<MemoryEntry> {
        let conn = self.conn.lock().ok()?;
        let key = raw_input.to_ascii_lowercase();
        let exact = conn
            .query_row(
                "SELECT preferred_text, preferred_lang, count, updated_at
                 FROM corrections
                 WHERE app_category = ?1 AND sub_mode = ?2 AND raw_input = ?3",
                params![app_category.as_str(), sub_mode.as_str(), &key],
                |row| {
                    let text: String = row.get(0)?;
                    let lang: String = row.get(1)?;
                    let count: u32 = row.get(2)?;
                    let updated_at: i64 = row.get(3)?;
                    Ok(MemoryEntry {
                        preferred_text: text,
                        preferred_lang: CandidateLang::from_str_lossy(&lang),
                        count,
                        updated_at,
                    })
                },
            )
            .optional()
            .ok()
            .flatten();
        if exact.is_some() {
            return exact;
        }
        // Fallback: same app_category regardless of sub_mode
        conn.query_row(
            "SELECT preferred_text, preferred_lang, count, updated_at
             FROM corrections
             WHERE app_category = ?1 AND raw_input = ?2
             ORDER BY count DESC, updated_at DESC
             LIMIT 1",
            params![app_category.as_str(), &key],
            |row| {
                let text: String = row.get(0)?;
                let lang: String = row.get(1)?;
                let count: u32 = row.get(2)?;
                let updated_at: i64 = row.get(3)?;
                Ok(MemoryEntry {
                    preferred_text: text,
                    preferred_lang: CandidateLang::from_str_lossy(&lang),
                    count,
                    updated_at,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn list_entries(&self, limit: usize) -> Result<Vec<MemoryRecord>> {
        if let Some(path) = &self.read_only_path {
            Self::list(&Self::read_only(path)?, limit)
        } else {
            Self::list(&self.conn.lock().unwrap(), limit)
        }
    }

    fn list(conn: &Connection, limit: usize) -> Result<Vec<MemoryRecord>> {
        let mut stmt = conn.prepare(
            "SELECT app_category, sub_mode, raw_input, preferred_text, preferred_lang, count, updated_at
             FROM corrections
             ORDER BY updated_at DESC
             LIMIT ?1",
        )?;
        let mut rows = stmt.query(params![limit as i64])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(Self::record(row)?);
        }
        Ok(out)
    }

    /// Only an explicit legacy administration command may change the old file.
    fn delete(&self, raw: Option<String>) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let mut write;
        let db = if let Some(path) = self.read_only_path.as_ref() {
            write = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )?;
            &mut write
        } else {
            &mut *conn
        };
        let tx = db.transaction()?;
        if self.read_only_path.is_some() {
            // The current file may have replaced the verified startup DB.
            // Validate and mutate the very same snapshot.
            Self::scan(&tx, |_| Ok(()))?;
        }
        let n = match &raw {
            Some(raw) => tx.execute("DELETE FROM corrections WHERE raw_input = ?1", [raw])?,
            None => tx.execute("DELETE FROM corrections", [])?,
        };
        tx.commit()?;
        let mut index = self.preferences.write().unwrap();
        if let Some(raw) = raw {
            index.retain(|(_, key), _| key != &raw);
        } else {
            index.clear();
        }
        Ok(n)
    }

    pub fn forget(&self, raw_input: &str) -> Result<usize> {
        self.delete(Some(raw_input.to_ascii_lowercase()))
    }

    pub fn clear_all(&self) -> Result<usize> {
        self.delete(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_records_updates_forgets_and_clears() {
        let store = MemoryStore::open_in_memory().unwrap();
        store
            .record_correction(
                AppCategory::ChatWriting,
                SubMode::BilingualAuto,
                "pr",
                "PR",
                CandidateLang::English,
            )
            .unwrap();
        let entry = store
            .lookup(AppCategory::ChatWriting, SubMode::BilingualAuto, "pr")
            .unwrap();
        assert_eq!(entry.preferred_text, "PR");
        assert_eq!(entry.count, 1);

        store
            .record_correction(
                AppCategory::ChatWriting,
                SubMode::BilingualAuto,
                "pr",
                "PR",
                CandidateLang::English,
            )
            .unwrap();
        let entry2 = store
            .lookup(AppCategory::ChatWriting, SubMode::BilingualAuto, "pr")
            .unwrap();
        assert_eq!(entry2.count, 2);

        assert_eq!(store.list_entries(10).unwrap().len(), 1);
        assert_eq!(store.forget("pr").unwrap(), 1);
        assert!(store.lookup(AppCategory::ChatWriting, SubMode::BilingualAuto, "pr").is_none());
    }

    #[test]
    fn migration_read_only_scan_does_not_create_repair_or_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.db");
        assert!(MemoryStore::open_legacy(&path).is_err());
        assert!(!path.exists());
        std::fs::write(&path, b"corrupt").unwrap();
        assert!(MemoryStore::open_legacy(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt");
        std::fs::remove_file(&path).unwrap();
        let store = MemoryStore::open(&path).unwrap();
        store
            .record_correction(
                AppCategory::ChatWriting,
                SubMode::BilingualAuto,
                "pr",
                "PR",
                CandidateLang::English,
            )
            .unwrap();
        drop(store);
        let original = std::fs::read(&path).unwrap();
        let legacy = MemoryStore::open_legacy(&path).unwrap();
        let read =
            || legacy.cached_preference(AppCategory::ChatWriting, SubMode::BilingualSoft, "PR");
        assert_eq!(read().unwrap().preferred_text, "PR");
        assert!(
            legacy
                .record_correction(
                    AppCategory::ChatWriting,
                    SubMode::BilingualAuto,
                    "pr",
                    "X",
                    CandidateLang::English
                )
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(legacy.forget("pr").unwrap(), 1);
        assert!(read().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn migration_legacy_admin_uses_current_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.db");
        let seed = |raw: &str| {
            let db = MemoryStore::open(&path).unwrap();
            db.record_correction(
                AppCategory::ChatWriting,
                SubMode::BilingualAuto,
                raw,
                "PR",
                CandidateLang::English,
            )
            .unwrap();
        };
        seed("old");
        let legacy = MemoryStore::open_legacy(&path).unwrap();
        std::fs::rename(&path, dir.path().join("retired.db")).unwrap();
        seed("new");
        assert_eq!(legacy.list_entries(10).unwrap()[0].raw_input, "new");
        assert_eq!(legacy.forget("new").unwrap(), 1);
        assert!(legacy.list_entries(10).unwrap().is_empty());
        assert_eq!(
            MemoryStore::open_legacy(&dir.path().join("retired.db"))
                .unwrap()
                .list_entries(10)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn migration_legacy_unknown_language_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.db");
        let writable = MemoryStore::open(&path).unwrap();
        let db = MemoryStore::open_legacy(&path).unwrap();
        writable.conn.lock().unwrap().execute("INSERT INTO corrections VALUES('chat_writing','bilingual_auto','pr','PR','unknown',1,1)",[]).unwrap();
        assert!(MemoryStore::open_legacy(&path).is_err());
        assert!(db.list_entries(10).is_err());
        assert!(db.forget("pr").is_err());
        assert!(db.clear_all().is_err());
        assert_eq!(
            writable
                .conn
                .lock()
                .unwrap()
                .query_row("SELECT count(*) FROM corrections", [], |row| row
                    .get::<_, u32>(0))
                .unwrap(),
            1
        );
    }
}
