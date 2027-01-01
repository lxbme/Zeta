use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod manual;
pub use manual::{ManualEdit, ManualWord};
use manual::{ManualLearning, ManualTarget};
mod syllable_picker;
use syllable_picker::SyllablePicker;

use crate::config::{InputMode, KeyCombo, ZetaConfig};
use crate::context::{ContextTracker, is_cjk};
use crate::hybrid::{fuse_candidates, fuse_with_search};
use crate::lexicon::EnglishLexicon;
use crate::memory::MemoryStore;
use crate::pinyin::PinyinEngine;
use crate::types::{
    AppCategory, Candidate, CandidateLang, CandidateSource, EngineAction, KeyEvent, LlmTrigger,
    SemanticSuggestion, SemanticTokenRecord, SemanticVerifyTrigger, SubMode, WindowInfo, keysym,
};

const CANDIDATE_PAGE_SIZE: usize = 9;
const SESSION_CORRECTION_TTL_SECS: u64 = 1800;
const MAX_SESSION_CORRECTIONS: usize = 128;
const MAX_SEMANTIC_WINDOW_TOKENS: usize = 10;

#[derive(Debug, Clone, Default)]
struct UndoTarget {
    /// Text preceding the replacement, when the editor supplied a snapshot.
    /// The same word can occur at several positions in one field.
    prefix: Option<String>,
    /// Flip back to the candidate the user actually had, including mixed text.
    previous_choice: Option<usize>,
    backspaces: usize,
}

#[derive(Debug, Clone)]
pub struct LastCommit {
    /// Identity of this exact selection, never inferred from matching text.
    manual_target: ManualTarget,
    undo: UndoTarget,
    pub committed_text: String,
    pub raw_input: String,
    pub chosen_lang: CandidateLang,
    pub alternatives: Vec<Candidate>,
    pub alt_cursor: usize,
    pub app_category: AppCategory,
    pub sub_mode: SubMode,
    /// Only an unmodified default Space confirmation can join the next popup word.
    popup_space: bool,
    pub from_stream_replace: bool,
    pub trailing_punct: Option<char>,
    pub timestamp: Instant,
}

fn without_last_chars(text: &str, count: usize) -> Option<&str> {
    if count == 0 {
        return Some(text);
    }
    let (end, _) = text.char_indices().rev().nth(count - 1)?;
    Some(&text[..end])
}

impl LastCommit {
    fn confirmed_popup_word(&self) -> Option<&str> {
        (self.popup_space
            && self.trailing_punct.is_none()
            && self.chosen_lang == CandidateLang::English
            && self.committed_text == self.raw_input)
            .then_some(self.raw_input.as_str())
    }

    fn matches_caret(&self, event: &KeyEvent, before: Option<&str>, line: &str) -> bool {
        // A partially erased word is useful only for consecutive Backspaces
        // (delete-and-retype learning), never as a replacement target.
        if self.undo.backspaces > 0
            && (event.keyval != keysym::BACKSPACE || event.modifiers != Default::default())
        {
            return false;
        }
        if self.popup_space && self.undo.backspaces == 0 {
            if !line.ends_with(&self.committed_text) {
                return false;
            }
            // If the first snapshot arrived after confirmation, the same
            // word at the end of a different line is not a safe target.
            if self.undo.prefix.is_none()
                && before.is_some_and(|s| s.rsplit('\n').next() != Some(line))
            {
                return false;
            }
        }
        let Some(before) = before else {
            // Clients without surrounding text can still undo within one focus.
            return self.undo.prefix.is_none();
        };
        let Some(visible) = without_last_chars(&self.committed_text, self.undo.backspaces) else {
            return false;
        };
        before.strip_suffix(visible).is_some_and(|prefix| {
            self.undo
                .prefix
                .as_deref()
                .is_none_or(|expected| prefix == expected)
        })
    }
}

#[derive(Default)]
struct DottedPrefix {
    raw: String,
    visible: String,
}

#[derive(Debug, Clone)]
struct DeletedCommit {
    raw_input: String,
    failed_text: String,
    failed_lang: CandidateLang,
    timestamp: Instant,
}

#[derive(Debug, Clone)]
struct SessionCorrection {
    preferred_text: String,
    preferred_lang: CandidateLang,
    assembled: bool,
    in_chinese_prose: bool,
    timestamp: Instant,
}

#[derive(Debug, Clone, Copy)]
struct AdaptedPunctState {
    raw_ascii: char,
    adapted: char,
    timestamp: Instant,
    deleted_at: Option<Instant>,
}

/// Stateful per-session IME engine supporting both:
/// - `InputMode::PreeditPopup`: traditional candidate popup with inline code-expression protection
/// - `InputMode::StreamReplace`: English-default continuous typing with silent L1+L2 tracking,
///   in-place boundary replacement (`Space`/punctuation), visible `Tab` candidate picker,
///   `Alt+Backspace` undo, 30-min session correction memory, and async semantic verification.
pub struct ZetaEngine {
    pub config: ZetaConfig,
    pub ctx: ContextTracker,
    pinyin: Arc<dyn PinyinEngine>,
    lexicon: Arc<EnglishLexicon>,
    memory: Arc<MemoryStore>,

    undo_flip_combo: KeyCombo,
    toggle_lang_combo: KeyCombo,
    commit_raw_combo: KeyCombo,
    toggle_ascii_punct_combo: KeyCombo,
    accept_semantic_combo: KeyCombo,
    /// When toggled on (default `Ctrl+.`), all punctuation passes through as half-width ASCII.
    force_ascii_punct: bool,
    /// Tracks the most recently auto-adapted full-width punctuation so `Backspace` + immediate retype
    /// flips to half-width ASCII instead of trapping the user in a full-width loop.
    last_adapted_punct: Option<AdaptedPunctState>,

    /// Preedit text (used in `PreeditPopup` mode).
    preedit: String,
    /// A letter forwarded in a literal before the editor reported a clear.
    /// During recovery this first letter is already visible outside preedit.
    popup_echo: Option<char>,
    /// Active on-screen ASCII word being silently tracked (used in `StreamReplace` mode).
    stream_word: String,
    spelling: crate::spelling::SpellingSearch,
    /// Only true immediately after a client `reset()` so we rehydrate mid-word resets
    /// (Electron/Wayland) WITHOUT ever gluing a previous line's trailing ASCII word across Return/Commit!
    needs_stream_rehydrate: bool,
    candidates: Vec<Candidate>,
    selected_index: usize,
    revision: u64,
    last_commit_was_chinese: bool,

    last_commit: Option<LastCommit>,
    manual: ManualLearning,
    personal: Option<Arc<zeta_personal::Snapshot>>,
    dotted_prefix: Option<DottedPrefix>,
    /// True when the user opened the post-replace candidate picker via `Tab` in `StreamReplace`.
    stream_picker_active: bool,
    /// Highlighted candidate index inside the open `Tab` picker (browsed without mutating the editor
    /// on every Tab press so cursor/popup never jitter; committed atomically on Space/Return/1-9/next-key).
    stream_picker_cursor: usize,
    /// Separate from the normal word candidates so Escape can restore them unchanged.
    syllable_picker: Option<SyllablePicker>,
    /// When true (`TabPickerLayout::Grid`), `Up`/`Down` navigate by 3-column rows inside the Tab picker.
    tab_picker_grid: bool,
    next_picker_grid: bool,
    recently_deleted: Option<DeletedCommit>,
    /// Session-lived (30m) correction cache so manual homophone fixes (`予以` -> `语义`)
    /// immediately apply for the rest of the session and feed the semantic verifier glossary.
    recent_corrections: HashMap<String, SessionCorrection>,
    /// Sliding window of recently committed tokens on the current line for async semantic checking.
    semantic_window: VecDeque<SemanticTokenRecord>,
    next_token_id: u64,
    /// Pending suggestion produced by the async high-intelligence semantic verifier (`suggest` mode).
    pending_suggestion: Option<SemanticSuggestion>,
    /// True when the active input field carries native OS/toolkit `Password` capability.
    /// Enforces hard L0 pass-through with zero buffering and zero LLM/cloud traffic.
    is_password_field: bool,
    /// Tracks whether `last_commit` came from a semantic fix so `Alt+Backspace` can record `semantic_undos`.
    last_commit_was_semantic_fix: bool,
}

impl ZetaEngine {
    pub fn new(
        config: ZetaConfig,
        pinyin: Arc<dyn PinyinEngine>,
        memory: Arc<MemoryStore>,
    ) -> Self {
        let lexicon = Arc::new(EnglishLexicon::from_config(&config));
        Self::new_with_lexicon(config, pinyin, lexicon, memory)
    }

    pub fn new_with_lexicon(
        config: ZetaConfig,
        pinyin: Arc<dyn PinyinEngine>,
        lexicon: Arc<EnglishLexicon>,
        memory: Arc<MemoryStore>,
    ) -> Self {
        let undo_flip_combo = KeyCombo::parse(&config.shortcuts.undo_flip)
            .unwrap_or_else(|_| KeyCombo::parse("Alt+Backspace").unwrap());
        let toggle_lang_combo = KeyCombo::parse(&config.shortcuts.toggle_candidate_lang)
            .unwrap_or_else(|_| KeyCombo::parse("Tab").unwrap());
        let commit_raw_combo = KeyCombo::parse(&config.shortcuts.commit_raw_english)
            .unwrap_or_else(|_| KeyCombo::parse("Return").unwrap());
        let toggle_ascii_punct_combo = KeyCombo::parse(&config.shortcuts.toggle_ascii_punct)
            .unwrap_or_else(|_| KeyCombo::parse("Ctrl+.").unwrap());
        let accept_semantic_combo = KeyCombo::parse(&config.llm.semantic_verifier.accept_shortcut)
            .unwrap_or_else(|_| KeyCombo::parse("Alt+Return").unwrap());

        Self {
            config,
            ctx: ContextTracker::default(),
            pinyin,
            lexicon,
            memory,
            undo_flip_combo,
            toggle_lang_combo,
            commit_raw_combo,
            toggle_ascii_punct_combo,
            accept_semantic_combo,
            force_ascii_punct: false,
            last_adapted_punct: None,
            preedit: String::new(),
            popup_echo: None,
            stream_word: String::new(),
            spelling: Default::default(),
            needs_stream_rehydrate: false,
            candidates: Vec::new(),
            selected_index: 0,
            revision: 0,
            last_commit_was_chinese: false,
            last_commit: None,
            manual: ManualLearning::default(),
            personal: None,
            dotted_prefix: None,
            stream_picker_active: false,
            stream_picker_cursor: 0,
            syllable_picker: None,
            tab_picker_grid: false,
            next_picker_grid: false,
            recently_deleted: None,
            recent_corrections: HashMap::new(),
            semantic_window: VecDeque::new(),
            next_token_id: 1,
            pending_suggestion: None,
            is_password_field: false,
            last_commit_was_semantic_fix: false,
        }
    }

    /// Atomically applies hot-reloaded configuration and user lexicon without losing
    /// active typing state or 30-minute session correction memory.
    pub fn apply_hot_reload(&mut self, config: ZetaConfig, lexicon: Arc<EnglishLexicon>) {
        if let Ok(c) = KeyCombo::parse(&config.shortcuts.undo_flip) {
            self.undo_flip_combo = c;
        }
        if let Ok(c) = KeyCombo::parse(&config.shortcuts.toggle_candidate_lang) {
            self.toggle_lang_combo = c;
        }
        if let Ok(c) = KeyCombo::parse(&config.shortcuts.commit_raw_english) {
            self.commit_raw_combo = c;
        }
        if let Ok(c) = KeyCombo::parse(&config.shortcuts.toggle_ascii_punct) {
            self.toggle_ascii_punct_combo = c;
        }
        if let Ok(c) = KeyCombo::parse(&config.llm.semantic_verifier.accept_shortcut) {
            self.accept_semantic_combo = c;
        }
        let win = self.ctx.window.clone();
        self.ctx.set_window(win, &config.context);
        self.config = config;
        self.lexicon = lexicon;
        if !self.config.llm.semantic_verifier.enabled {
            self.pending_suggestion = None;
        }
    }

    /// Hold a read-only personal index while composing. No database I/O on lookup.
    pub fn set_personal_snapshot(&mut self, snapshot: Arc<zeta_personal::Snapshot>) {
        self.personal = Some(snapshot);
    }

    pub fn set_tab_picker_grid(&mut self, grid: bool) {
        self.next_picker_grid = grid;
        if !self.is_stream_picker_active() {
            self.tab_picker_grid = grid;
        }
    }

    /// Match the popup to the actual row stride even during theme reloads.
    pub fn picker_layout(&self) -> Option<crate::TabPickerLayout> {
        self.is_stream_picker_active()
            .then_some(if self.tab_picker_grid {
                crate::TabPickerLayout::Grid
            } else {
                crate::TabPickerLayout::Bar
            })
    }

    pub fn set_password_field(&mut self, is_password: bool) {
        self.is_password_field = is_password;
        if is_password {
            self.manual.pending = None;
            self.dotted_prefix = None;
            self.clear_active_composition();
            self.semantic_window.clear();
            self.pending_suggestion = None;
            self.last_commit = None;
            self.ctx.line_buf.reset_all();
        }
    }

    pub fn is_password_field(&self) -> bool {
        self.is_password_field
    }

    pub fn last_commit_was_semantic_fix(&self) -> bool {
        self.last_commit_was_semantic_fix
    }

    pub fn is_stream_picker_active(&self) -> bool {
        self.stream_picker_active || (self.syllable_picker.is_some() && self.preedit.is_empty())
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
        // FocusIn can refer to a different field with identical window metadata.
        self.reset();
        self.needs_stream_rehydrate = false;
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
        self.manual.pending = None;
        self.dotted_prefix = None;
        self.clear_active_composition();
        self.needs_stream_rehydrate = true;
        self.last_commit_was_chinese = false;
        self.last_adapted_punct = None;
        self.last_commit = None;
        self.last_commit_was_semantic_fix = false;
        self.pending_suggestion = None;
        self.semantic_window.clear();
        self.recently_deleted = None;
    }

    /// Mark an external insertion without feeding the transcript to the pinyin engine.
    pub fn voice_committed(&mut self) {
        self.reset();
        self.needs_stream_rehydrate = false;
        self.ctx.observe_cursor_jump();
        self.bump_revision();
    }

    pub fn is_force_ascii_punct(&self) -> bool {
        self.force_ascii_punct
    }

    fn clear_active_composition(&mut self) {
        self.syllable_picker = None;
        self.spelling.reset();
        self.preedit.clear();
        self.popup_echo = None;
        self.stream_word.clear();
        self.candidates.clear();
        self.selected_index = 0;
        self.stream_picker_active = false;
    }

    pub fn pending_suggestion(&self) -> Option<&SemanticSuggestion> {
        self.pending_suggestion.as_ref()
    }

    /// Processes a single key event synchronously (L0 + L1).
    pub fn process_key(
        &mut self,
        event: &KeyEvent,
        surrounding_before: Option<&str>,
    ) -> EngineAction {
        let echoed = self.resume_popup_word(event, surrounding_before);
        let mut action = self.handle_key(event, surrounding_before);
        if echoed {
            match &mut action {
                EngineAction::UpdatePreedit {
                    preedit, cursor, ..
                } if !preedit.is_empty() => {
                    preedit.remove(0);
                    *cursor = cursor.saturating_sub(1);
                }
                EngineAction::Commit {
                    text,
                    delete_before_chars,
                    ..
                } if !text.is_empty() => {
                    *delete_before_chars += 1;
                }
                _ => {}
            }
        }
        // Bind the new target to the actual edit, including popup selections,
        // stream replacements and subsequent flips. A hint-only Commit edits nothing.
        if let EngineAction::Commit {
            text,
            delete_before_chars,
            ..
        } = &action
            && !text.is_empty()
            && let Some(last) = &mut self.last_commit
            && let Some(before) = surrounding_before
        {
            if let Some(prefix) = without_last_chars(before, *delete_before_chars) {
                // A popup edit can also insert a separator or repair the
                // preceding word. Undo still targets just the new candidate.
                let leading = text.strip_suffix(&last.committed_text).unwrap_or_default();
                last.undo.prefix = Some(format!("{prefix}{leading}"));
            } else {
                self.last_commit = None;
            }
        }
        action
    }

    fn resume_popup_word(&mut self, event: &KeyEvent, before: Option<&str>) -> bool {
        let Some(first) = self.popup_echo else {
            return false;
        };
        if keysym::is_modifier(event.keyval) {
            return false;
        }
        // Only reclaim a letter we just forwarded, while it remains the
        // entire, verified prefix. Never infer a word from pasted text.
        if !before.is_some_and(|s| s.len() == 1 && s.starts_with(first)) {
            self.popup_echo = None;
            if !self.preedit.is_empty() {
                self.clear_active_composition();
            }
            return false;
        }
        if self.preedit.is_empty() {
            if event.modifiers.has_non_shift()
                || !event
                    .as_ascii_char()
                    .is_some_and(|c| c.is_ascii_alphabetic())
            {
                self.popup_echo = None;
                return false;
            }
            self.ctx.reconcile_surrounding(Some(""));
            self.last_commit = None;
            self.dotted_prefix = None;
            self.semantic_window.clear();
            self.preedit.push(first);
        }
        true
    }

