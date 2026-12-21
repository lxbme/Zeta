use super::{
    CANDIDATE_PAGE_SIZE, Candidate, CandidateLang, CandidateSource, EngineAction, KeyEvent,
    ManualWord, ZetaEngine, is_sentence_boundary_punct, keysym, page_or_grid_target,
};
use crate::lexicon::SYLLABLES;

pub(super) struct SyllablePicker {
    syllables: Vec<&'static str>,
    prefix: String,
    replacing: bool,
    menu: Menu,
    history: Vec<(usize, Menu)>,
}

struct Menu {
    choices: Vec<Choice>,
    cursor: usize,
}

struct Choice {
    text: String,
    consumed: usize,
    alternative: Option<usize>,
    aligned: bool,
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

    pub fn collection_key(&self) -> Option<zeta_personal::LexemeKey> {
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
        if self.is_password_field
            || self.ctx.sub_mode.is_pass_through()
            || self.ctx.app_category == crate::AppCategory::Terminal
        {
            return None;
        }
        let picker = self.syllable_picker.as_ref()?;
        let choice = picker.menu.choices.get(picker.menu.cursor)?;
        // Only trust alternatives also found by an exact, aligned lookup.
        if !choice.aligned {
            return None;
        }
        let end = picker.prefix.chars().count() + choice.consumed;
        let text = format!("{}{}", picker.prefix, choice.text);
        zeta_personal::LexemeKey::new(
            zeta_personal::Lang::Chinese,
            picker.syllables.get(..end)?,
            &text,
        )
        .ok()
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
        if (!shifted && (!self.preedit.is_empty() || self.lexicon.contains(raw)))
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
        Some(self.show_syllable_picker(SyllablePicker {
            syllables,
            replacing,
            menu,
            prefix: String::new(),
            history: Vec::new(),
        }))
    }

