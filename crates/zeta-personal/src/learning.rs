//! Learn from confirmed semantic edits. The caller holds the mapping to the
//! full verified edit identity. No raw input, protocol or I/O is needed here.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use rpds::RedBlackTreeMapSync as Map;
use zeta_engine::{
    Lang, LexemeKey, PathSegment, PersonalHit, PersonalView, SegmentSource, SnapshotId, SyllableId,
};

use crate::mining::{Miner, MiningJob, MiningResult, PromotionEnd, Token};
use crate::{Batch, Flags, Mutation, Receipt, Snapshot, StoreError, StoreResult};

const WINDOW: u64 = 30 * 60;
const MAX_EVENTS: usize = 256;
const MAX_SPANS: usize = 512;

/// Allocate strictly increasing IDs in confirmation order across sessions.
/// These IDs belong to one learner lifetime and never enter storage.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct EventId(pub u64);

/// Why a collection needed no new write, decided on the admission snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CollectSkip {
    Stale,
    /// The retained word was visible through this receipt. It may still be
    /// pending on disk, so callers must compare it with the saved watermark.
    AlreadyRetained(Receipt),
}

/// One confirmed composition in path order. Align selected syllables and
/// changed ranges before constructing this list. Never pass whole sentence
/// alternatives as a selected word or infer a reading from the surface.
#[derive(Clone)]
pub enum LearningSpan {
    /// One trustworthy selected range, possibly assembled character by character.
    Selected(Vec<LexemeKey>),
    /// Changed segment with uncertain word boundaries. Use only in context.
    Partial(LexemeKey),
    /// Independently accepted, reliable base path.
    Default(LexemeKey),
    /// Personal-driven prediction. Refresh recency without training on it.
    Predicted(LexemeKey),
    /// Literal, punctuation, unrelated edit or unaligned segment.
    Break,
}

impl LearningSpan {
    /// Map an automatic path segment. For a combined edge only independent
    /// confirmation that the unpersonalized path agrees permits training.
    /// Manual selections must be supplied separately at their true boundaries.
    pub fn automatic(segment: &PathSegment, base_agrees: bool) -> Self {
        let Some(key) = segment.key.as_ref() else {
            return Self::Break;
        };
        if segment.correction.is_some() || !aligned(key) {
            return Self::Break;
        }
        match segment.source {
            SegmentSource::Base | SegmentSource::Combined
                if base_agrees || segment.personal_score == 0. =>
            {
                Self::Default(key.clone())
            }
            SegmentSource::Base | SegmentSource::Combined | SegmentSource::Personal => {
                Self::Predicted(key.clone())
            }
            _ => Self::Break,
        }
    }
}

/// Already validated, per-key corrections from the legacy importer.
#[derive(Clone, Copy)]
pub struct LegacyCount {
    pub explicit: u32,
    pub last_day: u32,
}

/// Construct only on the first matching Applied of an eligible edit. Keep
/// the view pinned when the composition started, even across delayed replies.
#[derive(Clone)]
pub struct LearningEvent {
    id: EventId,
    view: Arc<LearningView>,
    spans: Vec<LearningSpan>,
}

impl LearningEvent {
    pub fn new(id: EventId, view: Arc<LearningView>, spans: Vec<LearningSpan>) -> Self {
        Self { id, view, spans }
    }
}

type Link = (LexemeKey, LexemeKey);
type Times = Map<EventId, u64>;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Word(LexemeKey),
    Pair(Link),
}

// A single before-image per event would resurrect timestamps on out-of-order
// undo. Keep the older aggregate and a count per UTC day in the live window.
#[derive(Clone, Default)]
struct UsageDays {
    historical: u32,
    live: BTreeMap<u32, usize>,
    // One reversible promotion can depend on several confirmations. It
    // contributes recency but is not itself an independent observation.
    promoted: Option<u32>,
}

impl UsageDays {
    fn last_day(&self) -> u32 {
        let latest = self.live.last_key_value().map_or(0, |(&day, _)| day);
        self.historical.max(latest).max(self.promoted.unwrap_or(0))
    }
}

