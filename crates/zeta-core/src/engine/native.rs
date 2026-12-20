//! Per-session search and the bounded, in-memory trace of verified edits.
//! No storage or wire types are needed to retain the actual selected reading.
use std::collections::VecDeque;
use std::sync::Arc;

use super::{RimeMatches, RimeView, ZetaEngine};
use crate::{Candidate, CandidateLang, CandidateSource, EditId, LlmTrigger, Outcome};
use zeta_engine::{
    Bundle, DecodeInput, Decoder, EmptyView, FixedSpan, Lang, LexemeKey, PathCandidate,
    PathSegment, PersonalView, SegmentSource,
};

pub(super) struct Native {
    bundle: Arc<Bundle>,
    view: Arc<dyn PersonalView>,
    decoder: Decoder,
    paths: Arc<[PathCandidate]>,
    // Keep the exact options for the active search. Context may already
    // include the committed text by the time the edit is staged.
    decision_input: Option<DecodeInput>,
}

impl Native {
    fn new(bundle: Arc<Bundle>, view: Arc<dyn PersonalView>) -> Self {
        let decoder = Decoder::new(bundle.clone());
        Self {
            bundle,
            view,
            decoder,
            paths: Arc::default(),
            decision_input: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.paths = Arc::default();
        self.decision_input = None;
        self.decoder.reset();
    }

    // Only a scored winner needs a second search. Decoder::decode runs on a
    // fresh chart, leaving the active composition and its ranking untouched.
    fn corroborate(&mut self, raw: &str) -> bool {
        let Some(input) = self.decision_input.take().filter(|input| input.raw == raw) else {
            return false;
        };
        let Some(top) = self.paths.first() else {
            return false;
        };
        if !top.segments.iter().any(|s| s.personal_score > 0.)
            || !top.segments.iter().all(|s| {
                matches!(s.source, SegmentSource::Base | SegmentSource::Combined)
                    && s.correction.is_none()
                    && s.key.is_some()
            })
        {
            return false;
        }
        self.decoder
            .decode(&input, &EmptyView)
            .first()
            .is_some_and(|base| {
                base.segments.len() == top.segments.len()
                    && base.segments.iter().zip(&top.segments).all(|(b, s)| {
                        b.source == SegmentSource::Base
                            && b.correction.is_none()
                            && b.keys == s.keys
                            && b.key == s.key
                    })
            })
    }

    /// Prefix search also includes names not yet present in the base package.
    pub(super) fn prefixes(&self, syllables: &[&str]) -> Vec<LexemeKey> {
        let ids: Vec<_> = syllables
            .iter()
            .map_while(|s| self.bundle.syllable(s))
            .collect();
        let mut personal = Vec::new();
        for n in 1..=ids.len() {
            let mut more = false;
            self.view.visit(&ids[..n], &mut |hit| {
                more |= hit.has_children();
                if let Some(key) = hit.key()
                    && key.lang() == Lang::Chinese
                    && key.reading() == &syllables[..n]
                {
                    personal.push(key.clone());
                }
            });
            if !more {
                break;
            }
        }
        personal.sort_by_key(|k| std::cmp::Reverse(k.reading().len()));
        personal.extend(self.decoder.prefixes(&ids, 512));
        // Keep the character menu reachable even if many longer words exist.
        if ids.len() > 1 {
            personal.extend(self.decoder.prefixes(&ids[..1], 512));
        }
        personal
    }
}

pub(super) enum DecisionKind {
    Default,
    Selected,
    Assembled,
    Replacement,
    Reassembled,
    Semantic(u64),
    SemanticUndo(u64),
}

pub(super) enum Transition {
    Rime(Option<Arc<dyn RimeView>>, bool),
    Native(Arc<Bundle>, Arc<dyn PersonalView>),
}

/// Only emitted on a first, matched Applied. An unaligned or literal
/// replacement can reverse a prior contribution without teaching its text.
#[derive(Clone, Debug)]
pub struct ConfirmedChoice {
    /// Complete ranked candidates at the original decision.
    pub paths: Arc<[PathCandidate]>,
    /// The original scored top path also won without personal evidence,
    /// with identical lexical keys and input boundaries throughout.
    pub base_agrees: bool,
    pub chosen: Option<PathCandidate>,
    pub explicit: bool,
    /// Unchanged word edges with corroborating lexical/context evidence.
    /// Aligned to the manual path, never reconstructed from a displayed sentence.
    pub neighbors: Vec<Option<zeta_engine::PathSegment>>,
    pub replaces: Option<EditId>,
    /// Converted labels reversed by an exact, confirmed literal restoration.
    pub restores: Vec<EditId>,
}

struct Bound {
    id: EditId,
    token: Option<u64>,
    choice: ConfirmedChoice,
    outcome: Option<Outcome>,
}

#[derive(Default)]
pub(super) struct Feedback {
    draft: Option<(u64, Option<u64>, ConfirmedChoice)>,
    raw_alternatives: Arc<[PathCandidate]>,
    records: VecDeque<Bound>,
    last: Option<EditId>,
}

impl ZetaEngine {
    /// An interrupted suffix and an open post-commit menu still own the
    /// previous backend, even though the raw buffer can be empty.
    pub fn decoder_idle(&self) -> bool {
        !self.raw_word_in_progress
            && self.active_raw().is_empty()
            && !self.composition.needs_echo()
            && self.syllable_picker.is_none()
            && !self.stream_picker_active
    }

