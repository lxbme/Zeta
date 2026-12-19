use super::{
    CANDIDATE_PAGE_SIZE, Candidate, CandidateLang, CandidateSource, EngineAction, KeyEvent,
    ZetaEngine, is_sentence_boundary_punct, keysym, page_or_grid_target,
};
use crate::lexicon::SYLLABLES;

pub(super) struct SyllablePicker {
    syllables: Vec<&'static str>,
    prefix: String,
    choices: Vec<char>,
    cursor: usize,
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
        // Leave plain Tab to English completion and popup language switching.
        let shifted = event.modifiers.shift || event.keyval == keysym::ISO_LEFT_TAB;
        if (!shifted && (!self.preedit.is_empty() || self.lexicon.contains(raw)))
            || self.ctx.should_force_english_token(raw, &self.lexicon)
        {
            return None;
        }
        let syllables = split_syllables(raw)?;
        let choices = self.pinyin.query_characters(syllables[0]);
        if choices.is_empty() {
            return None;
        }
        Some(self.show_syllable_picker(SyllablePicker {
            syllables,
            prefix: String::new(),
            choices,
            cursor: 0,
        }))
    }

    fn show_syllable_picker(&mut self, picker: SyllablePicker) -> EngineAction {
        let step = picker.prefix.chars().count();
        let syllable = picker.syllables[step];
        let page = picker.cursor / CANDIDATE_PAGE_SIZE;
        let pages = picker.choices.len().div_ceil(CANDIDATE_PAGE_SIZE);
        let start = page * CANDIDATE_PAGE_SIZE;
        // The Wayland grid renders candidate text only. Keep these labels
        // separate from the selected characters and from phrase alternatives.
        let candidates = picker.choices[start..]
            .iter()
            .take(CANDIDATE_PAGE_SIZE)
            .enumerate()
            .map(|(index, ch)| Candidate {
                text: if index == 0 {
                    format!(
                        "{}{ch}·{syllable} {}/{}",
                        picker.prefix,
                        step + 1,
                        picker.syllables.len()
                    )
                } else {
                    format!("{}{ch}·{syllable}", picker.prefix)
                },
                raw_input: syllable.to_owned(),
                lang: CandidateLang::Chinese,
                score: 1.0,
                source: CandidateSource::Rime,
                comment: None,
            })
            .collect();
        let hint = format!(
            "逐字 {}/{} · 第{}/{}页 · 1-9选字 · -/=翻页 · Esc取消",
            step + 1,
            picker.syllables.len(),
            page + 1,
            pages
        );
        let selected_index = picker.cursor - start;
        self.syllable_picker = Some(picker);
        EngineAction::UpdatePreedit {
            revision: self.bump_revision(),
            preedit: self.preedit.clone(),
            cursor: self.preedit.len(),
            candidates,
            selected_index,
            mode_badge: self.mode_badge(),
            llm_trigger: None,
            hint: Some(hint),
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
        let total = picker.choices.len();
        let grid = self.preedit.is_empty() && self.tab_picker_grid;
        if let Some(target) = page_or_grid_target(event, total, picker.cursor, grid) {
            picker.cursor = target;
            return Some(self.show_syllable_picker(picker));
        }
        match event.keyval {
            keysym::ESCAPE => return Some(self.cancel_syllable_picker()),
            keysym::TAB | keysym::RIGHT | keysym::DOWN => {
                picker.cursor = (picker.cursor + 1) % total;
                return Some(self.show_syllable_picker(picker));
            }
            keysym::LEFT | keysym::UP | keysym::ISO_LEFT_TAB => {
                picker.cursor = (picker.cursor + total - 1) % total;
                return Some(self.show_syllable_picker(picker));
            }
            keysym::BACKSPACE => {
                if picker.prefix.pop().is_none() {
                    return Some(self.cancel_syllable_picker());
                }
            }
            _ => {
                let punct = event
                    .as_ascii_char()
                    .filter(|&ch| is_sentence_boundary_punct(ch));
                let last = picker.prefix.chars().count() + 1 == picker.syllables.len();
                let target = if let Some(ch @ '1'..='9') = event.as_ascii_char() {
                    picker.cursor / CANDIDATE_PAGE_SIZE * CANDIDATE_PAGE_SIZE
                        + (ch as usize - '1' as usize)
                } else if matches!(
                    event.keyval,
                    keysym::SPACE | keysym::RETURN | keysym::KP_ENTER
                ) || (last && punct.is_some())
                {
                    picker.cursor
                } else {
                    // Resume normal composition on an edit. No partial word was committed.
                    return None;
                };
                let Some(&ch) = picker.choices.get(target) else {
                    return Some(self.show_syllable_picker(picker));
                };
                picker.prefix.push(ch);
                if last {
                    return Some(self.commit_assembled_word(picker.prefix, punct));
                }
            }
        }
        let next = picker.syllables[picker.prefix.chars().count()];
        picker.choices = self.pinyin.query_characters(next);
        if picker.choices.is_empty() {
            return Some(self.cancel_syllable_picker());
        }
        picker.cursor = 0;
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
