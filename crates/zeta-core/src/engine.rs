use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::config::{InputMode, KeyCombo, ZetaConfig};
use crate::context::{ContextTracker, is_cjk};
use crate::hybrid::fuse_candidates;
use crate::lexicon::EnglishLexicon;
use crate::memory::MemoryStore;
use crate::pinyin::PinyinEngine;
use crate::types::{
    AppCategory, Candidate, CandidateLang, CandidateSource, EngineAction, KeyEvent, LlmTrigger,
    SubMode, WindowInfo, keysym,
};

#[derive(Debug, Clone)]
pub struct LastCommit {
    pub committed_text: String,
    pub raw_input: String,
    pub chosen_lang: CandidateLang,
    pub alternatives: Vec<Candidate>,
    pub alt_cursor: usize,
    pub app_category: AppCategory,
    pub sub_mode: SubMode,
    pub from_stream_replace: bool,
    pub trailing_punct: Option<char>,
    pub timestamp: Instant,
}

#[derive(Debug, Clone)]
struct DeletedCommit {
    raw_input: String,
    failed_lang: CandidateLang,
    timestamp: Instant,
}

#[derive(Debug, Clone)]
struct SessionCorrection {
    preferred_text: String,
    preferred_lang: CandidateLang,
    timestamp: Instant,
}

/// Stateful per-session IME engine supporting both:
/// - `InputMode::PreeditPopup`: traditional candidate popup with inline code-expression protection
/// - `InputMode::StreamReplace`: English-default continuous typing with silent L1+L2 tracking and
///   in-place boundary replacement (`Space`/punctuation) + `Tab` cycling + `Alt+Backspace` undo.
pub struct ZetaEngine {
    pub config: ZetaConfig,
    pub ctx: ContextTracker,
    pinyin: Arc<dyn PinyinEngine>,
    lexicon: Arc<EnglishLexicon>,
    memory: Arc<MemoryStore>,

    undo_flip_combo: KeyCombo,
    toggle_lang_combo: KeyCombo,
    commit_raw_combo: KeyCombo,

    /// Preedit text (used in `PreeditPopup` mode).
    preedit: String,
    /// Active on-screen ASCII word being silently tracked (used in `StreamReplace` mode).
    stream_word: String,
    candidates: Vec<Candidate>,
    selected_index: usize,
    revision: u64,
    last_commit_was_chinese: bool,

    last_commit: Option<LastCommit>,
    manual_backspace_count: usize,
    recently_deleted: Option<DeletedCommit>,
    /// Short-lived (60s) session correction cache so immediate retypes respect a fresh Undo & Flip
    /// without permanently locking SQLite memory.
    recent_corrections: HashMap<String, SessionCorrection>,
}

impl ZetaEngine {
    pub fn new(
        config: ZetaConfig,
        pinyin: Arc<dyn PinyinEngine>,
        memory: Arc<MemoryStore>,
    ) -> Self {
        let undo_flip_combo = KeyCombo::parse(&config.shortcuts.undo_flip)
            .unwrap_or_else(|_| KeyCombo::parse("Alt+Backspace").unwrap());
        let toggle_lang_combo = KeyCombo::parse(&config.shortcuts.toggle_candidate_lang)
            .unwrap_or_else(|_| KeyCombo::parse("Tab").unwrap());
        let commit_raw_combo = KeyCombo::parse(&config.shortcuts.commit_raw_english)
            .unwrap_or_else(|_| KeyCombo::parse("Return").unwrap());

        let lexicon = Arc::new(EnglishLexicon::from_config(&config));
        Self {
            config,
            ctx: ContextTracker::default(),
            pinyin,
            lexicon,
            memory,
            undo_flip_combo,
            toggle_lang_combo,
            commit_raw_combo,
            preedit: String::new(),
            stream_word: String::new(),
            candidates: Vec::new(),
            selected_index: 0,
            revision: 0,
            last_commit_was_chinese: false,
            last_commit: None,
            manual_backspace_count: 0,
            recently_deleted: None,
            recent_corrections: HashMap::new(),
        }
    }

    pub fn effective_input_mode(&self) -> InputMode {
        if self.config.general.input_mode == InputMode::PreeditPopup {
            return InputMode::PreeditPopup;
        }
        let app_l = self.ctx.window.app_class.to_ascii_lowercase();
        if self
            .config
            .general
            .stream_fallback_apps
            .iter()
            .any(|f| !f.is_empty() && app_l.contains(&f.to_ascii_lowercase()))
        {
            InputMode::PreeditPopup
        } else {
            InputMode::StreamReplace
        }
    }

    pub fn set_window(&mut self, window: WindowInfo) {
        self.clear_active_composition();
        self.ctx.set_window(window, &self.config.context);
    }

    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    pub fn stream_word(&self) -> &str {
        &self.stream_word
    }

    /// Returns whichever raw word is currently active (preedit in popup mode, stream_word in stream mode).
    pub fn active_raw(&self) -> &str {
        if !self.preedit.is_empty() {
            &self.preedit
        } else {
            &self.stream_word
        }
    }

    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn reset(&mut self) {
        self.clear_active_composition();
    }

    fn clear_active_composition(&mut self) {
        self.preedit.clear();
        self.stream_word.clear();
        self.candidates.clear();
        self.selected_index = 0;
    }

    /// Processes a single key event synchronously (L0 + L1).
    pub fn process_key(
        &mut self,
        event: &KeyEvent,
        surrounding_before: Option<&str>,
    ) -> EngineAction {
        if let Some(before) = surrounding_before {
            if !before.is_empty() && self.preedit.is_empty() && self.stream_word.is_empty() {
                self.ctx.reconcile_surrounding(Some(before));
            }
        }

        // 1. Post-commit Undo & Flip shortcut (default: Alt+Backspace) — works in BOTH modes
        if self.preedit.is_empty() && self.undo_flip_combo.matches(event) {
            self.stream_word.clear();
            if let Some(action) = self.try_undo_and_flip() {
                return action;
            }
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
            };
        }