    pub fn decoder_name(&self) -> &'static str {
        if self.native.is_some() {
            "native"
        } else if self.raw_only {
            "raw"
        } else {
            self.pinyin.name()
        }
    }

    pub fn dictionary_digest(&self) -> Option<&str> {
        self.native.as_ref().map(|n| n.bundle.digest())
    }

    pub fn set_native(&mut self, bundle: Arc<Bundle>, view: Arc<dyn PersonalView>) {
        self.transition = Some(Transition::Native(bundle, view));
        self.activate_decoder();
    }

    pub fn set_rime(&mut self) {
        self.set_rime_view(None, false);
    }

    pub fn set_rime_view(&mut self, view: Option<Arc<dyn RimeView>>, raw_only: bool) {
        self.transition = Some(Transition::Rime(view, raw_only));
        self.activate_decoder();
    }

    pub(super) fn activate_decoder(&mut self) {
        if !self.decoder_idle() {
            return;
        }
        if let Some((lexicon, config)) = self.next_lexicon.take() {
            self.lexicon = lexicon;
            self.config.lexicon = config;
        }
        let Some(next) = self.transition.take() else {
            return;
        };
        match next {
            Transition::Native(bundle, view) => {
                self.rime_view = None;
                self.raw_only = false;
                if let Some(native) = &mut self.native
                    && Arc::ptr_eq(&native.bundle, &bundle)
                {
                    native.view = view;
                    native.reset();
                    return;
                }
                self.native = Some(Native::new(bundle, view));
            }
            Transition::Rime(view, raw_only) => {
                self.rime_view = view;
                let changed = self.raw_only != raw_only;
                self.raw_only = raw_only;
                if self.native.take().is_none() && !changed {
                    return;
                }
            }
        }
        self.clear_candidates();
        self.feedback.clear_last();
        self.pending_suggestion = None;
        self.last_commit = None;
        self.semantic_window.clear();
        self.recent_corrections.clear();
        self.bump_revision();
    }

    pub fn native_paths(&self) -> &[PathCandidate] {
        self.native.as_ref().map_or(&[], |n| &n.paths)
    }

    pub(super) fn current_paths(&self) -> &Arc<[PathCandidate]> {
        self.native.as_ref().map_or(&self.rime_paths, |n| &n.paths)
    }