fn direct_support(usage: &Map<Target, UsageDays>) -> impl Fn(&LexemeKey) -> usize + '_ {
    move |short| {
        usage
            .get(&Target::Word(short.clone()))
            .map_or(0, |d| d.live.values().sum())
    }
}

#[derive(Clone, Default)]
struct Recent {
    times: Times,
    next: Map<LexemeKey, Map<EventId, (u64, bool)>>,
}

/// Immutable, time-pinned decoder input. A new composition picks up newly
/// confirmed evidence. Older readers keep their exact ordering and identity.
pub struct LearningView {
    snapshot: Arc<Snapshot>,
    recent: Map<LexemeKey, Recent>,
    now: u64,
    epoch: SnapshotId,
    identity: SnapshotId,
}

impl LearningView {
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot.clone()
    }

    fn decay(&self, at: u64) -> f32 {
        WINDOW.saturating_sub(self.now.saturating_sub(at)) as f32 / WINDOW as f32
    }
}

impl PersonalView for LearningView {
    fn version(&self) -> u64 {
        self.identity.get()
    }
    fn snapshot_id(&self) -> Option<SnapshotId> {
        Some(self.identity)
    }

    fn visit(&self, prefix: &[SyllableId], emit: &mut dyn FnMut(&PersonalHit)) {
        self.snapshot.visit(prefix, &mut |hit| {
            let mut adjusted = *hit;
            if let PersonalHit::Word {
                key,
                ref mut evidence,
                ..
            } = adjusted
                && let Some(recent) = self.recent.get(key)
                && let Some((_, &at)) = recent.times.last()
            {
                // An accepted prediction cannot restore full explicit strength
                // to an old decayed word or stack a second personal bonus.
                *evidence = evidence.max(0.5 * self.decay(at));
            }
            emit(&adjusted);
        });
    }

    fn pair(&self, left: &LexemeKey, right: &LexemeKey) -> f32 {
        let local = self
            .recent
            .get(left)
            .and_then(|r| r.next.get(right))
            .and_then(|times| times.last())
            .map_or(0., |(_, &(at, anchored))| {
                // Only an edge with a reliable neighbor has the full
                // context bonus. A suffix-internal link carries weak evidence.
                self.decay(at) * if anchored { 2.5 } else { 1.0 }
            });
        self.snapshot.pair(left, right).max(local)
    }

    fn visit_pairs(&self, left: &LexemeKey, emit: &mut dyn FnMut(&LexemeKey, f32)) -> bool {
        // A partial selection can add links even for words absent from storage.
        if self.recent.get(left).is_some_and(|r| !r.next.is_empty()) {
            return false;
        }
        self.snapshot.visit_pairs(left, emit)
    }
}

#[derive(Default, Clone)]
struct Counts {
    explicit: i64,
    ordinary: i64,
    mined: bool,
}

#[derive(Default, Clone)]
struct Evidence {
    words: BTreeMap<LexemeKey, Counts>,
    links: BTreeMap<Link, i64>,
    restored_days: BTreeMap<Target, u32>,
}

