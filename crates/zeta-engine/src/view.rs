use crate::{LexemeKey, SyllableId};

/// Immutable per-composition snapshot. Both indexes use the current dictionary's
/// syllable mapping. Visiting a prefix requires no intermediate result vector.
pub trait PersonalView: Send + Sync {
    fn version(&self) -> u64;

    /// Emit each exact word. If only longer words exist, emit one prefix.
    /// Emit nothing when this path cannot be extended and has no exact word.
    fn visit(&self, prefix: &[SyllableId], emit: &mut dyn FnMut(&PersonalHit));

    /// Additive score for a pair, zero when there is no evidence.
    fn pair(&self, left: &LexemeKey, right: &LexemeKey) -> f32;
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
    fn version(&self) -> u64 {
        0
    }

    fn visit(&self, _: &[SyllableId], _: &mut dyn FnMut(&PersonalHit)) {}

    fn pair(&self, _: &LexemeKey, _: &LexemeKey) -> f32 {
        0.0
    }
}
