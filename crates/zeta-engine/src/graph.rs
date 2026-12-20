//! Advance the base and personal tries together, including non-terminal
//! prefixes. A column owns its continuation data so a session can retain it.

use crate::correction::{self, Correction};
use crate::lattice::{anchor, incoming};
use crate::mixed::Literals;
use crate::{
    Bundle, DecodeInput, LexemeKey, PersonalHit, PersonalView, SegmentSource, SyllableId, WordId,
};

// Bound adversarial ambiguity independently of word length.
const MAX_PREFIXES: usize = 512;
const MAX_EDGES: usize = 4096;
const MAX_EDIT_PREFIXES: usize = 128;
const MAX_EDIT_EDGES: usize = 256;

// The view supplies log evidence with recency already applied. A strong
// choice can close a large *unigram* gap against another exact homophone.
// Do not compensate for any contextual probability or for a different split.
fn word_bonus(evidence: f32, syllables: usize, unigram_gap: f32) -> f32 {
    const STRONG: f32 = 4.;
    if !evidence.is_finite() {
        return 0.;
    }
    if syllables == 1 {
        return evidence.clamp(0., 1.);
    }
    let budget = (unigram_gap + 0.5).clamp(STRONG, 16.);
    evidence.clamp(0., STRONG) * (budget / STRONG)
}

pub(crate) struct Prefix {
    from: usize,
    reading: Vec<SyllableId>,
    correction: Option<Correction>,
}

// Keep common homophone lists compact. Only words outside of the package
// need an owned key, regardless of whether a choice was fixed manually.
#[derive(Clone)]
enum Term {
    Base(WordId),
    Personal(Box<LexemeKey>),
    Literal(Box<str>, f32),
}

#[derive(Clone)]
pub(crate) struct Edge {
    pub correction: Option<Correction>,
    pub from: usize,
    term: Term,
    pub source: SegmentSource,
    pub personal: f32,
}

impl Edge {
    pub fn key<'a>(&'a self, bundle: &'a Bundle) -> Option<&'a LexemeKey> {
        match &self.term {
            Term::Base(id) => bundle.key(*id),
            Term::Personal(key) => Some(key),
            Term::Literal(..) => None,
        }
    }

    pub fn text<'a>(&'a self, bundle: &'a Bundle) -> &'a str {
        match &self.term {
            Term::Literal(text, _) => text,
            _ => self.key(bundle).expect("validated word edge").text(),
        }
    }

    pub fn literal(&self) -> Option<(&str, f32)> {
        match &self.term {
            Term::Literal(text, prior) => Some((text, *prior)),
            _ => None,
        }
    }

