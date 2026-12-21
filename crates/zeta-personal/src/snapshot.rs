use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound::{Excluded, Included, Unbounded};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rpds::{RedBlackTreeMapSync as Map, RedBlackTreeSetSync as Set};

use crate::store::*;
use crate::{LexemeKey, PersonalHit, PersonalView, SYLLABLES, SnapshotId, SyllableId};

/// A coarse UTC day. Freeze this value for the life of a published view.
pub fn utc_day() -> u32 {
    (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / 86_400) as u32
}

/// Clones share unchanged branches, including the traversal index. The only
/// durable state is Meta, the digest of the last batch, and semantic rows.
#[derive(Clone)]
pub struct Snapshot {
    meta: Meta,
    last_digest: Option<Fingerprint>,
    entries: Map<LexemeKey, Entry>,
    pairs: Map<LexemeKey, BTreeMap<LexemeKey, Pair>>,
    incoming: Map<LexemeKey, Set<LexemeKey>>,
    barriers: Map<Fingerprint, u64>,
    ids: Arc<[SyllableId]>,
    readings: Map<Vec<SyllableId>, BTreeSet<LexemeKey>>,
    day: u32,
    version: SnapshotId,
}

impl Snapshot {
    /// Reconstruct a backend from validated canonical keys. Words must precede
    /// pairs, as they do in a portable export. Never repair corrupt rows silently.
    pub fn from_rows(
        meta: Meta,
        last_digest: Option<Fingerprint>,
        rows: impl IntoIterator<Item = Row>,
    ) -> StoreResult<Self> {
        if meta.format != STORE_FORMAT {
            return Err(StoreError::UnsupportedFormat);
        }
        if meta.store_id == [0; 16]
            || (meta.seq != 0) != last_digest.is_some()
            || (meta.seq == 0 && meta.legacy_suppressed())
        {
            return Err(StoreError::InvalidStorage);
        }
        let mut s = Self {
            meta,
            last_digest,
            entries: Map::default(),
            pairs: Map::default(),
            incoming: Map::default(),
            barriers: Map::default(),
            ids: (0..SYLLABLES.len()).map(|i| SyllableId(i as u16)).collect(),
            readings: Map::default(),
            day: utc_day(),
            version: SnapshotId::new(),
        };
        for row in rows {
            if meta.seq == 0 {
                return Err(StoreError::InvalidStorage);
            }
            match row {
                Row::Word(e) => {
                    if e.version == 0
                        || (e.explicit == 0 && e.ordinary == 0 && !e.flags.retained)
                        || (e.flags.legacy && meta.generation != 0)
                        || s.entries.contains_key(&e.key)
                    {
                        return Err(StoreError::InvalidStorage);
                    }
                    s.index(&e.key);
                    s.entries.insert_mut(e.key.clone(), e);
                }
                Row::Pair(p) => {
                    if p.count == 0
                        || !s.entries.contains_key(&p.left)
                        || !s.entries.contains_key(&p.right)
                        || s.pair_entry(&p.left, &p.right).is_some()
                        || s.outgoing(&p.left).count() >= MAX_OUTGOING
                    {
                        return Err(StoreError::InvalidStorage);
                    }
                    s.insert_pair(p);
                }
                Row::Barrier {
                    fingerprint,
                    version,
                } => {
                    if version == 0 || s.barriers.contains_key(&fingerprint) {
                        return Err(StoreError::InvalidStorage);
                    }
                    s.barriers.insert_mut(fingerprint, version);
                }
            }
        }
        if !s.barriers.is_empty() {
            for entry in s.entries.values() {
                let barrier = s.barrier(&entry.key);
                if barrier >= entry.version || (barrier != 0 && entry.flags.legacy) {
                    return Err(StoreError::InvalidStorage);
                }
            }
        }
        Ok(s)
    }

    pub fn meta(&self) -> &Meta {
        &self.meta
    }

    pub fn last_digest(&self) -> Option<Fingerprint> {
        self.last_digest
    }