    pub(super) fn rime_matches(&self, raw: &str) -> RimeMatches {
        if !self.managed_learning {
            return RimeMatches {
                legacy: self
                    .memory
                    .lookup(self.ctx.app_category, self.ctx.sub_mode, raw),
                words: Vec::new(),
            };
        }
        self.rime_view
            .as_ref()
            .map_or_else(RimeMatches::default, |view| {
                view.lookup(
                    raw,
                    self.memory
                        .cached_preference(self.ctx.app_category, self.ctx.sub_mode, raw),
                )
            })
    }

    pub(super) fn retain_rime_paths(&mut self, raw: &str, matched: &RimeMatches) {
        if !self.verified_edits || matched.words.is_empty() {
            self.rime_paths = Arc::default();
            return;
        }
        self.rime_paths = self
            .candidates
            .iter()
            .map(|candidate| {
                let word = matched.words.iter().find(|(k, _)| {
                    k.text() == candidate.text
                        && candidate.lang == CandidateLang::from(k.lang())
                        && matches!(
                            candidate.source,
                            CandidateSource::Rime | CandidateSource::Memory
                        )
                });
                let (key, personal_score, source) = match word {
                    Some((k, score)) => (
                        Some(k.clone()),
                        *score,
                        if *score > 0. {
                            SegmentSource::Personal
                        } else {
                            SegmentSource::Base
                        },
                    ),
                    None => (None, 0., SegmentSource::Literal),
                };
                PathCandidate {
                    text: candidate.text.clone(),
                    score: candidate.score,
                    segments: vec![PathSegment {
                        keys: 0..raw.len(),
                        text: candidate.text.clone(),
                        key,
                        source,
                        correction: None,
                        personal_score,
                    }],
                }
            })
            .collect();
    }

    pub(super) fn trusted_picker_key(&self, key: &LexemeKey) -> bool {
        if self.native.is_some() || key.reading().len() == 1 {
            return true;
        }
        self.rime_view.as_ref().is_some_and(|view| {
            view.lookup(&key.reading().join("'"), None)
                .words
                .iter()
                .any(|(k, _)| k == key)
        })
    }

    fn rime_assembled(&self, text: &str, fixed: &[FixedSpan]) -> Option<PathCandidate> {
        if fixed.is_empty()
            || fixed.iter().any(|s| !self.trusted_picker_key(&s.key))
            || fixed.iter().map(|s| s.key.text()).collect::<String>() != text
        {
            return None;
        }
        Some(PathCandidate {
            text: text.into(),
            score: 1.,
            segments: fixed
                .iter()
                .map(|s| PathSegment {
                    keys: s.keys.clone(),
                    text: s.key.text().into(),
                    key: Some(s.key.clone()),
                    source: SegmentSource::Fixed,
                    correction: None,
                    personal_score: 0.,
                })
                .collect(),
        })
    }

    pub(super) fn previous_paths(&self) -> &[PathCandidate] {
        self.feedback
            .last
            .as_ref()
            .and_then(|id| self.edit_choice(id))
            .map_or(&self.feedback.raw_alternatives, |choice| &choice.paths)
    }

    /// Read-only access for an isolated replay. Never infer an old rank
    /// from a menu after a subsequent key has changed the composition.
    pub fn edit_choice(&self, id: &EditId) -> Option<&ConfirmedChoice> {
        self.feedback
            .records
            .iter()
            .find(|e| e.id == *id)
            .map(|e| &e.choice)
    }

    /// Candidate order after fusion, including untrusted Rime choices that
    /// cannot appear in the learning trace. Only for the just-finished input.
    pub fn decision_page(&self, revision: u64, raw: &str) -> Option<&[Candidate]> {
        let last = self.last_commit.as_ref()?;
        (revision == self.revision() && last.raw_input == raw)
            .then(|| &last.alternatives[..last.alternatives.len().min(super::CANDIDATE_PAGE_SIZE)])
    }

