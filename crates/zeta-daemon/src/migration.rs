//! Read-only migration. Raw strings and application metadata never cross the
//! daemon boundary or reach the personal store.
use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use zeta_core::{CandidateLang, MemoryStore, context::is_han};
use zeta_engine::{
    Bundle, EmptyView, Lang, LexemeKey, PersonalHit, PersonalView, SYLLABLES, SyllableId,
    TrieCursor,
};
use zeta_personal::{Learner, LegacyCount, PersonalService, Receipt, StoreError, StoreResult};
use zeta_protocol::MigrationCounts;

type Matches = BTreeMap<LexemeKey, f32>;

pub(crate) fn canonical_spelling(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 256 {
        return None;
    }
    let raw = raw.to_ascii_lowercase().replace(['ü', 'Ü'], "v");
    if raw
        .split('\'')
        .any(|s| s.is_empty() || !s.bytes().all(|c| c.is_ascii_lowercase()))
    {
        return None;
    }
    Some(raw)
}

/// Search *all* canonical readings of an exact spelling. A short syllable
/// may also start a longer one. Never stop at the highest ranked reading.
pub(crate) fn exact_words(
    raw: &str,
    bundle: Option<&Bundle>,
    view: &dyn PersonalView,
) -> Option<Matches> {
    let raw = canonical_spelling(raw)?;
    let mut search = Search {
        bundle,
        view,
        budget: 4096,
        words: Matches::new(),
        ids: Vec::new(),
    };
    search.visit(&raw, bundle.map(Bundle::root))?;
    Some(search.words)
}

struct Search<'a> {
    bundle: Option<&'a Bundle>,
    view: &'a dyn PersonalView,
    budget: usize,
    words: Matches,
    ids: Vec<SyllableId>,
}

impl Search<'_> {
    fn visit(&mut self, raw: &str, cursor: Option<TrieCursor<'_>>) -> Option<()> {
        for n in 1..=raw.len().min(6) {
            let Ok(index) = SYLLABLES.binary_search(&&raw[..n]) else {
                continue;
            };
            self.budget = self.budget.checked_sub(1)?;
            let id = SyllableId(index as u16);
            self.ids.push(id);
            let next = cursor.and_then(|c| c.step(id));
            let rest = raw[n..].trim_start_matches('\'');
            let mut more = false;
            if rest.is_empty()
                && let (Some(node), Some(bundle)) = (next, self.bundle)
            {
                for word in node.terminals().filter_map(|i| bundle.key(i)) {
                    if word.lang() == Lang::Chinese {
                        self.words.insert(word.clone(), 0.);
                    }
                }
            }
            self.view.visit(&self.ids, &mut |hit| {
                more |= hit.has_children();
                if rest.is_empty()
                    && let PersonalHit::Word { key, evidence, .. } = hit
                    && key
                        .reading()
                        .iter()
                        .zip(&self.ids)
                        .all(|(s, id)| *s == SYLLABLES[id.0 as usize])
                    && key.reading().len() == self.ids.len()
                {
                    self.words.insert((*key).clone(), *evidence);
                }
            });
            if !rest.is_empty() && (more || next.is_some()) {
                self.visit(rest, next)?;
            }
            self.ids.pop();
        }
        Some(())
    }
}

/// Legacy import requires a Chinese word proved by the base dictionary.
/// A collected name of either language is available for live matching only.
fn legacy_words(raw: &str, bundle: &Bundle) -> Option<Matches> {
    exact_words(raw, Some(bundle), &EmptyView)
}

/// A separate diagnostic for strings covered only by several words.
/// Only the single-word proof above can ever license an import.
fn multiple_words(raw: &str, text: &str, bundle: &Bundle) -> bool {
    let mut pending = vec![(raw, text)];
    let mut seen = std::collections::HashSet::new();
    let mut budget = 256;
    while let Some((spelling, surface)) = pending.pop() {
        if !seen.insert((spelling, surface)) {
            continue;
        }
        for end in (1..=spelling.len()).filter(|&i| spelling.is_char_boundary(i)) {
            if budget == 0 {
                return false;
            }
            budget -= 1;
            let Some(words) = legacy_words(&spelling[..end], bundle) else {
                continue;
            };
            let remaining = spelling[end..].trim_start_matches('\'');
            for word in words.keys() {
                if let Some(tail) = surface.strip_prefix(word.text()) {
                    if tail.is_empty() && remaining.is_empty() {
                        return true;
                    }
                    if !tail.is_empty() && !remaining.is_empty() {
                        pending.push((remaining, tail));
                    }
                }
            }
        }
    }
    false
}