    fn manual_menu(&self, syllables: &[&str], replacing: bool) -> Option<Menu> {
        let chars = self.pinyin.query_characters(syllables[0]);
        let personal = self
            .personal
            .as_ref()
            .filter(|_| self.ctx.app_category != crate::AppCategory::Terminal)
            .map(|snapshot| crate::personal::exact(snapshot, &syllables.join("'"), false))
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.lang == CandidateLang::Chinese)
            .map(|c| c.text)
            .collect::<Vec<_>>();
        if chars.is_empty() && personal.is_empty() {
            return None;
        }
        let decoded = if syllables.len() > 1 {
            self.pinyin.query_words(syllables)
        } else {
            Vec::new()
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
                        aligned: personal.contains(&c.text)
                            || (c.text.chars().count() == n
                                && (decoded.contains(&c.text)
                                    || (n == 1 && c.text.starts_with(|ch| chars.contains(&ch))))),
                    });
                }
            }
            next = Some((last.alt_cursor + 1) % last.alternatives.len().max(1));
        }
        for text in personal.into_iter().chain(decoded) {
            if seen.insert(text.clone()) {
                let consumed = text.chars().count();
                if !(1..=n).contains(&consumed) || !text.chars().all(crate::context::is_han) {
                    continue;
                }
                let bucket = if consumed == n { &mut full } else { &mut words };
                bucket.push(Choice {
                    text,
                    consumed,
                    alternative: None,
                    aligned: true,
                });
            }
        }
        let mut singles = chars
            .into_iter()
            .map(|ch| ch.to_string())
            .filter(|text| !seen.contains(text))
            .map(|text| Choice {
                text,
                consumed: 1,
                alternative: None,
                aligned: true,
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
        Some(Menu { choices, cursor })
    }

    fn show_syllable_picker(&mut self, picker: SyllablePicker) -> EngineAction {
        let remaining = &picker.syllables[picker.prefix.chars().count()..];
        let composition = if picker.prefix.is_empty() {
            remaining.join(" ")
        } else {
            format!("{}  {}", picker.prefix, remaining.join(" "))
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
                    source: CandidateSource::Rime,
                    comment: None,
                }
            })
            .collect();
        let selected_index = picker.menu.cursor - start;
        self.syllable_picker = Some(picker);
        EngineAction::UpdatePreedit {
            revision: self.bump_revision(),
            preedit: self.preedit.clone(),
            composition: Some(composition),
            cursor: self.preedit.len(),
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
        self.bump_revision();
        self.make_update_action(None)
    }

    pub(super) fn handle_syllable_picker_key(&mut self, event: &KeyEvent) -> Option<EngineAction> {
        let mut picker = self.syllable_picker.take()?;
        if event.modifiers.has_non_shift() {
            return None;
        }
        let menu = &mut picker.menu;
        let total = menu.choices.len();
        let grid = self.preedit.is_empty() && self.tab_picker_grid;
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
                    let Some((len, previous)) = picker.history.pop() else {
                        return Some(self.cancel_syllable_picker());
                    };
                    picker.prefix.truncate(len);
                    picker.menu = previous;
                }
                _ => {
                    let punct = event
                        .as_ascii_char()
                        .filter(|&ch| is_sentence_boundary_punct(ch));
                    let step = picker.prefix.chars().count();
                    let target = if let Some(ch @ '1'..='9') = event.as_ascii_char() {
                        menu.cursor / CANDIDATE_PAGE_SIZE * CANDIDATE_PAGE_SIZE
                            + (ch as usize - '1' as usize)
                    } else if matches!(
                        event.keyval,
                        keysym::SPACE | keysym::RETURN | keysym::KP_ENTER
                    ) || (!picker.replacing
                        && punct.is_some()
                        && step + menu.choices[menu.cursor].consumed == picker.syllables.len())
                    {
                        menu.cursor
                    } else {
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
                    if let Some(index) = choice.alternative {
                        if self.last_commit.as_ref()?.alt_cursor == index {
                            return Some(self.cancel_syllable_picker());
                        }
                        return self.apply_stream_alternative_index(index, false, None);
                    }
                    let old_len = picker.prefix.len();
                    picker.prefix.push_str(&choice.text);
                    let rest = &picker.syllables[step + choice.consumed..];
                    if rest.is_empty() {
                        // Each step consumes at least one syllable. Equality
                        // proves every selection was a single character, even
                        // after backing up and choosing a different path.
                        let word = (self.manual.enabled
                            && (2..=8).contains(&picker.syllables.len())
                            && picker.history.len() + 1 == picker.syllables.len()
                            && picker.prefix.chars().all(crate::context::is_han)
                            && !self.ctx.sub_mode.is_pass_through()
                            && self.ctx.app_category != crate::AppCategory::Terminal)
                            .then(|| ManualWord {
                                text: picker.prefix.clone(),
                                syllables: picker.syllables,
                            });
                        if picker.replacing {
                            let last = self.last_commit.as_mut()?;
                            Self::prefer_assembled_word(
                                &last.raw_input,
                                &picker.prefix,
                                &mut last.alternatives,
                            );
                            return self.apply_stream_alternative_index(0, true, word);
                        }
                        return Some(self.commit_assembled_word(picker.prefix, punct, word));
                    }
                    let Some(next) = self.manual_menu(rest, false) else {
                        return Some(self.cancel_syllable_picker());
                    };
                    menu.cursor = target;
                    picker
                        .history
                        .push((old_len, std::mem::replace(menu, next)));
                }
            }
        }
        Some(self.show_syllable_picker(picker))
    }

    fn commit_assembled_word(
        &mut self,
        text: String,
        punct: Option<char>,
        word: Option<ManualWord>,
    ) -> EngineAction {
        let raw = self.active_raw().to_owned();
        if self.preedit.is_empty() && self.candidates.is_empty() {
            self.recompute_stream_word();
        }
        if word.is_none() {
            self.remember_session_choice(&raw, &text, CandidateLang::Chinese, true);
        }
        Self::prefer_assembled_word(&raw, &text, &mut self.candidates);
        self.selected_index = 0;
        let stream = self.preedit.is_empty();
        let mut action = if stream {
            self.finalize_stream_word_on_boundary(punct, None)
        } else if let Some(ch) = punct {
            self.handle_composing_key(&KeyEvent::from_char(ch))
        } else {
            self.commit_selected_candidate(false, false)
        };
        if let EngineAction::Commit {
            semantic_trigger, ..
        } = &mut action
            && word.is_some()
        {
            self.stage_manual_edit(word, if stream { raw } else { String::new() });
            *semantic_trigger = None;
        }
        action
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
