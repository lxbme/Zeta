use std::collections::BTreeSet;

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{Lang, LexemeKey, Snapshot};

pub const STORE_FORMAT: u16 = 1;
pub const PAGE_MAJOR: u16 = 1;
pub const PAGE_MINOR: u16 = 0;
pub const MAX_OUTGOING: usize = 16;
pub type StoreId = [u8; 16];
pub type Fingerprint = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum StoreError {
    #[error("personal storage I/O failure")]
    Io,
    #[error("personal storage already in use")]
    Busy,
    #[error("invalid personal storage")]
    InvalidStorage,
    #[error("unsupported storage format")]
    UnsupportedFormat,
    #[error("wrong store identity")]
    WrongStore,
    #[error("obsolete store generation")]
    WrongGeneration,
    #[error("stale, conflicting or nonconsecutive sequence")]
    Sequence,
    #[error("invalid aggregate change")]
    InvalidBatch,
    #[error("invalid or stale export cursor")]
    InvalidCursor,
    #[error("incompatible syllable mapping")]
    InvalidMapping,
}

pub type StoreResult<T> = Result<T, StoreError>;

/// Durable records must already have canonical syllables. Normalizing aliases
/// on read could silently collapse two distinct rows.
pub fn canonical_key(lang: Lang, reading: &[&str], text: &str) -> StoreResult<LexemeKey> {
    let key = LexemeKey::new(lang, reading, text).map_err(|_| StoreError::InvalidStorage)?;
    if key.reading() != reading {
        return Err(StoreError::InvalidStorage);
    }
    Ok(key)
}

/// Only a background writer needs to hold a store. Decoding borrows a Snapshot.
pub trait LearningStore: Send {
    /// Only durable destinations may replace a legacy database during migration.
    fn is_persistent(&self) -> bool {
        false
    }

    fn load(&mut self) -> StoreResult<Snapshot>;
    fn apply(&mut self, batch: &Batch) -> StoreResult<Receipt>;
    fn export(&mut self, cursor: &Cursor, limit: usize) -> StoreResult<Page>;
    fn flush(&mut self) -> StoreResult<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meta {
    pub format: u16,
    pub store_id: StoreId,
    pub generation: u64,
    pub seq: u64,
    pub legacy_imported: bool,
}

impl Meta {
    pub fn fresh() -> StoreResult<Self> {
        let mut store_id = [0; 16];
        getrandom::fill(&mut store_id).map_err(|_| StoreError::Io)?;
        Ok(Self {
            format: STORE_FORMAT,
            store_id,
            generation: 0,
            seq: 0,
            legacy_imported: false,
        })
    }

    pub fn batch(&self, mutations: Vec<Mutation>) -> StoreResult<Batch> {
        Ok(Batch {
            store_id: self.store_id,
            generation: self.generation,
            previous_seq: self.seq,
            seq: self.seq.checked_add(1).ok_or(StoreError::Sequence)?,
            mutations,
        })
    }

    pub fn receipt(&self) -> Receipt {
        Receipt {
            store_id: self.store_id,
            generation: self.generation,
            seq: self.seq,
        }
    }