impl Evidence {
    fn targets(&self) -> impl Iterator<Item = Target> + '_ {
        self.words
            .keys()
            .cloned()
            .map(Target::Word)
            .chain(self.links.keys().cloned().map(Target::Pair))
    }

    fn subtract(&mut self, old: &Self) {
        for (key, counts) in &old.words {
            let change = self.words.entry(key.clone()).or_default();
            change.explicit -= counts.explicit;
            change.ordinary -= counts.ordinary;
        }
        for (pair, count) in &old.links {
            *self.links.entry(pair.clone()).or_default() -= count;
        }
    }

    fn mutations(self, day: u32, prior: &Snapshot) -> Vec<Mutation> {
        let mut changes = Vec::new();
        let mut added = Vec::new();
        // Across midnight the replacement can keep a shared word or link
        // while its count is unchanged or smaller. Refresh that date before
        // applying the signed net counts, without fabricating a selection.
        for (target, &last_day) in &self.restored_days {
            match target {
                Target::Word(key) if prior.entry(key).is_some_and(|e| e.last_day < last_day) => {
                    changes.push(Mutation::Word {
                        key: key.clone(),
                        explicit: 0,
                        ordinary: 0,
                        last_day,
                        flags: Flags::default(),
                    })
                }
                Target::Pair((left, right))
                    if prior
                        .pair_entry(left, right)
                        .is_some_and(|p| p.last_day < last_day) =>
                {
                    changes.push(Mutation::Pair {
                        left: left.clone(),
                        right: right.clone(),
                        count: 0,
                        last_day,
                    })
                }
                _ => {}
            }
        }
        for (pair, count) in self.links {
            if count != 0 {
                let last_day = if count < 0 {
                    self.restored_days
                        .get(&Target::Pair(pair.clone()))
                        .copied()
                        .unwrap_or(day)
                } else {
                    day
                };
                let (left, right) = pair;
                let link = Mutation::Pair {
                    left,
                    right,
                    count,
                    last_day,
                };
                if count < 0 {
                    changes.push(link);
                } else {
                    added.push(link);
                }
            }
        }
        for (key, c) in self.words {
            // Mixed-sign changes must keep positive metadata and the existing
            // row alive. A transient zero would cascade-delete unrelated pairs.
            if c.explicit > 0 || c.ordinary > 0 {
                changes.push(Mutation::Word {
                    key: key.clone(),
                    explicit: c.explicit.max(0),
                    ordinary: c.ordinary.max(0),
                    last_day: day,
                    flags: Flags {
                        mined: c.mined,
                        ..Flags::default()
                    },
                });
            }
            if c.explicit < 0 || c.ordinary < 0 {
                changes.push(Mutation::Word {
                    key: key.clone(),
                    explicit: c.explicit.min(0),
                    ordinary: c.ordinary.min(0),
                    last_day: self
                        .restored_days
                        .get(&Target::Word(key))
                        .copied()
                        .unwrap_or(day),
                    flags: Flags::default(),
                });
            }
        }
        changes.extend(added);
        changes
    }
}

#[derive(Clone, Default)]
struct Record {
    at: u64,
    source: BTreeSet<LexemeKey>,
    evidence: Evidence,
    touches: BTreeSet<LexemeKey>,
    local: BTreeMap<Link, bool>,
    ticket: Option<SnapshotId>,
    fragments: Vec<Weak<LexemeKey>>,
}

/// A prepared transition. Reserve capacity for nonempty mutations before
/// calling Learner::accept. Dropping a delta has no effect on the learner.
#[must_use]
pub struct Delta {
    next: Option<Box<Learner>>,
    strong: bool,
    mutations: Vec<Mutation>,
    job: Option<MiningJob>,
    expires: Option<u64>,
}

impl Delta {
    fn ignored() -> Self {
        Self {
            next: None,
            strong: false,
            mutations: Vec::new(),
            job: None,
            expires: None,
        }
    }
    pub fn is_ignored(&self) -> bool {
        self.next.is_none()
    }
    pub fn is_strong(&self) -> bool {
        self.strong
    }
    pub fn mutations(&self) -> &[Mutation] {
        &self.mutations
    }

    /// Retire the speculative work without losing the original decision.
    /// Useful when the worker is full or for explicit-only evaluation.
    pub fn skip_mining(&mut self) {
        if let Some(job) = self.job.take()
            && let Some(next) = &mut self.next
            && let Some(record) = next.records.get_mut(&job.id)
        {
            record.ticket = None;
        }
    }

    fn valid_from(mut self, observed: u64) -> Self {
        self.expires = Some(observed.saturating_add(WINDOW));
        self
    }
}

/// One per local service. Clones share immutable tree branches and can be
/// staged cheaply while the background writer owns the actual store.
#[derive(Clone)]
pub struct Learner {
    snapshot: Arc<Snapshot>,
    epoch: SnapshotId,
    revision: SnapshotId,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    paused: bool,
    last: Option<EventId>,
    records: Map<EventId, Record>,
    usage: Map<Target, UsageDays>,
    recent: Map<LexemeKey, Recent>,
    miner: Miner,
}