        match self.effective_input_mode() {
            InputMode::StreamReplace => self.process_key_stream_replace(event, surrounding_before),
            InputMode::PreeditPopup => self.process_key_preedit_popup(event),
        }
    }

    // =========================================================================
    // Mode A: Stream-and-Replace (English-default continuous typing)
    // =========================================================================

    fn process_key_stream_replace(
        &mut self,
        event: &KeyEvent,
        surrounding_before: Option<&str>,
    ) -> EngineAction {
        // Rehydrate `stream_word` from `surrounding_before` if an Electron/Wayland client
        // fired a spurious `reset()` mid-word (prevents `hello` -> `hell 哦` / `replace` -> `replac 额`).
        if self.stream_word.is_empty() {
            if let Some(before) = surrounding_before {
                let trailing = extract_trailing_ascii_word(before);
                if !trailing.is_empty() && trailing.len() <= 48 {
                    self.stream_word = trailing.to_string();
                    let _ = self.recompute_stream_word();
                }
            }
        }
        // Ignore Ctrl/Alt/Super chords (clear stream word so shortcuts don't confuse buffer)
        if event.modifiers.has_non_shift() {
            self.clear_active_composition();
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
            };
        }

        // Post-replace Tab homophone cycling (within short window, when not mid-word)
        if self.stream_word.is_empty() && self.toggle_lang_combo.matches(event) {
            if let Some(action) = self.try_cycle_stream_alternative() {
                return action;
            }
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
            };
        }

        match event.keyval {
            keysym::RETURN => {
                self.clear_active_composition();
                self.ctx.observe_passthrough_char('\n');
                self.last_commit = None;
                self.manual_backspace_count = 0;
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                };
            }
            keysym::ESCAPE => {
                self.clear_active_composition();
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                };
            }
            keysym::BACKSPACE => {
                self.ctx.observe_backspace(1);
                if !self.stream_word.is_empty() {
                    self.stream_word.pop();
                    if self.stream_word.is_empty() {
                        self.candidates.clear();
                    } else {
                        let _ = self.recompute_stream_word();
                    }
                } else {
                    self.track_manual_backspace_retype();
                }
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                };
            }
            keysym::LEFT | keysym::RIGHT | keysym::UP | keysym::DOWN | keysym::HOME
            | keysym::END | keysym::DELETE => {
                self.clear_active_composition();
                self.ctx.observe_cursor_jump();
                self.last_commit = None;
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                };
            }
            keysym::SPACE => {
                if !self.stream_word.is_empty() {
                    return self.finalize_stream_word_on_boundary(None);
                }
                self.ctx.observe_passthrough_char(' ');
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                };
            }
            _ => {}
        }

        let Some(ch) = event.as_ascii_char() else {
            self.clear_active_composition();
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
            };
        };

        // Pass-through sub-modes (Code, Terminal, InlineCodeExpr like inside `print("aaa")`)
        if self.ctx.sub_mode.is_pass_through() {
            self.clear_active_composition();
            self.ctx.observe_passthrough_char(ch);
            self.last_commit_was_chinese = false;
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
            };
        }

        // Letters & token-internal chars continue tracking `stream_word` while passing straight through!
        if ch.is_ascii_alphabetic()
            || (!self.stream_word.is_empty()
                && (ch.is_ascii_digit() || matches!(ch, '\'' | '_' | '-')))
        {
            self.stream_word.push(ch);
            self.ctx.observe_passthrough_char(ch);
            let llm_trigger = self.recompute_stream_word();
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger,
            };
        }

        // Code-expression openers immediately following an identifier (e.g. `print(`, `arr[`, `foo.`, `std::`):
        // keep the identifier untouched as English and let `ctx` enter `InlineCodePassThrough`!
        if !self.stream_word.is_empty() && is_code_expr_opener(ch, &self.stream_word, &self.candidates)
        {
            self.clear_active_composition();
            self.ctx.observe_passthrough_char(ch);
            self.last_commit_was_chinese = false;
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
            };
        }

        // Sentence punctuation after an active stream word -> replace Chinese/mixed + adapt punct
        if !self.stream_word.is_empty() && is_sentence_boundary_punct(ch) {
            return self.finalize_stream_word_on_boundary(Some(ch));
        }

        // Idle punctuation adaptation (only when preceded by Chinese)
        self.clear_active_composition();
        if ch.is_ascii_punctuation() {
            let adapted = self.ctx.adapt_punctuation(ch, self.last_commit_was_chinese);
            if adapted != ch {
                let s = adapted.to_string();
                self.ctx.observe_committed(&s);
                return EngineAction::Commit {
                    text: s,
                    delete_before_chars: 0,
                    mode_badge: self.mode_badge(),
                    is_undo_flip: false,
                    hint: None,
                };
            }
        }

        self.ctx.observe_passthrough_char(ch);
        EngineAction::PassThrough {
            mode_badge: self.mode_badge(),
            llm_trigger: None,
        }
    }

    fn recompute_stream_word(&mut self) -> Option<LlmTrigger> {
        let rev = self.bump_revision();
        let raw = self.stream_word.clone();

        if self.ctx.should_force_english_token(&raw, &self.lexicon) {
            self.candidates = vec![Candidate {
                text: raw.clone(),
                raw_input: raw,
                lang: CandidateLang::English,
                score: 1.0,
                source: CandidateSource::EnglishLexicon,
                comment: Some("代码词".to_string()),
            }];
            self.selected_index = 0;
            return None;
        }

        let forced_lang = self.check_retype_forced_lang(&raw);
        let mut fusion = fuse_candidates(
            &raw,
            &self.ctx,
            self.pinyin.as_ref(),
            &self.lexicon,
            &self.memory,
            &self.config.lexicon,
            forced_lang,
        );
        self.apply_session_correction_boost(&raw, &mut fusion.candidates);
        self.candidates = fusion.candidates;
        self.selected_index = 0;

        if fusion.needs_llm && self.config.llm.active_profile != "disabled" {
            // Strip `stream_word` from the end of prefix context because it is already on screen
            let full_prefix = self
                .ctx
                .line_buf
                .prefix_context(self.config.llm.max_context_chars + raw.len());
            let clean_prefix = full_prefix
                .strip_suffix(&raw)
                .unwrap_or(&full_prefix)
                .to_string();
            Some(LlmTrigger {
                revision: rev,
                prefix_context: clean_prefix,
                raw_input: raw,
                app_class: self.ctx.window.app_class.clone(),
                app_category: self.ctx.app_category,
                sub_mode: self.ctx.sub_mode,
                candidates: self.candidates.clone(),
            })
        } else {
            None
        }
    }

    fn finalize_stream_word_on_boundary(&mut self, punct: Option<char>) -> EngineAction {
        let raw = std::mem::take(&mut self.stream_word);
        let alts = std::mem::take(&mut self.candidates);
        let top = alts.first().cloned().unwrap_or(Candidate {
            text: raw.clone(),
            raw_input: raw.clone(),
            lang: CandidateLang::English,
            score: 0.5,
            source: CandidateSource::RawFallback,
            comment: None,
        });

        // Never auto-replace 1-letter ASCII words (`a`, `e`, `o`, `I`) in English-default stream mode,
        // and never intervene when classified as English identical to what's already on screen.
        if raw.len() < 2 || (top.lang == CandidateLang::English && top.text == raw) {
            let boundary_ch = punct.unwrap_or(' ');
            self.ctx.observe_passthrough_char(boundary_ch);
            self.last_commit_was_chinese = false;
            self.last_commit = Some(LastCommit {
                committed_text: raw.clone(),
                raw_input: raw,
                chosen_lang: CandidateLang::English,
                alternatives: alts,
                alt_cursor: 0,
                app_category: self.ctx.app_category,
                sub_mode: self.ctx.sub_mode,
                from_stream_replace: true,
                trailing_punct: Some(boundary_ch),
                timestamp: Instant::now(),
            });
            self.bump_revision();
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
            };
        }

        // Replace the on-screen ASCII `raw` in-place with Chinese / Mixed / Expanded phrase!
        let delete_chars = raw.chars().count();
        self.ctx.observe_backspace(delete_chars);

        let mut committed = top.text.clone();
        let is_zh = committed.chars().any(is_cjk);
        self.last_commit_was_chinese = is_zh;
        self.ctx.observe_committed(&committed);

        let trailing = if let Some(p) = punct {
            let adapted = self.ctx.adapt_punctuation(p, is_zh);
            committed.push(adapted);
            self.ctx.observe_passthrough_char(adapted);
            Some(adapted)
        } else {
            None
        };

        let hint = build_stream_hint(&top.text, &alts);

        self.manual_backspace_count = 0;
        self.recently_deleted = None;
        self.last_commit = Some(LastCommit {
            committed_text: committed.clone(),
            raw_input: raw,
            chosen_lang: top.lang,
            alternatives: alts,
            alt_cursor: 0,
            app_category: self.ctx.app_category,
            sub_mode: self.ctx.sub_mode,
            from_stream_replace: true,
            trailing_punct: trailing,
            timestamp: Instant::now(),
        });
        self.bump_revision();

        EngineAction::Commit {
            text: committed,
            delete_before_chars: delete_chars,
            mode_badge: self.mode_badge(),
            is_undo_flip: false,
            hint,
        }
    }

    /// In `StreamReplace` mode, pressing `Tab` within `stream_cycle_window_ms` cycles
    /// alternative homophones in-place (`你好` -> `拟好` -> `nihao`).
    fn try_cycle_stream_alternative(&mut self) -> Option<EngineAction> {
        let window = Duration::from_millis(self.config.general.stream_cycle_window_ms);
        let last = self.last_commit.as_mut()?;
        if !last.from_stream_replace || last.timestamp.elapsed() > window {
            return None;
        }
        if last.alternatives.len() < 2 {
            return None;
        }

        let prev_committed = last.committed_text.clone();
        let trailing = last.trailing_punct;
        let prev_chars = prev_committed.chars().count();

        let next_idx = (last.alt_cursor + 1) % last.alternatives.len();
        let next_cand = last.alternatives[next_idx].clone();
        let mut next_text = next_cand.text.clone();
        if let Some(p) = trailing {
            next_text.push(p);
        }

        self.ctx.observe_backspace(prev_chars);
        self.ctx.observe_committed(&next_text);
        self.last_commit_was_chinese = next_text.chars().any(is_cjk);

        last.alt_cursor = next_idx;
        last.committed_text = next_text.clone();
        last.chosen_lang = next_cand.lang;
        last.timestamp = Instant::now();

        let hint = Some(format!(
            "{} ({}/{}) · Tab切换 · Alt+BS撤回",
            next_cand.text,
            next_idx + 1,
            last.alternatives.len()
        ));

        Some(EngineAction::Commit {
            text: next_text,
            delete_before_chars: prev_chars,
            mode_badge: self.mode_badge(),
            is_undo_flip: false,
            hint,
        })
    }

    // =========================================================================
    // Mode B: PreeditPopup (Traditional candidate popup, with Phase 2.1 fixes)
    // =========================================================================

    fn process_key_preedit_popup(&mut self, event: &KeyEvent) -> EngineAction {
        if !self.preedit.is_empty() {
            return self.handle_composing_key(event);
        }

        if event.modifiers.has_non_shift() {
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
            };
        }

        match event.keyval {
            keysym::RETURN => {
                self.ctx.observe_passthrough_char('\n');
                self.last_commit = None;
                self.manual_backspace_count = 0;
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                };
            }
            keysym::BACKSPACE => {
                self.ctx.observe_backspace(1);
                self.track_manual_backspace_retype();
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                };
            }
            keysym::LEFT | keysym::RIGHT | keysym::UP | keysym::DOWN | keysym::HOME
            | keysym::END => {
                self.ctx.observe_cursor_jump();
                self.last_commit = None;
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                };
            }
            _ => {}
        }

        let Some(ch) = event.as_ascii_char() else {
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
            };
        };

        if self.ctx.sub_mode.is_pass_through() {
            self.ctx.observe_passthrough_char(ch);
            self.last_commit_was_chinese = false;
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
            };
        }

        if ch.is_ascii_alphabetic() {
            self.preedit.push(ch);
            return self.recompute_preedit();
        }

        if ch.is_ascii_punctuation() {
            let adapted = self.ctx.adapt_punctuation(ch, self.last_commit_was_chinese);
            if adapted != ch {
                let s = adapted.to_string();
                self.ctx.observe_committed(&s);
                return EngineAction::Commit {
                    text: s,
                    delete_before_chars: 0,
                    mode_badge: self.mode_badge(),
                    is_undo_flip: false,
                    hint: None,
                };
            }
        }

        self.ctx.observe_passthrough_char(ch);
        EngineAction::PassThrough {
            mode_badge: self.mode_badge(),
            llm_trigger: None,
        }
    }

    fn handle_composing_key(&mut self, event: &KeyEvent) -> EngineAction {
        // Pre-commit raw English commit (default: Return) — explicit cross-language override
        if self.commit_raw_combo.matches(event) {
            let raw = self.preedit.clone();
            let top_was_non_en = self
                .candidates
                .first()
                .is_some_and(|c| c.lang != CandidateLang::English);
            return self.commit_explicit_text(raw, CandidateLang::English, top_was_non_en);
        }

        // Pre-commit toggle candidate language (default: Tab)
        if self.toggle_lang_combo.matches(event) {
            self.flip_selected_language();
            return self.make_update_action(None);
        }

        match event.keyval {
            keysym::ESCAPE => {
                self.clear_active_composition();
                return EngineAction::UpdatePreedit {
                    revision: self.bump_revision(),
                    preedit: String::new(),
                    cursor: 0,
                    candidates: Vec::new(),
                    selected_index: 0,
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                };
            }
            keysym::BACKSPACE => {
                self.preedit.pop();
                if self.preedit.is_empty() {
                    self.clear_active_composition();
                    return EngineAction::UpdatePreedit {
                        revision: self.bump_revision(),
                        preedit: String::new(),
                        cursor: 0,
                        candidates: Vec::new(),
                        selected_index: 0,
                        mode_badge: self.mode_badge(),
                        llm_trigger: None,
                    };
                }
                return self.recompute_preedit();
            }
            keysym::SPACE => {
                // Only record memory if user explicitly switched language away from #1 via Tab/arrows
                let cross_lang_override = self.selected_index != 0
                    && self
                        .candidates
                        .first()
                        .zip(self.candidates.get(self.selected_index))
                        .is_some_and(|(a, b)| a.lang != b.lang);
                return self.commit_selected_candidate(cross_lang_override);
            }
            keysym::DOWN | keysym::RIGHT => {
                if !self.candidates.is_empty() {
                    self.selected_index = (self.selected_index + 1) % self.candidates.len();
                }
                return self.make_update_action(None);
            }
            keysym::UP | keysym::LEFT => {
                if !self.candidates.is_empty() {
                    self.selected_index = if self.selected_index == 0 {
                        self.candidates.len() - 1
                    } else {
                        self.selected_index - 1
                    };
                }
                return self.make_update_action(None);
            }
            _ => {}
        }

        if event.modifiers.has_non_shift() {
            return self.make_update_action(None);
        }

        if let Some(ch) = event.as_ascii_char() {
            // Digit 1..=9 selects candidate — do NOT lock homophone choice into SQLite!
            // Only record gentle memory if user picked a DIFFERENT language from candidate #1.
            if ('1'..='9').contains(&ch) {
                let idx = (ch as usize) - ('1' as usize);
                if idx < self.candidates.len() {
                    self.selected_index = idx;
                    let cross_lang = idx != 0
                        && self
                            .candidates
                            .first()
                            .zip(self.candidates.get(idx))
                            .is_some_and(|(a, b)| a.lang != b.lang);
                    return self.commit_selected_candidate(cross_lang);
                }
            }

            // Continue composing on letters or code-token connectors (`'`, `_`, `-`)
            if ch.is_ascii_alphanumeric() || matches!(ch, '\'' | '_' | '-') {
                self.preedit.push(ch);
                return self.recompute_preedit();
            }

            // Phase 2.1 fix: code expression openers after an English/identifier preedit
            // (e.g. `print(` in chat mode!) commit raw ASCII + half-width `(` and seamlessly
            // transition `ctx` into `InlineCodePassThrough` so `"aaa")` never triggers Chinese!
            if is_code_expr_opener(ch, &self.preedit, &self.candidates) {
                let mut raw = self.preedit.clone();
                raw.push(ch);
                let orig = self.preedit.clone();
                let alts = self.candidates.clone();
                return self.finish_commit(raw, orig, CandidateLang::English, alts, false, false);
            }

            // Other punctuation commits current top candidate + adapted punctuation
            if ch.is_ascii_punctuation() {
                let mut action = self.commit_selected_candidate(false);
                if let EngineAction::Commit { ref mut text, .. } = action {
                    let adapted = self.ctx.adapt_punctuation(ch, self.last_commit_was_chinese);
                    text.push(adapted);
                    self.ctx.observe_passthrough_char(adapted);
                }
                return action;
            }
        }

        self.make_update_action(None)
    }

    fn recompute_preedit(&mut self) -> EngineAction {
        let rev = self.bump_revision();
        let raw = self.preedit.clone();

        let forced_lang = self.check_retype_forced_lang(&raw);

        if self.ctx.should_force_english_token(&raw, &self.lexicon) {
            self.candidates = vec![Candidate {
                text: raw.clone(),
                raw_input: raw.clone(),
                lang: CandidateLang::English,
                score: 1.0,
                source: CandidateSource::EnglishLexicon,
                comment: Some("代码词".to_string()),
            }];
            self.selected_index = 0;
            return self.make_update_action(None);
        }

        let mut fusion = fuse_candidates(
            &raw,
            &self.ctx,
            self.pinyin.as_ref(),
            &self.lexicon,
            &self.memory,
            &self.config.lexicon,
            forced_lang,
        );
        self.apply_session_correction_boost(&raw, &mut fusion.candidates);
        self.candidates = fusion.candidates;
        self.selected_index = 0;

        let trigger = if fusion.needs_llm && self.config.llm.active_profile != "disabled" {
            Some(LlmTrigger {
                revision: rev,
                prefix_context: self
                    .ctx
                    .line_buf
                    .prefix_context(self.config.llm.max_context_chars),
                raw_input: raw,
                app_class: self.ctx.window.app_class.clone(),
                app_category: self.ctx.app_category,
                sub_mode: self.ctx.sub_mode,
                candidates: self.candidates.clone(),
            })
        } else {
            None
        };

        self.make_update_action(trigger)
    }

    fn commit_selected_candidate(&mut self, record_preference: bool) -> EngineAction {
        let raw = self.preedit.clone();
        let chosen = self
            .candidates
            .get(self.selected_index)
            .cloned()
            .unwrap_or(Candidate {
                text: raw.clone(),
                raw_input: raw.clone(),
                lang: CandidateLang::English,
                score: 0.5,
                source: CandidateSource::RawFallback,
                comment: None,
            });
        let alts = self.candidates.clone();
        self.finish_commit(chosen.text, raw, chosen.lang, alts, record_preference, false)
    }

    fn commit_explicit_text(
        &mut self,
        text: String,
        lang: CandidateLang,
        record_preference: bool,
    ) -> EngineAction {
        let raw = self.preedit.clone();
        let alts = self.candidates.clone();
        self.finish_commit(text, raw, lang, alts, record_preference, false)
    }

    fn finish_commit(
        &mut self,
        text: String,
        raw_input: String,
        chosen_lang: CandidateLang,
        alternatives: Vec<Candidate>,
        record_preference: bool,
        from_stream_replace: bool,
    ) -> EngineAction {
        let app_category = self.ctx.app_category;
        let sub_mode = self.ctx.sub_mode;

        if record_preference && !raw_input.is_empty() {
            self.record_gentle_correction(app_category, sub_mode, &raw_input, &text, chosen_lang);
        }

        self.last_commit_was_chinese = text.chars().any(is_cjk);
        self.ctx.observe_committed(&text);
        self.manual_backspace_count = 0;
        self.recently_deleted = None;

        self.last_commit = Some(LastCommit {
            committed_text: text.clone(),
            raw_input,
            chosen_lang,
            alternatives,
            alt_cursor: 0,
            app_category,
            sub_mode,
            from_stream_replace,
            trailing_punct: None,
            timestamp: Instant::now(),
        });

        self.clear_active_composition();
        self.bump_revision();

        EngineAction::Commit {
            text,
            delete_before_chars: 0,
            mode_badge: self.mode_badge(),
            is_undo_flip: false,
            hint: None,
        }
    }

    fn record_gentle_correction(
        &mut self,
        app_category: AppCategory,
        sub_mode: SubMode,
        raw_input: &str,
        preferred_text: &str,
        preferred_lang: CandidateLang,
    ) {
        let _ = self.memory.record_correction(
            app_category,
            sub_mode,
            raw_input,
            preferred_text,
            preferred_lang,
        );
        self.recent_corrections.insert(
            raw_input.to_ascii_lowercase(),
            SessionCorrection {
                preferred_text: preferred_text.to_string(),
                preferred_lang,
                timestamp: Instant::now(),
            },
        );
    }

    fn apply_session_correction_boost(&self, raw: &str, candidates: &mut [Candidate]) {
        let key = raw.to_ascii_lowercase();
        let Some(sc) = self.recent_corrections.get(&key) else {
            return;
        };
        if sc.timestamp.elapsed() > Duration::from_secs(60) {
            return;
        }
        if let Some(c) = candidates.iter_mut().find(|c| c.text == sc.preferred_text) {
            c.score = (c.score + 0.14).max(1.04);
        } else if let Some(c) = candidates.iter_mut().find(|c| c.lang == sc.preferred_lang) {
            c.score += 0.10;
        }
        candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    }

    /// Post-commit Undo & Flip (`Alt+Backspace` by default):
    /// Deletes the just-committed text, switches to the opposite language/alternative using the
    /// preserved raw keystroke sequence, commits replacement, and saves gentle feedback to SQLite.
    fn try_undo_and_flip(&mut self) -> Option<EngineAction> {
        let window = Duration::from_millis(self.config.shortcuts.undo_window_ms);
        let last = self.last_commit.as_mut()?;
        if last.timestamp.elapsed() > window {
            self.last_commit = None;
            return None;
        }

        let prev_text = last.committed_text.clone();
        let trailing = last.trailing_punct;
        let prev_core = if let Some(p) = trailing {
            prev_text.strip_suffix(p).unwrap_or(&prev_text).to_string()
        } else {
            prev_text.clone()
        };
        let delete_chars = prev_text.chars().count();
        let opposite = last.chosen_lang.opposite();

        let replacement = last
            .alternatives
            .iter()
            .find(|c| c.text != prev_core && c.lang == opposite)
            .or_else(|| last.alternatives.iter().find(|c| c.text != prev_core))
            .cloned()
            .or_else(|| {
                let fusion = fuse_candidates(
                    &last.raw_input,
                    &self.ctx,
                    self.pinyin.as_ref(),
                    &self.lexicon,
                    &self.memory,
                    &self.config.lexicon,
                    Some(opposite),
                );
                fusion.candidates.into_iter().find(|c| c.text != prev_core)
            })?;

        let mut new_committed = replacement.text.clone();
        if let Some(p) = trailing {
            // Re-adapt punctuation to match the new language (e.g. `你好，` -> `nihao,`)
            let is_zh = new_committed.chars().any(is_cjk);
            let normalized = fullwidth_to_ascii_punct(p);
            let adapted = if is_zh {
                self.ctx.adapt_punctuation(normalized, true)
            } else {
                normalized
            };
            new_committed.push(adapted);
            last.trailing_punct = Some(adapted);
        }

        self.ctx.observe_backspace(delete_chars);
        self.ctx.observe_committed(&new_committed);
        self.last_commit_was_chinese = new_committed.chars().any(is_cjk);

        let raw_clone = last.raw_input.clone();
        let app_cat = last.app_category;
        let sub_m = last.sub_mode;

        last.committed_text = new_committed.clone();
        last.chosen_lang = replacement.lang;
        last.alt_cursor += 1;
        last.timestamp = Instant::now();

        self.record_gentle_correction(
            app_cat,
            sub_m,
            &raw_clone,
            &replacement.text,
            replacement.lang,
        );

        Some(EngineAction::Commit {
            text: new_committed,
            delete_before_chars: delete_chars,
            mode_badge: self.mode_badge(),
            is_undo_flip: true,
            hint: Some(format!("已切换 → {}", replacement.text)),
        })
    }

    fn flip_selected_language(&mut self) {
        if self.candidates.len() < 2 {
            return;
        }
        let current_lang = self.candidates[self.selected_index].lang;
        if let Some(pos) = self
            .candidates
            .iter()
            .position(|c| c.lang != current_lang)
        {
            self.selected_index = pos;
        } else {
            self.selected_index = (self.selected_index + 1) % self.candidates.len();
        }
    }

    fn track_manual_backspace_retype(&mut self) {
        let Some(ref last) = self.last_commit else {
            return;
        };
        if last.timestamp.elapsed() > Duration::from_secs(6) {
            return;
        }
        self.manual_backspace_count += 1;
        if self.manual_backspace_count >= last.committed_text.chars().count() {
            self.recently_deleted = Some(DeletedCommit {
                raw_input: last.raw_input.clone(),
                failed_lang: last.chosen_lang,
                timestamp: Instant::now(),
            });
            self.last_commit = None;
            self.manual_backspace_count = 0;
        }
    }

    fn check_retype_forced_lang(&self, raw: &str) -> Option<CandidateLang> {
        let del = self.recently_deleted.as_ref()?;
        if del.timestamp.elapsed() > Duration::from_secs(8) {
            return None;
        }
        if del.raw_input.eq_ignore_ascii_case(raw) {
            return Some(del.failed_lang.opposite());
        }
        None
    }

    /// Applies an asynchronous L2 LLM result if the revision still matches current preedit/stream_word.
    pub fn apply_llm_result(
        &mut self,
        revision: u64,
        chosen_text: String,
        is_rewrite: bool,
    ) -> Option<EngineAction> {
        let active = self.active_raw().to_string();
        if revision != self.revision || active.is_empty() || chosen_text.trim().is_empty() {
            return None;
        }
        let clean = chosen_text.trim().to_string();

        let updated = if let Some(pos) = self.candidates.iter().position(|c| c.text == clean) {
            let mut item = self.candidates.remove(pos);
            item.source = CandidateSource::LlmRerank;
            item.comment = Some("AI".to_string());
            item.score = self
                .candidates
                .first()
                .map(|c| c.score + 0.1)
                .unwrap_or(1.1);
            self.candidates.insert(0, item);
            self.selected_index = 0;
            true
        } else if is_rewrite {
            let lang = if clean.chars().any(is_cjk) {
                if clean.bytes().any(|b| b.is_ascii_alphabetic()) {
                    CandidateLang::Mixed
                } else {
                    CandidateLang::Chinese
                }
            } else {
                CandidateLang::English
            };
            let item = Candidate {
                text: clean,
                raw_input: active,
                lang,
                score: self
                    .candidates
                    .first()
                    .map(|c| c.score + 0.15)
                    .unwrap_or(1.15),
                source: CandidateSource::LlmRewrite,
                comment: Some("AI混排".to_string()),
            };
            self.candidates.insert(0, item);
            self.candidates.truncate(8);
            self.selected_index = 0;
            true
        } else {
            false
        };

        if !updated {
            return None;
        }

        // In StreamReplace mode, update candidates silently without flashing a popup!
        if self.preedit.is_empty() && !self.stream_word.is_empty() {
            return None;
        }
        Some(self.make_update_action(None))
    }

    fn bump_revision(&mut self) -> u64 {
        self.revision = self.revision.wrapping_add(1);
        self.revision
    }

    fn mode_badge(&self) -> String {
        match self.effective_input_mode() {
            InputMode::StreamReplace => format!("流·{}", self.ctx.sub_mode.badge()),
            InputMode::PreeditPopup => self.ctx.sub_mode.badge().to_string(),
        }
    }

    fn make_update_action(&self, llm_trigger: Option<LlmTrigger>) -> EngineAction {
        EngineAction::UpdatePreedit {
            revision: self.revision,
            preedit: self.preedit.clone(),
            cursor: self.preedit.len(),
            candidates: self.candidates.clone(),
            selected_index: self.selected_index,
            mode_badge: self.mode_badge(),
            llm_trigger,
        }
    }
}