    pub(super) fn recompute_native(&mut self) -> Option<LlmTrigger> {
        let raw = self.active_raw().to_owned();
        let mut input = DecodeInput::new(&raw);
        input.limit = super::CANDIDATE_PAGE_SIZE;
        input.auto_space_cjk_latin = self.config.lexicon.auto_space_cjk_latin;
        input.literals =
            crate::hybrid::native_literals(&raw, &self.lexicon, &self.config.lexicon, &self.ctx);
        if self.ctx.is_english_sentence_context_before(&raw) {
            input.language = Lang::English;
        }
        let native = self.native.as_mut()?;
        // Match the three-page Rime menu. Keep the first page as the
        // decision surface for replay and for any optional LLM request.
        native.paths = native
            .decoder
            .update_with_tail(&input, native.view.as_ref(), 2 * super::CANDIDATE_PAGE_SIZE)
            .into();
        native.decision_input = self.verified_edits.then_some(input);
        self.candidates = native
            .paths
            .iter()
            .enumerate()
            .map(|(rank, path)| {
                let mut languages = path
                    .segments
                    .iter()
                    .map(|s| s.key.as_ref().map_or(Lang::English, LexemeKey::lang));
                let first = languages.next().unwrap_or(Lang::English);
                let lang = if languages.any(|lang| lang != first) {
                    CandidateLang::Mixed
                } else {
                    first.into()
                };
                Candidate {
                    raw_input: raw.clone(),
                    text: path.text.clone(),
                    lang,
                    score: 1. / (1. + rank as f32),
                    source: if path.is_literal() {
                        CandidateSource::RawFallback
                    } else if path.segments.iter().any(|s| s.correction.is_some()) {
                        CandidateSource::PinyinCorrection
                    } else if self.verified_edits {
                        CandidateSource::Native
                    } else {
                        CandidateSource::HybridSplit
                    },
                    comment: None,
                }
            })
            .collect();
        self.selected_index = 0;
        if self.config.llm.active_profile == "disabled" || self.candidates.len() < 2 {
            return None;
        }
        let prefix = self
            .ctx
            .line_buf
            .prefix_context(self.config.llm.max_context_chars + raw.len());
        Some(LlmTrigger {
            revision: self.revision(),
            prefix_context: prefix
                .strip_suffix(self.stream_word())
                .unwrap_or(&prefix)
                .into(),
            raw_input: raw,
            app_class: self.ctx.window.app_class.clone(),
            app_category: self.ctx.app_category,
            sub_mode: self.ctx.sub_mode,
            candidates: self.candidates[..self.candidates.len().min(super::CANDIDATE_PAGE_SIZE)]
                .to_vec(),
        })
    }

    /// The picker retains exact canonical spellings through backtracking.
    /// Never infer a reading from the rendered Han string.
    pub(super) fn fixed_spans(&self) -> Option<Vec<FixedSpan>> {
        let readings = self.composition.selected_readings();
        self.composition
            .selected_spans()
            .iter()
            .map(|span| {
                let key = LexemeKey::new(
                    Lang::Chinese,
                    readings.get(span.syllables.clone())?,
                    &span.text,
                )
                .ok()?;
                Some(FixedSpan {
                    keys: span.keys.clone(),
                    key,
                })
            })
            .collect()
    }