    /// Live words in stable lexical key order, without allocating a row list.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values()
    }

    pub fn entry(&self, key: &LexemeKey) -> Option<&Entry> {
        self.entries.get(key)
    }

    pub fn count(&self, key: &LexemeKey) -> u64 {
        self.entry(key)
            .map_or(0, |e| u64::from(e.explicit) + u64::from(e.ordinary))
    }

    pub fn pair_entry(&self, left: &LexemeKey, right: &LexemeKey) -> Option<&Pair> {
        self.pairs.get(left)?.get(right)
    }

    pub fn outgoing(&self, left: &LexemeKey) -> impl Iterator<Item = &Pair> {
        self.pairs.get(left).into_iter().flat_map(BTreeMap::values)
    }

    /// Skip compatibility reading checks when there have been no deletions.
    pub fn has_barriers(&self) -> bool {
        !self.barriers.is_empty()
    }

    /// Pending work must match the originating store ID, generation and
    /// barrier *exactly* for each affected key (including both ends of links).
    /// An explicit re-teach does not erase the previous deletion barrier.
    pub fn barrier(&self, key: &LexemeKey) -> u64 {
        if self.barriers.is_empty() {
            return 0;
        }
        self.barrier_by_digest(&fingerprint(key))
    }

    pub fn barrier_by_digest(&self, digest: &Fingerprint) -> u64 {
        self.barriers.get(digest).copied().unwrap_or_default()
    }

    /// Entry version or, when absent, its last deletion marker. Undo can
    /// remove an entry entirely, so stale work must use barrier() instead.
    pub fn key_version(&self, key: &LexemeKey) -> u64 {
        self.entry(key)
            .map_or_else(|| self.barrier(key), |e| e.version)
    }

    pub fn at_day(&self, day: u32) -> Self {
        let mut view = self.clone();
        if self.day != day {
            view.day = day;
            view.version = SnapshotId::new();
        }
        view
    }

    /// Resolve every spelling once when the package numbering changes. ZET v1
    /// uses the complete sorted SYLLABLES table by default.
    pub fn remap(&self, resolve: impl Fn(&str) -> Option<SyllableId>) -> StoreResult<Self> {
        let ids = SYLLABLES
            .iter()
            .map(|s| resolve(s))
            .collect::<Option<Vec<_>>>()
            .ok_or(StoreError::InvalidMapping)?;
        if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
            return Err(StoreError::InvalidMapping);
        }
        let mut s = self.clone();
        s.ids = ids.into();
        s.readings = Map::default();
        for k in self.entries.keys() {
            s.index(k);
        }
        s.version = SnapshotId::new();
        Ok(s)
    }

    fn reading(&self, key: &LexemeKey) -> Vec<SyllableId> {
        key.reading()
            .iter()
            .map(|s| self.ids[SYLLABLES.binary_search(s).expect("canonical LexemeKey")])
            .collect()
    }

    fn index(&mut self, key: &LexemeKey) {
        let ids = self.reading(key);
        if let Some(keys) = self.readings.get_mut(&ids) {
            keys.insert(key.clone());
        } else {
            self.readings.insert_mut(ids, BTreeSet::from([key.clone()]));
        }
    }

    pub fn semantic_rows(&self) -> Vec<Row> {
        self.rows_after(None).collect()
    }

    // Seek from the last semantic key, without collecting earlier pages.
    fn rows_after<'a>(&'a self, after: Option<&'a RowKey>) -> impl Iterator<Item = Row> + 'a {
        let words = match after {
            None => Some(Unbounded),
            Some(RowKey::Word(k)) => Some(Excluded(k)),
            _ => None,
        };
        let pairs = match after {
            Some(RowKey::Barrier(_)) => None,
            Some(RowKey::Pair(left, _)) => Some(Included(left)),
            _ => Some(Unbounded),
        };
        let barriers = match after {
            Some(RowKey::Barrier(k)) => Excluded(k),
            _ => Unbounded,
        };
        let words = words
            .into_iter()
            .flat_map(|start| self.entries.range((start, Unbounded)))
            .map(|(_, e)| Row::Word(e.clone()));
        let pairs = pairs
            .into_iter()
            .flat_map(|start| self.pairs.range((start, Unbounded)))
            .flat_map(move |(left, bucket)| {
                let lower = match after {
                    Some(RowKey::Pair(l, r)) if l == left => Excluded(r),
                    _ => Unbounded,
                };
                bucket
                    .range((lower, Unbounded))
                    .map(|(_, p)| Row::Pair(p.clone()))
            });
        let barriers = self
            .barriers
            .range::<Fingerprint, _>((barriers, Unbounded))
            .map(|(&fingerprint, &version)| Row::Barrier {
                fingerprint,
                version,
            });
        words.chain(pairs).chain(barriers)
    }

    pub fn export(&self, cursor: &Cursor, limit: usize) -> StoreResult<Page> {
        if limit == 0 {
            return Err(StoreError::InvalidCursor);
        }
        let (ordinal, after) = match cursor {
            Cursor::Start => (0, None),
            Cursor::After {
                source,
                ordinal,
                key,
            } => {
                let exists = match key {
                    RowKey::Word(k) => self.entry(k).is_some(),
                    RowKey::Pair(l, r) => self.pair_entry(l, r).is_some(),
                    RowKey::Barrier(k) => self.barriers.contains_key(k),
                };
                if *source != self.meta.receipt() || *ordinal == 0 || !exists {
                    return Err(StoreError::InvalidCursor);
                }
                (*ordinal, Some(key))
            }
        };
        let mut iter = self.rows_after(after);
        let rows: Vec<_> = iter.by_ref().take(limit).collect();
        if after.is_some() && rows.is_empty() {
            return Err(StoreError::InvalidCursor);
        }
        let next = if iter.next().is_some() {
            Some(Cursor::After {
                source: self.meta.receipt(),
                ordinal: ordinal.checked_add(1).ok_or(StoreError::InvalidCursor)?,
                key: rows.last().expect("nonempty page").key(),
            })
        } else {
            None
        };
        Ok(Page {
            major: PAGE_MAJOR,
            minor: PAGE_MINOR,
            meta: self.meta,
            ordinal,
            rows,
            done: next.is_none(),
            next,
        })
    }
}