/// Checks if `ch` opens an inline code expression immediately after `word`
/// (e.g. `print(`, `arr[`, `foo.`, `std:`, `path/`).
fn is_code_expr_opener(ch: char, word: &str, candidates: &[Candidate]) -> bool {
    if !matches!(ch, '(' | '[' | '/' | '\\' | '"') {
        // For `.` and `:`, only treat as code opener when the preceding token is clearly English/code
        if matches!(ch, '.' | ':') {
            let top_is_english = candidates
                .first()
                .is_some_and(|c| c.lang == CandidateLang::English);
            return top_is_english && word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        }
        return false;
    }
    if word.is_empty() {
        return false;
    }
    let top_is_english = candidates
        .first()
        .is_some_and(|c| c.lang == CandidateLang::English);
    match ch {
        '(' | '[' => {
            // `print(`, `foo(`, `arr[` -> identifier-like ASCII token followed by `(` / `[`
            top_is_english || word.contains('_') || word.bytes().any(|b| b.is_ascii_uppercase())
        }
        '/' | '\\' => true,
        '"' => top_is_english,
        _ => false,
    }
}

fn extract_trailing_ascii_word(before: &str) -> &str {
    let bytes = before.as_bytes();
    let mut start = bytes.len();
    while start > 0 {
        let b = bytes[start - 1];
        if b.is_ascii_alphanumeric() || matches!(b, b'\'' | b'_' | b'-') {
            start -= 1;
        } else {
            break;
        }
    }
    let slice = &before[start..];
    if slice.bytes().any(|b| b.is_ascii_alphabetic()) {
        slice
    } else {
        ""
    }
}

