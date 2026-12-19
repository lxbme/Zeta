use super::{
    CANDIDATE_PAGE_SIZE, Candidate, CandidateLang, CandidateSource, EngineAction, KeyEvent,
    ZetaEngine, is_sentence_boundary_punct, keysym, page_or_grid_target,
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
    next_badge_offset: Option<usize>,
}

struct Choice {
    text: String,
    consumed: usize,
    alternative: Option<usize>,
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
    pub(super) fn try_open_syllable_picker(&mut self, event: &KeyEvent) -> Option<EngineAction> {
        if !matches!(event.keyval, keysym::TAB | keysym::ISO_LEFT_TAB)
            || event.modifiers.has_non_shift()
            || self.ctx.sub_mode.is_pass_through()
        {
            return None;
        }
        let raw = self.active_raw();
        // A visible badge may include mixed text or a corrected spelling
        // that cannot be split into literal pinyin syllables.
        if self.current_pinyin_badge().is_some() {
            let syllables = split_syllables(raw).unwrap_or_default();
            let menu = self.manual_menu(&syllables, false, &self.candidates)?;
            return Some(self.show_syllable_picker(SyllablePicker {
                syllables,
                replacing: false,
                menu,
                prefix: String::new(),
                history: Vec::new(),
            }));
        }
        // Leave plain Tab to English completion and popup language switching.
        let shifted = event.modifiers.shift || event.keyval == keysym::ISO_LEFT_TAB;
        if (!shifted
            && (self.effective_input_mode() == super::InputMode::StreamBadge
                || !self.preedit.is_empty()
                || self.lexicon.contains(raw)))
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
        let menu = self.manual_menu(&syllables, replacing, &[])?;
        Some(self.show_syllable_picker(SyllablePicker {
            syllables,
            replacing,
            menu,
            prefix: String::new(),
            history: Vec::new(),
        }))
    }