impl Entry {
    pub fn evidence(&self, day: u32) -> f32 {
        let strong = (self.explicit as f32).ln_1p() * (4.0 / std::f32::consts::LN_2);
        let weak = ((self.ordinary as f32).ln_1p() * 0.25).min(1.);
        let decay = (-(day.saturating_sub(self.last_day) as f32) / 90.).exp2();
        let retained = if self.flags.retained { 4. } else { 0. };
        ((strong + weak) * decay).max(retained)
    }
}

impl Pair {
    pub fn evidence(&self, day: u32) -> f32 {
        let strength = (self.count as f32).ln_1p() / std::f32::consts::LN_2;
        let decay = (-(day.saturating_sub(self.last_day) as f32) / 30.).exp2();
        (strength * decay).min(3.)
    }

    // Compare uncapped weights in log space. The common evaluation day
    // cancels, so eviction agrees across writers, even across midnight.
    fn rank(&self) -> f64 {
        (self.count as f64).ln_1p().ln() + f64::from(self.last_day) * std::f64::consts::LN_2 / 30.
    }
}

impl PersonalView for Snapshot {
    fn version(&self) -> u64 {
        self.version.get()
    }

    fn snapshot_id(&self) -> Option<SnapshotId> {
        Some(self.version)
    }

    fn visit(&self, prefix: &[SyllableId], emit: &mut dyn FnMut(&PersonalHit)) {
        let mut hits = self
            .readings
            .range::<[SyllableId], _>((Included(prefix), Unbounded));
        let Some((reading, keys)) = hits.next() else {
            return;
        };
        if reading == prefix {
            let has_children = hits
                .next()
                .is_some_and(|(next, _)| next.starts_with(prefix));
            for key in keys {
                let entry = self.entry(key).expect("indexed word");
                emit(&PersonalHit::Word {
                    key,
                    evidence: entry.evidence(self.day),
                    has_children,
                });
            }
        } else if reading.starts_with(prefix) {
            emit(&PersonalHit::Prefix { reading: prefix });
        }
    }

    fn pair(&self, left: &LexemeKey, right: &LexemeKey) -> f32 {
        self.pair_entry(left, right)
            .map_or(0., |p| p.evidence(self.day))
    }

    fn visit_pairs(&self, left: &LexemeKey, emit: &mut dyn FnMut(&LexemeKey, f32)) -> bool {
        // Validation and mutation cap the complete bucket at MAX_OUTGOING.
        for pair in self.outgoing(left) {
            emit(&pair.right, pair.evidence(self.day));
        }
        true
    }
}

