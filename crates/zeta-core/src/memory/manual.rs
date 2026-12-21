//! One-time transfer from the original Tab picker table. Ordinary corrections
//! lack a trusted syllable sequence and remain in the original database.
use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use rusqlite::TransactionBehavior;
use zeta_personal::{Lang, LegacyCount, PersonalService, canonical_key};

use super::MemoryStore;

impl MemoryStore {
    /// Run before serving requests. Keep the source write-locked until the
    /// destination has acknowledged both the words and its import marker.
    pub fn migrate_manual_words(&self, service: &PersonalService) -> Result<usize> {
        // A prior Clear suppresses every old word, including rows that were
        // never imported. Leave those rows intact for offline recovery.
        if service.snapshot().meta().generation != 0 {
            return Ok(0);
        }
        let mut conn = self.conn.lock().unwrap();
        let has_table: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='manual_words')",
            [],
            |r| r.get(0),
        )?;
        if !has_table {
            return Ok(0);
        }
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut keys = BTreeMap::new();
        {
            let mut stmt = tx.prepare(
                "SELECT reading, surface, confirmations, updated_at FROM manual_words ORDER BY id",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let reading: String = row.get(0)?;
                let surface: String = row.get(1)?;
                let explicit: u32 = row.get(2)?;
                let timestamp: u64 = row.get(3)?;
                let syllables = reading.split(' ').collect::<Vec<_>>();
                ensure!(
                    (2..=8).contains(&syllables.len()) && explicit > 0,
                    "invalid legacy Tab word"
                );
                let key = canonical_key(Lang::Chinese, &syllables, &surface)?;
                let count = LegacyCount {
                    explicit,
                    last_day: u32::try_from(timestamp / 86_400)?,
                };
                ensure!(
                    keys.insert(key, count).is_none(),
                    "duplicate legacy Tab word"
                );
            }
        }
        if keys.is_empty() {
            return Ok(0);
        }
        ensure!(
            service.is_persistent(),
            "legacy migration needs durable storage"
        );
        // import_legacy waits for the saved watermark even if the preceding
        // attempt crashed after writing its marker but before source cleanup.
        let (imported, _) = service.import_legacy(&service.view(), &keys)?;
        let saved = service.snapshot();
        // A deletion barrier can suppress a single word, and a downgraded
        // binary may have added rows after the marker. Only retire matching
        // aggregates that the persistent destination actually contains.
        {
            let mut remove =
                tx.prepare("DELETE FROM manual_words WHERE reading = ?1 AND surface = ?2")?;
            for (key, count) in keys {
                if saved.entry(&key).is_some_and(|e| {
                    e.flags.legacy && e.explicit >= count.explicit && e.last_day >= count.last_day
                }) {
                    let deleted = remove.execute([key.reading().join(" ").as_str(), key.text()])?;
                    ensure!(deleted == 1, "incomplete legacy Tab cleanup");
                }
            }
        }
        tx.commit()?;
        Ok(imported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppCategory, CandidateLang, SubMode};
    use std::path::Path;
    use zeta_personal::{LexemeKey, SqliteStore, VolatileStore};

    const LEGACY: &str = "
        CREATE TABLE manual_words (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            reading TEXT NOT NULL, surface TEXT NOT NULL,
            confirmations INTEGER NOT NULL CHECK (confirmations > 0),
            updated_at INTEGER NOT NULL, UNIQUE (reading, surface)
        );
        INSERT INTO manual_words VALUES
            (1, 'li xiang', '理想', 3, 172801),
            (2, 'li xiang', '李想', 7, 259199),
            (3, 'chong qing', '重庆', 2, 345600),
            (4, 'zhong qing', '重庆', 1, 345602);";

    fn execute(store: &MemoryStore, sql: &str) {
        store.conn.lock().unwrap().execute_batch(sql).unwrap();
    }

    fn source_count(store: &MemoryStore) -> usize {
        store
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM manual_words", [], |row| row.get(0))
            .unwrap()
    }

    fn open(path: &Path) -> PersonalService {
        PersonalService::new(Box::new(SqliteStore::open(path).unwrap())).unwrap()
    }

    fn key(reading: &str, text: &str) -> LexemeKey {
        canonical_key(Lang::Chinese, &reading.split(' ').collect::<Vec<_>>(), text).unwrap()
    }

    #[test]
    fn migrate_once_preserves_readings_homophones_and_corrections() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("memory.db");
        let new = dir.path().join("personal.db");
        let source = MemoryStore::open(&old).unwrap();
        let service = open(&new);
        assert_eq!(source.migrate_manual_words(&service).unwrap(), 0);
        assert!(!service.snapshot().meta().legacy_imported);
        execute(&source, LEGACY);
        source
            .record_correction(
                AppCategory::ChatWriting,
                SubMode::BilingualAuto,
                "liXiang",
                "理想",
                CandidateLang::Chinese,
            )
            .unwrap();
        let corrections = source.list_entries(10).unwrap();
        assert_eq!(corrections.len(), 1);
        assert_eq!(source.migrate_manual_words(&service).unwrap(), 4);
        assert_eq!(source_count(&source), 0);
        drop(source);
        service.shutdown().unwrap();
        let source = MemoryStore::open(&old).unwrap();
        let service = open(&new);
        assert_eq!(source.migrate_manual_words(&service).unwrap(), 0);
        assert_eq!(source.list_entries(10).unwrap(), corrections);
        let snapshot = service.snapshot();
        assert_eq!(snapshot.count(&key("li xiang", "理想")), 3);
        assert_eq!(snapshot.count(&key("chong qing", "重庆")), 2);
        assert_eq!(snapshot.count(&key("zhong qing", "重庆")), 1);
        let name = snapshot.entry(&key("li xiang", "李想")).unwrap();
        assert_eq!((name.explicit, name.last_day), (7, 2));
        assert!(name.flags.legacy);
        assert!(snapshot.meta().legacy_imported);
    }

    #[test]
    fn failed_cleanup_retries_without_double_counting() {
        let dir = tempfile::tempdir().unwrap();
        let new = dir.path().join("personal.db");
        let source = MemoryStore::open_in_memory().unwrap();
        execute(&source, LEGACY);
        execute(
            &source,
            "CREATE TRIGGER block_cleanup BEFORE DELETE ON manual_words
                          BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
        );
        let service = open(&new);
        assert!(source.migrate_manual_words(&service).is_err());
        assert_eq!(source_count(&source), 4);
        service.shutdown().unwrap();
        execute(&source, "DROP TRIGGER block_cleanup;");
        let service = open(&new);
        assert_eq!(source.migrate_manual_words(&service).unwrap(), 0);
        assert_eq!(source_count(&source), 0);
        assert_eq!(service.snapshot().count(&key("li xiang", "李想")), 7);
        // A downgraded binary wrote a newer count after the marker.
        // It must neither double the preference nor lose the new record.
        execute(
            &source,
            "INSERT INTO manual_words VALUES (5, 'li xiang', '李想', 8, 345600)",
        );
        assert_eq!(source.migrate_manual_words(&service).unwrap(), 0);
        assert_eq!(source_count(&source), 1);
        assert_eq!(service.snapshot().count(&key("li xiang", "李想")), 7);
    }

    #[test]
    fn invalid_input_and_unavailable_writer_preserve_source() {
        let dir = tempfile::tempdir().unwrap();
        let service = open(&dir.path().join("personal.db"));
        let source = MemoryStore::open_in_memory().unwrap();
        execute(&source, LEGACY);
        execute(
            &source,
            "UPDATE manual_words SET reading = 'li XIANg' WHERE id = 2",
        );
        assert!(source.migrate_manual_words(&service).is_err());
        assert_eq!(service.snapshot().meta().seq, 0);
        assert_eq!(source_count(&source), 4);
        execute(
            &source,
            "UPDATE manual_words SET reading = 'li xiang' WHERE id = 2",
        );
        service.shutdown().unwrap();
        assert!(source.migrate_manual_words(&service).is_err());
        assert_eq!(source_count(&source), 4);
    }

    #[test]
    fn deletion_barriers_and_clear_survive_legacy_restore() {
        let dir = tempfile::tempdir().unwrap();
        let service = open(&dir.path().join("personal.db"));
        let source = MemoryStore::open_in_memory().unwrap();
        let name = key("li xiang", "李想");
        service.save(service.forget(name.clone())).unwrap();
        execute(&source, LEGACY);
        assert_eq!(source.migrate_manual_words(&service).unwrap(), 3);
        assert_eq!(service.snapshot().count(&name), 0);
        assert_eq!(service.snapshot().count(&key("li xiang", "理想")), 3);
        assert_eq!(source_count(&source), 1);
        assert_eq!(source.migrate_manual_words(&service).unwrap(), 0);
        assert_eq!(source_count(&source), 1);
        service.save(service.clear()).unwrap();
        execute(&source, "DROP TABLE manual_words;");
        execute(&source, LEGACY);
        assert_eq!(source.migrate_manual_words(&service).unwrap(), 0);
        assert_eq!(source_count(&source), 4);
        assert_eq!(service.snapshot().count(&key("li xiang", "理想")), 0);
    }

    #[test]
    fn ephemeral_destination_cannot_consume_legacy_words() {
        let source = MemoryStore::open_in_memory().unwrap();
        execute(&source, LEGACY);
        let service = PersonalService::new(Box::new(VolatileStore::new().unwrap())).unwrap();
        assert!(source.migrate_manual_words(&service).is_err());
        assert_eq!(source_count(&source), 4);
    }
}