    fn manual_menu(
        &self,
        syllables: &[&str],
        replacing: bool,
        ranked: &[Candidate],
    ) -> Option<Menu> {
        let chars = syllables
            .first()
            .map(|first| self.pinyin.query_characters(first))
            .unwrap_or_default();
        if chars.is_empty() && ranked.is_empty() {
            return None;
        }
        let mut full = Vec::new();
        let mut words = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let n = syllables.len();
        let (alternatives, next) = if replacing {
            let last = self.last_commit.as_ref()?;
            let next = (last.alt_cursor + 1) % last.alternatives.len().max(1);
            (last.alternatives.as_slice(), Some(next))
        } else {
            (ranked, None)
        };
        for (index, c) in alternatives.iter().enumerate() {
            if !replacing && c.lang == CandidateLang::English {
                continue;
            }
            if seen.insert(c.text.clone()) {
                full.push(Choice {
                    text: c.text.clone(),
                    consumed: n,
                    alternative: Some(index),
                });
            }
        }
        if n > 1 {
            for text in self.pinyin.query_words(syllables) {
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
            .filter(|text| !seen.contains(text))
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
        let next_badge_offset = (!replacing && self.current_pinyin_badge().is_some()).then_some(0);
        Some(Menu {
            choices,
            cursor,
            next_badge_offset,
        })
    }

    // Keep the ranked menu intact, then fetch more only when its last page comes into view.
    fn extend_badge_menu(&self, menu: &mut Menu, syllables: &[&str]) {
        let end = (menu.cursor / CANDIDATE_PAGE_SIZE + 1) * CANDIDATE_PAGE_SIZE;
        if menu.next_badge_offset.is_none() || menu.choices.len() > end {
            return;
        }
        let raw = if syllables.is_empty() {
            self.stream_word.clone()
        } else {
            syllables.join("'")
        };
        let mut seen: std::collections::HashSet<_> =
            menu.choices.iter().map(|c| c.text.clone()).collect();
        const BATCH: usize = CANDIDATE_PAGE_SIZE * 4;
        while menu.choices.len() <= end {
            let Some(offset) = menu.next_badge_offset else {
                break;
            };
            let items = self.pinyin.query_badge_page(&raw, offset, BATCH);
            menu.next_badge_offset = (items.len() == BATCH).then_some(offset + items.len());
            for (text, tail) in items {
                if text.is_empty() || !text.chars().all(crate::context::is_han) {
                    continue;
                }
                let consumed = if let Some(tail) = tail {
                    let count = text.chars().count();
                    if count >= syllables.len()
                        || !tail
                            .chars()
                            .filter(char::is_ascii_alphabetic)
                            .eq(syllables[count..].iter().flat_map(|s| s.chars()))
                    {
                        continue;
                    }
                    count
                } else {
                    syllables.len()
                };
                if seen.insert(text.clone()) {
                    menu.choices.push(Choice {
                        text,
                        consumed,
                        alternative: None,
                    });
                }
            }
        }
        if menu.next_badge_offset.is_none()
            && let Some(first) = syllables.first()
        {
            for ch in self.pinyin.extra_badge_characters(first) {
                let text = ch.to_string();
                if seen.insert(text.clone()) {
                    menu.choices.push(Choice {
                        text,
                        consumed: 1,
                        alternative: None,
                    });
                }
            }
        }
    }

    fn show_syllable_picker(&mut self, mut picker: SyllablePicker) -> EngineAction {
        let remaining = &picker.syllables[picker.prefix.chars().count()..];
        self.extend_badge_menu(&mut picker.menu, remaining);
        let composition = if picker.syllables.is_empty() {
            self.stream_word.clone()
        } else if picker.prefix.is_empty() {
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
                if let Some(index) = choice.alternative {
                    let candidate = if picker.replacing {
                        self.last_commit
                            .as_ref()
                            .and_then(|last| last.alternatives.get(index))
                    } else {
                        self.candidates.get(index)
                    };
                    if let Some(candidate) = candidate {
                        return candidate.clone();
                    }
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
        let has_more = picker.menu.next_badge_offset.is_some();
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
                "第{}/{}{}页 · 1-9选字词 · -/=翻页 · 退格重选 · Esc取消",
                page + 1,
                pages,
                if has_more { "+" } else { "" }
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
        let grid = self.preedit.is_empty()
            && self.tab_picker_grid
            && (picker.replacing || self.current_pinyin_badge().is_none());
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
                        if picker.replacing
                            && let Some(index) = menu.choices[menu.cursor].alternative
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
                        if !picker.replacing {
                            // Commit the original ranked candidate, preserving mixed
                            // text, casing and the normal boundary/undo behavior.
                            if index != 0 {
                                let candidate = self.candidates.remove(index);
                                let raw = self.stream_word.clone();
                                self.remember_session_choice(
                                    &raw,
                                    &candidate.text,
                                    candidate.lang,
                                    false,
                                );
                                self.candidates.insert(0, candidate);
                            }
                            return Some(self.finalize_stream_word_on_boundary(punct, None));
                        }
                        if self.last_commit.as_ref()?.alt_cursor == index {
                            return Some(self.cancel_syllable_picker());
                        }
                        return self.apply_stream_alternative_index(index, false);
                    }
                    let old_len = picker.prefix.len();
                    picker.prefix.push_str(&choice.text);
                    let rest = &picker.syllables[step + choice.consumed..];
                    if rest.is_empty() {
                        if picker.replacing {
                            let last = self.last_commit.as_mut()?;
                            Self::prefer_assembled_word(
                                &last.raw_input,
                                &picker.prefix,
                                &mut last.alternatives,
                            );
                            return self.apply_stream_alternative_index(0, true);
                        }
                        return Some(self.commit_assembled_word(picker.prefix, punct));
                    }
                    let Some(next) = self.manual_menu(rest, false, &[]) else {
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

    fn commit_assembled_word(&mut self, text: String, punct: Option<char>) -> EngineAction {
        let raw = self.active_raw().to_owned();
        if self.preedit.is_empty() && self.candidates.is_empty() {
            self.recompute_stream_word();
        }
        self.remember_session_choice(&raw, &text, CandidateLang::Chinese, true);
        Self::prefer_assembled_word(&raw, &text, &mut self.candidates);
        self.selected_index = 0;
        if self.preedit.is_empty() {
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