impl Learner {
    pub fn new(snapshot: Arc<Snapshot>) -> Self {
        Self::with_clock(snapshot, || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        })
    }

    /// Clock returns seconds since Unix epoch. Tests can advance it explicitly.
    pub fn with_clock(
        snapshot: Arc<Snapshot>,
        clock: impl Fn() -> u64 + Send + Sync + 'static,
    ) -> Self {
        Self {
            snapshot,
            epoch: SnapshotId::new(),
            revision: SnapshotId::new(),
            clock: Arc::new(clock),
            paused: false,
            last: None,
            records: Map::default(),
            usage: Map::default(),
            recent: Map::default(),
            miner: Miner::default(),
        }
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot.clone()
    }

    pub fn view(&self) -> Arc<LearningView> {
        let now = (self.clock)();
        Arc::new(LearningView {
            snapshot: Arc::new(self.snapshot.at_day(day(now))),
            recent: self.recent.clone(),
            now,
            epoch: self.epoch,
            identity: SnapshotId::new(),
        })
    }

    pub fn pending_fragments(&self) -> usize {
        self.miner.len()
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn set_paused(&mut self, paused: bool) {
        if self.paused != paused {
            self.paused = paused;
            self.reset();
            self.revision = SnapshotId::new();
        }
    }

    fn reset(&mut self) {
        self.epoch = SnapshotId::new();
        self.records = Map::default();
        self.usage = Map::default();
        self.recent = Map::default();
        self.miner = Miner::default();
    }

    fn current(&self, origin: &LearningView) -> bool {
        let old = origin.snapshot.meta();
        let new = self.snapshot.meta();
        origin.epoch == self.epoch
            && old.store_id == new.store_id
            && old.generation == new.generation
            && old.seq <= new.seq
    }

    fn delta(self, strong: bool, mutations: Vec<Mutation>, job: Option<MiningJob>) -> Delta {
        Delta {
            next: Some(Box::new(self)),
            strong,
            mutations,
            job,
            expires: None,
        }
    }

    /// Check the prepared revision before publishing a staged snapshot and
    /// its matching undo state together. Queue the returned batch unchanged.
    /// An unrelated commit may precede observe with an old view. A racing
    /// *prepared* transition must instead be prepared again on current state.
    pub fn accept(&mut self, delta: Delta) -> StoreResult<(Option<Batch>, Option<MiningJob>)> {
        let Some(mut next) = delta.next else {
            return Ok((None, None));
        };
        if self.revision != next.revision || delta.expires.is_some_and(|end| (self.clock)() >= end)
        {
            return Err(StoreError::Sequence);
        }
        let batch = if delta.mutations.is_empty() {
            None
        } else {
            let batch = self.snapshot.meta().batch(delta.mutations)?;
            let snapshot = self.snapshot.updated(&batch)?;
            next.reconcile(&snapshot, &batch);
            next.snapshot = Arc::new(snapshot);
            Some(batch)
        };
        next.revision = SnapshotId::new();
        *self = *next;
        Ok((batch, delta.job))
    }

    // An evicted pair may later be reintroduced by an independent event.
    // Undo of its former contributor must not debit that new pair.
    fn reconcile(&mut self, next: &Snapshot, batch: &Batch) {
        let mut gone = BTreeSet::new();
        for change in &batch.mutations {
            // Deliberate collection and legacy import are permanent evidence.
            if let Mutation::Word {
                key,
                flags,
                last_day,
                ..
            } = change
                && (flags.retained || flags.legacy)
                && let Some(days) = self.usage.get_mut(&Target::Word(key.clone()))
            {
                days.historical = days.historical.max(*last_day);
            }
            if let Mutation::Pair {
                left, right, count, ..
            } = change
                && *count > 0
            {
                for r in self
                    .snapshot
                    .outgoing(left)
                    .map(|p| &p.right)
                    .chain([right])
                {
                    if next.pair_entry(left, r).is_none() {
                        gone.insert((left.clone(), r.clone()));
                    }
                }
            }
        }
        if gone.is_empty() {
            return;
        }
        for pair in &gone {
            self.usage.remove_mut(&Target::Pair(pair.clone()));
        }
        for (id, record) in &self.records.clone() {
            if record.evidence.links.keys().any(|link| gone.contains(link)) {
                self.records
                    .get_mut(id)
                    .unwrap()
                    .evidence
                    .links
                    .retain(|link, _| !gone.contains(link));
            }
        }
    }

    pub fn observe(&mut self, event: &LearningEvent) -> Delta {
        self.prepare(None, event)
    }

    /// Verified in-place reselect. A failed or stale replacement never
    /// partially debits the old event.
    pub fn replace(&mut self, old: EventId, event: &LearningEvent) -> Delta {
        self.prepare(Some(old), event)
    }

    fn prepare(&self, old: Option<EventId>, event: &LearningEvent) -> Delta {
        if self.paused || !self.current(&event.view) || self.last.is_some_and(|id| id >= event.id) {
            return Delta::ignored();
        }
        let now = (self.clock)();
        let mut next = self.clone();
        next.expire(now);
        let Some((record, runs, strong)) = next.evidence(event, now) else {
            return Delta::ignored();
        };
        next.add_usage(&record);
        let mut net = record.evidence.clone();
        if let Some(id) = old
            && !next.retire(id, Some(&mut net))
        {
            return Delta::ignored();
        }
        while next.records.size() >= MAX_EVENTS {
            let oldest = *next.records.first().unwrap().0;
            next.retire(oldest, None);
        }
        let job = record.ticket.map(|ticket| MiningJob {
            id: event.id,
            ticket,
            origin: event.view.snapshot.clone(),
            runs,
        });
        next.recent_use(&record, event.id, true);
        next.records.insert_mut(event.id, record);
        next.last = Some(event.id);
        let at = old
            .and_then(|id| self.records.get(&id))
            .map_or(now, |r| r.at);
        next.delta(
            strong || old.is_some(),
            net.mutations(day(now), &self.snapshot),
            job,
        )
        .valid_from(at)
    }

    fn evidence(&self, event: &LearningEvent, now: u64) -> Option<(Record, Vec<Vec<Token>>, bool)> {
        use LearningSpan::*;
        if event.spans.len() > MAX_SPANS {
            return None;
        }
        let mut r = Record {
            at: now,
            ..Record::default()
        };
        let mut strong = false;
        let mut previous: Option<(LexemeKey, bool)> = None;
        let mut runs = Vec::new();
        let mut run = Vec::new();
        let mut budget = MAX_SPANS;
        for span in &event.spans {
            let selected = matches!(span, Selected(_));
            let partial = matches!(span, Partial(_));
            let predicted = matches!(span, Predicted(_));
            let keys = match span {
                Selected(group) => group.as_slice(),
                Partial(k) | Default(k) | Predicted(k) => std::slice::from_ref(k),
                Break => {
                    finish_run(&mut runs, &mut run);
                    previous = None;
                    continue;
                }
            };
            for k in keys {
                budget = budget.checked_sub(k.reading().len())?;
                if !aligned(k) {
                    return None;
                }
                r.source.insert(k.clone());
            }
            let key = join(keys)?;
            r.source.insert(key.clone());
            let forgotten = self.snapshot.entry(&key).is_none() && self.snapshot.barrier(&key) != 0;
            if !selected && forgotten {
                finish_run(&mut runs, &mut run);
                previous = None;
                continue;
            }
            strong |= selected || partial;
            if !partial {
                r.touches.insert(key.clone());
            }
            if !predicted && !partial {
                let counts = r.evidence.words.entry(key.clone()).or_default();
                if selected {
                    counts.explicit += 1;
                } else {
                    counts.ordinary += 1;
                }
            }
            if key.lang() != Lang::Chinese {
                finish_run(&mut runs, &mut run);
            } else {
                // A predicted neighbor is still the same boundary. Removing
                // it here could make repetition look like a new context.
                run.push(Token {
                    key: key.clone(),
                    corrected: partial,
                    eligible: !selected && !predicted,
                });
            }
            if predicted || key.lang() != Lang::Chinese {
                previous = None;
                continue;
            }
            if let Some((left, was_partial)) = previous {
                let link = (left, key.clone());
                if partial || was_partial {
                    *r.local.entry(link).or_default() |= !partial || !was_partial;
                } else {
                    *r.evidence.links.entry(link).or_default() += 1;
                }
            }
            previous = Some((key, partial));
        }
        finish_run(&mut runs, &mut run);
        if r.source.is_empty()
            || r.source
                .iter()
                .any(|k| self.snapshot.barrier(k) != event.view.snapshot.barrier(k))
        {
            return None;
        }
        if runs
            .iter()
            .any(|run| run.windows(2).any(|p| p[0].eligible && p[1].eligible))
        {
            r.ticket = Some(SnapshotId::new());
        }
        Some((r, runs, strong))
    }

    pub fn undo(&mut self, id: EventId) -> Delta {
        let now = (self.clock)();
        let mut next = self.clone();
        next.expire(now);
        let mut net = Evidence::default();
        if !next.retire(id, Some(&mut net)) {
            return Delta::ignored();
        }
        let at = self.records.get(&id).unwrap().at;
        next.delta(true, net.mutations(day(now), &self.snapshot), None)
            .valid_from(at)
    }

    /// Optional maintenance during idle time. Ordinary observations and
    /// mining callbacks also prune before consulting the undo window.
    pub fn prune(&mut self) {
        let size = self.records.size();
        self.expire((self.clock)());
        if size != self.records.size() {
            self.revision = SnapshotId::new();
        }
    }

    fn expire(&mut self, now: u64) {
        if self
            .records
            .last()
            .is_some_and(|(_, r)| now.saturating_sub(r.at) >= WINDOW)
        {
            self.records = Map::default();
            self.usage = Map::default();
            self.recent = Map::default();
            self.miner = Miner::default();
            return;
        }
        while let Some((&oldest, record)) = self.records.first() {
            if now.saturating_sub(record.at) < WINDOW {
                break;
            }
            self.retire(oldest, None);
        }
    }

    fn retire(&mut self, id: EventId, mut net: Option<&mut Evidence>) -> bool {
        let Some(record) = self.records.get(&id).cloned() else {
            return false;
        };
        self.records.remove_mut(&id);
        self.recent_use(&record, id, false);
        self.remove_usage(&record, &mut net);
        if let Some(net) = net.as_mut() {
            net.subtract(&record.evidence);
        }
        let oldest = self.records.first().map(|(&k, _)| k);
        for key in record.fragments.iter().filter_map(Weak::upgrade) {
            let Some(end) =
                self.miner
                    .retire(id, &key, net.is_some(), oldest, direct_support(&self.usage))
            else {
                continue;
            };
            let target = Target::Word((*key).clone());
            let days = self.usage.get_mut(&target).expect("live promotion");
            let promoted = days.promoted.take().expect("promotion date");
            match end {
                PromotionEnd::Settled => days.historical = days.historical.max(promoted),
                PromotionEnd::Revoked => {
                    let net = net.as_mut().expect("undo of promotion");
                    net.words.entry((*key).clone()).or_default().ordinary -= 1;
                    net.restored_days.insert(target.clone(), days.last_day());
                }
            }
            if days.live.is_empty() {
                self.usage.remove_mut(&target);
            }
        }
        true
    }

    fn add_usage(&mut self, record: &Record) {
        for target in record.evidence.targets() {
            if !self.usage.contains_key(&target) {
                let historical = match &target {
                    Target::Word(key) => self.snapshot.entry(key).map_or(0, |e| e.last_day),
                    Target::Pair((left, right)) => self
                        .snapshot
                        .pair_entry(left, right)
                        .map_or(0, |p| p.last_day),
                };
                self.usage.insert_mut(
                    target.clone(),
                    UsageDays {
                        historical,
                        ..UsageDays::default()
                    },
                );
            }
            let days = self.usage.get_mut(&target).unwrap();
            *days.live.entry(day(record.at)).or_default() += 1;
        }
    }

    fn remove_usage(&mut self, record: &Record, net: &mut Option<&mut Evidence>) {
        let at = day(record.at);
        for target in record.evidence.targets() {
            let days = self.usage.get_mut(&target).expect("live target");
            let count = days.live.get_mut(&at).expect("live day");
            *count -= 1;
            if *count == 0 {
                days.live.remove(&at);
            }
            if let Some(net) = net.as_mut() {
                net.restored_days.insert(target.clone(), days.last_day());
            } else {
                days.historical = days.historical.max(at);
            }
            if days.live.is_empty() && days.promoted.is_none() {
                self.usage.remove_mut(&target);
            }
        }
    }

    fn recent_use(&mut self, record: &Record, id: EventId, add: bool) {
        let update = |times: &mut Times| {
            if add {
                times.insert_mut(id, record.at);
            } else {
                times.remove_mut(&id);
            }
        };
        for key in &record.touches {
            let mut r = self.recent.get(key).cloned().unwrap_or_default();
            update(&mut r.times);
            self.set_recent(key, r);
        }
        for ((left, right), &anchored) in &record.local {
            let mut r = self.recent.get(left).cloned().unwrap_or_default();
            let mut times = r.next.get(right).cloned().unwrap_or_default();
            if add {
                times.insert_mut(id, (record.at, anchored));
            } else {
                times.remove_mut(&id);
            }
            if times.is_empty() {
                r.next.remove_mut(right);
            } else {
                r.next.insert_mut(right.clone(), times);
            }
            self.set_recent(left, r);
        }
    }

    fn set_recent(&mut self, key: &LexemeKey, r: Recent) {
        if r.times.is_empty() && r.next.is_empty() {
            self.recent.remove_mut(key);
        } else {
            self.recent.insert_mut(key.clone(), r);
        }
    }

    /// A ticket is local to one accepted event. Undo, replacement, deletion,
    /// pause, expiry and duplicate callbacks all invalidate it.
    pub fn finish_mining(&mut self, result: MiningResult) -> Delta {
        let now = (self.clock)();
        let mut next = self.clone();
        next.expire(now);
        let Some(record) = next.records.get_mut(&result.id) else {
            return Delta::ignored();
        };
        if record.ticket.take() != Some(result.ticket) {
            return Delta::ignored();
        }
        let mut net = Evidence::default();
        for (key, boundary) in result.observations {
            // A worker may discover a composite which was itself forgotten.
            // Their source key guards alone would not protect that identity.
            if next.snapshot.barrier(&key) != boundary.barrier
                || boundary.barrier != 0
                || next.snapshot.entry(&key).is_some()
            {
                continue;
            }
            // Known words also compete through their recent independent
            // confirmations, even when already emitted as a single token.
            if let Some((promoted, fragment)) =
                next.miner
                    .add(result.id, &key, boundary, direct_support(&next.usage))
            {
                if promoted {
                    // Promotion is only allowed for absent words. Record its
                    // actual publication day, which may differ from the day
                    // of any one supporting confirmation.
                    next.usage.insert_mut(
                        Target::Word(key.clone()),
                        UsageDays {
                            promoted: Some(day(now)),
                            ..UsageDays::default()
                        },
                    );
                    // A discovered boundary creates a lexical entry, but no
                    // user explicitly selected the new word.
                    net.words.insert(
                        key.clone(),
                        Counts {
                            ordinary: 1,
                            mined: true,
                            ..Counts::default()
                        },
                    );
                }
                record.fragments.push(fragment);
            }
        }
        let at = next.records.first().unwrap().1.at;
        next.delta(false, net.mutations(day(now), &self.snapshot), None)
            .valid_from(at)
    }

    /// Deliberate collection. A picker must provide its original view. A
    /// management-page entry can use the view at the start of the operation.
    pub fn collect(&mut self, view: &LearningView, key: LexemeKey) -> Delta {
        self.collect_checked(view, None, key)
            .unwrap_or_else(|_| Delta::ignored())
    }

    pub(crate) fn collect_checked(
        &mut self,
        view: &LearningView,
        original: Option<&LexemeKey>,
        key: LexemeKey,
    ) -> Result<Delta, CollectSkip> {
        let forgotten = |k: &LexemeKey| view.snapshot.barrier(k) != self.snapshot.barrier(k);
        if !self.current(view)
            || !aligned(&key)
            || forgotten(&key)
            || original.is_some_and(|source| source != &key && forgotten(source))
        {
            return Err(CollectSkip::Stale);
        }
        if self.snapshot.entry(&key).is_some_and(|e| e.flags.retained) {
            return Err(CollectSkip::AlreadyRetained(self.snapshot.meta().receipt()));
        }
        Ok(self.clone().delta(
            true,
            vec![Mutation::Word {
                key,
                explicit: 0,
                ordinary: 0,
                last_day: day((self.clock)()),
                flags: Flags {
                    retained: true,
                    ..Flags::default()
                },
            }],
            None,
        ))
    }

    pub fn forget(&mut self, key: LexemeKey) -> Delta {
        let mut next = self.clone();
        next.miner.forget(&key);
        next.usage.remove_mut(&Target::Word(key.clone()));
        for (id, r) in &self.records {
            if !r.source.contains(&key) {
                continue;
            }
            // The old job cannot train again. Keep independent words and
            // links reversible even when the forgotten key was a neighbor.
            next.recent_use(r, *id, false);
            let mut keep = r.clone();
            keep.source.remove(&key);
            keep.evidence.words.remove(&key);
            keep.evidence.links.retain(|pair, _| {
                if pair.0 == key || pair.1 == key {
                    next.usage.remove_mut(&Target::Pair(pair.clone()));
                    return false;
                }
                true
            });
            keep.local.retain(|(a, b), _| a != &key && b != &key);
            keep.touches.remove(&key);
            keep.ticket = None;
            keep.fragments.retain(|fragment| {
                let Some(k) = fragment.upgrade() else {
                    return false;
                };
                next.miner.cancel_pending(*id, &k)
            });
            if keep.touches.is_empty() && keep.local.is_empty() && keep.fragments.is_empty() {
                next.records.remove_mut(id);
            } else {
                next.recent_use(&keep, *id, true);
                next.records.insert_mut(*id, keep);
            }
        }
        next.delta(true, vec![Mutation::Forget(key)], None)
    }

    pub fn clear(&mut self) -> Delta {
        let mut next = self.clone();
        next.reset();
        next.delta(true, vec![Mutation::Clear], None)
    }

    /// One checked import into this learner's current store. The caller has
    /// separately established that each key is a trusted legacy word.
    pub fn import_legacy(
        &mut self,
        view: &LearningView,
        keys: &BTreeMap<LexemeKey, LegacyCount>,
    ) -> StoreResult<Delta> {
        if !self.current(view) || self.snapshot.meta().legacy_suppressed() {
            return Ok(Delta::ignored());
        }
        let mut changes = Vec::new();
        for (k, count) in keys {
            if !aligned(k) || count.explicit == 0 {
                return Err(StoreError::InvalidBatch);
            }
            if self.snapshot.barrier(k) == 0
                && !self.snapshot.entry(k).is_some_and(|e| e.flags.legacy)
            {
                changes.push(Mutation::Word {
                    key: k.clone(),
                    explicit: i64::from(count.explicit),
                    ordinary: 0,
                    last_day: count.last_day,
                    flags: Flags {
                        legacy: true,
                        ..Flags::default()
                    },
                });
            }
        }
        changes.push(Mutation::MarkLegacyImported);
        Ok(self.clone().delta(true, changes, None))
    }
}

