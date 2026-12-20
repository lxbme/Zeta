//! Contextual N-best decoding over complete paths, independent of UI state.

use std::cmp::Ordering;
use std::ops::Range;
use std::sync::Arc;

use crate::graph::{Edge, Incoming, Prefix};
use crate::lattice::valid_selection;
use crate::{Bundle, Lang, LexemeKey, PersonalView, SyllableId, WordId};

const BEAM: usize = 32;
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
    pub previous: Option<LexemeKey>,
    pub language: Lang,
}

impl DecodeInput {
    pub fn new(raw: impl Into<String>) -> Self {
        Self {
            raw: raw.into(),
            fixed: Vec::new(),
            limit: 9,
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
                personal_score: 0.,
            }],
            score: f32::MIN,
        }
    }
}

pub struct Decoder {
    bundle: Arc<Bundle>,
}

impl Decoder {
    pub fn new(bundle: Arc<Bundle>) -> Self {
        Self { bundle }
    }

    /// Full recomputation. The raw channel has a reserved slot when the
    /// caller asks for alternatives. A single slot returns the best path.
    pub fn decode(&mut self, input: &DecodeInput, view: &dyn PersonalView) -> Vec<PathCandidate> {
        if input.limit == 0 || input.raw.is_empty() {
            return Vec::new();
        }
        let mut chart = Chart::default();
        if input.raw.len() > MAX_BYTES
            || !valid_selection(&input.raw, &input.fixed)
            || chart.extend(&self.bundle, input, view).is_none()
        {
            return vec![PathCandidate::literal(&input.raw)];
        }
        chart.finish(&self.bundle, input)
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
    pair: f32,
}

struct State {
    edge: Edge,
    traces: Vec<Trace>,
}

#[derive(Default)]
struct Chart {
    prefixes: Vec<Vec<Prefix>>,
    columns: Vec<Vec<State>>,
}

impl Chart {
    fn extend(
        &mut self,
        bundle: &Bundle,
        input: &DecodeInput,
        view: &dyn PersonalView,
    ) -> Option<()> {
        if self.columns.is_empty() {
            self.prefixes.push(Vec::new());
            self.columns.push(Vec::new());
        }
        let width = input.limit.clamp(BEAM, MAX_BEAM);
        let previous = input.previous.as_ref().and_then(|k| bundle.word_id(k));
        for end in self.columns.len()..=input.raw.len() {
            let incoming = if input.raw.is_char_boundary(end) {
                Incoming::build(bundle, view, input, &self.prefixes, end)?
            } else {
                Incoming::default()
            };
            let mut states = Vec::new();
            for edge in incoming.edges {
                let traces = self.transitions(bundle, input, previous, view, &edge);
                if !traces.is_empty() {
                    states.push(State { edge, traces });
                }
            }
            // Different last words remain distinct context states. First
            // prune by their best path, then expand alternate histories.
            states.sort_unstable_by(|a, b| {
                self.compare(bundle, &a.traces[0], &b.traces[0])
                    .then_with(|| a.edge.key(bundle).cmp(b.edge.key(bundle)))
            });
            states.truncate(width);
            for state in &mut states {
                self.alternatives(bundle, state, width);
            }
            self.prefixes.push(incoming.prefixes);
            self.columns.push(states);
        }
        Some(())
    }

    fn transitions(
        &self,
        bundle: &Bundle,
        input: &DecodeInput,
        previous: Option<WordId>,
        view: &dyn PersonalView,
        edge: &Edge,
    ) -> Vec<Trace> {
        let word = edge.key(bundle);
        let language = if word.lang() == input.language {
            0.
        } else {
            -1.
        };
        let model = bundle.model();
        let shift = |id, key: Option<&LexemeKey>| {
            let base = match edge.id() {
                Some(w) => model.log_prob(id, w),
                None => model.unseen_log_prob(id),
            };
            let evidence = key.map_or(0., |k| view.pair(k, word));
            let pair = if evidence.is_finite() {
                evidence.clamp(0., 3.)
            } else {
                0.
            };
            let split = if edge.from == 0 { 0. } else { SPLIT_COST };
            (
                f64::from(base + edge.personal + pair + language - split),
                pair,
            )
        };
        if edge.from == 0 {
            let (score, pair) = shift(previous, input.previous.as_ref());
            return vec![Trace {
                previous: Back::default(),
                score,
                count: 1,
                pair,
            }];
        }

        // The model and the personal pair are evaluated once per previous
        // word, independently of how many paths reach that state.
        let mut heads: Vec<_> = self.columns[edge.from]
            .iter()
            .enumerate()
            .map(|(state, prior)| {
                let (delta, pair) = shift(prior.edge.id(), Some(prior.edge.key(bundle)));
                let best = prior.traces[0];
                Trace {
                    previous: Back {
                        end: edge.from,
                        state,
                        rank: 0,
                    },
                    score: best.score + delta,
                    count: best.count + 1,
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
        &self.columns[back.end][back.state]
    }

    fn trace(&self, back: Back) -> &Trace {
        &self.state(back).traces[back.rank]
    }

    fn compare(&self, bundle: &Bundle, a: &Trace, b: &Trace) -> Ordering {
        b.score
            .total_cmp(&a.score)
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
                    .cmp(self.state(b).edge.key(bundle))
            })
    }

    fn finish(&self, bundle: &Bundle, input: &DecodeInput) -> Vec<PathCandidate> {
        let end = input.raw.len();
        // Merge sorted lists lazily. Only a few of the possible width²
        // terminal paths are normally displayed. The best head is last.
        let order = |a, b| {
            self.compare(bundle, self.trace(a), self.trace(b))
                .then_with(|| {
                    self.state(a)
                        .edge
                        .key(bundle)
                        .cmp(self.state(b).edge.key(bundle))
                })
        };
        let mut heads: Vec<_> = (0..self.columns[end].len())
            .map(|state| Back {
                end,
                state,
                rank: 0,
            })
            .collect();
        heads.sort_unstable_by(|&a, &b| order(b, a));
        let limit = input.limit.saturating_sub(1).clamp(1, MAX_BEAM);
        let mut result = Vec::new();
        while let Some(back) = heads.pop() {
            let candidate = self.materialize(bundle, &input.raw, back);
            if !result
                .iter()
                .any(|p: &PathCandidate| p.text == candidate.text)
            {
                result.push(candidate);
                if result.len() == limit {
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
        if result.len() < input.limit {
            result.push(PathCandidate::literal(&input.raw));
        }
        result
    }

    fn materialize(&self, bundle: &Bundle, raw: &str, mut back: Back) -> PathCandidate {
        let score = self.trace(back).score as f32;
        let mut segments = Vec::with_capacity(self.trace(back).count);
        while back.end > 0 {
            let trace = self.trace(back);
            let edge = &self.state(back).edge;
            let key = edge.key(bundle);
            let start = edge.from + usize::from(raw.as_bytes()[edge.from] == b'\'');
            segments.push(PathSegment {
                keys: start..back.end,
                text: key.text().to_owned(),
                key: Some(key.clone()),
                source: edge.source,
                personal_score: edge.personal + trace.pair,
            });
            back = trace.previous;
        }
        segments.reverse();
        let text = segments.iter().map(|s| s.text.as_str()).collect();
        PathCandidate {
            text,
            segments,
            score,
        }
    }
}
