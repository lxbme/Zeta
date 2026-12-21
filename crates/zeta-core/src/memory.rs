mod manual;

use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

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

/// Local SQLite correction & preference memory (`(app_category, sub_mode, raw_input) -> preference`).
pub struct MemoryStore {
    conn: Mutex<Connection>,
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
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.init_schema()?;
        Ok(store)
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
        conn.execute(
            "INSERT INTO corrections (app_category, sub_mode, raw_input, preferred_text, preferred_lang, count, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6)
             ON CONFLICT(app_category, sub_mode, raw_input) DO UPDATE SET
                preferred_text = excluded.preferred_text,
                preferred_lang = excluded.preferred_lang,
                count = CASE
                    WHEN corrections.preferred_text = excluded.preferred_text THEN corrections.count + 1
                    ELSE 1
                END,
                updated_at = excluded.updated_at",
            params![
                app_category.as_str(),
                sub_mode.as_str(),
                raw_input.to_ascii_lowercase(),
                preferred_text,
                preferred_lang.as_str(),
                now
            ],
        )?;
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
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT app_category, sub_mode, raw_input, preferred_text, preferred_lang, count, updated_at
             FROM corrections
             ORDER BY updated_at DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |row| {
            let lang: String = row.get(4)?;
            Ok(MemoryRecord {
                app_category: row.get(0)?,
                sub_mode: row.get(1)?,
                raw_input: row.get(2)?,
                preferred_text: row.get(3)?,
                preferred_lang: CandidateLang::from_str_lossy(&lang),
                count: row.get(5)?,
                updated_at: row.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn forget(&self, raw_input: &str) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let deleted = conn.execute(
            "DELETE FROM corrections WHERE raw_input = ?1",
            params![raw_input.to_ascii_lowercase()],
        )?;
        Ok(deleted)
    }

    pub fn clear_all(&self) -> Result<usize> {
        let conn = self.conn.lock().unwrap();
        let deleted = conn.execute("DELETE FROM corrections", [])?;
        Ok(deleted)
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
}