fn day(now: u64) -> u32 {
    (now / 86_400) as u32
}

fn finish_run(runs: &mut Vec<Vec<Token>>, run: &mut Vec<Token>) {
    // Ineligible words still disambiguate repeated occurrences elsewhere.
    if !run.is_empty() {
        runs.push(std::mem::take(run));
    }
}

fn aligned(key: &LexemeKey) -> bool {
    match key.lang() {
        Lang::English => key.text().len() <= MAX_SPANS,
        Lang::Chinese => {
            key.text().chars().count() == key.reading().len() && key.text().chars().all(|c| {
                matches!(c as u32,
                    0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff
                    | 0x20000..=0x2a6df | 0x2a700..=0x2ee5f | 0x2f800..=0x2fa1f | 0x30000..=0x3347f
                )
            })
        }
    }
}

fn join(keys: &[LexemeKey]) -> Option<LexemeKey> {
    if let [single] = keys {
        return Some(single.clone());
    }
    if keys.is_empty() || keys.iter().any(|k| k.lang() != Lang::Chinese) {
        return None;
    }
    let text: String = keys.iter().map(LexemeKey::text).collect();
    let reading = keys
        .iter()
        .flat_map(|k| k.reading().iter().copied())
        .collect::<Vec<_>>();
    LexemeKey::new(Lang::Chinese, &reading, &text).ok()
}