    pub(super) fn stage_choice(&mut self, raw: &str, text: &str, kind: DecisionKind) {
        if !self.verified_edits {
            return;
        }
        let assembled = matches!(kind, DecisionKind::Assembled | DecisionKind::Reassembled);
        let explicit = !matches!(kind, DecisionKind::Default);
        let semantic = match kind {
            DecisionKind::Semantic(token) | DecisionKind::SemanticUndo(token) => Some(token),
            _ => None,
        };
        let replace = matches!(
            kind,
            DecisionKind::Replacement
                | DecisionKind::Reassembled
                | DecisionKind::Semantic(_)
                | DecisionKind::SemanticUndo(_)
        );
        let prior = if replace {
            self.feedback.records.iter().rev().find(|r| match semantic {
                Some(token) => r.token == Some(token),
                None => self.feedback.last.as_ref() == Some(&r.id),
            })
        } else {
            None
        };
        let token = semantic.or_else(|| {
            self.semantic_window
                .back()
                .filter(|t| t.raw_input == raw)
                .map(|t| t.id)
        });
        let replaces = prior.map(|r| r.id.clone());
        let paths = if let Some(prior) = prior {
            prior.choice.paths.clone()
        } else if replace {
            self.feedback.raw_alternatives.clone()
        } else {
            self.current_paths().clone()
        };
        // A replacement refers to the same decision, possibly after a bundle
        // switch. Never re-evaluate it against the current composition.
        let base_agrees = if replace {
            prior.is_some_and(|p| p.choice.base_agrees)
        } else {
            self.native.as_mut().is_some_and(|n| n.corroborate(raw))
        };
        // Undoing a semantic suggestion restores the original target's
        // canonical choice, including a manually assembled reading.
        // A newly accepted suggestion can also spell an earlier default.
        // Only the undo command may recover that edit's original strength.
        let restored = if let DecisionKind::SemanticUndo(token) = kind {
            prior
                .and_then(|p| p.choice.replaces.as_ref())
                .and_then(|id| {
                    self.feedback
                        .records
                        .iter()
                        .find(|r| {
                            &r.id == id
                                && r.token == Some(token)
                                && r.choice
                                    .chosen
                                    .as_ref()
                                    .is_some_and(|path| path.text == text)
                        })
                        .map(|r| &r.choice)
                })
        } else {
            None
        };
        let explicit = restored.map_or(explicit, |choice| choice.explicit);
        let chosen = if let Some(original) = restored {
            original.chosen.clone()
        } else if assembled {
            let mut input = DecodeInput::new(raw);
            input.fixed = self.fixed_spans().unwrap_or_default();
            if self.native.is_none() {
                self.rime_assembled(text, &input.fixed)
            } else {
                self.native
                .as_mut()
                .filter(|_| !input.fixed.is_empty())
                .and_then(|n| {
                    n.decoder
                        .update(&input, n.view.as_ref())
                        .into_iter()
                        .find(|p| p.text == text && !p.is_literal())
                })
            }
        } else {
            paths.iter().find(|p| p.text == text).cloned()
        };
        let neighbors = match (&self.native, paths.first(), &chosen) {
            (Some(native), Some(base), Some(selected)) if assembled => {
                native.neighbors(base, selected)
            }
            _ => restored.map_or_else(Vec::new, |original| original.neighbors.clone()),
        };
        self.feedback.clear_last();
        if !paths.is_empty() || chosen.is_some() || replaces.is_some() {
            self.feedback.draft = Some((
                self.composition.id(),
                token,
                ConfirmedChoice {
                    paths,
                    base_agrees,
                    chosen,
                    neighbors,
                    explicit,
                    replaces,
                    restores: Vec::new(),
                },
            ));
        }
    }

    pub(super) fn stage_restoration(&mut self) {
        if !self.verified_edits {
            return;
        }
        let restores = if let Some(prefix) = &self.dotted_prefix {
            prefix.edits.clone()
        } else {
            self.feedback.last.iter().cloned().collect()
        };
        self.feedback.clear_last();
        if !restores.is_empty() {
            self.feedback.draft = Some((
                self.composition.id(),
                None,
                ConfirmedChoice {
                    paths: Arc::default(),
                    base_agrees: false,
                    chosen: None,
                    neighbors: Vec::new(),
                    explicit: false,
                    replaces: None,
                    restores,
                },
            ));
        }
    }