pub(crate) struct MigrationReport {
    pub counts: MigrationCounts,
    words: BTreeMap<LexemeKey, LegacyCount>,
}

pub(crate) fn preview_legacy(source: &MemoryStore, bundle: &Bundle) -> Result<MigrationReport> {
    let mut counts = MigrationCounts::default();
    let mut words = BTreeMap::<LexemeKey, LegacyCount>::new();
    source.scan_legacy(|row| {
        counts.scanned += 1;
        let text = &row.preferred_text;
        if !row.usable() {
            counts.invalid += 1;
            return Ok(());
        }
        if row.preferred_lang != CandidateLang::Chinese
            || text.chars().any(|c| c.is_ascii_alphanumeric())
        {
            counts.bilingual += 1;
            return Ok(());
        }
        if !text.chars().all(is_han) {
            counts.sentence += 1;
            return Ok(());
        }
        let Some(exact) = legacy_words(&row.raw_input, bundle) else {
            counts.invalid += 1;
            return Ok(());
        };
        let mut matching = exact
            .into_keys()
            .filter(|word| word.text() == text && word.reading().len() == text.chars().count());
        let Some(key) = matching.next() else {
            if multiple_words(&row.raw_input, text, bundle) {
                counts.sentence += 1;
            } else {
                counts.ambiguous += 1;
            }
            return Ok(());
        };
        if matching.next().is_some() {
            counts.ambiguous += 1;
            return Ok(());
        }
        let day = u32::try_from(row.updated_at / 86_400)?;
        counts.trusted += 1;
        let entry = words.entry(key).or_insert(LegacyCount {
            explicit: 0,
            last_day: 0,
        });
        entry.explicit = entry
            .explicit
            .checked_add(row.count)
            .ok_or_else(|| anyhow::anyhow!("legacy aggregate overflow"))?;
        entry.last_day = entry.last_day.max(day);
        Ok(())
    })?;
    counts.duplicates = counts.trusted - words.len();
    counts.eligible = words.len();
    Ok(MigrationReport { counts, words })
}

/// Rehearse the same batch on a private copy-on-write snapshot. A concurrent
/// Forget or Clear is checked again by the service at publication.
impl MigrationReport {
    pub fn rehearse(&mut self, target: &PersonalService) -> StoreResult<()> {
        let before = target.snapshot();
        let mut copy = Learner::new(before.clone());
        let delta = copy.import_legacy(&copy.view(), &self.words)?;
        let mut eligible = 0;
        if !delta.is_ignored() {
            copy.accept(delta)?;
            let after = copy.snapshot();
            if !after.meta().legacy_imported {
                return Err(StoreError::InvalidBatch);
            }
            for (key, addition) in &self.words {
                let old = before.entry(key);
                if before.barrier(key) != 0 || old.is_some_and(|e| e.flags.legacy) {
                    if after.entry(key) != old {
                        return Err(StoreError::InvalidBatch);
                    }
                    continue;
                }
                let entry = after.entry(key).ok_or(StoreError::InvalidBatch)?;
                let mut flags = old.map(|e| e.flags).unwrap_or_default();
                flags.legacy = true;
                if entry.flags != flags
                    || entry.ordinary != old.map_or(0, |e| e.ordinary)
                    || Some(entry.explicit)
                        != old.map_or(0, |e| e.explicit).checked_add(addition.explicit)
                    || entry.last_day != old.map_or(0, |e| e.last_day).max(addition.last_day)
                {
                    return Err(StoreError::InvalidBatch);
                }
                if eligible == 0 {
                    let ids = key
                        .reading()
                        .iter()
                        .map(|s| SYLLABLES.binary_search(s).map(|id| SyllableId(id as u16)))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|_| StoreError::InvalidMapping)?;
                    let mut found = false;
                    after.visit(&ids, &mut |hit| found |= hit.key() == Some(key));
                    if !found {
                        return Err(StoreError::InvalidMapping);
                    }
                }
                eligible += 1;
            }
        }
        self.counts.suppressed = self.words.len() - eligible;
        self.counts.eligible = eligible;
        Ok(())
    }
}

