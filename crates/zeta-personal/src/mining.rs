//! Short-lived evidence only. Enumerate overlapping cuts on a worker. The
//! learner accepts the result once, conditional on its original observation.
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use rpds::RedBlackTreeMapSync as Map;
use zeta_engine::{Lang, LexemeKey, SnapshotId};

use crate::{EventId, Snapshot};

const MAX_SYLLABLES: usize = 8;
const MAX_PENDING: usize = 4096;
const MAX_PER_JOB: usize = 128;

pub(crate) struct Token {
    pub key: LexemeKey,
    pub corrected: bool,
    pub eligible: bool,
}

/// Bounded, process-local work over canonical lexical spans. Dropping a
/// job does not undo its confirmed selection.
pub struct MiningJob {
    pub(crate) id: EventId,
    pub(crate) ticket: SnapshotId,
    pub(crate) origin: Arc<Snapshot>,
    pub(crate) runs: Vec<Vec<Token>>,
}

pub struct MiningResult {
    pub(crate) id: EventId,
    pub(crate) ticket: SnapshotId,
    pub(crate) observations: Vec<(LexemeKey, Boundary)>,
}

// Compare the adjacent syllable and character, independent of how the
// decoder happened to split the neighboring word on this observation.
type Neighbor = Option<(&'static str, char)>;

#[derive(Clone)]
pub(crate) struct Boundary {
    left: Neighbor,
    right: Neighbor,
    corrected: bool,
    pub barrier: u64,
}

impl MiningJob {
    pub fn run(self) -> MiningResult {
        let mut observations = BTreeMap::new();
        'runs: for words in &self.runs {
            for start in 0..words.len() {
                let mut text = String::new();
                let mut reading = Vec::new();
                let mut corrected = false;
                for (end, token) in words.iter().enumerate().skip(start) {
                    if !token.eligible || reading.len() + token.key.reading().len() > MAX_SYLLABLES
                    {
                        break;
                    }
                    text.push_str(token.key.text());
                    reading.extend_from_slice(token.key.reading());
                    corrected |= token.corrected;
                    if end == start {
                        continue;
                    }
                    let Ok(key) = LexemeKey::new(Lang::Chinese, &reading, &text) else {
                        continue;
                    };
                    // Even if both endpoints are missing in this sentence,
                    // promotion still requires independent changes on BOTH sides.
                    let left = start.checked_sub(1).and_then(|i| {
                        let k = &words[i].key;
                        Some((*k.reading().last()?, k.text().chars().next_back()?))
                    });
                    let right = words.get(end + 1).and_then(|token| {
                        let k = &token.key;
                        Some((*k.reading().first()?, k.text().chars().next()?))
                    });
                    let barrier = self.origin.barrier(&key);
                    observations.entry(key).or_insert(Boundary {
                        left,
                        right,
                        corrected,
                        barrier,
                    });
                    if observations.len() >= MAX_PER_JOB {
                        break 'runs;
                    }
                }
            }
        }
        // An AB in ABAB cannot supply either set of boundaries reliably.
        // Check every occurrence, including ineligible predictions and words
        // beyond the candidate budget. Tokenization may also have changed.
        let runs = self
            .runs
            .iter()
            .map(|words| {
                words
                    .iter()
                    .flat_map(|t| t.key.reading().iter().copied().zip(t.key.text().chars()))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let mut observations = observations
            .into_iter()
            .filter(|(key, _)| {
                let span = key
                    .reading()
                    .iter()
                    .copied()
                    .zip(key.text().chars())
                    .collect::<Vec<_>>();
                runs.iter()
                    .flat_map(|run| run.windows(span.len()))
                    .filter(|window| *window == span.as_slice())
                    .nth(1)
                    .is_none()
            })
            .collect::<Vec<_>>();
        // Compare against this observation's shorter cuts on both sides,
        // independent of the canonical sort order of the keys.
        observations.sort_by_key(|(key, _)| key.reading().len());
        MiningResult {
            id: self.id,
            ticket: self.ticket,
            observations,
        }
    }
}

#[derive(Clone)]
struct Candidate {
    key: Arc<LexemeKey>,
    support: Map<EventId, Boundary>,
    promoted: bool,
}

impl Candidate {
    // A cut inside a longer stable phrase has a fixed adjacent syllable.
    // Require strictly more support than any one-syllable extension on
    // either side, even if shorter fragments happen to be more frequent.
    fn stable(&self) -> bool {
        let Some((_, first)) = self.support.first() else {
            return false;
        };
        self.support.size() >= 3
            && self.support.values().any(|b| b.left != first.left)
            && self.support.values().any(|b| b.right != first.right)
    }

    fn rank(&self) -> Rank {
        let score = self
            .support
            .values()
            .map(|b| 1 + usize::from(b.corrected))
            .sum();
        (
            self.promoted,
            score,
            *self.support.last().unwrap().0,
            self.key.clone(),
        )
    }
}

// Preserve live promotion proofs for undo. Ties evict the oldest evidence.
type Rank = (bool, usize, EventId, Arc<LexemeKey>);

#[derive(Clone, Default)]
pub(crate) struct Miner {
    pending: Map<Arc<LexemeKey>, Candidate>,
    ranks: Map<Rank, ()>,
}

pub(crate) enum PromotionEnd {
    Revoked,
    Settled,
}

impl Miner {
    pub fn len(&self) -> usize {
        self.pending.size()
    }

    fn take(&mut self, key: &LexemeKey) -> Option<Candidate> {
        let c = self.pending.get(key)?.clone();
        self.ranks.remove_mut(&c.rank());
        self.pending.remove_mut(key);
        Some(c)
    }

    fn insert(&mut self, c: Candidate) {
        self.ranks.insert_mut(c.rank(), ());
        self.pending.insert_mut(c.key.clone(), c);
    }

    pub fn forget(&mut self, key: &LexemeKey) {
        self.take(key);
    }

    // Discard speculation from a deleted source while keeping the proof
    // for an already promoted, separately undoable lexical contribution.
    pub fn cancel_pending(&mut self, id: EventId, key: &Arc<LexemeKey>) -> bool {
        let Some(current) = self.pending.get(key) else {
            return false;
        };
        if !Arc::ptr_eq(&current.key, key) {
            return false;
        }
        if current.promoted {
            return true;
        }
        let mut c = self.take(key).unwrap();
        c.support.remove_mut(&id);
        if !c.support.is_empty() {
            self.insert(c);
        }
        false
    }

    fn qualifies(&self, candidate: &Candidate, direct: impl Fn(&LexemeKey) -> usize) -> bool {
        if !candidate.stable() {
            return false;
        }
        let k = &candidate.key;
        let reading = k.reading();
        let dominates = |syllables: &[&str], text: &str| {
            if syllables.len() < 2 {
                return false;
            }
            let Ok(short) = LexemeKey::new(Lang::Chinese, syllables, text) else {
                return false;
            };
            // Prefer an already established shorter word or one observed
            // at least as often outside this extension as inside it.
            let pending = self.pending.get(&short);
            pending.is_some_and(|s| s.promoted)
                || direct(&short) + pending.map_or(0, |s| s.support.size())
                    >= 2 * candidate.support.size()
        };
        !k.text()
            .char_indices()
            .enumerate()
            .skip(1)
            .any(|(i, (byte, _))| {
                dominates(&reading[..i], &k.text()[..byte])
                    || dominates(&reading[i..], &k.text()[byte..])
            })
    }

    // None means this key was already promoted or lost the capacity tie.
    pub fn add(
        &mut self,
        id: EventId,
        key: &LexemeKey,
        boundary: Boundary,
        direct: impl Fn(&LexemeKey) -> usize,
    ) -> Option<(bool, Weak<LexemeKey>)> {
        if self.pending.get(key).is_some_and(|c| c.promoted) {
            return None;
        }
        let mut c = self.take(key).unwrap_or_else(|| Candidate {
            key: Arc::new(key.clone()),
            support: Map::default(),
            promoted: false,
        });
        c.support.insert_mut(id, boundary);
        c.promoted = self.qualifies(&c, direct);
        if self.pending.size() >= MAX_PENDING {
            let (lowest, _) = self.ranks.first().unwrap();
            if lowest >= &c.rank() {
                return None;
            }
            self.take(&lowest.3.clone());
        }
        // Undo records must not retain the spelling after a fragment is
        // evicted, or point at later evidence with the same spelling.
        let result = (c.promoted, Arc::downgrade(&c.key));
        self.insert(c);
        Some(result)
    }

    /// Retire an observation on undo or expiry. Expiry alone must never
    /// subtract durable history. Preserve the proof until its last live
    /// contributor expires so undo of a newer contributor is still exact.
    pub fn retire(
        &mut self,
        id: EventId,
        key: &Arc<LexemeKey>,
        undo: bool,
        oldest_live: Option<EventId>,
        direct: impl Fn(&LexemeKey) -> usize,
    ) -> Option<PromotionEnd> {
        if !self
            .pending
            .get(key)
            .is_some_and(|c| Arc::ptr_eq(key, &c.key))
        {
            return None;
        }
        let mut c = self.take(key).unwrap();
        if undo || !c.promoted {
            c.support.remove_mut(&id);
        }
        let revoked = undo && c.promoted && !self.qualifies(&c, direct);
        if revoked {
            c.promoted = false;
            while let Some((&first, _)) = c.support.first() {
                if oldest_live.is_some_and(|min| first >= min) {
                    break;
                }
                c.support.remove_mut(&first);
            }
        }
        if c.support
            .last()
            .is_some_and(|(&event, _)| oldest_live.is_some_and(|min| event >= min))
        {
            self.insert(c);
        } else if c.promoted {
            // No live contributor can undo this promotion any longer.
            return Some(PromotionEnd::Settled);
        }
        revoked.then_some(PromotionEnd::Revoked)
    }
}