    /// Bind the decision to the final transport ID, including the case where
    /// one key accepts the old choice and starts the next composition.
    pub fn bind_edit(&mut self, id: &EditId) {
        if self.composition.focus_epoch != Some(id.focus_epoch) || id.revision != self.revision() {
            return;
        }
        if self.feedback.draft.as_ref().map(|d| d.0) != Some(id.composition_id) {
            return;
        }
        let Some((_, token, choice)) = self.feedback.draft.take() else {
            return;
        };
        if self.feedback.records.len() == 64 {
            self.feedback.records.pop_front();
        }
        if let Some(prefix) = &mut self.dotted_prefix
            && std::mem::take(&mut prefix.binding_label)
        {
            prefix.edits.push(id.clone());
        }
        self.feedback.last = Some(id.clone());
        self.feedback.records.push_back(Bound {
            id: id.clone(),
            token,
            choice,
            outcome: None,
        });
    }

    pub fn confirm_edit(&mut self, id: &EditId, outcome: Outcome) -> Option<ConfirmedChoice> {
        let record = self.feedback.records.iter_mut().find(|r| &r.id == id)?;
        if record.outcome.is_some() {
            return None;
        }
        record.outcome = Some(outcome);
        if outcome != Outcome::Applied {
            if self.feedback.last.as_ref() == Some(id) {
                self.last_commit = None;
                self.feedback.last = None;
                self.pending_suggestion = None;
                self.semantic_window.clear();
            }
            return None;
        }
        Some(record.choice.clone())
    }

    pub(super) fn stage_raw_alternatives(&mut self) {
        self.feedback.clear_last();
        if self.verified_edits {
            self.feedback.raw_alternatives = self.current_paths().clone();
        }
    }

    pub(super) fn begin_key(&mut self) {
        self.feedback.draft = None;
        self.activate_decoder();
    }
}

impl Native {
    // Fixed single-character picks can include an unchanged prefix or
    // suffix. Keep those established word boundaries outside a new term.
    fn neighbors(
        &self,
        base: &PathCandidate,
        selected: &PathCandidate,
    ) -> Vec<Option<zeta_engine::PathSegment>> {
        let mut result = vec![None; selected.segments.len()];
        // A user may have picked each character of an unchanged base
        // word separately. Count the word once, using the actual reading.
        if base.segments.len() > 1 {
            for word in &base.segments {
                let Some(key) = word.key.as_ref() else {
                    continue;
                };
                if key.reading().len() < 2 || word.correction.is_some() {
                    continue;
                }
                let start = selected
                    .segments
                    .partition_point(|e| e.keys.start < word.keys.start);
                let end = selected
                    .segments
                    .partition_point(|e| e.keys.end <= word.keys.end);
                if start >= end {
                    continue;
                }
                let group = &selected.segments[start..end];
                if group[0].keys.start == word.keys.start
                    && group[group.len() - 1].keys.end == word.keys.end
                    && group
                        .iter()
                        .flat_map(|e| e.text.chars())
                        .eq(word.text.chars())
                    && group
                        .iter()
                        .filter_map(|e| e.key.as_ref())
                        .flat_map(|k| k.reading())
                        .eq(key.reading())
                {
                    result[start..end].fill(Some(word.clone()));
                }
            }
        }
        let model = self.bundle.model();
        let mut previous = None;
        for (i, edge) in selected.segments.iter().enumerate() {
            let prior = previous.take();
            let Some(source) = base
                .segments
                .iter()
                .find(|s| s.keys == edge.keys && s.key == edge.key && s.correction.is_none())
            else {
                continue;
            };
            let Some(key) = edge.key.as_ref() else {
                continue;
            };
            let Some(word) = self.bundle.word_id(key) else {
                continue;
            };
            if let Some((left, prev)) = prior
                && model.log_prob(Some(left), word) > model.log_prob(None, word)
            {
                result[i - 1] = Some(prev);
                result[i] = Some(source.clone());
            }
            previous = Some((word, source.clone()));
        }
        result
    }

    pub(super) fn rerank(&mut self, text: &str) {
        if let Some(index) = self.paths.iter().position(|p| p.text == text) {
            Arc::make_mut(&mut self.paths)[..=index].rotate_right(1);
        }
    }
}

impl Feedback {
    pub(super) fn clear_last(&mut self) {
        self.raw_alternatives = Arc::default();
        self.last = None;
    }
}