    fn handle_key(&mut self, event: &KeyEvent, surrounding_before: Option<&str>) -> EngineAction {
        if !self.is_stream_picker_active() {
            self.tab_picker_grid = self.next_picker_grid;
        }
        self.manual.pending = None;
        // Hard L0 privacy bypass for OS/toolkit-flagged password input fields:
        // never buffer keystrokes, never trigger L1/L2/semantic LLM, never touch memory.
        if self.is_password_field {
            return EngineAction::PassThrough {
                mode_badge: "隐私直通".to_string(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        }

        // Pure modifier keydowns (Alt_L, Shift_L, Ctrl_L, Super_L) must NEVER cancel
        // pending semantic suggestions, active picker bars, or ongoing composition!
        if keysym::is_modifier(event.keyval) {
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        }

        // Popup preedit is outside the editor prefix. Recheck the previous
        // confirmation even during composition before using it for a repair.
        if let Some(last) = &self.last_commit
            && (self.active_raw().is_empty() || last.popup_space)
            && !last.matches_caret(event, surrounding_before, self.ctx.line_buf.current_line())
        {
            self.last_commit = None;
            self.syllable_picker = None;
            self.stream_picker_active = false;
        }
        if let Some(before) = surrounding_before {
            // Clearing a text view programmatically can leave the old token
            // active until the first key echo in the empty field. Only trim a
            // confirmed suffix, never a lagging echo of the word's beginning.
            if self.preedit.is_empty()
                && before.len() >= 2
                && self.stream_word.len() > before.len()
                && self.stream_word.ends_with(before)
                && !self.stream_word.starts_with(before)
            {
                self.stream_word = before.to_owned();
                self.syllable_picker = None;
                self.candidates.clear();
                self.dotted_prefix = None;
                self.last_commit = None;
                self.last_commit_was_chinese = false;
                self.semantic_window.clear();
                self.ctx.reconcile_surrounding(Some(before));
            }
            // The first fresh snapshot after a clear can arrive mid-word.
            // It contains just the echoed stream keys (nothing for popup).
            // A partial echo of a longer word is not evidence of a clear.
            let cleared = !self.active_raw().is_empty()
                && before == self.stream_word
                && before != self.ctx.line_buf.current_line();
            if cleared {
                self.last_commit = None;
                self.dotted_prefix = None;
                self.semantic_window.clear();
            }
            if self.active_raw().is_empty() || cleared {
                // Some clients echo the previous field for the first key after
                // clearing. Recover the literal prefix once the fresh echo arrives.
                let was_inline = self.ctx.sub_mode == SubMode::InlineCodePassThrough
                    && !before.is_empty()
                    && self.ctx.line_buf.current_line().ends_with(before);
                self.ctx.reconcile_surrounding(Some(before));
                if was_inline
                    && !self.ctx.sub_mode.is_pass_through()
                    && before.bytes().all(|b| b.is_ascii_alphabetic())
                {
                    self.needs_stream_rehydrate = true;
                }
                self.sync_last_commit_lang_from_surrounding(before);
            }
        }

        if self.syllable_picker.is_some()
            && let Some(action) = self.handle_syllable_picker_key(event)
        {
            return action;
        }

        // 0. Accept pending async semantic suggestion (default: Alt+Return)
        if self.pending_suggestion.is_some() && self.accept_semantic_combo.matches(event) {
            self.stream_word.clear();
            self.stream_picker_active = false;
            if let Some(action) = self.accept_pending_suggestion(surrounding_before) {
                return action;
            }
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        }

        // Any other key clears stale semantic suggestion
        if self.pending_suggestion.is_some() {
            self.pending_suggestion = None;
        }

        // 0b. Toggle forced half-width ASCII punctuation mode (default: Ctrl+.)
        if self.toggle_ascii_punct_combo.matches(event) {
            self.force_ascii_punct = !self.force_ascii_punct;
            self.last_adapted_punct = None;
            let hint = if self.force_ascii_punct {
                format!(
                    "半角标点模式 ({})",
                    self.config.shortcuts.toggle_ascii_punct
                )
            } else {
                format!(
                    "智能标点模式 ({})",
                    self.config.shortcuts.toggle_ascii_punct
                )
            };
            if !self.preedit.is_empty() {
                let mut action = self.make_update_action(None);
                if let EngineAction::UpdatePreedit {
                    hint: ref mut h, ..
                } = action
                {
                    *h = Some(hint);
                }
                return action;
            }
            return EngineAction::Commit {
                text: String::new(),
                delete_before_chars: 0,
                mode_badge: self.mode_badge(),
                is_undo_flip: false,
                hint: Some(hint),
                candidates: Vec::new(),
                selected_index: 0,
                semantic_trigger: None,
            };
        }

        // 1. Post-commit Undo & Flip shortcut (default: Alt+Backspace) — works in BOTH modes
        if self.preedit.is_empty() && self.undo_flip_combo.matches(event) {
            if !self.stream_word.is_empty() {
                // The previous commit is no longer immediately before the cursor.
                self.last_commit = None;
            }
            self.stream_word.clear();
            self.stream_picker_active = false;
            if let Some(action) = self.try_undo_and_flip() {
                return action;
            }
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        }

        let ch = event
            .as_ascii_char()
            .filter(|_| !self.stream_picker_active && !event.modifiers.has_non_shift());
        if let Some(ch) = ch {
            if let Some(action) = self.restore_literal(ch, surrounding_before) {
                return action;
            }
        }
        let dotted_label = (ch == Some('.') && !self.active_raw().is_empty())
            .then(|| self.active_raw().to_owned());
        // Backspace inside a label leaves the preceding converted dots intact.
        // restore_literal checks the visible suffix again after the edit.
        if event.keyval != keysym::BACKSPACE
            && !ch.is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            self.dotted_prefix = None;
        }
        let action = match self.effective_input_mode() {
            InputMode::StreamReplace => self.process_key_stream_replace(event, surrounding_before),
            InputMode::PreeditPopup => self.process_key_preedit_popup(event),
        };
        if let (Some(label), EngineAction::Commit { text, .. }) = (dotted_label, &action)
            && text.ends_with('。')
        {
            let mut prefix = self.dotted_prefix.take().unwrap_or_default();
            let line = self.ctx.line_buf.current_line();
            if !line
                .strip_suffix(text)
                .is_some_and(|s| s.ends_with(&prefix.visible))
            {
                prefix = DottedPrefix::default();
            }
            prefix.raw.push_str(&label);
            prefix.raw.push('.');
            prefix.visible.push_str(text);
            if prefix.raw.len() <= 64 {
                self.dotted_prefix = Some(prefix);
            }
        }
        action
    }

    /// A period can end a sentence or separate labels in a domain or mailbox.
    /// Only roll back conversions that are still immediately before the cursor.
    fn restore_literal(&mut self, ch: char, before: Option<&str>) -> Option<EngineAction> {
        let line = self.ctx.line_buf.current_line();
        let (visible, text) = if let Some(prefix) = &self.dotted_prefix {
            let (_, suffix) = line.rsplit_once(&prefix.visible)?;
            if !suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            {
                return None;
            }
            let label = format!("{suffix}{}", self.preedit);
            let tail = format!("{label}{ch}");
            // Wait for a boundary on ambiguous pinyin prefixes such as me(itian).
            const COMMON_TLDS: &[&str] = &[
                "com", "cn", "net", "org", "io", "tw", "hk", "jp", "co", "dev", "app", "edu",
                "gov", "xyz", "info", "top", "tech", "cloud", "site", "online", "cc", "uk", "test",
            ];
            let domain = COMMON_TLDS.contains(&tail.to_ascii_lowercase().as_str())
                || (matches!(ch, ' ' | '.' | ':' | '?' | '#')
                    && matches!(
                        label.to_ascii_lowercase().as_str(),
                        "ai" | "me" | "de" | "us" | "in"
                    ));
            // A slash right after a Chinese full stop may start a comment.
            // Require a label after the dot before treating it as a path.
            let path = !label.is_empty() && matches!(ch, '/' | '\\');
            if !domain && !path && !matches!(ch, '@' | '+') {
                return None;
            }
            (
                format!("{}{suffix}", prefix.visible),
                format!("{}{tail}", prefix.raw),
            )
        } else {
            // A second word can disambiguate a sentence-initial homophone
            // without changing the default single-word translation of "he".
            let last = self.last_commit.as_ref()?;
            if ch != ' '
                || !last.from_stream_replace
                || last.trailing_punct.is_some()
                || last.chosen_lang != CandidateLang::Chinese
                || last.alt_cursor != 0
                || last.manual_target != ManualTarget::Ordinary
                || self.is_assembled_word(&last.raw_input, &last.committed_text)
            {
                return None;
            }
            let next = self.stream_word.as_str();
            if !self.lexicon.is_english_pair(&last.raw_input, next) {
                return None;
            }
            let visible = format!("{}{}", last.committed_text, self.stream_word);
            if !line.strip_suffix(&visible)?.trim().is_empty() {
                return None;
            }
            (visible, format!("{} {} ", last.raw_input, self.stream_word))
        };
        if before.is_some_and(|s| !s.ends_with(&visible)) {
            return None;
        }
        let delete_before_chars = visible.chars().count();
        self.ctx.observe_backspace(delete_before_chars);
        Some(self.commit_literal(text, delete_before_chars))
    }

    fn commit_literal(&mut self, text: String, delete_before_chars: usize) -> EngineAction {
        self.dotted_prefix = None;
        self.clear_active_composition();
        self.semantic_window.clear();
        self.last_commit = None;
        self.last_adapted_punct = None;
        self.last_commit_was_chinese = false;
        self.ctx.observe_committed(&text);
        self.bump_revision();
        EngineAction::Commit {
            text,
            delete_before_chars,
            mode_badge: self.mode_badge(),
            is_undo_flip: false,
            hint: None,
            candidates: Vec::new(),
            selected_index: 0,
            semantic_trigger: None,
        }
    }

    // Only join a word to a conversion we just made. The active stream word
    // is already in the field, while a popup preedit is outside the prefix.
    fn preceding_chinese(&self, before: Option<&str>) -> Option<&LastCommit> {
        let last = self.last_commit.as_ref()?;
        let prefix = before
            .unwrap_or_else(|| self.ctx.line_buf.current_line())
            .strip_suffix(&self.stream_word)?;
        (last.trailing_punct.is_none()
            && (last.from_stream_replace || last.popup_space)
            && ends_with_cjk(&last.committed_text)
            && prefix.ends_with(&last.committed_text))
        .then_some(last)
    }

    fn mixed_word(&self, before: Option<&str>) -> bool {
        let raw = self.active_raw();
        raw.len() >= 2
            && raw.bytes().all(|b| b.is_ascii_alphabetic())
            && self.preceding_chinese(before).is_some()
            && (self.lexicon.is_strong_tech(raw) || !self.lexicon.is_ambiguous_with_pinyin(raw))
    }

    fn commit_mixed_call(&mut self, ch: char, before: Option<&str>) -> Option<EngineAction> {
        if !matches!(ch, '(' | '[') || self.selected_index != 0 {
            return None;
        }
        let last = self.preceding_chinese(before)?;
        let raw = self.active_raw();
        // A following function call disambiguates a request from the
        // adjective 轻微. Never change a manual choice or a different field.
        let request = ch == '('
            && last.raw_input == "qingwei"
            && last.committed_text == "轻微"
            && last.manual_target == ManualTarget::Ordinary
            && last.alt_cursor == 0
            && last.alternatives.first().is_some_and(|c| {
                c.source == CandidateSource::Rime && c.text == last.committed_text
            })
            && self.ctx.line_before_active(&self.stream_word).trim_start() == "轻微"
            && before.is_none_or(|s| {
                s.strip_suffix(raw).and_then(|s| s.strip_suffix("轻微"))
                    == last.undo.prefix.as_deref()
            });
        if !request && !self.config.lexicon.auto_space_cjk_latin {
            return None;
        }
        let prefix = if request { "请为" } else { "" };
        let space = if self.config.lexicon.auto_space_cjk_latin {
            " "
        } else {
            ""
        };
        let text = format!("{prefix}{space}{raw}{ch}");
        let delete = self.stream_word.len()
            + if request {
                last.committed_text.chars().count()
            } else {
                0
            };
        self.ctx.observe_backspace(delete);
        Some(self.commit_literal(text, delete))
    }

    // =========================================================================
    // Mode A: Stream-and-Replace (English-default continuous typing)
    // =========================================================================

    fn process_key_stream_replace(
        &mut self,
        event: &KeyEvent,
        surrounding_before: Option<&str>,
    ) -> EngineAction {
        // If the post-replace candidate picker is open (triggered via Tab), handle Tab/arrows/- /=/1-9/Space/Return/Esc
        if self.stream_picker_active {
            if let Some(action) = self.handle_stream_picker_key(event) {
                return action;
            }
            // Any printable key while a different candidate is highlighted auto-commits that
            // highlighted candidate together with the new character in ONE atomic replacement!
            self.stream_picker_active = false;
            if !event.modifiers.has_non_shift() {
                if let Some(ch) = event.as_ascii_char() {
                    if let Some(action) = self.commit_stream_picker_and_append_char(ch) {
                        return action;
                    }
                }
            }
        }

        // Rehydrate `stream_word` from `surrounding_before` ONLY after a spurious client `reset()`
        // mid-word (prevents `hello` -> `hell 哦` while never gluing a previous line's English word across Enter!).
        if self.stream_word.is_empty() && self.needs_stream_rehydrate {
            self.needs_stream_rehydrate = false;
            if let Some(before) = surrounding_before
                && !self.ctx.sub_mode.is_pass_through()
            {
                let trailing = extract_trailing_ascii_word(before);
                if !trailing.is_empty() && trailing.len() <= 48 {
                    self.stream_word = trailing.to_string();
                    let _ = self.recompute_stream_word();
                }
            }
        }
        // Ignore Ctrl/Alt/Super chords (clear stream word & stale line/language context for editing shortcuts)
        if event.modifiers.has_non_shift() {
            self.clear_active_composition();
            self.last_adapted_punct = None;
            if is_context_mutating_chord(event) {
                self.ctx.observe_cursor_jump();
                self.last_commit_was_chinese = false;
                self.last_commit = None;
                self.semantic_window.clear();
            }
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        }

        if !self.stream_word.is_empty()
            && let Some(action) = self.try_open_syllable_picker(event)
        {
            return action;
        }

        // Post-replace Tab homophone cycling + visible candidate picker (within cycle window)
        if self.stream_word.is_empty() && self.toggle_lang_combo.matches(event) {
            if let Some(action) = self
                .try_open_committed_picker()
                .or_else(|| self.try_cycle_stream_alternative(1))
            {
                return action;
            }
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        }

        match event.keyval {
            keysym::RETURN => {
                self.clear_active_composition();
                self.ctx.observe_passthrough_char('\n');
                self.last_commit_was_chinese = false;
                self.last_adapted_punct = None;
                self.last_commit = None;
                self.semantic_window.clear();
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                    semantic_trigger: None,
                };
            }
            keysym::ESCAPE => {
                self.clear_active_composition();
                self.last_adapted_punct = None;
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                    semantic_trigger: None,
                };
            }
            keysym::BACKSPACE => {
                self.ctx.observe_backspace(1);
                if !self.stream_word.is_empty() {
                    self.last_adapted_punct = None;
                    self.stream_word.pop();
                    if self.stream_word.is_empty() || self.config.llm.active_profile == "disabled" {
                        self.candidates.clear();
                    } else {
                        let _ = self.recompute_stream_word();
                    }
                } else {
                    self.note_backspace_on_adapted_punct();
                    self.semantic_window.clear();
                    self.track_manual_backspace_retype();
                }
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                    semantic_trigger: None,
                };
            }
            keysym::LEFT
            | keysym::RIGHT
            | keysym::UP
            | keysym::DOWN
            | keysym::HOME
            | keysym::END
            | keysym::PAGE_UP
            | keysym::PAGE_DOWN
            | keysym::DELETE => {
                self.clear_active_composition();
                self.ctx.observe_cursor_jump();
                self.last_commit_was_chinese = false;
                self.last_adapted_punct = None;
                self.last_commit = None;
                self.semantic_window.clear();
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                    semantic_trigger: None,
                };
            }
            keysym::SPACE => {
                self.last_adapted_punct = None;
                if !self.stream_word.is_empty() {
                    return self.finalize_stream_word_on_boundary(None, surrounding_before);
                }
                self.record_trailing_separator(' ');
                self.ctx.observe_passthrough_char(' ');
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                    semantic_trigger: None,
                };
            }
            _ => {}
        }

        let Some(ch) = event.as_ascii_char() else {
            self.clear_active_composition();
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        };

        // Pass-through sub-modes (Code, Terminal, InlineCodeExpr like inside `print("aaa")`)
        if self.ctx.sub_mode.is_pass_through() {
            self.clear_active_composition();
            self.last_commit = None;
            self.semantic_window.clear();
            self.last_adapted_punct = None;
            self.ctx.observe_passthrough_char(ch);
            self.last_commit_was_chinese = false;
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        }

        // Letters & token-internal chars continue tracking `stream_word` while passing straight through!
        if ch.is_ascii_alphanumeric()
            || (!self.stream_word.is_empty() && matches!(ch, '\'' | '_' | '-'))
        {
            self.last_adapted_punct = None;
            self.stream_word.push(ch);
            self.ctx.observe_passthrough_char(ch);
            // Offline streaming shows the ASCII keys directly. Decode once at the
            // boundary instead of running Rime and the mixed DP on every prefix.
            let llm_trigger = if self.config.llm.active_profile == "disabled" {
                self.candidates.clear();
                self.bump_revision();
                None
            } else {
                self.recompute_stream_word()
            };
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger,
                semantic_trigger: None,
            };
        }

        if !self.stream_word.is_empty() && self.candidates.is_empty() {
            self.recompute_stream_word();
        }

        // Code-expression openers immediately following an identifier (e.g. `print(`, `arr[`, `foo.`, `std::`):
        // keep the identifier untouched as English and let `ctx` enter `InlineCodePassThrough`!
        if !self.stream_word.is_empty()
            && is_code_expr_opener(ch, &self.stream_word, &self.candidates, &self.lexicon)
        {
            if let Some(action) = self.commit_mixed_call(ch, surrounding_before) {
                return action;
            }
            self.clear_active_composition();
            self.last_commit = None;
            self.semantic_window.clear();
            self.last_adapted_punct = None;
            self.ctx.observe_passthrough_char(ch);
            self.last_commit_was_chinese = false;
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        }

        // Sentence punctuation after an active stream word -> replace Chinese/mixed + adapt punct
        if !self.stream_word.is_empty() && is_sentence_boundary_punct(ch) {
            return self.finalize_stream_word_on_boundary(Some(ch), surrounding_before);
        }

        // Idle punctuation adaptation (only when preceded by Chinese, with delete-retype & Alt+BS escape hatches)
        self.clear_active_composition();
        if ch.is_ascii_punctuation() {
            return self.handle_idle_punctuation(ch);
        }

        self.last_adapted_punct = None;
        self.last_commit = None;
        self.ctx.observe_passthrough_char(ch);
        EngineAction::PassThrough {
            mode_badge: self.mode_badge(),
            llm_trigger: None,
            semantic_trigger: None,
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
        let mut fusion = fuse_with_search(
            &raw,
            &self.ctx,
            self.pinyin.as_ref(),
            &self.lexicon,
            &self.memory,
            &self.config.lexicon,
            forced_lang,
            &mut self.spelling,
            self.personal.as_deref(),
            None,
        );
        self.apply_deleted_text_demotion(&raw, &mut fusion.candidates);
        let assembled = self.apply_session_correction_boost(&raw, &mut fusion.candidates);
        self.candidates = fusion.candidates;
        self.selected_index = 0;

        if !assembled && fusion.needs_llm && self.config.llm.active_profile != "disabled" {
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

    fn finalize_stream_word_on_boundary(
        &mut self,
        punct: Option<char>,
        surrounding_before: Option<&str>,
    ) -> EngineAction {
        if self.candidates.is_empty() {
            self.recompute_stream_word();
        }
        let mixed = matches!(punct, None | Some(',')) && self.mixed_word(surrounding_before);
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

        // Honor explicit word boundaries after a Chinese conversion without
        // reformatting arbitrary ASCII or address tokens.
        if (raw.len() < 2 && !self.is_assembled_word(&raw, &top.text))
            || (top.lang == CandidateLang::English && top.text == raw)
        {
            let add_space = self.config.lexicon.auto_space_cjk_latin && mixed;
            let boundary_ch = match punct {
                Some(ch) if mixed => self.adapt_punct(ch, false),
                _ => punct.unwrap_or(' '),
            };
            if add_space {
                self.ctx.observe_backspace(raw.len());
                self.ctx.observe_committed(&format!(" {raw}"));
            }
            self.ctx.observe_passthrough_char(boundary_ch);
            self.last_commit_was_chinese = false;
            self.record_semantic_token(
                &raw,
                &raw,
                Some(boundary_ch),
                &alts,
                CandidateLang::English,
            );
            let mut committed_on_screen = if add_space {
                format!(" {raw}")
            } else {
                raw.clone()
            };
            committed_on_screen.push(boundary_ch);
            let replacement = (add_space || boundary_ch != punct.unwrap_or(' '))
                .then(|| (raw.len(), committed_on_screen.clone()));
            // An English pass-through has no Commit action to capture the prefix.
            self.last_commit = Some(LastCommit {
                manual_target: ManualTarget::Ordinary,
                undo: UndoTarget {
                    prefix: surrounding_before
                        .and_then(|s| s.strip_suffix(&raw))
                        .map(str::to_owned),
                    ..Default::default()
                },
                committed_text: committed_on_screen,
                raw_input: raw,
                chosen_lang: CandidateLang::English,
                alternatives: alts,
                alt_cursor: 0,
                app_category: self.ctx.app_category,
                sub_mode: self.ctx.sub_mode,
                popup_space: false,
                from_stream_replace: true,
                trailing_punct: Some(boundary_ch),
                timestamp: Instant::now(),
            });
            self.bump_revision();
            let semantic_trigger = self.build_semantic_trigger();
            if let Some((delete_before_chars, text)) = replacement {
                return EngineAction::Commit {
                    text,
                    delete_before_chars,
                    mode_badge: self.mode_badge(),
                    is_undo_flip: false,
                    hint: None,
                    candidates: Vec::new(),
                    selected_index: 0,
                    semantic_trigger,
                };
            }
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger,
            };
        }

        // Replace the on-screen ASCII `raw` in-place with Chinese / Mixed / Expanded phrase!
        let delete_chars = raw.chars().count();
        self.ctx.observe_backspace(delete_chars);

        let mut committed = top.text.clone();
        let ends_zh = ends_with_cjk(&committed);
        self.last_commit_was_chinese = ends_zh;
        self.ctx.observe_committed(&committed);

        let trailing = if let Some(p) = punct {
            let adapted = self.adapt_punct(p, ends_zh);
            if adapted != p {
                self.record_adapted_punct(p, adapted);
            } else {
                self.last_adapted_punct = None;
            }
            committed.push(adapted);
            self.ctx.observe_passthrough_char(adapted);
            Some(adapted)
        } else {
            self.last_adapted_punct = None;
            None
        };

        let hint = build_stream_hint(&top.text, &alts);
        self.record_semantic_token(&raw, &top.text, trailing, &alts, top.lang);

        self.recently_deleted = None;
        self.stream_picker_active = false;
        self.last_commit_was_semantic_fix = false;
        self.last_commit = Some(LastCommit {
            manual_target: ManualTarget::Ordinary,
            undo: UndoTarget::default(),
            committed_text: committed.clone(),
            raw_input: raw,
            chosen_lang: top.lang,
            alternatives: alts,
            alt_cursor: 0,
            app_category: self.ctx.app_category,
            sub_mode: self.ctx.sub_mode,
            popup_space: false,
            from_stream_replace: true,
            trailing_punct: trailing,
            timestamp: Instant::now(),
        });
        self.bump_revision();
        let semantic_trigger = self.build_semantic_trigger();

        EngineAction::Commit {
            text: committed,
            delete_before_chars: delete_chars,
            mode_badge: self.mode_badge(),
            is_undo_flip: false,
            hint,
            candidates: Vec::new(),
            selected_index: 0,
            semantic_trigger,
        }
    }

    /// In `StreamReplace` mode, pressing `Tab` within `stream_cycle_window_ms` opens the
    /// visible candidate picker and glides the selection highlight smoothly (`UpdatePreedit` only —
    /// zero editor deletion / zero cursor jump / zero popup jitter while browsing!).
    /// The highlighted choice commits atomically on `Space`, `Return`, `1-9`, or when typing the next key.
    fn try_cycle_stream_alternative(&mut self, delta: isize) -> Option<EngineAction> {
        let window = Duration::from_millis(self.config.general.stream_cycle_window_ms);
        let (len, base_idx) = {
            let last = self.last_commit.as_ref()?;
            if !last.from_stream_replace || last.timestamp.elapsed() > window {
                return None;
            }
            if last.alternatives.len() < 2 {
                return None;
            }
            let base = if self.stream_picker_active {
                self.stream_picker_cursor
            } else {
                last.alt_cursor
            };
            (last.alternatives.len(), base)
        };
        let next_idx = ((base_idx as isize + delta).rem_euclid(len as isize)) as usize;
        self.preview_stream_alternative_index(next_idx)
    }

    /// Updates only the visual selection highlight in the post-replace candidate bar without
    /// deleting/re-inserting text in the editor (eliminates cursor & popup jitter on Tab).
    fn preview_stream_alternative_index(&mut self, target_idx: usize) -> Option<EngineAction> {
        let last = self.last_commit.as_mut()?;
        if target_idx >= last.alternatives.len() {
            return None;
        }
        last.timestamp = Instant::now();
        self.stream_picker_active = true;
        self.stream_picker_cursor = target_idx;

        let (page_cands, page_rel_idx, page_num, total_pages) =
            slice_candidate_page(&last.alternatives, target_idx);
        let total_alts = last.alternatives.len();
        let rev = self.bump_revision();

        Some(EngineAction::UpdatePreedit {
            revision: rev,
            composition: None,
            preedit: String::new(),
            cursor: 0,
            candidates: page_cands,
            selected_index: page_rel_idx,
            mode_badge: self.mode_badge(),
            llm_trigger: None,
            hint: Some(format!(
                "[选词 {}/{} · 第{}/{}页] Space/1-9确认 · -/=翻页 · Tab下一个",
                target_idx + 1,
                total_alts,
                page_num,
                total_pages
            )),
        })
    }

    /// When the user pressed `Tab` to highlight another candidate and immediately types a new character
    /// without pressing Space/Return, atomically commit the highlighted candidate + that character.
    fn commit_stream_picker_and_append_char(&mut self, ch: char) -> Option<EngineAction> {
        let target_idx = self.stream_picker_cursor;
        let last = self.last_commit.as_mut()?;
        if target_idx >= last.alternatives.len() || target_idx == last.alt_cursor {
            return None;
        }
        if !ch.is_ascii_alphabetic() {
            return None;
        }

        let prev_committed = last.committed_text.clone();
        let trailing = last.trailing_punct;
        let force_ascii = self.force_ascii_punct;
        let prev_chars = prev_committed.chars().count();
        let next_cand = last.alternatives[target_idx].clone();
        let mut committed_word = next_cand.text.clone();
        let is_zh = ends_with_cjk(&committed_word);
        let new_trailing = match trailing {
            Some(' ') if is_zh => None,
            Some(p) => {
                let normalized = fullwidth_to_ascii_punct(p);
                let adapted = if is_zh && !force_ascii && normalized != ' ' {
                    self.ctx.adapt_punctuation(normalized, true)
                } else {
                    normalized
                };
                committed_word.push(adapted);
                Some(adapted)
            }
            None => None,
        };
        let raw_clone = last.raw_input.clone();

        self.ctx.observe_backspace(prev_chars);
        self.ctx.observe_committed(&committed_word);
        self.ctx.observe_committed(&ch.to_string());
        self.last_commit_was_chinese = ends_with_cjk(&committed_word);

        last.alt_cursor = target_idx;
        last.undo.previous_choice = None;
        last.committed_text = committed_word.clone();
        last.chosen_lang = next_cand.lang;
        last.trailing_punct = new_trailing;
        last.timestamp = Instant::now();

        if let Some(tok) = self.semantic_window.back_mut() {
            if tok.raw_input.eq_ignore_ascii_case(&raw_clone) {
                tok.committed_text = next_cand.text.clone();
                tok.lang = next_cand.lang;
                tok.trailing_punct = new_trailing;
            }
        }
        if !self.stage_manual_edit(None, prev_committed) {
            self.record_session_correction(&raw_clone, &next_cand.text, next_cand.lang);
        }

        // Start tracking the newly typed ASCII letter seamlessly in stream_word
        self.stream_word.clear();
        self.stream_word.push(ch);
        self.bump_revision();

        let mut text_with_ch = committed_word;
        text_with_ch.push(ch);
        Some(EngineAction::Commit {
            text: text_with_ch,
            delete_before_chars: prev_chars,
            mode_badge: self.mode_badge(),
            is_undo_flip: false,
            hint: None,
            candidates: Vec::new(),
            selected_index: 0,
            semantic_trigger: None,
        })
    }

    fn apply_stream_alternative_index(
        &mut self,
        target_idx: usize,
        assembled: bool,
        word: Option<ManualWord>,
    ) -> Option<EngineAction> {
        let last = self.last_commit.as_mut()?;
        if target_idx >= last.alternatives.len() {
            return None;
        }

        let prev_committed = last.committed_text.clone();
        let trailing = last.trailing_punct;
        let force_ascii = self.force_ascii_punct;
        let prev_chars = prev_committed.chars().count();

        let next_cand = last.alternatives[target_idx].clone();
        let mut next_text = next_cand.text.clone();
        let is_zh = ends_with_cjk(&next_text);
        let new_trailing = match trailing {
            Some(' ') if is_zh => None,
            Some(p) => {
                let normalized = fullwidth_to_ascii_punct(p);
                let adapted = if is_zh && !force_ascii && normalized != ' ' {
                    self.ctx.adapt_punctuation(normalized, true)
                } else {
                    normalized
                };
                next_text.push(adapted);
                Some(adapted)
            }
            None => None,
        };

        self.ctx.observe_backspace(prev_chars);
        self.ctx.observe_committed(&next_text);
        self.last_commit_was_chinese = ends_with_cjk(&next_text);

        let raw_clone = last.raw_input.clone();
        last.alt_cursor = target_idx;
        last.undo.previous_choice = None;
        last.committed_text = next_text.clone();
        last.chosen_lang = next_cand.lang;
        last.trailing_punct = new_trailing;
        last.timestamp = Instant::now();

        // Update tail of semantic window & record instant 30-min session correction (`予以` -> `语义`)!
        if let Some(tok) = self.semantic_window.back_mut() {
            if tok.raw_input.eq_ignore_ascii_case(&raw_clone) {
                tok.committed_text = next_cand.text.clone();
                tok.lang = next_cand.lang;
                tok.trailing_punct = new_trailing;
            }
        }
        let managed = self.stage_manual_edit(word, prev_committed);
        if !managed {
            self.remember_session_choice(&raw_clone, &next_cand.text, next_cand.lang, assembled);
        }
        self.stream_picker_active = false;
        self.bump_revision();

        Some(EngineAction::Commit {
            text: next_text,
            delete_before_chars: prev_chars,
            mode_badge: self.mode_badge(),
            is_undo_flip: false,
            hint: (!managed).then(|| format!("已选 {} (本轮已记住)", next_cand.text)),
            candidates: Vec::new(),
            selected_index: 0,
            semantic_trigger: None,
        })
    }

    fn handle_stream_picker_key(&mut self, event: &KeyEvent) -> Option<EngineAction> {
        if event.modifiers.has_non_shift() {
            return None;
        }
        let Some(last) = self.last_commit.as_ref() else {
            return None;
        };
        if last.alternatives.len() < 2 {
            return None;
        }
        let total = last.alternatives.len();
        let cur_idx = self.stream_picker_cursor.min(total - 1);
        let committed_idx = last.alt_cursor;
        let cur_page = cur_idx / CANDIDATE_PAGE_SIZE;

        if self.toggle_lang_combo.matches(event) || event.keyval == keysym::RIGHT {
            return self.try_cycle_stream_alternative(1);
        }
        if event.keyval == keysym::LEFT {
            return self.try_cycle_stream_alternative(-1);
        }
        if !self.tab_picker_grid {
            if event.keyval == keysym::DOWN {
                return self.try_cycle_stream_alternative(1);
            }
            if event.keyval == keysym::UP {
                return self.try_cycle_stream_alternative(-1);
            }
        }
        if let Some(target) = page_or_grid_target(event, total, cur_idx, self.tab_picker_grid) {
            return self.preview_stream_alternative_index(target);
        }
        if matches!(event.keyval, keysym::SPACE | keysym::RETURN | keysym::KP_ENTER) {
            self.stream_picker_active = false;
            if cur_idx != committed_idx {
                return self.apply_stream_alternative_index(cur_idx, false, None);
            }
            return Some(EngineAction::UpdatePreedit {
                revision: self.bump_revision(),
                composition: None,
                preedit: String::new(),
                cursor: 0,
                candidates: Vec::new(),
                selected_index: 0,
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                hint: None,
            });
        }
        if event.keyval == keysym::ESCAPE {
            self.stream_picker_active = false;
            return Some(EngineAction::UpdatePreedit {
                revision: self.bump_revision(),
                composition: None,
                preedit: String::new(),
                cursor: 0,
                candidates: Vec::new(),
                selected_index: 0,
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                hint: None,
            });
        }
        if let Some(ch) = event.as_ascii_char() {
            if ('1'..='9').contains(&ch) {
                let offset = (ch as usize) - ('1' as usize);
                let target = cur_page * CANDIDATE_PAGE_SIZE + offset;
                if target < total {
                    return self.apply_stream_alternative_index(target, false, None);
                }
            }
        }
        None
    }

    // =========================================================================
    // Mode B: PreeditPopup (Traditional candidate popup, with Phase 2.1 fixes)
    // =========================================================================

    fn process_key_preedit_popup(&mut self, event: &KeyEvent) -> EngineAction {
        if !self.preedit.is_empty() {
            return self.handle_composing_key(event);
        }

        if event.modifiers.has_non_shift() {
            self.last_adapted_punct = None;
            if is_context_mutating_chord(event) {
                self.ctx.observe_cursor_jump();
                self.last_commit_was_chinese = false;
                self.last_commit = None;
                self.semantic_window.clear();
            }
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        }

        match event.keyval {
            keysym::RETURN => {
                self.ctx.observe_passthrough_char('\n');
                self.last_commit_was_chinese = false;
                self.last_adapted_punct = None;
                self.last_commit = None;
                self.semantic_window.clear();
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                    semantic_trigger: None,
                };
            }
            keysym::BACKSPACE => {
                self.ctx.observe_backspace(1);
                self.note_backspace_on_adapted_punct();
                self.semantic_window.clear();
                self.track_manual_backspace_retype();
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                    semantic_trigger: None,
                };
            }
            keysym::LEFT
            | keysym::RIGHT
            | keysym::UP
            | keysym::DOWN
            | keysym::HOME
            | keysym::END
            | keysym::PAGE_UP
            | keysym::PAGE_DOWN
            | keysym::DELETE => {
                self.ctx.observe_cursor_jump();
                self.last_commit_was_chinese = false;
                self.last_adapted_punct = None;
                self.last_commit = None;
                self.semantic_window.clear();
                return EngineAction::PassThrough {
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                    semantic_trigger: None,
                };
            }
            _ => {}
        }

        let Some(ch) = event.as_ascii_char() else {
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        };

        if self.ctx.sub_mode.is_pass_through() {
            self.last_adapted_punct = None;
            self.popup_echo = (self.ctx.sub_mode == SubMode::InlineCodePassThrough
                && ch.is_ascii_alphabetic())
            .then_some(ch);
            self.ctx.observe_passthrough_char(ch);
            self.last_commit_was_chinese = false;
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        }

        if ch.is_ascii_alphabetic() {
            self.last_adapted_punct = None;
            self.invalidate_manual_edit();
            self.preedit.push(ch);
            return self.recompute_preedit();
        }

        if ch.is_ascii_punctuation() {
            return self.handle_idle_punctuation(ch);
        }

        self.last_adapted_punct = None;
        self.last_commit = None;
        self.ctx.observe_passthrough_char(ch);
        EngineAction::PassThrough {
            mode_badge: self.mode_badge(),
            llm_trigger: None,
            semantic_trigger: None,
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

        if let Some(action) = self.try_open_syllable_picker(event) {
            return action;
        }

        match event.keyval {
            keysym::ESCAPE => {
                self.clear_active_composition();
                return EngineAction::UpdatePreedit {
                    revision: self.bump_revision(),
                    composition: None,
                    preedit: String::new(),
                    cursor: 0,
                    candidates: Vec::new(),
                    selected_index: 0,
                    mode_badge: self.mode_badge(),
                    llm_trigger: None,
                    hint: None,
                };
            }
            keysym::BACKSPACE => {
                self.preedit.pop();
                if self.preedit.len() <= usize::from(self.popup_echo.is_some()) {
                    self.clear_active_composition();
                    return EngineAction::UpdatePreedit {
                        revision: self.bump_revision(),
                        composition: None,
                        preedit: String::new(),
                        cursor: 0,
                        candidates: Vec::new(),
                        selected_index: 0,
                        mode_badge: self.mode_badge(),
                        llm_trigger: None,
                        hint: None,
                    };
                }
                return self.recompute_preedit();
            }
            keysym::SPACE => return self.confirm_popup_word(None),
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
            keysym::PAGE_DOWN => {
                self.step_candidate_page(1);
                return self.make_update_action(None);
            }
            keysym::PAGE_UP => {
                self.step_candidate_page(-1);
                return self.make_update_action(None);
            }
            _ => {}
        }

        if event.modifiers.has_non_shift() {
            return self.make_update_action(None);
        }

        if let Some(ch) = event.as_ascii_char() {
            // `-` / `=` pagination when candidate pool exceeds 1 page
            if ch == '=' && self.candidates.len() > CANDIDATE_PAGE_SIZE {
                self.step_candidate_page(1);
                return self.make_update_action(None);
            }
            if ch == '-' && self.candidates.len() > CANDIDATE_PAGE_SIZE && self.selected_index >= CANDIDATE_PAGE_SIZE {
                self.step_candidate_page(-1);
                return self.make_update_action(None);
            }

            // A version prefix competes with numeric candidate shortcuts.
            // Resolve it before the digit can select a Rime initial for v.
            if self.selected_index == 0
                && ch.is_ascii_digit()
                && self.preedit.eq_ignore_ascii_case("v")
            {
                return self.commit_popup_literal(ch);
            }

            // Digit 1..=9 selects within the current candidate page — records instant 30m session
            // preference on homophone change (`予以` -> `语义`) without locking SQLite memory.
            if ('1'..='9').contains(&ch) {
                let page_start = (self.selected_index / CANDIDATE_PAGE_SIZE) * CANDIDATE_PAGE_SIZE;
                let idx = page_start + ((ch as usize) - ('1' as usize));
                if idx < self.candidates.len() {
                    self.selected_index = idx;
                    let cross_lang = idx != 0
                        && self
                            .candidates
                            .first()
                            .zip(self.candidates.get(idx))
                            .is_some_and(|(a, b)| a.lang != b.lang);
                    return self.commit_selected_candidate(cross_lang, idx != 0);
                }
            }

            // Continue composing on letters or code-token connectors (`'`, `_`, `-`)
            if ch.is_ascii_alphanumeric() || matches!(ch, '\'' | '_' | '-') {
                self.preedit.push(ch);
                return self.recompute_preedit();
            }

            // A drive letter can have a Chinese initial as its top candidate.
            let drive = ch == ':'
                && self.selected_index == 0
                && self.preedit.len() == 1
                && self.preedit.as_bytes()[0].is_ascii_alphabetic();
            if drive || is_code_expr_opener(ch, &self.preedit, &self.candidates, &self.lexicon) {
                if let Some(action) = self.commit_mixed_call(ch, None) {
                    return action;
                }
                return self.commit_popup_literal(ch);
            }

            if ch.is_ascii_punctuation() {
                return self.confirm_popup_word(Some(ch));
            }
        }

        self.make_update_action(None)
    }

    fn commit_popup_literal(&mut self, ch: char) -> EngineAction {
        let mut text = std::mem::take(&mut self.preedit);
        if self
            .last_commit
            .as_ref()
            .and_then(LastCommit::confirmed_popup_word)
            .is_some()
        {
            text.insert(0, ' ');
        }
        text.push(ch);
        self.commit_literal(text, 0)
    }

    /// Space confirms the highlighted candidate. Defer a separator until
    /// another English word follows. Commands need their spaces immediately,
    /// before a flag, a filename or the next pinyin word.
    fn confirm_popup_word(&mut self, punctuation: Option<char>) -> EngineAction {
        let selected = self.selected_index != 0;
        let literal = !selected
            && self
                .candidates
                .first()
                .is_some_and(|top| top.lang == CandidateLang::English && top.text == self.preedit);
        let mut leading = String::new();
        let mut delete = 0;
        let mut separator = punctuation;
        if literal {
            let line = self.ctx.line_buf.current_line();
            let command = self.lexicon.is_cli_command(&self.preedit)
                && (line.trim().is_empty() || ends_with_cjk(line) || line.ends_with(' '));
            let previous = self.last_commit.as_ref().filter(|last| last.popup_space);
            let mixed = self.mixed_word(None);
            if punctuation.is_none()
                && (command
                    || (mixed && self.lexicon.is_strong_tech(&self.preedit))
                    || previous.is_some_and(|last| last.trailing_punct == Some(' ')))
            {
                separator = Some(' ');
            }
            if let Some(last) = previous {
                if last.chosen_lang == CandidateLang::Chinese
                    && last.trailing_punct.is_none()
                    && last.manual_target == ManualTarget::Ordinary
                    && !self.is_assembled_word(&last.raw_input, &last.committed_text)
                    && line.trim_start() == last.committed_text
                    && self.lexicon.is_english_pair(&last.raw_input, &self.preedit)
                {
                    // As in stream mode, a second word can disambiguate an
                    // initial homophone. The caret check runs on every key.
                    delete = last.committed_text.chars().count();
                    leading = format!("{} ", last.raw_input);
                } else if last.confirmed_popup_word().is_some()
                    || (mixed && self.config.lexicon.auto_space_cjk_latin)
                {
                    leading.push(' ');
                }
            }
        } else if !selected
            && self.config.lexicon.auto_space_cjk_latin
            && self
                .last_commit
                .as_ref()
                .and_then(LastCommit::confirmed_popup_word)
                .is_some()
            && self
                .candidates
                .first()
                .is_some_and(|c| c.text.starts_with(is_cjk))
        {
            leading.push(' ');
        }

        if delete > 0 {
            self.ctx.observe_backspace(delete);
            self.semantic_window.clear();
        }
        if !leading.is_empty() {
            self.ctx.observe_committed(&leading);
        }
        let cross_lang = selected
            && punctuation.is_none()
            && self
                .candidates
                .first()
                .zip(self.candidates.get(self.selected_index))
                .is_some_and(|(a, b)| a.lang != b.lang);
        let mut action = self.commit_selected_candidate(cross_lang, selected);
        if let EngineAction::Commit {
            text,
            delete_before_chars,
            semantic_trigger,
            ..
        } = &mut action
        {
            if let Some(last) = self.last_commit.as_mut() {
                last.popup_space = !selected && punctuation.is_none();
            }
            text.insert_str(0, &leading);
            *delete_before_chars = delete;
            if let Some(ch) = separator {
                let adapted = self.adapt_punct(ch, ends_with_cjk(text));
                if adapted != ch {
                    self.record_adapted_punct(ch, adapted);
                }
                text.push(adapted);
                self.record_trailing_separator(adapted);
                self.ctx.observe_passthrough_char(adapted);
                *semantic_trigger = self.build_semantic_trigger();
            }
        }
        action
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

        let mut fusion = fuse_with_search(
            &raw,
            &self.ctx,
            self.pinyin.as_ref(),
            &self.lexicon,
            &self.memory,
            &self.config.lexicon,
            forced_lang,
            &mut self.spelling,
            self.personal.as_deref(),
            self.last_commit
                .as_ref()
                .and_then(LastCommit::confirmed_popup_word),
        );
        self.apply_deleted_text_demotion(&raw, &mut fusion.candidates);
        let assembled = self.apply_session_correction_boost(&raw, &mut fusion.candidates);
        self.candidates = fusion.candidates;
        self.selected_index = 0;

        let trigger = if !assembled && fusion.needs_llm && self.config.llm.active_profile != "disabled" {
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

    fn commit_selected_candidate(
        &mut self,
        record_memory: bool,
        record_session: bool,
    ) -> EngineAction {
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
        self.finish_commit(
            chosen.text,
            raw,
            chosen.lang,
            alts,
            record_memory,
            record_session,
            false,
        )
    }

    fn commit_explicit_text(
        &mut self,
        text: String,
        lang: CandidateLang,
        record_preference: bool,
    ) -> EngineAction {
        let raw = self.preedit.clone();
        let alts = self.candidates.clone();
        self.finish_commit(
            text,
            raw,
            lang,
            alts,
            record_preference,
            record_preference,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_commit(
        &mut self,
        text: String,
        raw_input: String,
        chosen_lang: CandidateLang,
        alternatives: Vec<Candidate>,
        record_memory: bool,
        record_session: bool,
        from_stream_replace: bool,
    ) -> EngineAction {
        let app_category = self.ctx.app_category;
        let sub_mode = self.ctx.sub_mode;

        if record_memory && !raw_input.is_empty() {
            self.record_gentle_correction(app_category, sub_mode, &raw_input, &text, chosen_lang);
        } else if record_session && !raw_input.is_empty() {
            self.record_session_correction(&raw_input, &text, chosen_lang);
        }

        self.last_commit_was_chinese = ends_with_cjk(&text);
        self.last_adapted_punct = None;
        self.ctx.observe_committed(&text);
        self.recently_deleted = None;

        if !raw_input.is_empty() {
            self.record_semantic_token(&raw_input, &text, None, &alternatives, chosen_lang);
        }

        self.last_commit_was_semantic_fix = false;
        self.last_commit = Some(LastCommit {
            manual_target: ManualTarget::Ordinary,
            undo: UndoTarget::default(),
            committed_text: text.clone(),
            raw_input,
            chosen_lang,
            alternatives,
            alt_cursor: 0,
            app_category,
            sub_mode,
            popup_space: false,
            from_stream_replace,
            trailing_punct: None,
            timestamp: Instant::now(),
        });

        self.clear_active_composition();
        self.bump_revision();
        let semantic_trigger = self.build_semantic_trigger();

        EngineAction::Commit {
            text,
            delete_before_chars: 0,
            mode_badge: self.mode_badge(),
            is_undo_flip: false,
            hint: None,
            candidates: Vec::new(),
            selected_index: 0,
            semantic_trigger,
        }
    }

    // A selection from the personal dictionary must not leave a second
    // preference in legacy corrections or survive Forget in the session cache.
    fn personal_choice(&self, raw: &str, text: &str) -> bool {
        self.personal.as_ref().is_some_and(|snapshot| {
            crate::personal::exact(snapshot, raw, false).iter().any(|c| c.text == text)
        })
    }

    fn record_gentle_correction(
        &mut self,
        app_category: AppCategory,
        sub_mode: SubMode,
        raw_input: &str,
        preferred_text: &str,
        preferred_lang: CandidateLang,
    ) {
        if self.personal_choice(raw_input, preferred_text) {
            return;
        }
        let _ = self.memory.record_correction(
            app_category,
            sub_mode,
            raw_input,
            preferred_text,
            preferred_lang,
        );
        self.record_session_correction(raw_input, preferred_text, preferred_lang);
    }

    fn record_session_correction(
        &mut self,
        raw_input: &str,
        preferred_text: &str,
        preferred_lang: CandidateLang,
    ) {
        self.remember_session_choice(raw_input, preferred_text, preferred_lang, false);
    }

    fn remember_session_choice(
        &mut self,
        raw_input: &str,
        preferred_text: &str,
        preferred_lang: CandidateLang,
        assembled: bool,
    ) {
        if raw_input.is_empty() || preferred_text.is_empty() || self.personal_choice(raw_input, preferred_text) {
            return;
        }
        if preferred_lang == CandidateLang::Chinese {
            self.spelling.learn(raw_input, preferred_text);
        }
        let key = raw_input.to_ascii_lowercase();
        let in_chinese_prose = self.ctx.is_chinese_prose_context_before(preferred_text);
        self.recent_corrections.insert(
            key,
            SessionCorrection {
                preferred_text: preferred_text.to_string(),
                preferred_lang,
                assembled,
                in_chinese_prose,
                timestamp: Instant::now(),
            },
        );
        if self.recent_corrections.len() > MAX_SESSION_CORRECTIONS {
            if let Some(oldest) = self
                .recent_corrections
                .iter()
                .min_by_key(|(_, v)| v.timestamp)
                .map(|(k, _)| k.clone())
            {
                self.recent_corrections.remove(&oldest);
            }
        }
    }

    fn is_assembled_word(&self, raw: &str, text: &str) -> bool {
        self.recent_corrections.get(raw).is_some_and(|sc| {
            sc.assembled && sc.preferred_text == text
                && sc.timestamp.elapsed() <= Duration::from_secs(SESSION_CORRECTION_TTL_SECS)
        })
    }

    /// Returns true for an exact, explicitly assembled choice that needs no LLM reranking.
    fn apply_session_correction_boost(&self, raw: &str, candidates: &mut Vec<Candidate>) -> bool {
        let key = raw.to_ascii_lowercase();
        let Some(sc) = self.recent_corrections.get(&key) else {
            return false;
        };
        if sc.timestamp.elapsed() > Duration::from_secs(SESSION_CORRECTION_TTL_SECS)
            || (sc.assembled && raw != key)
        {
            return false;
        }
        // Context-aware isolation for bilingual-ambiguous words (`make`/`马克`, `mini`/`迷你`, `he`/`和`):
        // An English correction learned on an English/blank line must NOT hijack Chinese prose later.
        let is_bilingual_ambiguous = (self.lexicon.is_ambiguous_with_pinyin(&key)
            || (sc.assembled && self.lexicon.contains(&key)))
            && crate::lexicon::is_valid_full_pinyin_sequence(&key);
        let ctx_conflict = is_bilingual_ambiguous
            && ((sc.preferred_lang == CandidateLang::English
                && self.ctx.is_chinese_prose_context_before(raw)
                && !sc.in_chinese_prose)
                || (sc.preferred_lang == CandidateLang::Chinese
                    && self.ctx.is_english_sentence_context_before(raw)));
        if ctx_conflict {
            if let Some(c) = candidates.iter_mut().find(|c| c.text == sc.preferred_text) {
                c.score += 0.04;
            }
            candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
            return false;
        }

        if sc.assembled {
            // The assembled word may never appear in Rime's phrase results.
            Self::prefer_assembled_word(raw, &sc.preferred_text, candidates);
            return true;
        }
        let top_score = candidates.first().map(|c| c.score).unwrap_or(0.95);
        if let Some(c) = candidates.iter_mut().find(|c| c.text == sc.preferred_text) {
            c.score = (c.score + 0.16).max(top_score + 0.08).max(1.06);
            c.comment = Some("本轮偏好".to_string());
        } else if let Some(c) = candidates.iter_mut().find(|c| c.lang == sc.preferred_lang) {
            c.score += 0.10;
        }
        candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
        false
    }

    /// Exports recent session corrections (e.g. `yuyi->语义`) for the semantic verifier glossary.
    pub fn recent_glossary(&self, limit: usize) -> Vec<String> {
        let ttl = Duration::from_secs(SESSION_CORRECTION_TTL_SECS);
        let mut items: Vec<(&String, &SessionCorrection)> = self
            .recent_corrections
            .iter()
            .filter(|(_, sc)| sc.timestamp.elapsed() <= ttl)
            .collect();
        items.sort_by(|a, b| b.1.timestamp.cmp(&a.1.timestamp));
        items
            .into_iter()
            .take(limit)
            .map(|(k, sc)| format!("{k}->{}", sc.preferred_text))
            .collect()
    }

    /// Post-commit Undo & Flip (`Alt+Backspace` by default):
    /// Deletes the just-committed text, switches to the opposite language/alternative using the
    /// preserved raw keystroke sequence, commits replacement, and saves gentle feedback to SQLite.
    fn try_undo_and_flip(&mut self) -> Option<EngineAction> {
        let window = Duration::from_millis(self.config.shortcuts.undo_window_ms);
        let force_ascii = self.force_ascii_punct;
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
            .undo
            .previous_choice
            .and_then(|index| last.alternatives.get(index))
            .or_else(|| {
                last.alternatives
                    .iter()
                    .find(|c| c.text != prev_core && c.lang == opposite)
            })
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
        let is_zh = ends_with_cjk(&new_committed);
        // Adapt punctuation against the replacement, not the old ASCII suffix.
        self.ctx.observe_backspace(delete_chars);
        self.ctx.observe_committed(&new_committed);
        let new_trailing = match trailing {
            Some(' ') if is_zh => None,
            Some(p) => {
                // Re-adapt punctuation to match the new language (e.g. `你好，` -> `nihao,`, `make,` -> `马克，`)
                let normalized = fullwidth_to_ascii_punct(p);
                let adapted = if is_zh && !force_ascii && normalized != ' ' {
                    self.ctx.adapt_punctuation(normalized, true)
                } else {
                    normalized
                };
                new_committed.push(adapted);
                self.ctx.observe_passthrough_char(adapted);
                Some(adapted)
            }
            None => None,
        };
        last.trailing_punct = new_trailing;

        self.last_commit_was_chinese = ends_with_cjk(&new_committed);
        self.last_adapted_punct = None;

        let raw_clone = last.raw_input.clone();
        let app_cat = last.app_category;
        let sub_m = last.sub_mode;

        last.popup_space = false;
        last.committed_text = new_committed.clone();
        last.chosen_lang = replacement.lang;
        last.undo.previous_choice = last.alternatives.iter().position(|c| c.text == prev_core);
        last.alt_cursor = last
            .alternatives
            .iter()
            .position(|c| c.text == replacement.text)
            .unwrap_or(0);
        last.timestamp = Instant::now();

        if let Some(tok) = self.semantic_window.back_mut() {
            if tok.raw_input.eq_ignore_ascii_case(&raw_clone) {
                tok.committed_text = replacement.text.clone();
                tok.lang = replacement.lang;
                tok.trailing_punct = new_trailing;
            }
        }

        let is_single_punct = raw_clone.len() == 1
            && raw_clone.chars().all(|c| c.is_ascii_punctuation());
        if !is_single_punct && !self.stage_manual_edit(None, prev_text) {
            self.record_gentle_correction(
                app_cat,
                sub_m,
                &raw_clone,
                &replacement.text,
                replacement.lang,
            );
        }

        Some(EngineAction::Commit {
            text: new_committed,
            delete_before_chars: delete_chars,
            mode_badge: self.mode_badge(),
            is_undo_flip: true,
            hint: Some(format!("已切换 → {}", replacement.text)),
            candidates: Vec::new(),
            selected_index: 0,
            semantic_trigger: None,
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

    fn step_candidate_page(&mut self, delta_pages: isize) {
        if self.candidates.is_empty() {
            return;
        }
        let total_pages = self.candidates.len().div_ceil(CANDIDATE_PAGE_SIZE);
        let cur_page = self.selected_index / CANDIDATE_PAGE_SIZE;
        let next_page = (cur_page as isize + delta_pages).clamp(0, total_pages as isize - 1) as usize;
        self.selected_index = (next_page * CANDIDATE_PAGE_SIZE).min(self.candidates.len() - 1);
    }

    fn track_manual_backspace_retype(&mut self) {
        self.invalidate_manual_edit();
        let Some(ref mut last) = self.last_commit else {
            return;
        };
        if last.timestamp.elapsed() > Duration::from_secs(6) {
            self.last_commit = None;
            return;
        }
        last.undo.backspaces += 1;
        if last.undo.backspaces >= last.committed_text.chars().count() {
            let core_text = if let Some(p) = last.trailing_punct {
                last.committed_text
                    .strip_suffix(p)
                    .unwrap_or(&last.committed_text)
                    .to_string()
            } else {
                last.committed_text.clone()
            };
            self.recently_deleted = Some(DeletedCommit {
                raw_input: last.raw_input.clone(),
                failed_text: core_text,
                failed_lang: last.chosen_lang,
                timestamp: Instant::now(),
            });
            self.last_commit = None;
        }
    }

    /// Only force-flips language on delete+retype when:
    /// - User deleted an unwanted English word (`failed_lang == English`) -> prefer Chinese; OR
    /// - User deleted a Chinese word whose raw input is an ambiguous real English word (e.g. `he`, `ai`, `main`) -> prefer English.
    /// Deleting a pure Chinese pinyin word like `予以` (`yuyi`) does NOT force English — instead
    /// `apply_deleted_text_demotion` demotes `予以` so #2 Chinese (`语义`) rises to #1!
    fn check_retype_forced_lang(&self, raw: &str) -> Option<CandidateLang> {
        let del = self.recently_deleted.as_ref()?;
        if del.timestamp.elapsed() > Duration::from_secs(8) {
            return None;
        }
        if !del.raw_input.eq_ignore_ascii_case(raw) {
            return None;
        }
        match del.failed_lang {
            CandidateLang::English => Some(CandidateLang::Chinese),
            CandidateLang::Chinese | CandidateLang::Mixed => {
                let lower = raw.to_ascii_lowercase();
                if self.lexicon.contains(&lower) {
                    Some(CandidateLang::English)
                } else {
                    None
                }
            }
        }
    }

    fn apply_deleted_text_demotion(&self, raw: &str, candidates: &mut [Candidate]) {
        let Some(del) = self.recently_deleted.as_ref() else {
            return;
        };
        if del.timestamp.elapsed() > Duration::from_secs(8)
            || !del.raw_input.eq_ignore_ascii_case(raw)
        {
            return;
        }
        if del.failed_lang != CandidateLang::English && !self.lexicon.contains(&raw.to_ascii_lowercase()) {
            if let Some(c) = candidates.iter_mut().find(|c| c.text == del.failed_text) {
                c.score = (c.score - 0.40).max(0.01);
            }
            candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
        }
    }

    fn record_semantic_token(
        &mut self,
        raw_input: &str,
        committed_text: &str,
        trailing_punct: Option<char>,
        alternatives: &[Candidate],
        lang: CandidateLang,
    ) {
        if raw_input.len() < 2 || committed_text.is_empty() {
            return;
        }
        // Keep exact personal candidates out of the semantic rewrite pool.
        if self.personal.as_ref().is_some_and(|snapshot| {
            !crate::personal::exact(snapshot, raw_input, false).is_empty()
        }) {
            self.semantic_window.clear();
            self.pending_suggestion = None;
            return;
        }
        let orig_cjk_len = if committed_text.chars().all(is_cjk) {
            committed_text.chars().count()
        } else {
            0
        };
        let mut cands: Vec<String> = Vec::with_capacity(12);
        cands.push(committed_text.to_string());
        for c in alternatives.iter().take(18) {
            if is_emoji_or_symbol_only(&c.text) {
                continue;
            }
            if orig_cjk_len >= 3 && c.text.chars().all(is_cjk) {
                let clen = c.text.chars().count();
                // Exclude truncated prefixes (4->2) or oversized predictive completions (4->7)
                if clen + 1 < orig_cjk_len || clen > orig_cjk_len + 2 {
                    continue;
                }
            }
            if !cands.contains(&c.text) {
                cands.push(c.text.clone());
            }
            if cands.len() >= 12 {
                break;
            }
        }
        if !cands.iter().any(|c| c.eq_ignore_ascii_case(raw_input)) {
            cands.push(raw_input.to_string());
        }

        let id = self.next_token_id;
        self.next_token_id = self.next_token_id.wrapping_add(1).max(1);
        self.semantic_window.push_back(SemanticTokenRecord {
            id,
            raw_input: raw_input.to_string(),
            committed_text: committed_text.to_string(),
            trailing_punct,
            candidates: cands,
            lang,
        });
        while self.semantic_window.len() > MAX_SEMANTIC_WINDOW_TOKENS {
            self.semantic_window.pop_front();
        }
    }

    fn build_semantic_trigger(&self) -> Option<SemanticVerifyTrigger> {
        let sv = &self.config.llm.semantic_verifier;
        if !sv.enabled || sv.profile == "disabled" || self.ctx.sub_mode.is_pass_through()
            || self.semantic_window.back().is_some_and(|token| {
                self.is_assembled_word(&token.raw_input, &token.committed_text)
            })
        {
            return None;
        }
        let max_edit = sv.max_editable_tokens.clamp(1, 5);
        let tail: Vec<SemanticTokenRecord> = self
            .semantic_window
            .iter()
            .rev()
            .take(max_edit)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if tail.is_empty() || !tail.iter().any(|t| t.candidates.len() >= 2) {
            return None;
        }
        let window_text = self.ctx.line_buf.prefix_context(sv.window_chars.max(60));
        if window_text.chars().count() < 4 {
            return None;
        }
        Some(SemanticVerifyTrigger {
            revision: self.revision,
            window_text,
            glossary: self.recent_glossary(12),
            editable_tokens: tail,
            app_class: self.ctx.window.app_class.clone(),
            app_category: self.ctx.app_category,
            sub_mode: self.ctx.sub_mode,
        })
    }

    /// Validates an asynchronous semantic verifier output (`token_id`, `replacement`) against the
    /// current revision and constrained candidate pool, staging a `SemanticSuggestion` ready for
    /// one-key acceptance (`Alt+Return`) or immediate `AutoApply`.
    pub fn prepare_semantic_suggestion(
        &mut self,
        revision: u64,
        token_id: u64,
        replacement: String,
    ) -> Option<SemanticSuggestion> {
        if revision != self.revision || !self.active_raw().is_empty() {
            return None;
        }
        let clean = replacement.trim().to_string();
        if clean.is_empty() {
            return None;
        }
        let pos = self.semantic_window.iter().position(|t| t.id == token_id)?;
        let target = &self.semantic_window[pos];
        if self.syllable_picker.is_some()
            || self.is_assembled_word(&target.raw_input, &target.committed_text)
            || target.committed_text == clean
            || !target.candidates.iter().any(|c| c == &clean)
        {
            return None;
        }
        // Hard safety guard: never allow pure-CJK length collapse (e.g. `一键撤回` -> `一键`)
        // or runaway autocomplete expansion (e.g. `使用方法` -> `使用方法很简单`).
        if !target.committed_text.is_empty()
            && target.committed_text.chars().all(is_cjk)
            && clean.chars().all(is_cjk)
        {
            let orig_len = target.committed_text.chars().count();
            let new_len = clean.chars().count();
            if orig_len >= 3 && (new_len + 1 < orig_len || new_len > orig_len + 2) {
                return None;
            }
        }

        // Compute exact suffix from `pos` through the end of `semantic_window`
        let mut expected_suffix = String::new();
        let mut full_replacement = String::new();
        for (i, tok) in self.semantic_window.iter().enumerate().skip(pos) {
            expected_suffix.push_str(&tok.committed_text);
            if i == pos {
                full_replacement.push_str(&clean);
            } else {
                full_replacement.push_str(&tok.committed_text);
            }
            if let Some(p) = tok.trailing_punct {
                expected_suffix.push(p);
                full_replacement.push(p);
            }
        }
        let delete_before_chars = expected_suffix.chars().count();
        if delete_before_chars == 0 || delete_before_chars > 24 {
            return None;
        }

        let accept_key = &self.config.llm.semantic_verifier.accept_shortcut;
        let suggestion = SemanticSuggestion {
            revision,
            token_id,
            original_text: target.committed_text.clone(),
            replacement_text: clean.clone(),
            raw_input: target.raw_input.clone(),
            delete_before_chars,
            expected_suffix,
            full_replacement,
            hint: format!(
                "语义建议: {} → {} ({} 采纳)",
                target.committed_text, clean, accept_key
            ),
        };
        self.pending_suggestion = Some(suggestion.clone());
        Some(suggestion)
    }

    /// Applies the currently staged `SemanticSuggestion` (via `Alt+Return` in `Suggest` mode or
    /// automatically in `AutoApply` mode), verifying `surrounding_before` when available and
    /// immediately teaching the 30-min session correction cache (`raw -> replacement`).
    pub fn accept_pending_suggestion(
        &mut self,
        _surrounding_before: Option<&str>,
    ) -> Option<EngineAction> {
        let sugg = self.pending_suggestion.take()?;
        if sugg.revision != self.revision || !self.active_raw().is_empty() {
            return None;
        }
        // NOTE: Do NOT reject explicit user `Alt+Return` when `surrounding_before` lags behind
        // (Chromium/Electron `zwp_text_input_v3` often reports stale surrounding_text after
        // virtual-keyboard replacements). `sugg.revision == self.revision` already guarantees
        // zero keystrokes have occurred since the suggestion was generated.

        let new_lang = if sugg.replacement_text.chars().any(is_cjk) {
            if sugg.replacement_text.bytes().any(|b| b.is_ascii_alphabetic()) {
                CandidateLang::Mixed
            } else {
                CandidateLang::Chinese
            }
        } else {
            CandidateLang::English
        };

        // Update semantic window record in place
        if let Some(tok) = self.semantic_window.iter_mut().find(|t| t.id == sugg.token_id) {
            tok.committed_text = sugg.replacement_text.clone();
            tok.lang = new_lang;
        }

        self.ctx.observe_backspace(sugg.delete_before_chars);
        self.ctx.observe_committed(&sugg.full_replacement);
        self.last_commit_was_chinese = ends_with_cjk(&sugg.full_replacement);
        self.record_session_correction(&sugg.raw_input, &sugg.replacement_text, new_lang);

        // Allow Alt+Backspace to immediately revert this semantic fix if desired
        self.last_commit_was_semantic_fix = true;
        self.last_commit = Some(LastCommit {
            manual_target: ManualTarget::Ordinary,
            undo: UndoTarget::default(),
            committed_text: sugg.full_replacement.clone(),
            raw_input: sugg.raw_input.clone(),
            chosen_lang: new_lang,
            alternatives: vec![
                Candidate {
                    text: sugg.full_replacement.clone(),
                    raw_input: sugg.raw_input.clone(),
                    lang: new_lang,
                    score: 1.0,
                    source: CandidateSource::LlmRerank,
                    comment: Some("语义修正".to_string()),
                },
                Candidate {
                    text: sugg.expected_suffix.clone(),
                    raw_input: sugg.raw_input.clone(),
                    lang: new_lang.opposite(),
                    score: 0.9,
                    source: CandidateSource::RawFallback,
                    comment: Some("原文本".to_string()),
                },
            ],
            alt_cursor: 0,
            app_category: self.ctx.app_category,
            sub_mode: self.ctx.sub_mode,
            popup_space: false,
            from_stream_replace: true,
            trailing_punct: None,
            timestamp: Instant::now(),
        });
        self.bump_revision();

        Some(EngineAction::Commit {
            text: sugg.full_replacement,
            delete_before_chars: sugg.delete_before_chars,
            mode_badge: self.mode_badge(),
            is_undo_flip: false,
            hint: Some(format!(
                "已修正: {} → {} (Alt+BS撤回)",
                sugg.original_text, sugg.replacement_text
            )),
            candidates: Vec::new(),
            selected_index: 0,
            semantic_trigger: None,
        })
    }

    /// Applies an asynchronous L2 LLM result if the revision still matches current preedit/stream_word.
    pub fn apply_llm_result(
        &mut self,
        revision: u64,
        chosen_text: String,
        is_rewrite: bool,
    ) -> Option<EngineAction> {
        let active = self.active_raw().to_string();
        if revision != self.revision
            || self.syllable_picker.is_some()
            || self.selected_index != 0
            || active.is_empty()
            || chosen_text.trim().is_empty()
        {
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
            self.candidates.truncate(27);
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

    fn adapt_punct(&self, ch: char, last_commit_was_chinese: bool) -> char {
        if self.force_ascii_punct {
            ch
        } else {
            self.ctx.adapt_punctuation(ch, last_commit_was_chinese)
        }
    }

    fn sync_last_commit_lang_from_surrounding(&mut self, before: &str) {
        if before.is_empty() {
            self.last_commit_was_chinese = false;
            return;
        }
        let last_line = before.rsplit('\n').next().unwrap_or(before);
        self.last_commit_was_chinese = ends_with_cjk(last_line);
    }

    fn record_adapted_punct(&mut self, raw_ascii: char, adapted: char) {
        self.last_adapted_punct = Some(AdaptedPunctState {
            raw_ascii,
            adapted,
            timestamp: Instant::now(),
            deleted_at: None,
        });
    }

    fn note_backspace_on_adapted_punct(&mut self) {
        if let Some(ref mut ap) = self.last_adapted_punct {
            if ap.deleted_at.is_none() && ap.timestamp.elapsed() <= Duration::from_secs(6) {
                ap.deleted_at = Some(Instant::now());
            } else {
                self.last_adapted_punct = None;
            }
        }
    }

    fn consume_retype_ascii_punct(&mut self, ch: char) -> bool {
        let matched = self.last_adapted_punct.is_some_and(|ap| {
            ap.raw_ascii == ch
                && ap.adapted != ch
                && ap
                    .deleted_at
                    .is_some_and(|t| t.elapsed() <= Duration::from_secs(3))
        });
        if matched {
            self.last_adapted_punct = None;
        }
        matched
    }

    // A separator typed just after a commit is part of the suffix that
    // Tab and Undo & Flip replace, just as when it committed the word.
    fn record_trailing_separator(&mut self, ch: char) {
        let Some(last) = &mut self.last_commit else { return };
        if last.trailing_punct.is_some()
            || last.timestamp.elapsed() > Duration::from_millis(self.config.shortcuts.undo_window_ms)
            || !self.ctx.line_buf.current_line().ends_with(&last.committed_text)
        {
            self.last_commit = None;
            return;
        }
        last.committed_text.push(ch);
        last.trailing_punct = Some(ch);
        if let Some(tok) = self.semantic_window.back_mut()
            && tok.raw_input.eq_ignore_ascii_case(&last.raw_input)
            && tok.trailing_punct.is_none()
        {
            tok.trailing_punct = Some(ch);
        }
    }

    fn handle_idle_punctuation(&mut self, ch: char) -> EngineAction {
        self.invalidate_manual_edit();
        // Escape hatch: deleting an auto-adapted full-width punctuation (`。`) and retyping `.`
        // within 3s forces half-width ASCII pass-through so the user is never stuck in a loop.
        if self.consume_retype_ascii_punct(ch) {
            self.last_commit_was_chinese = false;
            self.ctx.observe_passthrough_char(ch);
            return EngineAction::PassThrough {
                mode_badge: self.mode_badge(),
                llm_trigger: None,
                semantic_trigger: None,
            };
        }
        self.last_adapted_punct = None;

        let adapted = self.adapt_punct(ch, self.last_commit_was_chinese);
        if adapted != ch {
            let s = adapted.to_string();
            let raw_s = ch.to_string();
            self.ctx.observe_committed(&s);
            self.record_adapted_punct(ch, adapted);
            if let Some(last_tok) = self.semantic_window.back_mut() {
                if last_tok.trailing_punct.is_none() {
                    last_tok.trailing_punct = Some(adapted);
                }
            }
            // Populate `last_commit` so `Alt+Backspace` (Undo & Flip) can flip standalone `。` -> `.`
            self.last_commit_was_semantic_fix = false;
            self.last_commit = Some(LastCommit {
                manual_target: ManualTarget::Ordinary,
                undo: UndoTarget::default(),
                committed_text: s.clone(),
                raw_input: raw_s.clone(),
                chosen_lang: CandidateLang::Chinese,
                alternatives: vec![
                    Candidate {
                        text: s.clone(),
                        raw_input: raw_s.clone(),
                        lang: CandidateLang::Chinese,
                        score: 1.0,
                        source: CandidateSource::RawFallback,
                        comment: Some("全角标点".to_string()),
                    },
                    Candidate {
                        text: raw_s.clone(),
                        raw_input: raw_s,
                        lang: CandidateLang::English,
                        score: 0.9,
                        source: CandidateSource::RawFallback,
                        comment: Some("半角标点".to_string()),
                    },
                ],
                alt_cursor: 0,
                app_category: self.ctx.app_category,
                sub_mode: self.ctx.sub_mode,
                popup_space: false,
                from_stream_replace: false,
                trailing_punct: None,
                timestamp: Instant::now(),
            });
            let semantic_trigger = self.build_semantic_trigger();
            return EngineAction::Commit {
                text: s,
                delete_before_chars: 0,
                mode_badge: self.mode_badge(),
                is_undo_flip: false,
                hint: None,
                candidates: Vec::new(),
                selected_index: 0,
                semantic_trigger,
            };
        }

        if ch == '/' {
            self.record_trailing_separator(ch);
        } else {
            // The new literal is outside the undoable suffix, even in a
            // client that never supplies surrounding text.
            self.last_commit = None;
        }
        if matches!(ch, '.' | ':' | '/' | '\\' | '_' | '-') {
            self.last_commit_was_chinese = false;
        }
        self.ctx.observe_passthrough_char(ch);
        EngineAction::PassThrough {
            mode_badge: self.mode_badge(),
            llm_trigger: None,
            semantic_trigger: None,
        }
    }

    fn bump_revision(&mut self) -> u64 {
        self.revision = self.revision.wrapping_add(1);
        self.revision
    }

    fn mode_badge(&self) -> String {
        let punct_suffix = if self.force_ascii_punct { "·半" } else { "" };
        match self.effective_input_mode() {
            InputMode::StreamReplace => format!("流·{}{punct_suffix}", self.ctx.sub_mode.badge()),
            InputMode::PreeditPopup => format!("{}{punct_suffix}", self.ctx.sub_mode.badge()),
        }
    }

    fn make_update_action(&self, llm_trigger: Option<LlmTrigger>) -> EngineAction {
        // Stream scores stay hidden when leaving the character picker.
        let visible: &[Candidate] = if self.preedit.is_empty() {
            &[]
        } else {
            &self.candidates
        };
        let (page_cands, page_rel_idx, page_num, total_pages) =
            slice_candidate_page(visible, self.selected_index);
        let hint = if total_pages > 1 {
            Some(format!("第{page_num}/{total_pages}页 (-/=翻页)"))
        } else {
            None
        };
        EngineAction::UpdatePreedit {
            revision: self.revision,
            composition: None,
            preedit: self.preedit.clone(),
            cursor: self.preedit.len(),
            candidates: page_cands,
            selected_index: page_rel_idx,
            mode_badge: self.mode_badge(),
            llm_trigger,
            hint,
        }
    }
}

fn page_or_grid_target(event: &KeyEvent, total: usize, cur_idx: usize, grid: bool) -> Option<usize> {
    let cur_page = cur_idx / CANDIDATE_PAGE_SIZE;
    let total_pages = total.div_ceil(CANDIDATE_PAGE_SIZE);
    // 3×3 grid row navigation for Up/Down when TabPickerLayout::Grid is enabled
    if grid && matches!(event.keyval, keysym::DOWN | keysym::UP) {
        let page_start = cur_page * CANDIDATE_PAGE_SIZE;
        let page_end = (page_start + CANDIDATE_PAGE_SIZE).min(total);
        let page_len = page_end - page_start;
        let cols = page_len.clamp(1, 3);
        let rel = cur_idx - page_start;
        let row = rel / cols;
        let col = rel % cols;
        let num_rows = page_len.div_ceil(cols);

        let target_idx = if event.keyval == keysym::DOWN {
            if total_pages == 1 && num_rows == 1 {
                (cur_idx + 1) % total
            } else if row + 1 < num_rows {
                (page_start + (row + 1) * cols + col).min(page_end - 1)
            } else {
                let next_page = (cur_page + 1) % total_pages;
                let next_start = next_page * CANDIDATE_PAGE_SIZE;
                let next_end = (next_start + CANDIDATE_PAGE_SIZE).min(total);
                (next_start + col).min(next_end - 1)
            }
        } else if total_pages == 1 && num_rows == 1 {
            (cur_idx + total - 1) % total
        } else if row > 0 {
            page_start + (row - 1) * cols + col
        } else {
            let prev_page = if cur_page > 0 {
                cur_page - 1
            } else {
                total_pages - 1
            };
            let prev_start = prev_page * CANDIDATE_PAGE_SIZE;
            let prev_end = (prev_start + CANDIDATE_PAGE_SIZE).min(total);
            let prev_len = prev_end - prev_start;
            let prev_cols = prev_len.clamp(1, 3);
            let last_row_start = prev_start + ((prev_len - 1) / prev_cols) * prev_cols;
            (last_row_start + col).min(prev_end - 1)
        };
        return Some(target_idx);
    }
    if event.keyval == keysym::PAGE_DOWN || event.as_ascii_char() == Some('=') {
        if cur_page + 1 < total_pages {
            let target = ((cur_page + 1) * CANDIDATE_PAGE_SIZE).min(total - 1);
            return Some(target);
        }
        return Some(cur_idx);
    }
    if event.keyval == keysym::PAGE_UP || event.as_ascii_char() == Some('-') {
        if cur_page > 0 {
            let target = (cur_page - 1) * CANDIDATE_PAGE_SIZE;
            return Some(target);
        }
        return Some(cur_idx);
    }
    None
}

fn slice_candidate_page(
    all: &[Candidate],
    selected_index: usize,
) -> (Vec<Candidate>, usize, usize, usize) {
    if all.is_empty() {
        return (Vec::new(), 0, 1, 1);
    }
    let total_pages = all.len().div_ceil(CANDIDATE_PAGE_SIZE);
    let clamped = selected_index.min(all.len() - 1);
    let page = clamped / CANDIDATE_PAGE_SIZE;
    let start = page * CANDIDATE_PAGE_SIZE;
    let end = (start + CANDIDATE_PAGE_SIZE).min(all.len());
    (all[start..end].to_vec(), clamped - start, page + 1, total_pages)
}

/// Checks if `ch` opens an inline code expression immediately after `word`
/// (e.g. `print(`, `arr[`, `foo.`, `std:`, `path/`).
fn is_code_expr_opener(
    ch: char,
    word: &str,
    candidates: &[Candidate],
    lexicon: &EnglishLexicon,
) -> bool {
    if matches!(ch, '@' | '+') {
        return true;
    }
    if !matches!(ch, '(' | '[' | '/' | '\\' | '"') {
        // For `.` and `:`, only treat as code opener when the preceding token is clearly English/code
        if matches!(ch, '.' | ':') {
            let top_is_english = candidates
                .first()
                .is_some_and(|c| c.lang == CandidateLang::English);
            return top_is_english
                && word
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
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
        // Only unambiguous full pinyin can commit on '/'. Rime has Chinese
        // choices even for initials (src/), English (he/she) and bin/.
        '/' => {
            word.len() < 2
                || word == "bin"
                || lexicon.contains(word)
                || !word
                    .split('\'')
                    .all(crate::lexicon::is_valid_full_pinyin_sequence)
                || candidates.first().is_none_or(|c| c.lang != CandidateLang::Chinese)
        }
        '\\' => true,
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

fn is_emoji_or_symbol_only(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| is_cjk(c) || c.is_ascii_alphanumeric())
}

fn ends_with_cjk(s: &str) -> bool {
    s.chars()
        .rev()
        .find(|c| !c.is_whitespace())
        .is_some_and(is_cjk)
}

fn is_context_mutating_chord(event: &KeyEvent) -> bool {
    if matches!(
        event.keyval,
        keysym::BACKSPACE
            | keysym::DELETE
            | keysym::LEFT
            | keysym::RIGHT
            | keysym::UP
            | keysym::DOWN
            | keysym::HOME
            | keysym::END
            | keysym::PAGE_UP
            | keysym::PAGE_DOWN
    ) {
        return true;
    }
    event.modifiers.ctrl
        && event
            .as_ascii_char()
            .map(|c| c.to_ascii_lowercase())
            .is_some_and(|c| matches!(c, 'a' | 'v' | 'x' | 'z' | 'y' | 'w' | 'u' | 'k'))
}

fn is_sentence_boundary_punct(ch: char) -> bool {
    matches!(ch, ',' | '.' | '?' | '!' | ';' | ':' | '/')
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

    fn writing_engine(mode: InputMode) -> ZetaEngine {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = mode;
        static LEXICON: std::sync::LazyLock<Arc<EnglishLexicon>> =
            std::sync::LazyLock::new(|| Arc::new(EnglishLexicon::new_builtin()));
        ZetaEngine::new_with_lexicon(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            LEXICON.clone(),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        )
    }

    fn greeting_in_field(mode: InputMode) -> ZetaEngine {
        let mut engine = writing_engine(mode);
        let mut before = String::from("甲：");
        for ch in "nihao".chars() {
            let action = engine.process_key(&KeyEvent::from_char(ch), Some(&before));
            if matches!(action, EngineAction::PassThrough { .. }) {
                before.push(ch);
            }
        }
        assert!(matches!(
            engine.process_key(&KeyEvent::from_char(' '), Some(&before)),
            EngineAction::Commit { text, .. } if text == "你好"
        ));
        engine
    }

    fn undo_key() -> KeyEvent {
        KeyEvent::special(
            keysym::BACKSPACE,
            KeyModifiers {
                alt: true,
                ..Default::default()
            },
        )
    }

    #[test]
    fn undo_expires_on_reset_or_focus_even_with_identical_window_and_text() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            for reset in [true, false] {
                let mut engine = greeting_in_field(mode);
                if reset {
                    engine.reset();
                } else {
                    engine.set_window(engine.ctx.window.clone());
                }
                assert!(
                    matches!(
                        engine.process_key(&undo_key(), Some("甲：你好")),
                        EngineAction::PassThrough { .. }
                    ),
                    "{mode:?} reset={reset}"
                );
            }
        }
    }

    #[test]
    fn undo_requires_the_original_caret_and_text_before_it() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            for before in [
                Some("甲：你"),
                Some("乙：你好"),
                Some("甲：你好你好"),
                Some(""),
                None,
            ] {
                let mut engine = greeting_in_field(mode);
                for echo in [before, Some("甲：你好")] {
                    assert!(
                        matches!(
                            engine.process_key(&undo_key(), echo),
                            EngineAction::PassThrough { .. }
                        ),
                        "{mode:?} before={before:?} echo={echo:?}"
                    );
                }
                assert!(engine.recent_glossary(1).is_empty());
            }
        }
    }

    #[test]
    fn edits_and_navigation_expire_undo_even_without_surrounding_text() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            for (key, modifiers) in [
                (keysym::BACKSPACE, KeyModifiers::none()),
                ('@' as u32, KeyModifiers::none()),
                (keysym::PAGE_UP, KeyModifiers::none()),
                (keysym::PAGE_DOWN, KeyModifiers::none()),
                (
                    keysym::LEFT,
                    KeyModifiers {
                        alt: true,
                        ..Default::default()
                    },
                ),
                (
                    keysym::UP,
                    KeyModifiers {
                        ctrl: true,
                        ..Default::default()
                    },
                ),
            ] {
                let mut engine = writing_engine(mode);
                assert_eq!(type_str(&mut engine, "nihao "), "你好");
                engine.process_key(&KeyEvent::special(key, modifiers), None);
                assert!(
                    matches!(
                        engine.process_key(&undo_key(), None),
                        EngineAction::PassThrough { .. }
                    ),
                    "{mode:?} key={key}"
                );
            }
        }
    }

    #[test]
    fn changing_the_target_while_browsing_prevents_a_stale_tab_replacement() {
        let mut engine = greeting_in_field(InputMode::StreamReplace);
        let tab = KeyEvent::special(keysym::TAB, KeyModifiers::none());
        assert!(matches!(
            engine.process_key(&tab, Some("甲：你好")),
            EngineAction::UpdatePreedit { .. }
        ));
        assert!(matches!(
            engine.process_key(&KeyEvent::from_char(' '), Some("乙：你好")),
            EngineAction::PassThrough { .. }
        ));
        assert!(!engine.is_stream_picker_active());
    }

    #[test]
    fn repeated_undo_preserves_the_selected_candidate_and_punctuation() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let mut engine = writing_engine(mode);
            assert_eq!(type_str(&mut engine, "ceshi."), "测试。");
            assert!(matches!(
                engine.process_key(&undo_key(), Some("测试。")),
                EngineAction::Commit { text, .. } if text == "ceshi."
            ));
            assert!(matches!(
                engine.process_key(&undo_key(), Some("ceshi.")),
                EngineAction::Commit { text, .. } if text == "测试。"
            ));
        }
        let mut engine = greeting_in_field(InputMode::StreamReplace);
        let tab = KeyEvent::special(keysym::TAB, KeyModifiers::none());
        engine.process_key(&tab, Some("甲：你好"));
        assert!(matches!(
            engine.process_key(&KeyEvent::from_char(' '), Some("甲：你好")),
            EngineAction::Commit { text, .. } if text == "拟好"
        ));
        assert!(matches!(
            engine.process_key(&undo_key(), Some("甲：拟好")),
            EngineAction::Commit { text, .. } if text == "nihao"
        ));
        assert!(matches!(
            engine.process_key(&undo_key(), Some("甲：nihao")),
            EngineAction::Commit { text, .. } if text == "拟好"
        ));
    }

    #[test]
    fn field_cleared_during_a_numeric_token_discards_the_old_prefix() {
        let mut e = writing_engine(InputMode::StreamReplace);
        type_str(&mut e, "45");
        for (ch, prefix) in [('2', "123.45"), ('0', "2"), ('2', "20"), ('6', "202")] {
            e.process_key(&KeyEvent::from_char(ch), Some(prefix));
        }
        assert_eq!(e.stream_word(), "2026");
        // An ordinary late prefix is not a field clear.
        e.process_key(&KeyEvent::from_char('n'), Some("20"));
        assert_eq!(e.stream_word(), "2026n");
    }

    #[test]
    fn do_not_insert_a_space_if_the_editor_was_cleared() {
        let mut e = writing_engine(InputMode::StreamReplace);
        type_str(&mut e, "nihao ");
        // At the first key the previous text is still echoed. By the time we
        // reach the boundary, the application has reported the cleared field.
        type_str(&mut e, "bug");
        let action = e.process_key(&KeyEvent::from_char(' '), Some("bug"));
        assert!(matches!(action, EngineAction::PassThrough { .. }));
    }

    #[test]
    fn english_after_chinese_respects_auto_spacing_and_short_homophones() {
        let mut e = writing_engine(InputMode::StreamReplace);
        assert_eq!(type_str(&mut e, "nihao bug "), "你好 bug ");
        let mut e = writing_engine(InputMode::StreamReplace);
        e.config.lexicon.auto_space_cjk_latin = false;
        assert_eq!(type_str(&mut e, "nihao bug "), "你好bug ");
        let mut e = writing_engine(InputMode::StreamReplace);
        assert_eq!(type_str(&mut e, "wo he nihao "), "我和你好");
    }

    #[test]
    fn mixed_comments_and_calls_keep_identifier_boundaries() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            for (keys, expected) in [
                ("// dayin count de zhi ", "// 打印 count 的值"),
                ("dayin total de zhi ", "打印 total 的值"),
                ("yong print(\"aaa\") shuchu ", "用 print(\"aaa\") 输出"),
                (
                    "qingwei getUserName() bianxiedanyuanceshi ",
                    "请为 getUserName() 编写单元测试",
                ),
                ("qingwei ", "轻微"),
                ("wo de zhi ", "我的只"),
            ] {
                let mut e = writing_engine(mode);
                assert_eq!(type_str(&mut e, keys), expected, "{mode:?} {keys}");
            }
        }
    }

    #[test]
    fn mixed_hooks_stay_whole_after_pinyin() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            for (keys, expected) in [
                (
                    "bangwoyouhuazhegeuseEffect,bimianchongfuqingqiuAPI ",
                    "帮我优化这个 useEffect，避免重复请求 API",
                ),
                (
                    "bangwoyouhuazhege useEffect,bimianchongfuqingqiu API ",
                    "帮我优化这个 useEffect，避免重复请求 API ",
                ),
                ("shiyonguseMemo ", "使用 useMemo"),
                ("useEffect()", "useEffect()"),
                ("getUserName()", "getUserName()"),
            ] {
                let mut e = writing_engine(mode);
                assert_eq!(type_str(&mut e, keys), expected, "{mode:?} {keys}");
            }
            let mut e = writing_engine(mode);
            e.config.lexicon.auto_space_cjk_latin = false;
            assert_eq!(type_str(&mut e, "yong print()"), "用print()");
        }
    }

    #[test]
    fn code_echoes_do_not_split_a_complete_chinese_reading() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let mut e = writing_engine(mode);
            // A lowercase prefix was echoed while editing a source file.
            e.ctx.session_lexicon.observe_text("xianzaishiji");
            assert_eq!(type_str(&mut e, "xianzaishijian "), "现在时间");
        }
    }

    #[test]
    fn homophones_follow_the_local_context() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let mut e = writing_engine(mode);
            assert_eq!(type_str(&mut e, "xianzai shijian "), "现在时间");
            let mut e = writing_engine(mode);
            e.ctx.observe_committed("点击");
            assert_eq!(type_str(&mut e, "shijian "), "事件");
            let mut e = writing_engine(mode);
            assert_eq!(type_str(&mut e, "wo qingwei print()"), "我轻微 print()");
        }
    }

    #[test]
    fn a_call_cannot_repair_an_unrelated_prefix() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let mut e = writing_engine(mode);
            type_str(&mut e, "qingwei getUserName");
            let (before, echoed) = match mode {
                InputMode::StreamReplace => ("保留轻微getUserName", 11),
                InputMode::PreeditPopup => ("保留轻微", 0),
            };
            let action = e.process_key(&KeyEvent::from_char('('), Some(before));
            if let EngineAction::Commit {
                text,
                delete_before_chars,
                ..
            } = action
            {
                assert!(!text.contains("请为"));
                assert!(delete_before_chars <= echoed);
            }
        }
    }

    #[test]
    fn mixed_ranking_keeps_the_raw_spelling_for_undo() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            for (raw, expected) in [("niahoshijie", "你好世界"), ("xianzaishijian", "现在时间")]
            {
                let mut e = writing_engine(mode);
                let actual = type_str(&mut e, &format!("{raw} "));
                assert_eq!(actual, expected, "{mode:?} {raw}");
                assert!(matches!(
                    e.process_key(&undo_key(), Some(&actual)),
                    EngineAction::Commit { text, delete_before_chars: 4, .. } if text == raw
                ));
            }
        }
    }

    #[test]
    fn slash_after_committed_chinese_keeps_composing() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let mut e = writing_engine(mode);
            let line = type_str(&mut e, "zhongwen /yingwen /ceshi.");
            assert_eq!(line, "中文/英文/测试。", "{mode:?}");
            // GTK can still report this line when the first '/' of a new
            // comment arrives after a programmatic clear. Never replace it.
            let slash = e.process_key(&KeyEvent::from_char('/'), Some(&line));
            assert!(
                matches!(slash, EngineAction::PassThrough { .. }),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn slash_can_separate_uncommitted_pinyin_words() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let mut e = writing_engine(mode);
            assert_eq!(
                type_str(&mut e, "zhongwen/yingwen "),
                "中文/英文",
                "{mode:?}"
            );
        }
    }

    #[test]
    fn slash_stays_with_the_word_during_undo() {
        let undo = KeyEvent::special(
            keysym::BACKSPACE,
            KeyModifiers { alt: true, ..Default::default() },
        );
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let mut e = writing_engine(mode);
            let field = type_str(&mut e, "nihao /");
            assert!(matches!(
                e.process_key(&undo, Some(&field)),
                EngineAction::Commit { text, delete_before_chars: 3, .. } if text == "nihao/"
            ));
        }
    }

    #[test]
    fn undo_does_not_replace_uncommitted_text_after_slash() {
        let mut e = writing_engine(InputMode::StreamReplace);
        let field = type_str(&mut e, "nihao/ceshi");
        let undo = KeyEvent::special(
            keysym::BACKSPACE,
            KeyModifiers { alt: true, ..Default::default() },
        );
        assert!(matches!(
            e.process_key(&undo, Some(&field)),
            EngineAction::PassThrough { .. }
        ));
    }

    #[test]
    fn popup_preserves_drive_letters_and_versions_before_pinyin() {
        for literal in [
            r"C:\Users\nihao\dayin.txt",
            "d:/nihao/dayin",
            "v1.2.3",
            "V20.12.0",
            "v0.9.1",
            "v1.2.3-rc1",
        ] {
            let mut e = writing_engine(InputMode::PreeditPopup);
            assert_eq!(
                type_str(&mut e, &format!("{literal} ceshi ")),
                format!("{literal} 测试"),
                "{literal}"
            );
        }
        // Rime offers Chinese initials even for single drive letters.
        let mut e = writing_engine(InputMode::PreeditPopup);
        type_str(&mut e, "D");
        e.candidates[0].lang = CandidateLang::Chinese;
        e.candidates[0].text = "的".into();
        assert_eq!(type_str(&mut e, r":\nihao ceshi "), r"D:\nihao 测试");
        let mut e = writing_engine(InputMode::PreeditPopup);
        assert_eq!(type_str(&mut e, "nihao1nihao:"), "你好你好：");
    }

    #[test]
    fn popup_recovers_a_letter_echoed_after_clearing_a_path() {
        for (keys, goal) in [
            ("ceshi ", "测试"),
            ("make test ceshi ", "make test 测试"),
            ("ceshi\n", "ceshi"),
        ] {
            let mut e = writing_engine(InputMode::PreeditPopup);
            let mut text = String::new();
            for (i, ch) in keys.chars().enumerate() {
                let before = if i == 0 { "nihao/" } else { &text };
                let key = if ch == '\n' {
                    KeyEvent::special(keysym::RETURN, KeyModifiers::none())
                } else {
                    KeyEvent::from_char(ch)
                };
                match e.process_key(&key, Some(before)) {
                    EngineAction::PassThrough { .. } => text.push(ch),
                    EngineAction::Commit {
                        text: added,
                        delete_before_chars,
                        ..
                    } => {
                        for _ in 0..delete_before_chars {
                            assert!(text.pop().is_some());
                        }
                        text.push_str(&added);
                    }
                    EngineAction::UpdatePreedit { preedit, .. } if i == 1 => {
                        assert_eq!(preedit, ch.to_string());
                    }
                    _ => {}
                }
            }
            assert_eq!(text, goal);
        }
    }

    #[test]
    fn popup_never_deletes_an_echo_that_is_no_longer_at_the_caret() {
        for before in [None, Some(""), Some("other c")] {
            let mut e = writing_engine(InputMode::PreeditPopup);
            e.process_key(&KeyEvent::from_char('c'), Some("src/"));
            for ch in "eshi".chars() {
                e.process_key(&KeyEvent::from_char(ch), Some("c"));
            }
            assert_eq!(e.preedit(), "ceshi");
            assert!(!matches!(
                e.process_key(&KeyEvent::from_char(' '), before),
                EngineAction::Commit { .. }
            ));
            assert!(e.preedit().is_empty());
        }
    }

    #[test]
    fn fresh_echo_after_clearing_drops_previous_prose_before_a_command() {
        for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
            for (stale, command) in [("旧内容", "make "), ("previous", "git ")] {
                let mut e = writing_engine(mode);
                let mut text = String::new();
                for (i, ch) in command.chars().enumerate() {
                    let before = if i == 0 { stale } else { &text };
                    match e.process_key(&KeyEvent::from_char(ch), Some(before)) {
                        EngineAction::PassThrough { .. } => text.push(ch),
                        EngineAction::Commit {
                            text: added,
                            delete_before_chars,
                            ..
                        } => {
                            assert_eq!(delete_before_chars, 0);
                            text.push_str(&added);
                        }
                        EngineAction::UpdatePreedit { .. } => {}
                    }
                }
                assert_eq!(text, command, "{mode:?}");
            }
        }
    }

    #[test]
    fn popup_preserves_command_words_and_returns_to_pinyin() {
        for (keys, expected) in [
            ("make test ", "make test "),
            ("make clean ceshi ", "make clean 测试"),
            ("make -j4 ceshi ", "make -j4 测试"),
            (
                "git diff -- src/main.rs ceshi ",
                "git diff -- src/main.rs 测试",
            ),
            ("nihao git diff ", "你好 git diff "),
            ("nihao make ", "你好马克"),
        ] {
            assert_eq!(
                type_str(&mut writing_engine(InputMode::PreeditPopup), keys),
                expected,
                "{keys}"
            );
        }
    }

    #[test]
    fn popup_space_confirms_words_and_enter_commits_raw_input() {
        for (keys, expected) in [
            ("he ", "和"),
            ("wo he nihao ", "我和你好"),
            ("hello ", "hello"),
            ("hello world ", "hello world"),
            ("hello   world   ", "hello  world  "),
            ("can you help me ", "can you help me"),
            ("can you help me?", "can you help me?"),
            ("hello world.", "hello world."),
            ("can you make it ", "can you make it"),
            ("he is a developer ", "he is a developer"),
            ("he\n is\n ", "he is "),
            ("nihao\n", "nihao"),
        ] {
            assert_eq!(
                type_str(&mut writing_engine(InputMode::PreeditPopup), keys),
                expected,
                "{keys}"
            );
        }
    }

    #[test]
    fn popup_undo_keeps_the_interword_space() {
        let mut e = writing_engine(InputMode::PreeditPopup);
        let mut text = String::new();
        for ch in "can you ".chars() {
            if let EngineAction::Commit { text: added, .. } =
                e.process_key(&KeyEvent::from_char(ch), Some(&text))
            {
                text.push_str(&added);
            }
        }
        assert_eq!(text, "can you");
        assert!(matches!(
            e.process_key(&undo_key(), Some(&text)),
            EngineAction::Commit { text, delete_before_chars: 3, .. } if text == "有"
        ));
    }

    #[test]
    fn popup_never_rewrites_a_numbered_selection_or_a_stale_prefix() {
        let mut e = writing_engine(InputMode::PreeditPopup);
        assert_eq!(type_str(&mut e, "he1is "), "和is");
        let mut e = writing_engine(InputMode::PreeditPopup);
        for ch in "he ".chars() {
            e.process_key(&KeyEvent::from_char(ch), Some(""));
        }
        for ch in "is".chars() {
            e.process_key(&KeyEvent::from_char(ch), Some("和"));
        }
        assert!(matches!(
            e.process_key(&KeyEvent::from_char(' '), Some("其他和")),
            EngineAction::Commit {
                delete_before_chars: 0,
                ..
            }
        ));
    }

    #[test]
    fn literal_addresses_and_paths_end_at_whitespace() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            for address in [
                "nihao@gmail.com",
                "wo.nihao+dayin@gmail.com",
                "wo.nihao@gmail.com",
                "nihao.123@gmail.com",
                "nihao.xiao.bai@gmail.com",
                "nihao.work@example.org",
                "nihao.com",
                "gmail.com/nihao?wo=dayin#nihao",
                "http://nihao.cn/wo",
                "/nihao",
                "/home/wo/nihao.txt",
                "../nihao/dayin",
                "src/nihao",
                "he/she",
                "name/value",
                "make/nihao",
                "bin/nihao",
                r"C:\Users\nihao\dayin.txt",
                "wo+nihao@googlemail.com",
            ] {
                let mut e = writing_engine(mode);
                let out = type_str(&mut e, &format!("{address} nihao "));
                assert_eq!(out, format!("{address} 你好"), "{mode:?} {address}");
            }
        }
    }

    #[test]
    fn editing_the_local_part_preserves_a_dotted_mailbox() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let mut e = writing_engine(mode);
            let mut out = type_str(&mut e, "wo.xiao.nihaox");
            let action = e.process_key(
                &KeyEvent::special(keysym::BACKSPACE, KeyModifiers::none()),
                Some(&out),
            );
            if matches!(action, EngineAction::PassThrough { .. }) {
                out.pop();
            }
            for ch in "@gmail.com ".chars() {
                match e.process_key(&KeyEvent::from_char(ch), Some(&out)) {
                    EngineAction::PassThrough { .. } => out.push(ch),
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
                    EngineAction::UpdatePreedit { .. } => {}
                }
            }
            assert_eq!(out, "wo.xiao.nihao@gmail.com ");
        }
    }

    #[test]
    fn numeric_host_owns_its_query() {
        let mut e = writing_engine(InputMode::StreamReplace);
        assert_eq!(
            type_str(&mut e, "127.0.0.1:8080?q=nihao "),
            "127.0.0.1:8080?q=nihao "
        );
    }

    #[test]
    fn stream_recovers_first_letter_after_stale_inline_surrounding() {
        let mut e = writing_engine(InputMode::StreamReplace);
        for (ch, prefix) in [('m', "mail.google.com"), ('a', "m")] {
            e.process_key(&KeyEvent::from_char(ch), Some(prefix));
        }
        assert_eq!(e.stream_word(), "ma");
        assert_eq!(type_str(&mut e, "il.google.com "), "il.google.com ");
    }

    #[test]
    fn shorthand_and_near_misses_keep_identifiers_intact() {
        for (raw, goal) in [
            ("jttq ", "今天天气"),
            ("jintain ", "今天"),
            ("nihap ", "你好"),
            ("shuurfa ", "输入法"),
            ("main ", "main "),
            ("GitHub ", "GitHub "),
        ] {
            assert_eq!(
                type_str(&mut writing_engine(InputMode::StreamReplace), raw),
                goal,
                "{raw}"
            );
        }
    }

    #[test]
    fn literal_boundaries_respect_chinese_and_cursor_changes() {
        let mut e = writing_engine(InputMode::StreamReplace);
        assert_eq!(type_str(&mut e, "nihao.nihao."), "你好。你好。");
        let mut e = writing_engine(InputMode::StreamReplace);
        assert_eq!(type_str(&mut e, "nihao.GitHub "), "你好。GitHub ");
        let mut e = writing_engine(InputMode::StreamReplace);
        assert_eq!(type_str(&mut e, "nihao.meitian "), "你好。每天");
        let mut e = writing_engine(InputMode::StreamReplace);
        assert_eq!(type_str(&mut e, "nihao@nihao.com "), "nihao@nihao.com ");
        let mut e = writing_engine(InputMode::StreamReplace);
        type_str(&mut e, "wo.");
        e.process_key(&KeyEvent::from_char('c'), Some("别的内容"));
        assert_eq!(type_str(&mut e, "om "), "om ");
    }

    #[test]
    fn english_phrases_and_technical_mixed_words() {
        for (raw, goal) in [
            ("nihao  open ", "你好 open "),
            ("he is here ", "he is here "),
            ("make sure ", "make sure "),
            ("you are welcome ", "you are welcome "),
            ("you can do it ", "you can do it "),
            ("can you help me ", "can you help me "),
            ("wo he nihao ", "我和你好"),
            ("yongPythonkaifa ", "用 Python 开发"),
            ("shiyongk8s ", "使用 k8s"),
            ("python3peizhi ", "python3 配置"),
            ("shiyongjs ", "使用 js"),
            ("2026nian ", "2026 年"),
            ("10ms ", "10ms "),
            ("xi'an ", "西安"),
            ("don't ", "don't "),
            ("hunshu ", "混输"),
            ("qu chengdu.", "去成都。"),
        ] {
            assert_eq!(
                type_str(&mut writing_engine(InputMode::StreamReplace), raw),
                goal,
                "{raw}"
            );
        }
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

        // Press Tab within cycle window -> opens zero-jitter candidate picker highlighting `拟好`!
        match engine.process_key(&KeyEvent::special(keysym::TAB, KeyModifiers::none()), None) {
            EngineAction::UpdatePreedit {
                candidates,
                selected_index,
                ..
            } => {
                assert_eq!(selected_index, 1);
                assert_eq!(candidates[1].text, "拟好");
            }
            other => panic!("expected zero-jitter Tab preview UpdatePreedit, got {other:?}"),
        }
        // Confirm with Space -> single atomic replacement `你好` -> `拟好`!
        match engine.process_key(&KeyEvent::special(keysym::SPACE, KeyModifiers::none()), None) {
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
            other => panic!("expected Space confirm commit, got {other:?}"),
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
    fn dictation_is_a_boundary_for_pinyin_and_undo() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        type_str(&mut engine, "nihao ");
        engine.voice_committed();
        assert!(engine.last_commit.is_none());
        let action = engine.process_key(
            &KeyEvent::special(keysym::SPACE, KeyModifiers::none()),
            Some("语音结果 nihao"),
        );
        assert!(matches!(action, EngineAction::PassThrough { .. }));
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

    #[test]
    fn phase_a_chat_lowercase_typo_does_not_poison_session_lexicon() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "com.t3tools.T3Code".into(),
            app_title: "Chat".into(),
        });

        // Mistyping lowercase ASCII in chat must NOT enter SessionLexicon as a 0.98 English hotword
        engine.ctx.observe_committed("nihao ");
        assert!(engine.ctx.session_lexicon.lookup("nihao").is_none());
        // Structured identifiers (CamelCase / ALLCAPS / snake_case) are still learned
        engine.ctx.observe_committed("ZetaEngine ");
        assert!(engine.ctx.session_lexicon.lookup("zetaengine").is_some());
    }

    #[test]
    fn phase_a_backspace_retype_pure_chinese_demotes_word_instead_of_forcing_english() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "com.t3tools.T3Code".into(),
            app_title: "Chat".into(),
        });

        let out1 = type_str(&mut engine, "nihao ");
        assert_eq!(out1, "你好");

        // User deletes `你好` manually with 2 backspaces and retypes `nihao`
        let _ = engine.process_key(
            &KeyEvent::special(keysym::BACKSPACE, KeyModifiers::none()),
            None,
        );
        let _ = engine.process_key(
            &KeyEvent::special(keysym::BACKSPACE, KeyModifiers::none()),
            None,
        );
        let out2 = type_str(&mut engine, "nihao ");
        // Must pick #2 Chinese `拟好`, NOT force raw English `nihao`!
        assert_eq!(out2, "拟好");
    }

    #[test]
    fn phase_a_tab_picker_and_session_memory_persist_homophone_choice() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "com.t3tools.T3Code".into(),
            app_title: "Chat".into(),
        });

        let _ = type_str(&mut engine, "nihao ");
        // Press Tab -> opens visible zero-jitter candidate bar highlighting `拟好`
        match engine.process_key(&KeyEvent::special(keysym::TAB, KeyModifiers::none()), None) {
            EngineAction::UpdatePreedit {
                candidates,
                selected_index,
                ..
            } => {
                assert!(
                    candidates.len() >= 2,
                    "Tab in stream mode should open visible candidate picker"
                );
                assert_eq!(selected_index, 1);
                assert_eq!(candidates[1].text, "拟好");
            }
            other => panic!("expected zero-jitter Tab picker UpdatePreedit, got {other:?}"),
        }
        // Confirm with Space -> commits `拟好` and remembers in 30m session memory!
        match engine.process_key(&KeyEvent::special(keysym::SPACE, KeyModifiers::none()), None) {
            EngineAction::Commit { text, .. } => {
                assert_eq!(text, "拟好");
            }
            other => panic!("expected Space confirm commit, got {other:?}"),
        }

        // Next time typing `nihao` in the same session, immediately prefers `拟好`!
        let out2 = type_str(&mut engine, "nihao ");
        assert_eq!(out2, "拟好");
    }

    #[test]
    fn alt_return_accepts_semantic_suggestion_even_with_stale_wayland_surrounding() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        cfg.llm.semantic_verifier.enabled = true;
        cfg.llm.semantic_verifier.profile = "openrouter".into();
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "com.t3tools.T3Code".into(),
            app_title: "Chat".into(),
        });

        let _ = type_str(&mut engine, "nihao ");
        let rev = engine.revision();
        let tok_id = engine.semantic_window.back().unwrap().id;
        let sugg = engine
            .prepare_semantic_suggestion(rev, tok_id, "拟好".into())
            .expect("should prepare semantic suggestion");
        assert_eq!(sugg.replacement_text, "拟好");

        // Simulate Chromium/Electron Wayland reporting stale surrounding_before that does NOT
        // end with "你好" — explicit user Alt+Return MUST still accept!
        let action = engine.process_key(
            &KeyEvent::special(
                keysym::RETURN,
                KeyModifiers {
                    alt: true,
                    ..Default::default()
                },
            ),
            Some("stale_unupdated_chromium_buffer"),
        );
        match action {
            EngineAction::Commit {
                text,
                delete_before_chars,
                ..
            } => {
                assert_eq!(text, "拟好");
                assert_eq!(delete_before_chars, 2);
            }
            other => panic!("expected Alt+Return Commit despite stale surrounding, got {other:?}"),
        }
    }

    #[test]
    fn phase_b_semantic_suggestion_suggest_and_alt_enter_accept() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        cfg.llm.semantic_verifier.enabled = true;
        cfg.llm.semantic_verifier.profile = "openrouter".into();
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "com.t3tools.T3Code".into(),
            app_title: "Chat".into(),
        });

        // Commit `nihao` -> `你好`, then `dayin` -> `打印`
        let _ = type_str(&mut engine, "nihao ");
        let _ = type_str(&mut engine, "dayin ");
        let rev = engine.revision();

        // Verifier suggests changing token #1 (`你好`) -> `拟好` while cursor sits after `打印`
        let sugg = engine
            .prepare_semantic_suggestion(rev, 1, "拟好".into())
            .expect("valid constrained suggestion");
        assert_eq!(sugg.expected_suffix, "你好打印");
        assert_eq!(sugg.full_replacement, "拟好打印");
        assert_eq!(sugg.delete_before_chars, 4);

        // User presses Alt_L down BEFORE Alt+Return (just like real X11/Wayland hardware!)
        let mod_act = engine.process_key(
            &KeyEvent::special(0xffe9, KeyModifiers::none()),
            Some("测试你好打印"),
        );
        assert!(matches!(mod_act, EngineAction::PassThrough { .. }));
        assert!(
            engine.pending_suggestion().is_some(),
            "Alt_L keydown must NOT clear pending semantic suggestion"
        );

        // User presses Alt+Return to accept suggestion
        let accept = engine.process_key(
            &KeyEvent::special(
                keysym::RETURN,
                KeyModifiers {
                    alt: true,
                    ..Default::default()
                },
            ),
            Some("测试你好打印"),
        );
        match accept {
            EngineAction::Commit {
                text,
                delete_before_chars,
                ..
            } => {
                assert_eq!(text, "拟好打印");
                assert_eq!(delete_before_chars, 4);
            }
            other => panic!("expected semantic accept commit, got {other:?}"),
        }

        // Session memory now knows `nihao` -> `拟好`
        assert!(
            engine
                .recent_glossary(5)
                .iter()
                .any(|g| g == "nihao->拟好")
        );
    }

    #[test]
    fn semantic_verifier_rejects_cjk_length_truncation() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        cfg.llm.semantic_verifier.enabled = true;
        cfg.llm.semantic_verifier.profile = "openrouter".into();
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "com.t3tools.T3Code".into(),
            app_title: "Chat".into(),
        });

        // Simulate a 4-char CJK token whose candidate list accidentally contained a 2-char prefix
        engine.semantic_window.push_back(SemanticTokenRecord {
            id: 1,
            raw_input: "yijianchehui".into(),
            committed_text: "意见撤回".into(),
            trailing_punct: None,
            candidates: vec![
                "意见撤回".into(),
                "一键".into(),
                "一键撤回".into(),
                "yijianchehui".into(),
            ],
            lang: CandidateLang::Chinese,
        });
        let rev = engine.revision();

        // Must REJECT 4-char -> 2-char truncation (`意见撤回` -> `一键`)
        assert!(
            engine
                .prepare_semantic_suggestion(rev, 1, "一键".into())
                .is_none(),
            "must reject pure-CJK length truncation"
        );
        // Must ACCEPT full 4-char -> 4-char replacement (`意见撤回` -> `一键撤回`)
        let ok = engine
            .prepare_semantic_suggestion(rev, 1, "一键撤回".into())
            .expect("full-length homophone replacement should be accepted");
        assert_eq!(ok.full_replacement, "一键撤回");
        assert_eq!(ok.delete_before_chars, 4);
    }

    #[test]
    fn password_field_enforces_hard_l0_passthrough_and_zero_buffering() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        cfg.llm.semantic_verifier.enabled = true;
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "firefox".into(),
            app_title: "Login".into(),
        });
        engine.set_password_field(true);

        for ch in "nihao ".chars() {
            let ev = if ch == ' ' {
                KeyEvent::special(keysym::SPACE, KeyModifiers::none())
            } else {
                KeyEvent::from_char(ch)
            };
            match engine.process_key(&ev, Some("secret")) {
                EngineAction::PassThrough {
                    mode_badge,
                    llm_trigger,
                    semantic_trigger,
                } => {
                    assert_eq!(mode_badge, "隐私直通");
                    assert!(llm_trigger.is_none());
                    assert!(semantic_trigger.is_none());
                }
                other => panic!("password field must hard-passthrough, got {other:?}"),
            }
        }
        assert!(engine.active_raw().is_empty());
        assert!(engine.ctx.line_buf.prefix_context(64).is_empty());
    }

    #[test]
    fn hot_reload_updates_mode_without_losing_session_memory() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let mut engine = ZetaEngine::new(
            cfg.clone(),
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "firefox".into(),
            app_title: "Chat".into(),
        });

        let _ = type_str(&mut engine, "nihao ");
        let _ = engine.process_key(&KeyEvent::special(keysym::TAB, KeyModifiers::none()), None);
        let _ = engine.process_key(&KeyEvent::special(keysym::SPACE, KeyModifiers::none()), None);
        assert!(engine.recent_glossary(5).iter().any(|g| g == "nihao->拟好"));

        let mut new_cfg = cfg;
        new_cfg.general.input_mode = InputMode::PreeditPopup;
        let new_lex = Arc::new(EnglishLexicon::from_config(&new_cfg));
        engine.apply_hot_reload(new_cfg, new_lex);

        assert_eq!(engine.effective_input_mode(), InputMode::PreeditPopup);
        assert!(
            engine.recent_glossary(5).iter().any(|g| g == "nihao->拟好"),
            "hot reload must preserve 30m session corrections"
        );
    }

    #[test]
    fn ascii_period_after_pasted_or_existing_english_in_search_bar_never_turns_fullwidth() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let mut cfg = ZetaConfig::default();
            cfg.general.input_mode = mode;
            let mut engine = ZetaEngine::new(
                cfg,
                Arc::new(MockPinyinEngine::default()),
                Arc::new(MemoryStore::open_in_memory().unwrap()),
            );
            engine.set_window(WindowInfo {
                app_class: "firefox".into(),
                app_title: "Chat".into(),
            });

            // 1. User types Chinese first (`last_commit_was_chinese` becomes true)
            let zh = type_str(&mut engine, "nihao ");
            assert_eq!(zh, "你好");

            // 2. User switches to a search bar / pastes `ZetaIME` (Ctrl+A, Ctrl+V) or client fires Reset
            engine.reset();
            let ctrl_v = KeyEvent::special(
                'v' as u32,
                KeyModifiers {
                    ctrl: true,
                    ..Default::default()
                },
            );
            let _ = engine.process_key(&ctrl_v, Some(""));

            // 3. Cursor is now right after existing `ZetaIME`; user types `.app`
            let mut field = String::from("ZetaIME");
            for ch in ".app".chars() {
                let action = engine.process_key(&KeyEvent::from_char(ch), Some(&field));
                match action {
                    EngineAction::PassThrough { .. } => field.push(ch),
                    EngineAction::Commit {
                        text,
                        delete_before_chars,
                        ..
                    } => {
                        for _ in 0..delete_before_chars {
                            field.pop();
                        }
                        field.push_str(&text);
                    }
                    EngineAction::UpdatePreedit { .. } => {
                        panic!("mode {mode:?} should not start Chinese preedit inside `ZetaIME.app` on '{ch}'")
                    }
                }
            }
            assert_eq!(field, "ZetaIME.app", "failed in mode {mode:?}");

            // 4. After switching windows with empty field (no surrounding_text), leading `.env` also stays ASCII
            engine.set_window(WindowInfo {
                app_class: "chromium".into(),
                app_title: "Search".into(),
            });
            let dotfile = type_str(&mut engine, ".env");
            assert_eq!(dotfile, ".env", "leading dotfile failed in mode {mode:?}");
        }
    }

    #[test]
    fn mixed_sentence_and_hyphenated_domain_keep_ascii_period() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "firefox".into(),
            app_title: "Chat".into(),
        });

        // Hyphenated filename / domain followed by `.app` must stay untouched half-width ASCII
        let out_hyphen = type_str(&mut engine, "zeta-ime.app ");
        assert_eq!(out_hyphen, "zeta-ime.app ");

        // Chinese prose followed by an English filename keeps `.app` half-width and returns to Chinese after space
        engine.ctx.line_buf.reset_line();
        let out_mixed = type_str(&mut engine, "nihao ZetaIME.app nihao.");
        assert_eq!(out_mixed, "你好ZetaIME.app 你好。");

        // Unspaced mixed token ending in capitalized English + `.app` (`dakaiVSCode.app`)
        engine.ctx.line_buf.reset_line();
        let out_unspaced = type_str(&mut engine, "dakaiVSCode.app");
        assert!(
            out_unspaced.ends_with("VSCode.app"),
            "expected ASCII `.app` after mixed token ending in English, got `{out_unspaced}`"
        );
    }

    #[test]
    fn backspace_and_retype_period_flips_fullwidth_to_ascii_escape_hatch() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let mut cfg = ZetaConfig::default();
            cfg.general.input_mode = mode;
            let mut engine = ZetaEngine::new(
                cfg,
                Arc::new(MockPinyinEngine::default()),
                Arc::new(MemoryStore::open_in_memory().unwrap()),
            );
            engine.set_window(WindowInfo {
                app_class: "firefox".into(),
                app_title: "Chat".into(),
            });

            // `nihao.` -> `你好。`
            let mut out = type_str(&mut engine, "nihao.");
            assert_eq!(out, "你好。", "initial Chinese period failed in {mode:?}");

            // User hits Backspace to delete `。` and retypes `.` -> must force half-width `.`!
            let bs = engine.process_key(
                &KeyEvent::special(keysym::BACKSPACE, KeyModifiers::none()),
                Some(&out),
            );
            assert!(matches!(bs, EngineAction::PassThrough { .. }));
            out.pop();

            let retry = engine.process_key(&KeyEvent::from_char('.'), Some(&out));
            assert!(
                matches!(retry, EngineAction::PassThrough { .. }),
                "retyping '.' after deleting '。' must pass through as ASCII in {mode:?}, got {retry:?}"
            );
            out.push('.');
            assert_eq!(out, "你好.", "escape hatch failed in {mode:?}");
        }
    }

    #[test]
    fn alt_backspace_flips_standalone_adapted_period_without_polluting_memory() {
        let memory = Arc::new(MemoryStore::open_in_memory().unwrap());
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            memory.clone(),
        );
        engine.set_window(WindowInfo {
            app_class: "firefox".into(),
            app_title: "Chat".into(),
        });

        let mut out = type_str(&mut engine, "nihao ");
        assert_eq!(out, "你好");

        // Standalone idle `.` after Chinese commits `。`
        match engine.process_key(&KeyEvent::from_char('.'), Some(&out)) {
            EngineAction::Commit {
                text,
                delete_before_chars,
                ..
            } => {
                assert_eq!(delete_before_chars, 0);
                assert_eq!(text, "。");
                out.push_str(&text);
            }
            other => panic!("expected full-width period commit, got {other:?}"),
        }
        assert_eq!(out, "你好。");

        // Alt+Backspace flips `。` -> `.` cleanly
        let alt_bs = KeyEvent::special(
            keysym::BACKSPACE,
            KeyModifiers {
                alt: true,
                ..Default::default()
            },
        );
        match engine.process_key(&alt_bs, Some(&out)) {
            EngineAction::Commit {
                text,
                delete_before_chars,
                is_undo_flip,
                ..
            } => {
                assert!(is_undo_flip);
                assert_eq!(delete_before_chars, 1);
                assert_eq!(text, ".");
                out.pop();
                out.push_str(&text);
            }
            other => panic!("expected Alt+Backspace flip to '.', got {other:?}"),
        }
        assert_eq!(out, "你好.");

        // Punctuation flip must NOT pollute SQLite word correction memory
        assert!(memory
            .lookup(AppCategory::ChatWriting, SubMode::BilingualAuto, ".")
            .is_none());
    }

    #[test]
    fn ctrl_dot_toggles_forced_ascii_punctuation_mode() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let mut engine = ZetaEngine::new(
            cfg,
            Arc::new(MockPinyinEngine::default()),
            Arc::new(MemoryStore::open_in_memory().unwrap()),
        );
        engine.set_window(WindowInfo {
            app_class: "firefox".into(),
            app_title: "Chat".into(),
        });

        let ctrl_dot = KeyEvent::special(
            '.' as u32,
            KeyModifiers {
                ctrl: true,
                ..Default::default()
            },
        );

        // Toggle ON forced ASCII punctuation
        match engine.process_key(&ctrl_dot, None) {
            EngineAction::Commit {
                text,
                delete_before_chars,
                mode_badge,
                hint,
                ..
            } => {
                assert!(text.is_empty());
                assert_eq!(delete_before_chars, 0);
                assert!(mode_badge.contains("·半"));
                assert!(hint.unwrap_or_default().contains("半角标点"));
            }
            other => panic!("expected swallowed toggle commit with toast hint, got {other:?}"),
        }
        assert!(engine.is_force_ascii_punct());

        // Chinese word followed by `.` stays half-width `.` while forced ASCII punct is active
        let out_ascii = type_str(&mut engine, "nihao.");
        assert_eq!(out_ascii, "你好.");

        // Toggle OFF -> back to smart punctuation (`nihao.` -> `你好。`)
        let _ = engine.process_key(&ctrl_dot, None);
        assert!(!engine.is_force_ascii_punct());
        let out_smart = type_str(&mut engine, "nihao.");
        assert_eq!(out_smart, "你好。");
    }

    #[test]
    fn uppercase_prefix_mixed_pinyin_triggers_in_stream_and_preedit_modes() {
        for mode in [InputMode::StreamReplace, InputMode::PreeditPopup] {
            let mut cfg = ZetaConfig::default();
            cfg.general.input_mode = mode;
            let mut engine = ZetaEngine::new(
                cfg,
                Arc::new(MockPinyinEngine::default()),
                Arc::new(MemoryStore::open_in_memory().unwrap()),
            );
            engine.set_window(WindowInfo {
                app_class: "com.t3tools.T3Code".into(),
                app_title: "为项目挑选合适域名".into(),
            });

            // Exact reported scenario: `zetatype.com ` + Chinese + `DNSfuwu `
            let mut field = String::from("zetatype.com 的");
            engine.ctx.observe_committed(&field);
            for ch in "DNSfuwu ".chars() {
                let ev = if ch == ' ' {
                    KeyEvent::special(keysym::SPACE, KeyModifiers::none())
                } else {
                    KeyEvent::from_char(ch)
                };
                match engine.process_key(&ev, Some(&field)) {
                    EngineAction::PassThrough { .. } => field.push(ch),
                    EngineAction::Commit {
                        text,
                        delete_before_chars,
                        ..
                    } => {
                        for _ in 0..delete_before_chars {
                            field.pop();
                        }
                        field.push_str(&text);
                    }
                    EngineAction::UpdatePreedit { .. } => {}
                }
            }
            assert_eq!(
                field, "zetatype.com 的DNS 服务",
                "DNSfuwu failed to trigger in mode {mode:?}"
            );

            // Alt+Backspace undo-flip still recovers raw `DNSfuwu` cleanly
            let alt_bs = KeyEvent::special(
                keysym::BACKSPACE,
                KeyModifiers {
                    alt: true,
                    ..Default::default()
                },
            );
            match engine.process_key(&alt_bs, Some(&field)) {
                EngineAction::Commit {
                    text,
                    delete_before_chars,
                    is_undo_flip,
                    ..
                } => {
                    assert!(is_undo_flip);
                    for _ in 0..delete_before_chars {
                        field.pop();
                    }
                    field.push_str(&text);
                }
                other => panic!("expected Alt+Backspace undo in {mode:?}, got {other:?}"),
            }
            assert_eq!(field, "zetatype.com 的DNSfuwu");

            // Fresh line: verify unknown acronyms, mixed-case brands, and PascalCase code identifiers
            engine.set_window(WindowInfo {
                app_class: "firefox".into(),
                app_title: "Chat".into(),
            });
            assert_eq!(type_str(&mut engine, "XYZfuwu "), "XYZ 服务");
            engine.ctx.line_buf.reset_line();
            assert_eq!(type_str(&mut engine, "VSCodepeizhi "), "VSCode 配置");
            engine.ctx.line_buf.reset_line();
            assert_eq!(type_str(&mut engine, "macOSpeizhi "), "macOS 配置");
            engine.ctx.line_buf.reset_line();
            assert_eq!(type_str(&mut engine, "iOSkaifa "), "iOS 开发");

            // PascalCase identifiers and pure acronyms stay untouched English
            engine.ctx.line_buf.reset_line();
            let code_out = type_str(&mut engine, "HTTPCode ");
            assert_eq!(code_out.trim_end(), "HTTPCode", "HTTPCode broke in {mode:?}");
            engine.ctx.line_buf.reset_line();
            let data_out = type_str(&mut engine, "JSONData ");
            assert_eq!(data_out.trim_end(), "JSONData", "JSONData broke in {mode:?}");
            engine.ctx.line_buf.reset_line();
            let dns_out = type_str(&mut engine, "DNS ");
            assert_eq!(dns_out.trim_end(), "DNS", "DNS broke in {mode:?}");

            // Semver / numeric prefix followed by pinyin (`0.1.1banben,`, `我用的是 0.1.1banben,`)
            engine.ctx.line_buf.reset_line();
            let ver_out = type_str(&mut engine, "0.1.1banben,");
            assert!(
                ver_out.contains("0.1.1") && ver_out.contains("版本"),
                "0.1.1banben failed in {mode:?}: got `{ver_out}`"
            );
            engine.ctx.line_buf.reset_line();
            let sentence_ver_out = type_str(&mut engine, "woyongdeshi  0.1.1banben,");
            assert!(
                sentence_ver_out.contains("我用的是")
                    && sentence_ver_out.contains("0.1.1")
                    && sentence_ver_out.contains("版本"),
                "woyongdeshi  0.1.1banben, failed in {mode:?}: got `{sentence_ver_out}`"
            );
        }
    }

    #[test]
    fn stream_english_passthrough_undo_and_tab_delete_full_word_plus_space() {
        let mut cfg = ZetaConfig::default();
        cfg.general.input_mode = InputMode::StreamReplace;
        let memory = Arc::new(MemoryStore::open_in_memory().unwrap());
        let mut engine = ZetaEngine::new(cfg, Arc::new(MockPinyinEngine::default()), memory);
        engine.set_window(WindowInfo {
            app_class: "firefox".into(),
            app_title: "Chat".into(),
        });

        let apply = |field: &mut String, action: EngineAction, key_ch: Option<char>| match action {
            EngineAction::PassThrough { .. } => {
                if let Some(ch) = key_ch {
                    field.push(ch);
                }
            }
            EngineAction::Commit {
                text,
                delete_before_chars,
                ..
            } => {
                for _ in 0..delete_before_chars {
                    field.pop();
                }
                field.push_str(&text);
            }
            EngineAction::UpdatePreedit { .. } => {}
        };

        // Type `we should make ` -> `make` passes through as English with trailing space (`"we should make "`)
        let mut field = String::new();
        for ch in "we should make".chars() {
            let act = engine.process_key(&KeyEvent::from_char(ch), Some(&field));
            apply(&mut field, act, Some(ch));
        }
        let sp = engine.process_key(
            &KeyEvent::special(keysym::SPACE, KeyModifiers::none()),
            Some(&field),
        );
        apply(&mut field, sp, Some(' '));
        assert_eq!(field, "we should make ");

        // Press Alt+Backspace: must delete ALL 5 chars (`"make "`) and replace cleanly with `"马克"` (NEVER `"m马克"` or `"mmake"`)
        let alt_bs = KeyEvent::special(
            keysym::BACKSPACE,
            KeyModifiers {
                alt: true,
                ..Default::default()
            },
        );
        let flip1 = engine.process_key(&alt_bs, Some(&field));
        apply(&mut field, flip1, None);
        assert_eq!(field, "we should 马克");

        // Press Alt+Backspace a second time: flips cleanly back to `"make"` with zero duplicate `'m'`!
        let flip2 = engine.process_key(&alt_bs, Some(&field));
        apply(&mut field, flip2, None);
        assert_eq!(field, "we should make");

        // Press an idle Space after `make` (`"we should make "`), then Alt+Backspace again:
        // must delete all 5 chars (`"make "`) and produce `"we should 马克"` (NEVER `"we should m马克"`)!
        let sp_idle = engine.process_key(
            &KeyEvent::special(keysym::SPACE, KeyModifiers::none()),
            Some(&field),
        );
        apply(&mut field, sp_idle, Some(' '));
        assert_eq!(field, "we should make ");
        let flip3 = engine.process_key(&alt_bs, Some(&field));
        apply(&mut field, flip3, None);
        assert_eq!(field, "we should 马克");

        // Now start a new Chinese sentence: prior English flip on an English line must NOT lock out `马克`!
        let _ = engine.process_key(
            &KeyEvent::special(keysym::RETURN, KeyModifiers::none()),
            Some(&field),
        );
        field.clear();
        for ch in "zhege".chars() {
            let act = engine.process_key(&KeyEvent::from_char(ch), Some(&field));
            apply(&mut field, act, Some(ch));
        }
        let sp_zh = engine.process_key(
            &KeyEvent::special(keysym::SPACE, KeyModifiers::none()),
            Some(&field),
        );
        apply(&mut field, sp_zh, Some(' '));
        assert_eq!(field, "这个");

        for ch in "make".chars() {
            let act = engine.process_key(&KeyEvent::from_char(ch), Some(&field));
            apply(&mut field, act, Some(ch));
        }
        let sp_make = engine.process_key(
            &KeyEvent::special(keysym::SPACE, KeyModifiers::none()),
            Some(&field),
        );
        apply(&mut field, sp_make, Some(' '));
        assert_eq!(field, "这个马克");
    }

    #[test]
    fn reloading_theme_holds_the_current_picker_layout_until_next_open() {
        let mut engine = writing_engine(InputMode::StreamReplace);
        let tab = KeyEvent::special(keysym::TAB, KeyModifiers::none());
        engine.set_tab_picker_grid(true);
        type_str(&mut engine, "nihao ");
        engine.process_key(&tab, None);
        assert_eq!(engine.picker_layout(), Some(crate::TabPickerLayout::Grid));
        engine.set_tab_picker_grid(false);
        assert_eq!(engine.picker_layout(), Some(crate::TabPickerLayout::Grid));
        engine.process_key(
            &KeyEvent::special(keysym::SPACE, KeyModifiers::none()),
            None,
        );
        assert_eq!(engine.picker_layout(), None);
        type_str(&mut engine, "nihao ");
        engine.process_key(&tab, None);
        assert_eq!(engine.picker_layout(), Some(crate::TabPickerLayout::Bar));
    }

    #[test]
    fn stream_tab_picker_grid_navigation_handles_partial_rows_and_multipage() {
        let make_engine_with_alts = |count: usize| -> ZetaEngine {
            let mut engine = ZetaEngine::new(
                ZetaConfig::default(),
                Arc::new(MockPinyinEngine::default()),
                Arc::new(MemoryStore::open_in_memory().unwrap()),
            );
            engine.set_tab_picker_grid(true);
            let alts: Vec<Candidate> = (0..count)
                .map(|i| Candidate {
                    text: format!("词{i}"),
                    raw_input: "ci".into(),
                    lang: CandidateLang::Chinese,
                    score: 1.0 - (i as f32) * 0.01,
                    source: CandidateSource::Rime,
                    comment: None,
                })
                .collect();
            engine.last_commit = Some(LastCommit {
                manual_target: ManualTarget::Ordinary,
                undo: UndoTarget::default(),
                raw_input: "ci".into(),
                committed_text: "词0".into(),
                trailing_punct: None,
                chosen_lang: CandidateLang::Chinese,
                alternatives: alts,
                alt_cursor: 0,
                app_category: AppCategory::ChatWriting,
                sub_mode: SubMode::BilingualAuto,
                popup_space: false,
                from_stream_replace: true,
                timestamp: Instant::now(),
            });
            engine.stream_picker_active = true;
            engine.stream_picker_cursor = 0;
            engine
        };

        let down = KeyEvent::special(keysym::DOWN, KeyModifiers::none());
        let up = KeyEvent::special(keysym::UP, KeyModifiers::none());

        // Case 1: Single page with 5 items (row 0: [0, 1, 2], row 1: [3, 4]).
        // Pressing Down from col 2 (idx 2) must descend to row 1's last item (idx 4), not stall at 2.
        let mut e5 = make_engine_with_alts(5);
        // A theme reload should only affect the next picker.
        e5.set_tab_picker_grid(false);
        e5.stream_picker_cursor = 2;
        let _ = e5.handle_stream_picker_key(&down);
        assert_eq!(e5.stream_picker_cursor, 4);
        let _ = e5.handle_stream_picker_key(&down);
        assert_eq!(e5.stream_picker_cursor, 1);
        let _ = e5.handle_stream_picker_key(&up);
        assert_eq!(e5.stream_picker_cursor, 4);
        let _ = e5.handle_stream_picker_key(&up);
        assert_eq!(e5.stream_picker_cursor, 1);

        // Case 2: Multi-page with 11 items (page 0: 0..9, page 1: [9, 10]).
        // On page 1 (single partial row), Down/Up must switch pages rather than moving sideways.
        let mut e11 = make_engine_with_alts(11);
        e11.stream_picker_cursor = 6; // page 0, row 2, col 0
        let _ = e11.handle_stream_picker_key(&down);
        assert_eq!(e11.stream_picker_cursor, 9); // page 1, col 0
        let _ = e11.handle_stream_picker_key(&down);
        assert_eq!(e11.stream_picker_cursor, 0); // wraps to page 0, row 0, col 0

        e11.stream_picker_cursor = 10; // page 1, col 1
        let _ = e11.handle_stream_picker_key(&up);
        assert_eq!(e11.stream_picker_cursor, 7); // page 0, row 2, col 1
        let _ = e11.handle_stream_picker_key(&down);
        assert_eq!(e11.stream_picker_cursor, 10);
        let _ = e11.handle_stream_picker_key(&down);
        assert_eq!(e11.stream_picker_cursor, 1); // wraps to page 0, row 0, col 1
        let _ = e11.handle_stream_picker_key(&up);
        assert_eq!(e11.stream_picker_cursor, 10); // wraps back to page 1, col 1

        // Case 3: Single page with 2 items -> single-row Up/Down wraps gracefully.
        let mut e2 = make_engine_with_alts(2);
        let _ = e2.handle_stream_picker_key(&down);
        assert_eq!(e2.stream_picker_cursor, 1);
        let _ = e2.handle_stream_picker_key(&down);
        assert_eq!(e2.stream_picker_cursor, 0);
        let _ = e2.handle_stream_picker_key(&up);
        assert_eq!(e2.stream_picker_cursor, 1);
    }

    struct SentencePinyin;
    impl PinyinEngine for SentencePinyin {
        fn name(&self) -> &'static str {
            "sentence-fixture"
        }
        fn query(&self, raw: &str, _: usize) -> Vec<crate::PinyinCandidate> {
            let text = match raw {
                "woxiangmingtianxiawuquchaoshi" => "我想明天下午去超市",
                "woxiangmingtianxaiwuquchaoshi" => "我想明天西爱五去超市",
                _ => return vec![],
            };
            vec![crate::PinyinCandidate {
                text: text.into(),
                comment: None,
                score: 0.95,
            }]
        }
    }

    #[test]
    fn long_typo_survives_fusion_and_triggers_chinese_reranking() {
        for mode in [InputMode::PreeditPopup, InputMode::StreamReplace] {
            let mut e = writing_engine(mode);
            e.pinyin = Arc::new(SentencePinyin);
            e.config.llm.active_profile = "local_llamacpp".into();
            e.set_window(WindowInfo {
                app_class: "obsidian".into(),
                app_title: "note".into(),
            });
            let raw = "woxiangmingtianxaiwuquchaoshi";
            type_str(&mut e, &raw[..raw.len() - 1]);
            let action = e.process_key(&KeyEvent::from_char('i'), None);
            let want = "我想明天下午去超市";
            assert!(
                e.candidates()
                    .iter()
                    .any(|c| c.text == want && c.raw_input == raw)
            );
            assert!(e.candidates().iter().any(|c| c.text == raw));
            let trigger = match action {
                EngineAction::PassThrough { llm_trigger, .. }
                | EngineAction::UpdatePreedit { llm_trigger, .. } => llm_trigger.unwrap(),
                _ => panic!("unexpected commit"),
            };
            assert!(trigger.candidates.iter().any(|c| c.text == want));
            type_str(&mut e, "a");
            assert!(
                e.apply_llm_result(trigger.revision, want.into(), false)
                    .is_none()
            );
            assert!(!e.candidates().iter().any(|c| c.text == want));
        }
    }

    #[test]
    fn late_sentence_choice_cannot_override_manual_navigation() {
        let mut e = writing_engine(InputMode::PreeditPopup);
        e.pinyin = Arc::new(SentencePinyin);
        e.set_window(WindowInfo {
            app_class: "obsidian".into(),
            app_title: "note".into(),
        });
        type_str(&mut e, "woxiangmingtianxaiwuquchaoshi");
        let revision = e.revision();
        e.process_key(&KeyEvent::special(keysym::DOWN, KeyModifiers::none()), None);
        assert_eq!(e.selected_index, 1);
        e.apply_llm_result(revision, "我想明天下午去超市".into(), false);
        assert_eq!(e.selected_index, 1);
    }
}