pub(crate) fn apply_legacy(
    mut report: MigrationReport,
    target: &PersonalService,
) -> StoreResult<(usize, Receipt)> {
    report.rehearse(target)?;
    target.import_legacy(&target.view(), &report.words)
}

pub(crate) fn migrate(
    source: &MemoryStore,
    bundle: &Bundle,
    target: &PersonalService,
    apply: bool,
) -> Result<MigrationCounts> {
    let mut report = preview_legacy(source, bundle)?;
    if !apply || report.words.is_empty() {
        report.rehearse(target)?;
        return Ok(report.counts);
    }
    let mut counts = report.counts;
    let (imported, _) = apply_legacy(report, target)?;
    ensure!(imported <= counts.eligible, "inconsistent import count");
    counts.imported = imported;
    counts.suppressed = counts.eligible - imported;
    counts.eligible = imported;
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_fixture;
    use zeta_core::{AppCategory, SubMode};
    use zeta_personal::{SqliteStore, VolatileStore};

    fn record(db: &MemoryStore, raw: &str, text: &str, lang: CandidateLang) {
        db.record_correction(
            AppCategory::ChatWriting,
            SubMode::BilingualAuto,
            raw,
            text,
            lang,
        )
        .unwrap();
    }

    #[test]
    fn migration_exact_split_and_duplicate_preserve_original() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("legacy.db");
        let new = dir.path().join("personal-v1.db");
        let bundle = native_fixture::bundle("方案\tfang an\t2\n方案\tfan gan\t1\n");
        let db = MemoryStore::open(&old).unwrap();
        for (raw, text) in [
            ("fangan", "方案"),
            ("fang'an", "方案"),
            ("fan'gan", "方案"),
            ("nihao", "你好"),
            ("ni'hao", "你好"),
            ("nihaochakan", "你好查看"),
            ("niha", "你好"),
            ("ni''hao", "你好"),
            ("nihao,", "你好，"),
        ] {
            record(&db, raw, text, CandidateLang::Chinese);
        }
        record(&db, "pr", "PR", CandidateLang::English);
        record(&db, "nijson", "你JSON", CandidateLang::Mixed);
        drop(db);

        let original = std::fs::read(&old).unwrap();
        let db = MemoryStore::open_legacy(&old).unwrap();
        let open = || PersonalService::new(Box::new(SqliteStore::open(&new).unwrap())).unwrap();
        let target = open();
        let preview = migrate(&db, &bundle, &target, false).unwrap();
        assert_eq!(
            (
                preview.scanned,
                preview.trusted,
                preview.duplicates,
                preview.eligible
            ),
            (11, 4, 1, 3)
        );
        assert_eq!(
            (
                preview.invalid,
                preview.ambiguous,
                preview.sentence,
                preview.bilingual
            ),
            (1, 2, 2, 2)
        );
        assert_eq!(preview.imported, 0);
        assert_eq!(target.snapshot().meta().seq, 0);
        let json = serde_json::to_value(preview).unwrap();
        assert!(json.as_object().unwrap().values().all(|v| v.is_u64()));
        let key = LexemeKey::new(Lang::Chinese, &["ni", "hao"], "你好").unwrap();
        target
            .save(target.collect(&target.view(), key.clone()))
            .unwrap();
        let old_count = target.snapshot().entry(&key).unwrap().explicit;
        assert_eq!(migrate(&db, &bundle, &target, true).unwrap().imported, 3);
        let snap = target.snapshot();
        let entry = snap.entry(&key).unwrap();
        assert_eq!(entry.explicit, old_count + 2);
        assert!(entry.flags.retained && entry.flags.legacy);
        assert_eq!(entry.last_day, zeta_personal::utc_day());
        target.save(target.forget(key.clone())).unwrap();
        target.shutdown().unwrap();
        drop(target);
        let reopened = open();
        let second = migrate(&db, &bundle, &reopened, true).unwrap();
        assert_eq!((second.imported, second.suppressed), (0, 3));
        assert!(reopened.snapshot().entry(&key).is_none());
        reopened.shutdown().unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), original);
        assert_eq!(
            MemoryStore::open(&old)
                .unwrap()
                .list_entries(100)
                .unwrap()
                .len(),
            11
        );
        assert!(new.exists());
    }

    #[test]
    fn migration_barriers_survive_reteaching_and_clear_before_apply() {
        let bundle = native_fixture::bundle("");
        let db = MemoryStore::open_in_memory().unwrap();
        record(&db, "nihao", "拟好", CandidateLang::Chinese);
        record(&db, "ni'hao", "你好", CandidateLang::Chinese);
        let key = LexemeKey::new(Lang::Chinese, &["ni", "hao"], "拟好").unwrap();
        for clear in [true, false] {
            let target = PersonalService::new(Box::new(VolatileStore::new().unwrap())).unwrap();
            let report = preview_legacy(&db, &bundle).unwrap();
            target.save(target.forget(key.clone())).unwrap();
            target
                .save(target.collect(&target.view(), key.clone()))
                .unwrap();
            if clear {
                target.save(target.clear()).unwrap();
            }
            let before = target.snapshot().entry(&key).cloned();
            let (imported, _) = apply_legacy(report, &target).unwrap();
            assert_eq!(imported, usize::from(!clear));
            assert_eq!(target.snapshot().entry(&key), before.as_ref());
            assert_eq!(migrate(&db, &bundle, &target, true).unwrap().imported, 0);
        }
    }

    #[test]
    fn migration_rehearsal_rejects_overflow_atomically() {
        let bundle = native_fixture::bundle("");
        let db = MemoryStore::open_in_memory().unwrap();
        let target = PersonalService::new(Box::new(VolatileStore::new().unwrap())).unwrap();
        assert_eq!(migrate(&db, &bundle, &target, true).unwrap().imported, 0);
        assert!(!target.snapshot().meta().legacy_imported);
        let key = LexemeKey::new(Lang::Chinese, &["ni", "hao"], "拟好").unwrap();
        let event = zeta_personal::LearningEvent::new(
            zeta_personal::EventId(1),
            target.view(),
            vec![zeta_personal::LearningSpan::Selected(vec![key.clone()])],
        );
        target.save(target.observe(&event)).unwrap();
        assert_eq!(target.snapshot().entry(&key).unwrap().explicit, 1);
        record(&db, "nihao", "拟好", CandidateLang::Chinese);
        let mut report = preview_legacy(&db, &bundle).unwrap();
        report.words.get_mut(&key).unwrap().explicit = u32::MAX;
        assert!(apply_legacy(report, &target).is_err());
        assert!(!target.snapshot().meta().legacy_imported);
        assert_eq!(migrate(&db, &bundle, &target, true).unwrap().imported, 1);
    }

    #[cfg(unix)]
    #[test]
    fn migration_apply_rereads_the_configured_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.db");
        let db = MemoryStore::open(&path).unwrap();
        record(&db, "nihao", "你好", CandidateLang::Chinese);
        drop(db);
        let old = MemoryStore::open_legacy(&path).unwrap();
        let bundle = native_fixture::bundle("");
        let service = PersonalService::new(Box::new(VolatileStore::new().unwrap())).unwrap();
        assert_eq!(migrate(&old, &bundle, &service, false).unwrap().eligible, 1);
        std::fs::rename(&path, dir.path().join("retired.db")).unwrap();
        assert!(migrate(&old, &bundle, &service, true).is_err());
        drop(MemoryStore::open(&path).unwrap());
        assert_eq!(migrate(&old, &bundle, &service, true).unwrap().imported, 0);
        assert_eq!(service.snapshot().meta().seq, 0);
    }
}
