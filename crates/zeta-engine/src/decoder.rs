//! Contextual N-best decoding over complete paths, independent of UI state.

use std::cmp::Ordering;
use std::ops::Range;
use std::sync::Arc;

use crate::graph::{Edge, Incoming, Prefix};
use crate::incremental::Revision;
use crate::lattice::valid_selection;
use crate::mixed::{self, Literals};
use crate::{Bundle, Lang, LexemeKey, PersonalView, SyllableId, WordId};
use crate::{Correction, LiteralSpan};

const BEAM: usize = 32;
const EDIT_BEAM: usize = 8;
const MAX_BEAM: usize = 128;
const MAX_BYTES: usize = 512;
const SPLIT_COST: f32 = 0.25;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedSpan {
    /// Half-open UTF-8 byte range, excluding a leading separator.
    pub keys: Range<usize>,
    pub key: LexemeKey,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecodeInput {
    pub raw: String,
    /// Ordered, non-overlapping manual selections for this revision.
    pub fixed: Vec<FixedSpan>,
    pub limit: usize,
    pub literals: Vec<LiteralSpan>,
    pub auto_space_cjk_latin: bool,
    pub previous: Option<LexemeKey>,
    pub language: Lang,
}

impl DecodeInput {
    pub fn new(raw: impl Into<String>) -> Self {
        Self {
            raw: raw.into(),
            fixed: Vec::new(),
            limit: 9,
            literals: Vec::new(),
            auto_space_cjk_latin: true,
            previous: None,
            language: Lang::Chinese,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentSource {
    Base,
    Personal,
    Combined,
    Fixed,
    /// An English, version, or punctuation span inside a decoded path.
    English,
    /// The entire unmodified input.
    Literal,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PathSegment {
    /// Same convention as FixedSpan. A single quote between segments is
    /// consumed by the path but does not belong to either lexical key.
    pub keys: Range<usize>,
    pub text: String,
    pub key: Option<LexemeKey>,
    pub source: SegmentSource,
    /// A spelling edit kept separate from the canonical lexical identity.
    pub correction: Option<Correction>,
    /// Sum of bounded evidence for this word and its incoming word pair.
    pub personal_score: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PathCandidate {
    pub text: String,
    pub segments: Vec<PathSegment>,
    pub score: f32,
}

impl PathCandidate {
    pub fn is_literal(&self) -> bool {
        self.segments.len() == 1 && self.segments[0].source == SegmentSource::Literal
    }

    fn literal(raw: &str) -> Self {
        Self {
            text: raw.into(),
            segments: vec![PathSegment {
                keys: 0..raw.len(),
                text: raw.into(),
                key: None,
                source: SegmentSource::Literal,
                correction: None,
                personal_score: 0.,
            }],
            score: f32::MIN,
        }
    }
}

pub struct Decoder {
    bundle: Arc<Bundle>,
    chart: Chart,
    revision: Option<Revision>,
}

impl Decoder {
    pub fn new(bundle: Arc<Bundle>) -> Self {
        Self {
            bundle,
            chart: Chart::default(),
            revision: None,
        }
    }

    /// Full recomputation. The raw channel has a reserved slot when the
    /// caller asks for alternatives. A single slot returns the best path.
    pub fn decode(&mut self, input: &DecodeInput, view: &dyn PersonalView) -> Vec<PathCandidate> {
        Self::new(self.bundle.clone()).update(input, view)
    }

    /// Discard all composition data, e.g. on focus loss or sensitive input.
    pub fn reset(&mut self) {
        self.chart = Chart::default();
        self.revision = None;
    }

    /// A session may rebuild DecodeInput on every key. Keep the same immutable
    /// view for this composition, and reset at composition boundaries.
    pub fn update(&mut self, input: &DecodeInput, view: &dyn PersonalView) -> Vec<PathCandidate> {
        self.update_with_tail(input, view, 0)
    }

    /// Keep additional complete paths for paging without widening the search
    /// or moving the exact and literal choices reserved on the first page.
    /// A zero or single-slot request still returns at most that many paths.
    pub fn update_with_tail(
        &mut self,
        input: &DecodeInput,
        view: &dyn PersonalView,
        extra: usize,
    ) -> Vec<PathCandidate> {
        if input.limit == 0 || input.raw.is_empty() {
            self.reset();
            return Vec::new();
        }
        let Some(literals) = (input.raw.len() <= MAX_BYTES
            && valid_selection(&input.raw, &input.fixed))
        .then(|| Literals::prepare(input))
        .flatten() else {
            self.reset();
            return vec![PathCandidate::literal(&input.raw)];
        };
        let end = self
            .revision
            .as_ref()
            .map_or(0, |r| r.reusable(input, &literals, view));
        self.chart.prefixes.truncate(end + 1);
        self.chart.columns.truncate(end + 1);
        if self
            .chart
            .extend(&self.bundle, input, view, &literals)
            .is_none()
        {
            self.reset();
            return vec![PathCandidate::literal(&input.raw)];
        }
        self.revision = Some(Revision::new(input, literals, view));
        self.chart.finish(&self.bundle, input, extra)
    }

    /// Base dictionary choices for explicit local selection. Longer matches
    /// come first, followed by unigram rank and stable lexical identity.
    pub fn prefixes(&self, reading: &[SyllableId], limit: usize) -> Vec<LexemeKey> {
        let mut cursor = self.bundle.root();
        let mut nodes = Vec::new();
        for &id in reading {
            let Some(next) = cursor.step(id) else { break };
            nodes.push(next);
            cursor = next;
        }
        let mut result = Vec::new();
        for node in nodes.into_iter().rev() {
            if result.len() == limit {
                break;
            }
            let mut words: Vec<_> = node.terminals().collect();
            words.sort_unstable_by_key(|&id| {
                (
                    std::cmp::Reverse(self.bundle.frequency(id).unwrap_or_default()),
                    id,
                )
            });
            result.extend(
                words
                    .into_iter()
                    .take(limit - result.len())
                    .map(|id| self.bundle.key(id).expect("validated terminal").clone()),
            );
        }
        result
    }
}

// A history is addressed only by prior column, state and rank. No strings or
// whole sentence paths are copied while expanding a column.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Back {
    end: usize,
    state: usize,
    rank: usize,
}

#[derive(Clone, Copy)]
struct Trace {
    previous: Back,
    score: f64,
    count: usize,
    edit: f32,
    pair: f32,
}

struct State {
    edge: Edge,
    traces: Vec<Trace>,
}

type PairScores = Box<[(LexemeKey, f32)]>;

#[derive(Default)]
struct Column {
    states: Vec<State>,
    // Filled on the first transition out of this column, in pruned state order.
    pairs: Vec<Option<PairScores>>,
}

impl Column {
    fn prepare_pairs(&mut self, bundle: &Bundle, view: &dyn PersonalView) {
        // Bound owned rows (including the two allocations in each key) to
        // 2 MiB over MAX_BYTES. Fall back for a whole bucket if it won't fit.
        let mut remaining = 4096usize;
        self.pairs = self
            .states
            .iter()
            .map(|state| {
                let left = state.edge.key(bundle)?;
                let mut rows = Vec::new();
                let mut available = Some(remaining);
                let complete = view.visit_pairs(left, &mut |key, score| {
                    let cost = size_of::<(LexemeKey, f32)>()
                        + size_of_val(key.reading())
                        + key.text().len();
                    available = available.and_then(|n| n.checked_sub(cost));
                    if available.is_some() {
                        rows.push((key.clone(), score));
                    }
                });
                if !complete {
                    return None;
                }
                remaining = available?;
                Some(rows.into_boxed_slice())
            })
            .collect();
    }
}

#[derive(Default)]
struct Chart {
    prefixes: Vec<Vec<Prefix>>,
    columns: Vec<Column>,
}

impl Chart {
    fn extend(
        &mut self,
        bundle: &Bundle,
        input: &DecodeInput,
        view: &dyn PersonalView,
        literals: &Literals,
    ) -> Option<()> {
        if self.columns.is_empty() {
            self.prefixes.push(Vec::new());
            self.columns.push(Column::default());
        }
        let width = input.limit.clamp(BEAM, MAX_BEAM);
        let previous = input.previous.as_ref().and_then(|k| bundle.word_id(k));
        for end in self.columns.len()..=input.raw.len() {
            let incoming = if input.raw.is_char_boundary(end) {
                Incoming::build(
                    bundle,
                    view,
                    input,
                    &self.prefixes,
                    end,
                    literals,
                    |i, needs_exact| {
                        i == 0
                            || self.columns[i]
                                .states
                                .first()
                                .is_some_and(|s| !needs_exact || s.traces[0].edit == 0.)
                    },
                )?
            } else {
                Incoming::default()
            };
            let mut states = Vec::new();
            let mut edited = Vec::new();
            for edge in incoming.edges {
                let traces = self.transitions(bundle, input, previous, view, &edge, false);
                if edge.from > 0 {
                    let continuations =
                        self.transitions(bundle, input, previous, view, &edge, true);
                    if !continuations.is_empty() {
                        edited.push(State {
                            edge: edge.clone(),
                            traces: continuations,
                        });
                    }
                }
                if !traces.is_empty() {
                    states.push(State { edge, traces });
                }
            }
            for edge in incoming.corrected {
                let traces = self.transitions(bundle, input, previous, view, &edge, false);
                if !traces.is_empty() {
                    edited.push(State { edge, traces });
                }
            }
            // An edit cannot evict an exact predecessor, including when its
            // language model score is high enough to win the final ranking.
            self.prune(bundle, &mut states, width);
            self.prune(bundle, &mut edited, EDIT_BEAM);
            states.extend(edited);
            self.prefixes.push(incoming.prefixes);
            self.columns.push(Column {
                states,
                pairs: Vec::new(),
            });
        }
        Some(())
    }

    fn prune(&self, bundle: &Bundle, states: &mut Vec<State>, width: usize) {
        states.sort_unstable_by(|a, b| {
            self.compare(bundle, &a.traces[0], &b.traces[0])
                .then_with(|| a.edge.key(bundle).cmp(&b.edge.key(bundle)))
        });
        states.truncate(width);
        for state in states {
            self.alternatives(bundle, state, width);
        }
    }

    fn transitions(
        &mut self,
        bundle: &Bundle,
        input: &DecodeInput,
        previous: Option<WordId>,
        view: &dyn PersonalView,
        edge: &Edge,
        prior_edit: bool,
    ) -> Vec<Trace> {
        let word = edge.key(bundle);
        let edit = edge.correction.map_or(0., Correction::cost);
        let language = if word.map_or(Lang::English, LexemeKey::lang) == input.language {
            0.
        } else {
            -1.
        };
        let model = bundle.model();
        let shift = |id, evidence: f32| {
            let split = if edge.from == 0 { 0. } else { SPLIT_COST };
            if let Some((_, prior)) = edge.literal() {
                return (f64::from(prior.clamp(-64., 8.) + language - split), 0.);
            }
            let base = match edge.id() {
                Some(w) => model.log_prob(id, w),
                None => model.unseen_log_prob(id),
            };
            let pair = if evidence.is_finite() {
                evidence.clamp(0., 3.)
            } else {
                0.
            };
            (
                f64::from(base + edge.personal + pair + language - split - edit),
                pair,
            )
        };
        if edge.from == 0 {
            let evidence = input
                .previous
                .as_ref()
                .zip(word)
                .map_or(0., |(k, w)| view.pair(k, w));
            let (score, pair) = shift(previous, evidence);
            return vec![Trace {
                previous: Back::default(),
                score,
                count: 1,
                edit,
                pair,
            }];
        }

        // The model and the personal pair are evaluated once per previous
        // word, independently of how many paths reach that state.
        let prior_column = &mut self.columns[edge.from];
        if prior_column.pairs.is_empty() {
            prior_column.prepare_pairs(bundle, view);
        }
        let column = &prior_column.states;
        let boundary = column.partition_point(|s| s.traces[0].edit == 0.);
        let previous = if prior_edit {
            boundary..column.len()
        } else if edit > 0. {
            0..boundary.min(EDIT_BEAM)
        } else {
            0..boundary
        };
        let mut heads: Vec<_> = previous
            .map(|state| {
                let prior = &column[state];
                let evidence = word.map_or(0., |w| match &prior_column.pairs[state] {
                    Some(rows) => rows
                        .iter()
                        .find(|(right, _)| right == w)
                        .map_or(0., |(_, v)| *v),
                    None => prior.edge.key(bundle).map_or(0., |k| view.pair(k, w)),
                });
                let (delta, pair) = shift(prior.edge.id(), evidence);
                let best = prior.traces[0];
                Trace {
                    previous: Back {
                        end: edge.from,
                        state,
                        rank: 0,
                    },
                    score: best.score + delta,
                    count: best.count + 1,
                    edit: best.edit + edit,
                    pair,
                }
            })
            .collect();
        // Only sort surviving states. For pruning we need just the winner.
        if let Some((index, _)) = heads
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| self.compare(bundle, a, b))
        {
            heads.swap(0, index);
        }
        heads
    }

    fn alternatives(&self, bundle: &Bundle, state: &mut State, width: usize) {
        if state.edge.from == 0 {
            return;
        }
        state
            .traces
            .sort_unstable_by(|a, b| self.compare(bundle, a, b));
        let mut ranked: Vec<Trace> = Vec::with_capacity(width);
        for head in &state.traces {
            if ranked.len() == width && self.compare(bundle, head, ranked.last().unwrap()).is_gt() {
                break;
            }
            let paths = &self.state(head.previous).traces;
            let delta = head.score - paths[0].score;
            for (rank, path) in paths.iter().enumerate() {
                let trace = Trace {
                    previous: Back {
                        rank,
                        ..head.previous
                    },
                    score: path.score + delta,
                    count: path.count + 1,
                    edit: path.edit + state.edge.correction.map_or(0., Correction::cost),
                    pair: head.pair,
                };
                if ranked.len() == width
                    && self.compare(bundle, &trace, ranked.last().unwrap()).is_gt()
                {
                    break;
                }
                if ranked.len() < width
                    && ranked
                        .last()
                        .is_none_or(|t| self.compare(bundle, t, &trace).is_le())
                {
                    ranked.push(trace);
                    continue;
                }
                let i = ranked.partition_point(|t| self.compare(bundle, t, &trace).is_lt());
                if ranked.len() == width {
                    ranked.pop();
                }
                ranked.insert(i, trace);
            }
        }
        state.traces = ranked;
    }

    fn state(&self, back: Back) -> &State {
        &self.columns[back.end].states[back.state]
    }

    fn trace(&self, back: Back) -> &Trace {
        &self.state(back).traces[back.rank]
    }

    fn compare(&self, bundle: &Bundle, a: &Trace, b: &Trace) -> Ordering {
        b.score
            .total_cmp(&a.score)
            .then(a.edit.total_cmp(&b.edit))
            .then(a.count.cmp(&b.count))
            .then_with(|| self.canonical_order(bundle, a.previous, b.previous))
    }

    // Called only on equal-length paths, so the common root is reached
    // simultaneously. Compare the sequence from the first differing word.
    fn canonical_order(&self, bundle: &Bundle, a: Back, b: Back) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        self.canonical_order(bundle, self.trace(a).previous, self.trace(b).previous)
            .then_with(|| {
                self.state(a)
                    .edge
                    .key(bundle)
                    .cmp(&self.state(b).edge.key(bundle))
            })
    }

    // A frequent corrected homograph can outrank an exact reading beyond
    // the display limit. Compare retained exact histories without allocating
    // or copying their paths. A different last word usually rules one out.
    fn has_exact_surface(&self, bundle: &Bundle, input: &DecodeInput, surface: &str) -> bool {
        let end = input.raw.len();
        for (state, word) in self.columns[end].states.iter().enumerate() {
            if word.traces[0].edit > 0. {
                break;
            }
            if !surface.ends_with(word.edge.text(bundle)) {
                continue;
            }
            'history: for rank in 0..word.traces.len() {
                let mut back = Back { end, state, rank };
                let mut remaining = surface;
                let mut right = None;
                while back.end > 0 {
                    let edge = &self.state(back).edge;
                    let text = edge.text(bundle);
                    let left = mixed::language(edge.key(bundle), text);
                    if mixed::space_between(left, right, input.auto_space_cjk_latin) {
                        let Some(prefix) = remaining.strip_suffix(' ') else {
                            continue 'history;
                        };
                        remaining = prefix;
                    }
                    let Some(prefix) = remaining.strip_suffix(text) else {
                        continue 'history;
                    };
                    remaining = prefix;
                    right = left;
                    back = self.trace(back).previous;
                }
                if remaining.is_empty() {
                    return true;
                }
            }
        }
        false
    }

    fn finish(&self, bundle: &Bundle, input: &DecodeInput, extra: usize) -> Vec<PathCandidate> {
        let end = input.raw.len();
        // Merge sorted lists lazily. Only a few of the possible width²
        // terminal paths are normally displayed. The best head is last.
        let order = |a, b| {
            self.compare(bundle, self.trace(a), self.trace(b))
                .then_with(|| {
                    self.state(a)
                        .edge
                        .key(bundle)
                        .cmp(&self.state(b).edge.key(bundle))
                })
        };
        let mut heads: Vec<_> = (0..self.columns[end].states.len())
            .map(|state| Back {
                end,
                state,
                rank: 0,
            })
            .collect();
        if mixed::case_boundary(&input.raw) {
            heads.retain(|&back| self.trace(back).edit == 0.);
        }
        heads.sort_unstable_by(|&a, &b| order(b, a));
        let limit = input.limit.saturating_sub(1).clamp(1, MAX_BEAM);
        let retained = if input.limit > 1 {
            limit.saturating_add(extra).min(MAX_BEAM)
        } else {
            limit
        };
        let exact = heads
            .iter()
            .rev()
            .find(|&&b| self.trace(b).edit == 0.)
            .copied();
        let mut result = Vec::new();
        let mut has_exact = false;
        while let Some(back) = heads.pop() {
            let candidate = self.materialize(bundle, input, back);
            let is_exact = self.trace(back).edit == 0.;
            if !result
                .iter()
                .any(|p: &PathCandidate| p.text == candidate.text)
                && (is_exact
                    || exact.is_none()
                    || !self.has_exact_surface(bundle, input, &candidate.text))
            {
                result.push(candidate);
                has_exact |= is_exact && result.len() <= limit;
                if result.len() == retained {
                    break;
                }
            }
            let next = Back {
                rank: back.rank + 1,
                ..back
            };
            if next.rank < self.state(back).traces.len() {
                let i = heads.partition_point(|&other| order(next, other).is_lt());
                heads.insert(i, next);
            }
        }
        if let Some(exact) = exact
            && !has_exact
            && input.limit > 1
        {
            let p = self.materialize(bundle, input, exact);
            if !result.iter().take(limit).any(|other| other.text == p.text) {
                result.retain(|other| other.text != p.text);
                result.insert((limit - 1).min(result.len()), p);
                result.truncate(retained);
            }
        }
        if (input.limit > 1 || result.is_empty())
            && !result.iter().take(limit).any(|p| p.text == input.raw)
        {
            result.retain(|p| p.text != input.raw);
            result.insert(limit.min(result.len()), PathCandidate::literal(&input.raw));
        }
        result
    }

    fn materialize(&self, bundle: &Bundle, input: &DecodeInput, mut back: Back) -> PathCandidate {
        let score = self.trace(back).score as f32;
        let mut segments = Vec::with_capacity(self.trace(back).count);
        while back.end > 0 {
            let trace = self.trace(back);
            let edge = &self.state(back).edge;
            let key = edge.key(bundle);
            let start =
                edge.from + usize::from(key.is_some() && input.raw.as_bytes()[edge.from] == b'\'');
            segments.push(PathSegment {
                keys: start..back.end,
                text: edge.text(bundle).to_owned(),
                key: key.cloned(),
                correction: edge.correction,
                source: edge.source,
                personal_score: edge.personal + trace.pair,
            });
            back = trace.previous;
        }
        segments.reverse();
        let text = mixed::render(&segments, input);
        if text == input.raw && input.fixed.is_empty() {
            return PathCandidate {
                score,
                ..PathCandidate::literal(&text)
            };
        }
        PathCandidate {
            text,
            segments,
            score,
        }
    }
}