fn adjust(count: u32, by: i64) -> StoreResult<u32> {
    i64::from(count)
        .checked_add(by)
        .and_then(|value| value.try_into().ok())
        .ok_or(StoreError::InvalidBatch)
}

impl Snapshot {
    /// Prepare the next immutable state without touching the published one.
    /// None means an exact retry. A backend writes the changes, metadata and
    /// last_digest atomically before replacing its snapshot.
    pub fn stage(&self, batch: &Batch) -> StoreResult<(Self, Option<Changes>)> {
        if batch.store_id != self.meta.store_id {
            return Err(StoreError::WrongStore);
        }
        let digest = batch.digest();
        // A successful clear changes generation. Recognize its exact retry
        // against the original batch fields before checking the new generation.
        if batch.seq == self.meta.seq && self.last_digest == Some(digest) {
            return Ok((self.clone(), None));
        }
        if batch.generation != self.meta.generation {
            return Err(StoreError::WrongGeneration);
        }
        if batch.previous_seq != self.meta.seq
            || batch.previous_seq.checked_add(1) != Some(batch.seq)
        {
            return Err(StoreError::Sequence);
        }
        let mut changes = Changes::default();
        let mut next = self.clone();
        next.meta.seq = batch.seq;
        next.last_digest = Some(digest);
        next.version = SnapshotId::new();
        match batch.mutations.as_slice() {
            [] => return Err(StoreError::InvalidBatch),
            [Mutation::Clear] => {
                next.meta.generation = next
                    .meta
                    .generation
                    .checked_add(1)
                    .ok_or(StoreError::InvalidBatch)?;
                next.entries = Map::default();
                next.barriers = Map::default();
                next.pairs = Map::default();
                next.incoming = Map::default();
                next.readings = Map::default();
                changes.clear = true;
            }
            [
                Mutation::Restore {
                    generation,
                    legacy_imported,
                    rows,
                },
            ] if self.meta.seq == 0 => {
                next.meta.generation = *generation;
                next.meta.legacy_imported = *legacy_imported;
                next = Self::from_rows(next.meta, next.last_digest, rows.iter().cloned())?
                    .at_day(self.day);
                if self.ids != next.ids {
                    next = next.remap(|s| SYLLABLES.binary_search(&s).ok().map(|i| self.ids[i]))?;
                }
                changes.entries.extend(next.entries.keys().cloned());
                changes.pair_lefts.extend(next.pairs.keys().cloned());
                changes.barriers.extend(next.barriers.keys().copied());
            }
            mutations => {
                for mutation in mutations {
                    next.mutate(mutation, &mut changes)?;
                }
                for left in &changes.pair_lefts {
                    next.limit_pairs(left);
                }
            }
        }
        Ok((next, Some(changes)))
    }

    pub fn updated(&self, batch: &Batch) -> StoreResult<Self> {
        self.stage(batch).map(|(next, _)| next)
    }

