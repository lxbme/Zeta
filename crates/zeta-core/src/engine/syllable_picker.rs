use super::{
    CANDIDATE_PAGE_SIZE, Candidate, CandidateLang, CandidateSource, EngineAction, KeyEvent,
    ZetaEngine, is_sentence_boundary_punct, keysym, page_or_grid_target,
};
use crate::lexicon::SYLLABLES;

pub(super) struct SyllablePicker {
    replacing: bool,
    menu: Menu,
    history: Vec<Menu>,
}

struct Menu {
    choices: Vec<Choice>,
    cursor: usize,
}

struct Choice {
    text: String,
    consumed: usize,
    alternative: Option<usize>,
}

impl Menu {
    fn confirmation_target(&self, event: &KeyEvent) -> Option<usize> {
        if let Some(ch @ '1'..='9') = event.as_ascii_char() {
            let start = self.cursor / CANDIDATE_PAGE_SIZE * CANDIDATE_PAGE_SIZE;
            return Some(start + (ch as usize - '1' as usize));
        }
        matches!(
            event.keyval,
            keysym::SPACE | keysym::RETURN | keysym::KP_ENTER
        )
        .then_some(self.cursor)
    }
}

impl SyllablePicker {
    /// An unavailable digit or a prefix choice only updates the menu.
    pub(super) fn local_choice(&self, event: &KeyEvent, remaining: usize) -> bool {
        self.menu.confirmation_target(event).is_some_and(|index| {
            self.menu
                .choices
                .get(index)
                .is_none_or(|choice| choice.consumed < remaining)
        })
    }
}

/// Find a complete reading with the fewest syllables. Prefer a longer final
/// syllable on ties (fan-gan over fang-an). Apostrophes force a boundary.
fn split_syllables(raw: &str) -> Option<Vec<&'static str>> {
    let mut parts = Vec::new();
    for chunk in raw.split('\'') {
        if chunk.is_empty() || !chunk.bytes().all(|b| b.is_ascii_lowercase()) {
            return None;
        }
        let mut best = vec![None; chunk.len() + 1];
        best[0] = Some((0, ""));
        for end in 1..=chunk.len() {
            best[end] = (end.saturating_sub(6)..end)
                .filter_map(|start| {
                    let (count, _) = best[start]?;
                    let id = SYLLABLES.binary_search(&&chunk[start..end]).ok()?;
                    Some((count + 1, SYLLABLES[id]))
                })
                .min_by_key(|&(count, _)| count);
        }
        let base = parts.len();
        let mut end = chunk.len();
        while end > 0 {
            let (_, syllable) = best[end]?;
            parts.push(syllable);
            end -= syllable.len();
        }
        parts[base..].reverse();
    }
    Some(parts)
}

impl ZetaEngine {
    /// A menu-only action. Existing user shortcuts and voice always win.
    pub const COLLECT_SHORTCUT: &'static str = "Ctrl+Shift+S";