fn is_sentence_boundary_punct(ch: char) -> bool {
    matches!(ch, ',' | '.' | '?' | '!' | ';' | ':')
}

fn fullwidth_to_ascii_punct(ch: char) -> char {
    match ch {
        '，' => ',',
        '。' => '.',
        '？' => '?',
        '！' => '!',
        '；' => ';',
        '：' => ':',
        '（' => '(',
        '）' => ')',
        other => other,
    }
}

fn build_stream_hint(chosen: &str, alts: &[Candidate]) -> Option<String> {
    if alts.len() <= 1 {
        return None;
    }
    let next = alts
        .iter()
        .find(|c| c.text != chosen)
        .map(|c| c.text.as_str())
        .unwrap_or("");
    if next.is_empty() {
        None
    } else {
        Some(format!("{chosen} (Tab→{next} · Alt+BS撤回)"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pinyin::MockPinyinEngine;
    use crate::types::KeyModifiers;

    fn type_str(engine: &mut ZetaEngine, s: &str) -> String {
        let mut output = String::new();
        for ch in s.chars() {
            let ev = if ch == ' ' {
                KeyEvent::special(keysym::SPACE, KeyModifiers::none())
            } else if ch == '\n' {
                KeyEvent::special(keysym::RETURN, KeyModifiers::none())
            } else {
                KeyEvent::from_char(ch)
            };
            match engine.process_key(&ev, None) {
                EngineAction::PassThrough { .. } => output.push(ch),
                EngineAction::Commit {
                    text,
                    delete_before_chars,
                    ..
                } => {
                    for _ in 0..delete_before_chars {
                        output.pop();
                    }
                    output.push_str(&text);
                }
                EngineAction::UpdatePreedit { .. } => {}
            }
        }
        output
    }

    #[test]
    fn end_to_end_print_aaa_comment_dayin_aaa() {
        let mut engine = ZetaEngine::new(
            ZetaConfig::default(),
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "code".into(),
            app_title: "demo.py - Visual Studio Code".into(),
        });

        let out = type_str(&mut engine, r#"print("aaa") // dayin  aaa "#);
        assert_eq!(out, r#"print("aaa") // 打印 aaa"#);
    }

    #[test]
    fn phase21_inline_code_expr_in_chat_does_not_break_on_paren() {
        let mut engine = ZetaEngine::new(
            ZetaConfig::default(),
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "com.t3tools.T3Code".into(),
            app_title: "Zeta".into(),
        });

        let out = type_str(&mut engine, r#"print("aaa") nihao "#);
        assert_eq!(out, r#"print("aaa") 你好"#);
    }

    #[test]
    fn phase21_gentle_memory_does_not_lock_out_llm() {
        let memory = Arc::new(MemoryStore::open_in_memory().unwrap());
        let mut cfg = ZetaConfig::default();
        cfg.llm.active_profile = "local_llamacpp".into();

        // Record a single correction (`he` -> `he`)
        memory
            .record_correction(
                AppCategory::ChatWriting,
                SubMode::BilingualAuto,
                "he",
                "he",
                CandidateLang::English,
            )
            .unwrap();

        let mut engine = ZetaEngine::new(cfg, Arc::new(MockPinyinEngine::default()), memory);
        engine.set_window(WindowInfo {
            app_class: "firefox".into(),
            app_title: "Slack".into(),
        });

        let _ = engine.process_key(&KeyEvent::from_char('h'), None);
        let act = engine.process_key(&KeyEvent::from_char('e'), None);
        match act {
            EngineAction::UpdatePreedit { llm_trigger, .. } => {
                assert!(
                    llm_trigger.is_some(),
                    "single correction must NOT bypass L2 context arbitration"
                );
            }
            other => panic!("expected UpdatePreedit, got {other:?}"),
        }
    }

    #[test]
    fn phase22_stream_replace_print_aaa_chinese_and_tab_cycle() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "com.t3tools.T3Code".into(),
            app_title: "Zeta".into(),
        });

        // Code expression passes through untouched, followed by Chinese stream replacement
        let mut out = type_str(&mut engine, r#"print("aaa") nihao "#);
        assert_eq!(out, r#"print("aaa") 你好"#);

        // Press Tab within cycle window -> cycles `你好` -> `拟好` in-place!
        match engine.process_key(&KeyEvent::special(keysym::TAB, KeyModifiers::none()), None) {
            EngineAction::Commit {
                text,
                delete_before_chars,
                ..
            } => {
                for _ in 0..delete_before_chars {
                    out.pop();
                }
                out.push_str(&text);
            }
            other => panic!("expected Tab cycle commit, got {other:?}"),
        }
        assert_eq!(out, r#"print("aaa") 拟好"#);

        // Press Alt+Backspace -> reverts to original English `nihao`!
        match engine.process_key(
            &KeyEvent::special(
                keysym::BACKSPACE,
                KeyModifiers {
                    alt: true,
                    ..Default::default()
                },
            ),
            None,
        ) {
            EngineAction::Commit {
                text,
                delete_before_chars,
                is_undo_flip,
                ..
            } => {
                assert!(is_undo_flip);
                for _ in 0..delete_before_chars {
                    out.pop();
                }
                out.push_str(&text);
            }
            other => panic!("expected Alt+Backspace undo, got {other:?}"),
        }
        assert_eq!(out, r#"print("aaa") nihao"#);
    }

    #[test]
    fn phase22_stream_replace_punctuation_and_english_zero_touch() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "firefox".into(),
            app_title: "Slack".into(),
        });

        // Pure English words (`hello`, `world`, `replace`) remain untouched, Chinese + comma becomes `你好，`
        let out = type_str(&mut engine, "hello world, replace nihao,");
        assert_eq!(out, "hello world, replace 你好，");
    }

    #[test]
    fn phase22_stream_replace_survives_spurious_electron_reset_mid_word() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "com.t3tools.T3Code".into(),
            app_title: "Zeta".into(),
        });

        // Simulate Electron firing `reset()` right after "hell" before user presses 'o' + Space
        engine.reset();
        let a1 = engine.process_key(&KeyEvent::from_char('o'), Some("hell"));
        assert!(matches!(a1, EngineAction::PassThrough { .. }));
        let a2 = engine.process_key(
            &KeyEvent::special(keysym::SPACE, KeyModifiers::none()),
            Some("hello"),
        );
        // Must stay English `hello`, NOT replace 'o' with `哦`!
        assert!(matches!(a2, EngineAction::PassThrough { .. }));

        // Simulate Electron firing `reset()` right after "niha" before user presses 'o' + Space
        engine.reset();
        let _ = engine.process_key(&KeyEvent::from_char('o'), Some("niha"));
        let a3 = engine.process_key(
            &KeyEvent::special(keysym::SPACE, KeyModifiers::none()),
            Some("nihao"),
        );
        match a3 {
            EngineAction::Commit {
                text,
                delete_before_chars,
                ..
            } => {
                assert_eq!(text, "你好");
                assert_eq!(delete_before_chars, 5);
            }
            other => panic!("expected full-word rehydrated commit, got {other:?}"),
        }

        // Even WITHOUT surrounding text after reset, 1-letter 'e' + Space must NEVER become `额`!
        engine.reset();
        let _ = engine.process_key(&KeyEvent::from_char('e'), None);
        let a4 = engine.process_key(
            &KeyEvent::special(keysym::SPACE, KeyModifiers::none()),
            None,
        );
        assert!(matches!(a4, EngineAction::PassThrough { .. }));
    }

    #[test]
    fn undo_and_flip_alt_backspace_learns_preference() {
        let memory = Arc::new(MemoryStore::open_in_memory().unwrap());
        let mut engine = ZetaEngine::new(
            ZetaConfig::default(),
            Arc::new(MockPinyinEngine::default()),
            memory.clone(),
        );
        engine.set_window(WindowInfo {
            app_class: "firefox".into(),
            app_title: "Slack".into(),
        });

        // Type `he` + Space -> defaults to Chinese `和`
        let _ = engine.process_key(&KeyEvent::from_char('h'), None);
        let _ = engine.process_key(&KeyEvent::from_char('e'), None);
        let commit1 =
            engine.process_key(&KeyEvent::special(keysym::SPACE, KeyModifiers::none()), None);
        match commit1 {
            EngineAction::Commit { text, .. } => assert_eq!(text, "和"),
            other => panic!("expected commit, got {other:?}"),
        }

        // Press Alt+Backspace -> Undo & Flip to `he`
        let undo = engine.process_key(
            &KeyEvent::special(
                keysym::BACKSPACE,
                KeyModifiers {
                    alt: true,
                    ..Default::default()
                },
            ),
            None,
        );
        match undo {
            EngineAction::Commit {
                text,
                delete_before_chars,
                is_undo_flip,
                ..
            } => {
                assert_eq!(text, "he");
                assert_eq!(delete_before_chars, 1);
                assert!(is_undo_flip);
            }
            other => panic!("expected undo commit, got {other:?}"),
        }

        // Next time typing `he` in the same session, respects recent correction!
        let _ = engine.process_key(&KeyEvent::from_char('h'), None);
        let _ = engine.process_key(&KeyEvent::from_char('e'), None);
        let commit2 =
            engine.process_key(&KeyEvent::special(keysym::SPACE, KeyModifiers::none()), None);
        match commit2 {
            EngineAction::Commit { text, .. } => assert_eq!(text, "he"),
            other => panic!("expected remembered commit, got {other:?}"),
        }
    }

    #[test]
    fn implicit_retype_flip_after_manual_backspace() {
        let mut engine = ZetaEngine::new(
            ZetaConfig::default(),
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "telegram-desktop".into(),
            app_title: "Telegram".into(),
        });

        let _ = engine.process_key(&KeyEvent::from_char('h'), None);
        let _ = engine.process_key(&KeyEvent::from_char('e'), None);
        let commit1 =
            engine.process_key(&KeyEvent::special(keysym::SPACE, KeyModifiers::none()), None);
        assert!(matches!(commit1, EngineAction::Commit { ref text, .. } if text == "和"));

        // User deletes `和` manually with Backspace
        let _ = engine.process_key(
            &KeyEvent::special(keysym::BACKSPACE, KeyModifiers::none()),
            None,
        );

        // User immediately retypes `he` -> automatically flips to English `he`
        let _ = engine.process_key(&KeyEvent::from_char('h'), None);
        let _ = engine.process_key(&KeyEvent::from_char('e'), None);
        let commit2 =
            engine.process_key(&KeyEvent::special(keysym::SPACE, KeyModifiers::none()), None);
        assert!(matches!(commit2, EngineAction::Commit { ref text, .. } if text == "he"));
    }
}