    fn mutate(&mut self, mutation: &Mutation, changes: &mut Changes) -> StoreResult<()> {
        match mutation {
            Mutation::Word {
                key,
                explicit,
                ordinary,
                last_day,
                flags,
            } => {
                let prior = self.entry(key);
                let barrier = self.barrier(key);
                let legacy_replay = flags.legacy
                    && (self.meta.legacy_suppressed()
                        || barrier != 0
                        || prior.is_some_and(|e| e.flags.legacy));
                let weak_revival = barrier != 0
                    && prior.is_none()
                    && !flags.retained
                    && (*explicit <= 0 || flags.mined);
                if legacy_replay || weak_revival {
                    return Err(StoreError::InvalidBatch);
                }
                let mut e = prior.cloned().unwrap_or_else(|| Entry {
                    key: key.clone(),
                    explicit: 0,
                    ordinary: 0,
                    last_day: 0,
                    flags: Flags::default(),
                    version: barrier,
                });
                e.explicit = adjust(e.explicit, *explicit)?;
                e.ordinary = adjust(e.ordinary, *ordinary)?;
                if *explicit >= 0 && *ordinary >= 0 {
                    e.last_day = e.last_day.max(*last_day);
                    e.flags.retained |= flags.retained;
                    e.flags.legacy |= flags.legacy;
                    e.flags.mined |= flags.mined;
                } else {
                    e.last_day = e.last_day.min(*last_day);
                }
                e.version = e.version.checked_add(1).ok_or(StoreError::InvalidBatch)?;
                changes.entries.insert(key.clone());
                if e.explicit == 0 && e.ordinary == 0 && !e.flags.retained {
                    if prior.is_none() {
                        return Err(StoreError::InvalidBatch);
                    }
                    self.remove_word(key, changes);
                } else {
                    if prior.is_none() {
                        self.index(key);
                    }
                    self.entries.insert_mut(key.clone(), e);
                }
            }
            Mutation::Pair {
                left,
                right,
                count,
                last_day,
            } => {
                if !self.entries.contains_key(left) || !self.entries.contains_key(right) {
                    return Err(StoreError::InvalidBatch);
                }
                let old = self.pair_entry(left, right);
                let day = old.map_or(*last_day, |p| {
                    if *count >= 0 {
                        p.last_day.max(*last_day)
                    } else {
                        p.last_day.min(*last_day)
                    }
                });
                let count = adjust(old.map_or(0, |p| p.count), *count)?;
                if count == 0 && old.is_none() {
                    return Err(StoreError::InvalidBatch);
                }
                if count == 0 {
                    self.remove_pair(left, right);
                } else {
                    self.insert_pair(Pair {
                        left: left.clone(),
                        right: right.clone(),
                        count,
                        last_day: day,
                    });
                }
                changes.pair_lefts.insert(left.clone());
            }
            Mutation::Forget(key) => {
                let digest = fingerprint(key);
                let version = self
                    .key_version(key)
                    .checked_add(1)
                    .ok_or(StoreError::InvalidBatch)?;
                self.remove_word(key, changes);
                self.barriers.insert_mut(digest, version);
                changes.entries.insert(key.clone());
                changes.barriers.insert(digest);
            }
            Mutation::MarkLegacyImported if !self.meta.legacy_suppressed() => {
                self.meta.legacy_imported = true;
            }
            _ => return Err(StoreError::InvalidBatch),
        }
        Ok(())
    }

    fn remove_word(&mut self, key: &LexemeKey, changes: &mut Changes) {
        if !self.entries.remove_mut(key) {
            return;
        }
        let ids = self.reading(key);
        let keys = self.readings.get_mut(&ids).expect("indexed word");
        keys.remove(key);
        if keys.is_empty() {
            self.readings.remove_mut(&ids);
        }
        let outgoing: Vec<_> = self.outgoing(key).map(|p| p.right.clone()).collect();
        for right in outgoing {
            self.remove_pair(key, &right);
            changes.pair_lefts.insert(key.clone());
        }
        if let Some(incoming) = self.incoming.get(key).cloned() {
            for left in &incoming {
                self.remove_pair(left, key);
                changes.pair_lefts.insert(left.clone());
            }
        }
    }

    // Keep a reverse index so undo and forget touch only adjacent entries.
    fn insert_pair(&mut self, pair: Pair) {
        let left = pair.left.clone();
        let right = pair.right.clone();
        if let Some(bucket) = self.pairs.get_mut(&left) {
            if bucket.insert(right.clone(), pair).is_some() {
                return;
            }
        } else {
            self.pairs
                .insert_mut(left.clone(), BTreeMap::from([(right.clone(), pair)]));
        }
        if let Some(links) = self.incoming.get_mut(&right) {
            links.insert_mut(left);
        } else {
            self.incoming.insert_mut(right, Set::default().insert(left));
        }
    }

    fn remove_pair(&mut self, left: &LexemeKey, right: &LexemeKey) {
        let bucket = self.pairs.get_mut(left).expect("outgoing link");
        bucket.remove(right);
        if bucket.is_empty() {
            self.pairs.remove_mut(left);
        }
        let links = self.incoming.get_mut(right).expect("incoming link");
        links.remove_mut(left);
        if links.is_empty() {
            self.incoming.remove_mut(right);
        }
    }

    fn limit_pairs(&mut self, left: &LexemeKey) {
        if self
            .pairs
            .get(left)
            .is_none_or(|bucket| bucket.len() <= MAX_OUTGOING)
        {
            return;
        }
        let mut ranked: Vec<_> = self
            .outgoing(left)
            .map(|p| (p.rank(), p.right.clone()))
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, right) in ranked.into_iter().skip(MAX_OUTGOING) {
            self.remove_pair(left, &right);
        }
    }
}