    pub fn id(&self) -> Option<WordId> {
        match self.term {
            Term::Base(id) => Some(id),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Incoming {
    pub prefixes: Vec<Prefix>,
    pub edges: Vec<Edge>,
    pub corrected: Vec<Edge>,
    edited_prefixes: usize,
}

impl Incoming {
    pub fn build(
        bundle: &Bundle,
        view: &dyn PersonalView,
        input: &DecodeInput,
        history: &[Vec<Prefix>],
        end: usize,
        literals: &Literals,
        reachable: impl Fn(usize, bool) -> bool,
    ) -> Option<Self> {
        let mut column = Self::default();
        for span in literals.ending(end) {
            column.edges.push(Edge {
                from: span.keys.start,
                term: Term::Literal(span.text.clone().into(), span.language_prior),
                source: SegmentSource::English,
                correction: None,
                personal: 0.,
            });
        }
        let before = input.fixed.partition_point(|span| span.keys.end < end);
        if let Some(span) = input.fixed.get(before)
            && span.keys.start < end
        {
            if span.keys.end == end {
                column.edges.push(Edge {
                    from: anchor(&input.raw, span.keys.start, literals.floor(span.keys.start))?,
                    term: bundle
                        .word_id(&span.key)
                        .map_or_else(|| Term::Personal(Box::new(span.key.clone())), Term::Base),
                    source: SegmentSource::Fixed,
                    correction: None,
                    personal: 0.,
                });
            }
            return Some(column);
        }
        let floor = literals.floor(end);
        if floor == end {
            return Some(column);
        }
        for syllable in incoming(bundle, &input.raw, floor, end) {
            if reachable(syllable.from, false) {
                column.extend(bundle, view, syllable.from, &[], syllable.id, None)?;
            }
            for prefix in &history[syllable.from] {
                column.extend(
                    bundle,
                    view,
                    prefix.from,
                    &prefix.reading,
                    syllable.id,
                    prefix.correction,
                )?;
            }
        }

        // New edits can follow any exact prefix. Corrected prefixes can
        // continue across arbitrarily many exact syllables but never re-edit.
        for (from, id, edit) in correction::incoming(bundle, &input.raw, floor, end) {
            if reachable(from, true) {
                column.extend(bundle, view, from, &[], id, Some(edit))?;
            }
            for prefix in history[from]
                .iter()
                .filter(|p| p.correction.is_none() && reachable(p.from, true))
            {
                column.extend(bundle, view, prefix.from, &prefix.reading, id, Some(edit))?;
            }
        }
        Some(column)
    }

    fn extend(
        &mut self,
        bundle: &Bundle,
        view: &dyn PersonalView,
        from: usize,
        prefix: &[SyllableId],
        syllable: SyllableId,
        correction: Option<Correction>,
    ) -> Option<()> {
        // Degrade the edit branch separately. A dense set of fuzzy prefixes
        // must not consume the budget for a later exact long word.
        if correction.is_some()
            && (self.edited_prefixes >= MAX_EDIT_PREFIXES || self.corrected.len() >= MAX_EDIT_EDGES)
        {
            return Some(());
        }
        let mut reading = Vec::with_capacity(prefix.len() + 1);
        reading.extend_from_slice(prefix);
        reading.push(syllable);
        let base = reading
            .iter()
            .try_fold(bundle.root(), |cursor, &id| cursor.step(id));
        let mut children = false;
        let first = self.edges.len();
        if let Some(node) = base {
            children = node.has_children();
            if node.terminals().len() > MAX_EDGES - first {
                return correction.map(|_| ());
            }
            self.edges.extend(node.terminals().map(|id| Edge {
                from,
                term: Term::Base(id),
                source: SegmentSource::Base,
                correction,
                personal: 0.,
            }));
        }
        let last = self.edges.len();
        let mut strongest = None;
        view.visit(&reading, &mut |hit| {
            children |= hit.has_children();
            if let PersonalHit::Word { key, evidence, .. } = hit {
                // A stale snapshot may still use the preceding package's
                // transient IDs. Never attach a different canonical reading.
                if key.reading().len() != reading.len()
                    || !key
                        .reading()
                        .iter()
                        .zip(&reading)
                        .all(|(s, id)| bundle.syllable(s) == Some(*id))
                {
                    return;
                }
                let model = bundle.model();
                let best = *strongest.get_or_insert_with(|| {
                    base.into_iter()
                        .flat_map(|cursor| cursor.terminals())
                        .map(|id| model.log_prob(None, id))
                        .fold(model.unseen_log_prob(None), f32::max)
                });
                // Terminals are in canonical key order. Preserve the base
                // word's context row when the same word was also learned.
                if let Ok(i) =
                    self.edges[first..last].binary_search_by(|e| e.key(bundle).cmp(&Some(*key)))
                {
                    let shared = &mut self.edges[first + i];
                    shared.source = SegmentSource::Combined;
                    let own = model.log_prob(None, shared.id().expect("base terminal"));
                    shared.personal = word_bonus(*evidence, reading.len(), best - own);
                } else if self.edges.len() <= MAX_EDGES {
                    let gap = best - model.unseen_log_prob(None);
                    self.edges.push(Edge {
                        from,
                        term: Term::Personal(Box::new((*key).clone())),
                        source: SegmentSource::Personal,
                        correction,
                        personal: word_bonus(*evidence, reading.len(), gap),
                    });
                }
            }
        });
        if children {
            self.edited_prefixes += usize::from(correction.is_some());
            self.prefixes.push(Prefix {
                from,
                reading,
                correction,
            });
        }
        if correction.is_some() {
            // Rank a bounded number of homophones per edited spelling before
            // evaluating contextual transitions. Exact edges retain full width.
            const WIDTH: usize = 5;
            let alternatives = &mut self.edges[first..];
            if alternatives.len() > WIDTH {
                let prior = |e: &Edge| {
                    e.id().map_or(bundle.model().unseen_log_prob(None), |id| {
                        bundle.model().log_prob(None, id)
                    }) + e.personal
                };
                alternatives.select_nth_unstable_by(WIDTH, |a, b| {
                    prior(b)
                        .total_cmp(&prior(a))
                        .then_with(|| a.key(bundle).cmp(&b.key(bundle)))
                });
                self.edges.truncate(first + WIDTH);
            }
            self.corrected.extend(
                self.edges
                    .drain(first..)
                    .take(MAX_EDIT_EDGES - self.corrected.len()),
            );
        }
        (self.prefixes.len() - self.edited_prefixes <= MAX_PREFIXES
            && self.edges.len() <= MAX_EDGES)
            .then_some(())
    }
}