    pub fn collect_shortcut() -> &'static crate::KeyCombo {
        static SHORTCUT: std::sync::LazyLock<crate::KeyCombo> = std::sync::LazyLock::new(|| {
            crate::KeyCombo::parse(ZetaEngine::COLLECT_SHORTCUT).unwrap()
        });
        &SHORTCUT
    }

    pub fn collection_key(&self) -> Option<zeta_engine::LexemeKey> {
        if !self.is_stream_picker_active() && self.preedit().is_empty() {
            return None;
        }
        let shortcut = Self::collect_shortcut();
        if [
            &self.undo_flip_combo,
            &self.toggle_lang_combo,
            &self.commit_raw_combo,
            &self.toggle_ascii_punct_combo,
            &self.accept_semantic_combo,
        ]
        .contains(&shortcut)
            || (self.config.voice.enabled
                && self
                    .config
                    .voice
                    .hotkey
                    .conflicts_with(Self::COLLECT_SHORTCUT))
        {
            return None;
        }
        self.highlighted_key()
    }

    /// An offer must be a real word with a known reading. Looking at a
    /// menu does not commit it or grant permission to mutate the document.
    pub fn highlighted_key(&self) -> Option<zeta_engine::LexemeKey> {
        if self.is_password_field || !self.verified_edits {
            return None;
        }
        let (paths, text) = if let Some(picker) = &self.syllable_picker {
            let choice = picker.menu.choices.get(picker.menu.cursor)?;
            if choice.alternative.is_none() {
                let reading = self.composition.remaining().get(..choice.consumed)?;
                return zeta_engine::LexemeKey::new(
                    zeta_engine::Lang::Chinese,
                    reading,
                    &choice.text,
                )
                .ok()
                .filter(|key| self.trusted_picker_key(key));
            }
            (self.previous_paths(), &choice.text)
        } else if self.stream_picker_active {
            let candidate = self
                .last_commit
                .as_ref()?
                .alternatives
                .get(self.stream_picker_cursor)?;
            (self.previous_paths(), &candidate.text)
        } else {
            (
                self.current_paths().as_ref(),
                &self.candidates.get(self.selected_index)?.text,
            )
        };
        let path = paths.iter().find(|p| &p.text == text)?;
        let [word] = path.segments.as_slice() else {
            return None;
        };
        word.key.clone()
    }

    pub(super) fn try_open_syllable_picker(&mut self, event: &KeyEvent) -> Option<EngineAction> {
        if !matches!(event.keyval, keysym::TAB | keysym::ISO_LEFT_TAB)
            || event.modifiers.has_non_shift()
            || self.ctx.sub_mode.is_pass_through()
        {
            return None;
        }
        let raw = self.active_raw();
        // Leave plain Tab to English completion and popup language switching.
        let shifted = event.modifiers.shift || event.keyval == keysym::ISO_LEFT_TAB;
        if (!shifted && (!self.preedit().is_empty() || self.lexicon.contains(raw)))
            || self.ctx.should_force_english_token(raw, &self.lexicon)
        {
            return None;
        }
        let syllables = split_syllables(raw)?;
        self.open_manual_picker(syllables, false)
    }

    pub(super) fn try_open_committed_picker(&mut self) -> Option<EngineAction> {
        let last = self.last_commit.as_ref()?;
        if !last.from_stream_replace
            || last.timestamp.elapsed()
                > std::time::Duration::from_millis(self.config.general.stream_cycle_window_ms)
            || self.ctx.sub_mode.is_pass_through()
            // The edit owns the complete suffix, while these syllables
            // describe only its first token. Cycle the two complete edits
            // instead of mixing in bare words that would drop the tail.
            || last.semantic.as_ref().is_some_and(|s| s.expected_suffix != s.original_text)
        {
            return None;
        }
        self.open_manual_picker(split_syllables(&last.raw_input)?, true)
    }

    fn open_manual_picker(
        &mut self,
        syllables: Vec<&'static str>,
        replacing: bool,
    ) -> Option<EngineAction> {
        let menu = self.manual_menu(&syllables, replacing)?;
        self.composition.begin_selection(syllables);
        Some(self.show_syllable_picker(SyllablePicker {
            replacing,
            menu,
            history: Vec::new(),
        }))
    }

    fn manual_menu(&self, syllables: &[&str], replacing: bool) -> Option<Menu> {
        let (chars, prefixes) = if let Some(native) = &self.native {
            let mut chars = Vec::new();
            let mut words = Vec::new();
            for key in native.prefixes(syllables) {
                if key.reading().len() == 1 {
                    chars.push(key.text().chars().next()?);
                } else {
                    words.push(key.text().to_owned());
                }
            }
            (chars, words)
        } else {
            let chars = self.pinyin.query_characters(syllables[0]);
            if chars.is_empty() {
                return None;
            }
            let words = if syllables.len() > 1 {
                self.pinyin.query_words(syllables)
            } else {
                Vec::new()
            };
            (chars, words)
        };
        let mut full = Vec::new();
        let mut words = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let n = syllables.len();
        let mut next = None;
        if replacing {
            let last = self.last_commit.as_ref()?;
            for (index, c) in last.alternatives.iter().enumerate() {
                if seen.insert(c.text.clone()) {
                    full.push(Choice {
                        text: c.text.clone(),
                        consumed: n,
                        alternative: Some(index),
                    });
                }
            }
            next = Some((last.alt_cursor + 1) % last.alternatives.len().max(1));
        }
        if n > 1 {
            for text in prefixes {
                if seen.insert(text.clone()) {
                    let consumed = text.chars().count();
                    if !(2..=n).contains(&consumed) || !text.chars().all(crate::context::is_han) {
                        continue;
                    }
                    let bucket = if consumed == n { &mut full } else { &mut words };
                    bucket.push(Choice {
                        text,
                        consumed,
                        alternative: None,
                    });
                }
            }
        }
        let mut singles = chars
            .into_iter()
            .map(|ch| ch.to_string())
            .filter(|text| seen.insert(text.clone()))
            .map(|text| Choice {
                text,
                consumed: 1,
                alternative: None,
            });
        // Reserve room for characters on page one even with many sentence predictions.
        let mut choices = Vec::new();
        let mut full = full.into_iter();
        let mut words = words.into_iter();
        choices.extend(full.by_ref().take(3));
        choices.extend(words.by_ref().take(2));
        choices.extend(singles.by_ref().take(CANDIDATE_PAGE_SIZE - choices.len()));
        choices.extend(full);
        choices.extend(words);
        choices.extend(singles);
        let cursor = next
            .and_then(|idx| choices.iter().position(|c| c.alternative == Some(idx)))
            .unwrap_or(0);
        (!choices.is_empty()).then_some(Menu { choices, cursor })
    }

    fn show_syllable_picker(&mut self, picker: SyllablePicker) -> EngineAction {
        let remaining = self.composition.remaining();
        let prefix = self.composition.selected_text();
        let composition = if prefix.is_empty() {
            remaining.join(" ")
        } else {
            format!("{prefix}  {}", remaining.join(" "))
        };
        let page = picker.menu.cursor / CANDIDATE_PAGE_SIZE;
        let pages = picker.menu.choices.len().div_ceil(CANDIDATE_PAGE_SIZE);
        let start = page * CANDIDATE_PAGE_SIZE;
        let candidates = picker.menu.choices[start..]
            .iter()
            .take(CANDIDATE_PAGE_SIZE)
            .map(|choice| {
                if let Some(index) = choice.alternative
                    && let Some(candidate) = self
                        .last_commit
                        .as_ref()
                        .and_then(|last| last.alternatives.get(index))
                {
                    return candidate.clone();
                }
                Candidate {
                    text: choice.text.clone(),
                    raw_input: remaining[..choice.consumed].concat(),
                    lang: CandidateLang::Chinese,
                    score: 1.0,
                    source: match (&self.native, self.verified_edits) {
                        (Some(_), true) => CandidateSource::Native,
                        (Some(_), false) => CandidateSource::HybridSplit,
                        (None, _) => CandidateSource::Rime,
                    },
                    comment: None,
                }
            })
            .collect();
        let selected_index = picker.menu.cursor - start;
        self.syllable_picker = Some(picker);
        EngineAction::UpdatePreedit {
            revision: self.bump_revision(),
            preedit: self.preedit().to_owned(),
            composition: Some(composition),
            cursor: self.preedit().len(),
            candidates,
            selected_index,
            mode_badge: self.mode_badge(),
            llm_trigger: None,
            hint: Some(format!(
                "第{}/{}页 · 1-9选字词 · -/=翻页 · 退格重选 · Esc取消",
                page + 1,
                pages
            )),
        }
    }

    fn cancel_syllable_picker(&mut self) -> EngineAction {
        self.composition.clear_selection();
        self.bump_revision();
        self.make_update_action(None)
    }

    pub(super) fn handle_syllable_picker_key(&mut self, event: &KeyEvent) -> Option<EngineAction> {
        let mut picker = self.syllable_picker.take()?;
        if event.modifiers.has_non_shift() {
            self.composition.clear_selection();
            return None;
        }
        let menu = &mut picker.menu;
        let total = menu.choices.len();
        let grid = self.preedit().is_empty() && self.tab_picker_grid;
        if let Some(target) = page_or_grid_target(event, total, menu.cursor, grid) {
            menu.cursor = target;
        } else {
            match event.keyval {
                keysym::ESCAPE => return Some(self.cancel_syllable_picker()),
                keysym::TAB | keysym::RIGHT | keysym::DOWN => {
                    menu.cursor = (menu.cursor + 1) % total
                }
                keysym::LEFT | keysym::UP | keysym::ISO_LEFT_TAB => {
                    menu.cursor = (menu.cursor + total - 1) % total
                }
                keysym::BACKSPACE => {
                    let Some(previous) = picker.history.pop() else {
                        return Some(self.cancel_syllable_picker());
                    };
                    self.composition.undo_selection();
                    picker.menu = previous;
                }
                _ => {
                    let punct = event
                        .as_ascii_char()
                        .filter(|&ch| is_sentence_boundary_punct(ch));
                    let target = if let Some(target) = menu.confirmation_target(event) {
                        target
                    } else if !picker.replacing
                        && punct.is_some()
                        && menu.choices[menu.cursor].consumed == self.composition.remaining().len()
                    {
                        menu.cursor
                    } else {
                        self.composition.clear_selection();
                        if let Some(index) = menu.choices[menu.cursor].alternative
                            && let Some(ch) = event.as_ascii_char()
                        {
                            self.stream_picker_cursor = index;
                            return self.commit_stream_picker_and_append_char(ch);
                        }
                        return None;
                    };
                    let Some(choice) = menu.choices.get(target) else {
                        return Some(self.show_syllable_picker(picker));
                    };
                    let committed_raw = if picker.replacing {
                        Some(self.last_commit.as_ref()?.raw_input.as_str())
                    } else {
                        None
                    };
                    self.composition
                        .select(choice.consumed, &choice.text, committed_raw);
                    if let Some(index) = choice.alternative {
                        if self.last_commit.as_ref()?.alt_cursor == index {
                            return Some(self.cancel_syllable_picker());
                        }
                        return self.apply_stream_alternative_index(index, false);
                    }
                    let rest = self.composition.remaining();
                    if rest.is_empty() {
                        let text = self.composition.selected_text();
                        if picker.replacing {
                            let last = self.last_commit.as_mut()?;
                            Self::prefer_assembled_word(
                                &last.raw_input,
                                &text,
                                &mut last.alternatives,
                            );
                            return self.apply_stream_alternative_index(0, true);
                        }
                        return Some(self.commit_assembled_word(text, punct));
                    }
                    let Some(next) = self.manual_menu(rest, false) else {
                        return Some(self.cancel_syllable_picker());
                    };
                    menu.cursor = target;
                    picker.history.push(std::mem::replace(menu, next));
                }
            }
        }
        Some(self.show_syllable_picker(picker))
    }

    fn commit_assembled_word(&mut self, text: String, punct: Option<char>) -> EngineAction {
        let raw = self.active_raw().to_owned();
        if self.preedit().is_empty() && self.candidates.is_empty() {
            self.recompute_stream_word();
        }
        self.remember_session_choice(&raw, &text, CandidateLang::Chinese, true);
        Self::prefer_assembled_word(&raw, &text, &mut self.candidates);
        self.selected_index = 0;
        if self.preedit().is_empty() {
            self.finalize_stream_word_on_boundary(punct, None)
        } else if let Some(ch) = punct {
            self.handle_composing_key(&KeyEvent::from_char(ch))
        } else {
            self.commit_selected_candidate(false, false)
        }
    }

    pub(super) fn prefer_assembled_word(raw: &str, text: &str, candidates: &mut Vec<Candidate>) {
        candidates.retain(|c| c.text != text);
        let score = candidates
            .first()
            .map_or(1.06, |c| (c.score + 0.08).max(1.06));
        candidates.insert(
            0,
            Candidate {
                text: text.to_owned(),
                raw_input: raw.to_owned(),
                lang: CandidateLang::Chinese,
                score,
                source: CandidateSource::Memory,
                comment: Some("本轮偏好".into()),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InputMode, MemoryStore, MockPinyinEngine, ZetaConfig};
    use std::sync::Arc;

    #[test]
    fn personal_shortcut_preserves_existing_bindings_and_privacy() {
        let mut config = ZetaConfig::default();
        config.general.input_mode = InputMode::StreamReplace;
        config.general.stream_fallback_apps.clear();
        let mut engine = ZetaEngine::new(
            config,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        for c in "wo".chars() {
            engine.process_verified_key(&KeyEvent::from_char(c), 1, None);
        }
        assert!(engine.collection_key().is_none());
        let tab = KeyEvent::special(keysym::TAB, Default::default());
        engine.process_verified_key(&tab, 1, Some("wo"));
        let revision = engine.revision();
        assert!(engine.collection_key().is_some());
        let prior = engine.undo_flip_combo.clone();
        engine.undo_flip_combo = crate::KeyCombo::parse(ZetaEngine::COLLECT_SHORTCUT).unwrap();
        assert!(engine.collection_key().is_none());
        engine.undo_flip_combo = prior;
        assert_eq!(engine.revision(), revision);
        engine.set_password_field(true);
        assert!(engine.collection_key().is_none());
    }
}