    pub fn legacy_suppressed(&self) -> bool {
        self.legacy_imported || self.generation != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub store_id: StoreId,
    pub generation: u64,
    pub seq: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub retained: bool,
    pub legacy: bool,
    pub mined: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: LexemeKey,
    pub explicit: u32,
    pub ordinary: u32,
    /// UTC days since the Unix epoch.
    pub last_day: u32,
    pub flags: Flags,
    /// Logical version per key, independent of a particular store's batch sequence.
    pub version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pair {
    pub left: LexemeKey,
    pub right: LexemeKey,
    pub count: u32,
    pub last_day: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub store_id: StoreId,
    pub generation: u64,
    pub previous_seq: u64,
    pub seq: u64,
    pub mutations: Vec<Mutation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mutation {
    /// Signed counter deltas. Zero deltas can mark a retained key or refresh
    /// the day of an existing entry. For subtraction, supply the last
    /// remaining usage day. Subtraction can rewind but never advance it.
    Word {
        key: LexemeKey,
        explicit: i64,
        ordinary: i64,
        last_day: u32,
        flags: Flags,
    },
    /// Insert endpoints first. Undo links before removing their endpoints.
    /// Zero refreshes an existing link. Negative counts use the last
    /// remaining usage day, as for Word.
    Pair {
        left: LexemeKey,
        right: LexemeKey,
        count: i64,
        last_day: u32,
    },
    Forget(LexemeKey),
    Clear,
    MarkLegacyImported,
    /// One verified image into a fresh destination. Local identity, sequence
    /// and retry digest are never inherited from another store.
    Restore {
        generation: u64,
        legacy_imported: bool,
        rows: Vec<Row>,
    },
}

/// Only keys needed to incrementally persist the result of Snapshot::stage.
/// Replace each changed left bucket (at most MAX_OUTGOING links).
#[derive(Default)]
pub struct Changes {
    pub clear: bool,
    pub entries: BTreeSet<LexemeKey>,
    pub pair_lefts: BTreeSet<LexemeKey>,
    pub barriers: BTreeSet<Fingerprint>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Word(Entry),
    Pair(Pair),
    Barrier {
        fingerprint: Fingerprint,
        version: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RowKey {
    Word(LexemeKey),
    Pair(LexemeKey, LexemeKey),
    Barrier(Fingerprint),
}

impl Row {
    pub fn key(&self) -> RowKey {
        match self {
            Self::Word(e) => RowKey::Word(e.key.clone()),
            Self::Pair(p) => RowKey::Pair(p.left.clone(), p.right.clone()),
            Self::Barrier { fingerprint, .. } => RowKey::Barrier(*fingerprint),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Start,
    After {
        source: Receipt,
        ordinal: u64,
        key: RowKey,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub major: u16,
    pub minor: u16,
    pub meta: Meta,
    pub ordinal: u64,
    pub rows: Vec<Row>,
    pub next: Option<Cursor>,
    pub done: bool,
}

// Use fixed-width lengths, explicit tags and canonical spellings. Rust's Hash
// and transient numerical IDs do not define stable encodings across builds.
fn write_key(h: &mut Sha256, key: &LexemeKey) {
    h.update([match key.lang() {
        Lang::Chinese => 0,
        Lang::English => 1,
    }]);
    h.update((key.reading().len() as u64).to_le_bytes());
    for s in key.reading().iter().copied().chain([key.text()]) {
        h.update((s.len() as u64).to_le_bytes());
        h.update(s.as_bytes());
    }
}

pub fn fingerprint(key: &LexemeKey) -> Fingerprint {
    let mut h = Sha256::new_with_prefix(b"zeta/key/v1");
    write_key(&mut h, key);
    h.finalize().into()
}

impl Flags {
    fn bytes(&self) -> [u8; 3] {
        [self.retained.into(), self.legacy.into(), self.mined.into()]
    }
}

impl Batch {
    pub fn digest(&self) -> Fingerprint {
        let mut h = Sha256::new_with_prefix(b"zeta/batch/v1");
        h.update(self.store_id);
        for n in [
            self.generation,
            self.previous_seq,
            self.seq,
            self.mutations.len() as u64,
        ] {
            h.update(n.to_le_bytes());
        }
        for mutation in &self.mutations {
            match mutation {
                Mutation::Word {
                    key,
                    explicit,
                    ordinary,
                    last_day,
                    flags,
                } => {
                    h.update([0]);
                    write_key(&mut h, key);
                    h.update(explicit.to_le_bytes());
                    h.update(ordinary.to_le_bytes());
                    h.update(last_day.to_le_bytes());
                    h.update(flags.bytes());
                }
                Mutation::Pair {
                    left,
                    right,
                    count,
                    last_day,
                } => {
                    h.update([1]);
                    write_key(&mut h, left);
                    write_key(&mut h, right);
                    h.update(count.to_le_bytes());
                    h.update(last_day.to_le_bytes());
                }
                Mutation::Forget(key) => {
                    h.update([2]);
                    write_key(&mut h, key);
                }
                Mutation::Clear => h.update([3]),
                Mutation::MarkLegacyImported => h.update([4]),
                Mutation::Restore {
                    generation,
                    legacy_imported,
                    rows,
                } => {
                    h.update([5]);
                    h.update(generation.to_le_bytes());
                    h.update([u8::from(*legacy_imported)]);
                    h.update((rows.len() as u64).to_le_bytes());
                    for row in rows {
                        match row {
                            Row::Word(e) => {
                                h.update([0]);
                                write_key(&mut h, &e.key);
                                h.update(e.explicit.to_le_bytes());
                                h.update(e.ordinary.to_le_bytes());
                                h.update(e.last_day.to_le_bytes());
                                h.update(e.flags.bytes());
                                h.update(e.version.to_le_bytes());
                            }
                            Row::Pair(p) => {
                                h.update([1]);
                                write_key(&mut h, &p.left);
                                write_key(&mut h, &p.right);
                                h.update(p.count.to_le_bytes());
                                h.update(p.last_day.to_le_bytes());
                            }
                            Row::Barrier {
                                fingerprint,
                                version,
                            } => {
                                h.update([2]);
                                h.update(fingerprint);
                                h.update(version.to_le_bytes());
                            }
                        }
                    }
                }
            }
        }
        h.finalize().into()
    }
}
