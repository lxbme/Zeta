use std::sync::atomic::{AtomicU64, Ordering};

use crate::{LexemeKey, SyllableId};

/// Process-local cache identity. Allocate one per immutable snapshot, and
/// share it only across clones that give identical query results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SnapshotId(u64);

impl SnapshotId {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("exhausted snapshot identities");
        Self(id)
    }

    pub fn get(self) -> u64 {
        self.0
    }
}

impl Default for SnapshotId {
    fn default() -> Self {
        Self::new()
    }
}

/// Immutable per-composition snapshot. Both indexes use the current dictionary's
/// syllable mapping. Visiting a prefix requires no intermediate result vector.
pub trait PersonalView: Send + Sync {
    fn version(&self) -> u64;

    /// None opts out of incremental reuse. Versions can repeat across stores,
    /// restores or entirely new views occupying the same memory.
    fn snapshot_id(&self) -> Option<SnapshotId> {
        None
    }

    /// Emit each exact word. If only longer words exist, emit one prefix.
    /// Emit nothing when this path cannot be extended and has no exact word.
    fn visit(&self, prefix: &[SyllableId], emit: &mut dyn FnMut(&PersonalHit));

    /// Additive score for a pair, zero when there is no evidence.
    fn pair(&self, left: &LexemeKey, right: &LexemeKey) -> f32;

    /// Optional shortcut for repeated queries on the same left word.
    /// Each right key must be unique and have exactly its `pair` score.
    /// Omitted keys must score zero. Return false for unknown or incomplete
    /// results, including when transient evidence might be missing.
    fn visit_pairs(&self, _left: &LexemeKey, _emit: &mut dyn FnMut(&LexemeKey, f32)) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PersonalHit<'a> {
    Prefix {
        reading: &'a [SyllableId],
    },
    Word {
        key: &'a LexemeKey,
        /// Personal score derived from aggregate evidence for this reading.
        evidence: f32,
        has_children: bool,
    },
}

impl<'a> PersonalHit<'a> {
    pub fn key(&self) -> Option<&'a LexemeKey> {
        match self {
            Self::Prefix { .. } => None,
            Self::Word { key, .. } => Some(key),
        }
    }

    pub fn has_children(&self) -> bool {
        match self {
            Self::Prefix { .. } => true,
            Self::Word { has_children, .. } => *has_children,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct EmptyView;

impl PersonalView for EmptyView {
    fn snapshot_id(&self) -> Option<SnapshotId> {
        Some(SnapshotId(0))
    }

    fn version(&self) -> u64 {
        0
    }

    fn visit(&self, _: &[SyllableId], _: &mut dyn FnMut(&PersonalHit)) {}

    fn pair(&self, _: &LexemeKey, _: &LexemeKey) -> f32 {
        0.0
    }

    fn visit_pairs(&self, _: &LexemeKey, _: &mut dyn FnMut(&LexemeKey, f32)) -> bool {
        true
    }
}
