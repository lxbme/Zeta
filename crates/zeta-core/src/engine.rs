use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::config::{KeyCombo, ZetaConfig};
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
    pub timestamp: Instant,
}

#[derive(Debug, Clone)]
struct DeletedCommit {
    raw_input: String,
    failed_lang: CandidateLang,
    timestamp: Instant,
}

/// Stateful per-session IME engine handling L0 routing, L1 hybrid composition,
/// L2 async trigger/apply, and post-commit Undo & Flip (`Alt+Backspace`).
pub struct ZetaEngine {
    pub config: ZetaConfig,
    pub ctx: ContextTracker,
    pinyin: Arc<dyn PinyinEngine>,
    lexicon: Arc<EnglishLexicon>,
    memory: Arc<MemoryStore>,

    undo_flip_combo: KeyCombo,
    toggle_lang_combo: KeyCombo,
    commit_raw_combo: KeyCombo,

    preedit: String,
    candidates: Vec<Candidate>,
    selected_index: usize,
    revision: u64,
    last_commit_was_chinese: bool,

    last_commit: Option<LastCommit>,
    manual_backspace_count: usize,
    recently_deleted: Option<DeletedCommit>,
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
            candidates: Vec::new(),
            selected_index: 0,
            revision: 0,
            last_commit_was_chinese: false,
            last_commit: None,
            manual_backspace_count: 0,
            recently_deleted: None,
        }
    }

    pub fn set_window(&mut self, window: WindowInfo) {
        self.clear_preedit();
        self.ctx.set_window(window, &self.config.context);
    }

    pub fn preedit(&self) -> &str {
        &self.preedit
    }

    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn reset(&mut self) {
        self.clear_preedit();
    }

    fn clear_preedit(&mut self) {
        self.preedit.clear();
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
            if !before.is_empty() && self.preedit.is_empty() {
                self.ctx.reconcile_surrounding(Some(before));
            }
        }

        // 1. Post-commit Undo & Flip shortcut (default: Alt+Backspace)
        if self.preedit.is_empty() && self.undo_flip_combo.matches(event) {
            if let Some(action) = self.try_undo_and_flip() {
                return action;
            }
            return EngineAction::PassThrough {
                mode_badge: self.ctx.sub_mode.badge().to_string(),
            };
        }

        // 2. While composing (non-empty preedit)
        if !self.preedit.is_empty() {
            return self.handle_composing_key(event);
        }

        // 3. Idle state (no preedit)
        // Ignore Ctrl/Alt/Super chords
        if event.modifiers.has_non_shift() {
            return EngineAction::PassThrough {
                mode_badge: self.ctx.sub_mode.badge().to_string(),
            };
        }

        match event.keyval {
            keysym::RETURN => {
                self.ctx.observe_passthrough_char('\n');
                self.last_commit = None;
                self.manual_backspace_count = 0;
                return EngineAction::PassThrough {
                    mode_badge: self.ctx.sub_mode.badge().to_string(),
                };
            }
            keysym::BACKSPACE => {
                self.ctx.observe_backspace(1);
                self.track_manual_backspace_retype();
                return EngineAction::PassThrough {
                    mode_badge: self.ctx.sub_mode.badge().to_string(),
                };
            }
            keysym::LEFT | keysym::RIGHT | keysym::UP | keysym::DOWN | keysym::HOME
            | keysym::END => {
                self.ctx.observe_cursor_jump();
                self.last_commit = None;
                return EngineAction::PassThrough {
                    mode_badge: self.ctx.sub_mode.badge().to_string(),
                };
            }
            _ => {}
        }

        let Some(ch) = event.as_ascii_char() else {
            return EngineAction::PassThrough {
                mode_badge: self.ctx.sub_mode.badge().to_string(),
            };
        };

        // L0 Pass-through modes (Code logic, Terminal commands, Inline backtick/URL)
        if self.ctx.sub_mode.is_pass_through() {
            self.ctx.observe_passthrough_char(ch);
            self.last_commit_was_chinese = false;
            return EngineAction::PassThrough {
                mode_badge: self.ctx.sub_mode.badge().to_string(),
            };
        }

        // Bilingual modes: start composing on lowercase ASCII letter
        if ch.is_ascii_lowercase() {
            self.preedit.push(ch);
            return self.recompute_preedit();
        }

        // Uppercase letter in bilingual mode: starts English/code token (e.g. `Rust`, `API`, `URL`)
        if ch.is_ascii_uppercase() {
            self.preedit.push(ch);
            return self.recompute_preedit();
        }

        // Context-aware punctuation
        if ch.is_ascii_punctuation() {
            let adapted = self.ctx.adapt_punctuation(ch, self.last_commit_was_chinese);
            if adapted != ch {
                let s = adapted.to_string();
                self.ctx.observe_committed(&s);
                return EngineAction::Commit {
                    text: s,
                    delete_before_chars: 0,
                    mode_badge: self.ctx.sub_mode.badge().to_string(),
                    is_undo_flip: false,
                };
            }
        }

        self.ctx.observe_passthrough_char(ch);
        EngineAction::PassThrough {
            mode_badge: self.ctx.sub_mode.badge().to_string(),
        }
    }

    fn handle_composing_key(&mut self, event: &KeyEvent) -> EngineAction {
        // Pre-commit raw English commit (default: Return)
        if self.commit_raw_combo.matches(event) {
            let raw = self.preedit.clone();
            return self.commit_explicit_text(raw, CandidateLang::English, true);
        }

        // Pre-commit toggle candidate language (default: Tab)
        if self.toggle_lang_combo.matches(event) {
            self.flip_selected_language();
            return self.make_update_action(None);
        }

        match event.keyval {
            keysym::ESCAPE => {
                self.clear_preedit();
                return EngineAction::UpdatePreedit {
                    revision: self.bump_revision(),
                    preedit: String::new(),
                    cursor: 0,
                    candidates: Vec::new(),
                    selected_index: 0,
                    mode_badge: self.ctx.sub_mode.badge().to_string(),
                    llm_trigger: None,
                };
            }
            keysym::BACKSPACE => {
                self.preedit.pop();
                if self.preedit.is_empty() {
                    self.clear_preedit();
                    return EngineAction::UpdatePreedit {
                        revision: self.bump_revision(),
                        preedit: String::new(),
                        cursor: 0,
                        candidates: Vec::new(),
                        selected_index: 0,
                        mode_badge: self.ctx.sub_mode.badge().to_string(),
                        llm_trigger: None,
                    };
                }
                return self.recompute_preedit();
            }
            keysym::SPACE => {
                return self.commit_selected_candidate(false);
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
            // Digit 1..=9 selects candidate
            if ('1'..='9').contains(&ch) {
                let idx = (ch as usize) - ('1' as usize);
                if idx < self.candidates.len() {
                    self.selected_index = idx;
                    return self.commit_selected_candidate(idx != 0);
                }
            }

            // Continue composing on letters or code-token connectors (`_`, `'`, `-`)
            if ch.is_ascii_alphanumeric() || matches!(ch, '\'' | '_' | '-') {
                self.preedit.push(ch);
                return self.recompute_preedit();
            }

            // Punctuation commits current top candidate + adapted punctuation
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

        // Check implicit retype-flip: user just deleted previous commit and retyped the same raw input
        let forced_lang = self.check_retype_forced_lang(&raw);

        // Strong code token check inside bilingual mode (e.g., `useState`, `my_var`, `foo/bar`)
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

        let fusion = fuse_candidates(
            &raw,
            &self.ctx,
            self.pinyin.as_ref(),
            &self.lexicon,
            &self.memory,
            &self.config.lexicon,
            forced_lang,
        );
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
        self.finish_commit(chosen.text, raw, chosen.lang, alts, record_preference)
    }

    fn commit_explicit_text(
        &mut self,
        text: String,
        lang: CandidateLang,
        record_preference: bool,
    ) -> EngineAction {
        let raw = self.preedit.clone();
        let alts = self.candidates.clone();
        self.finish_commit(text, raw, lang, alts, record_preference)
    }

    fn finish_commit(
        &mut self,
        text: String,
        raw_input: String,
        chosen_lang: CandidateLang,
        alternatives: Vec<Candidate>,
        record_preference: bool,
    ) -> EngineAction {
        let app_category = self.ctx.app_category;
        let sub_mode = self.ctx.sub_mode;

        if record_preference && !raw_input.is_empty() {
            let _ = self.memory.record_correction(
                app_category,
                sub_mode,
                &raw_input,
                &text,
                chosen_lang,
            );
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
            timestamp: Instant::now(),
        });

        self.clear_preedit();
        self.bump_revision();

        EngineAction::Commit {
            text,
            delete_before_chars: 0,
            mode_badge: self.ctx.sub_mode.badge().to_string(),
            is_undo_flip: false,
        }
    }

    /// Post-commit Undo & Flip (`Alt+Backspace` by default):
    /// Deletes the just-committed text, switches to the opposite language/alternative using the
    /// preserved raw keystroke sequence, commits replacement, and saves feedback to SQLite.
    fn try_undo_and_flip(&mut self) -> Option<EngineAction> {
        let window = Duration::from_millis(self.config.shortcuts.undo_window_ms);
        let last = self.last_commit.as_mut()?;
        if last.timestamp.elapsed() > window {
            self.last_commit = None;
            return None;
        }

        let prev_text = last.committed_text.clone();
        let delete_chars = prev_text.chars().count();
        let opposite = last.chosen_lang.opposite();

        // Pick best alternative with opposite language first, otherwise cycle next distinct candidate
        let replacement = last
            .alternatives
            .iter()
            .find(|c| c.text != prev_text && c.lang == opposite)
            .or_else(|| last.alternatives.iter().find(|c| c.text != prev_text))
            .cloned()
            .or_else(|| {
                // Fallback: re-decode with forced opposite language
                let fusion = fuse_candidates(
                    &last.raw_input,
                    &self.ctx,
                    self.pinyin.as_ref(),
                    &self.lexicon,
                    &self.memory,
                    &self.config.lexicon,
                    Some(opposite),
                );
                fusion.candidates.into_iter().find(|c| c.text != prev_text)
            })?;

        // Update line buffer & memory
        self.ctx.observe_backspace(delete_chars);
        self.ctx.observe_committed(&replacement.text);
        self.last_commit_was_chinese = replacement.text.chars().any(is_cjk);

        let _ = self.memory.record_correction(
            last.app_category,
            last.sub_mode,
            &last.raw_input,
            &replacement.text,
            replacement.lang,
        );

        last.committed_text = replacement.text.clone();
        last.chosen_lang = replacement.lang;
        last.alt_cursor += 1;
        last.timestamp = Instant::now();

        Some(EngineAction::Commit {
            text: replacement.text,
            delete_before_chars: delete_chars,
            mode_badge: self.ctx.sub_mode.badge().to_string(),
            is_undo_flip: true,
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

    /// Applies an asynchronous L2 LLM result if the revision still matches current preedit.
    pub fn apply_llm_result(
        &mut self,
        revision: u64,
        chosen_text: String,
        is_rewrite: bool,
    ) -> Option<EngineAction> {
        if revision != self.revision || self.preedit.is_empty() || chosen_text.trim().is_empty() {
            return None;
        }
        let clean = chosen_text.trim().to_string();

        if let Some(pos) = self.candidates.iter().position(|c| c.text == clean) {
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
            return Some(self.make_update_action(None));
        }

        if is_rewrite {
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
                raw_input: self.preedit.clone(),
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
            return Some(self.make_update_action(None));
        }

        None
    }

    fn bump_revision(&mut self) -> u64 {
        self.revision = self.revision.wrapping_add(1);
        self.revision
    }

    fn make_update_action(&self, llm_trigger: Option<LlmTrigger>) -> EngineAction {
        EngineAction::UpdatePreedit {
            revision: self.revision,
            preedit: self.preedit.clone(),
            cursor: self.preedit.len(),
            candidates: self.candidates.clone(),
            selected_index: self.selected_index,
            mode_badge: self.ctx.sub_mode.badge().to_string(),
            llm_trigger,
        }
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
        let commit1 = engine.process_key(&KeyEvent::special(keysym::SPACE, KeyModifiers::none()), None);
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

        // Next time typing `he`, memory remembers `he`!
        let _ = engine.process_key(&KeyEvent::from_char('h'), None);
        let _ = engine.process_key(&KeyEvent::from_char('e'), None);
        let commit2 = engine.process_key(&KeyEvent::special(keysym::SPACE, KeyModifiers::none()), None);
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
        let commit1 = engine.process_key(&KeyEvent::special(keysym::SPACE, KeyModifiers::none()), None);
        assert!(matches!(commit1, EngineAction::Commit { ref text, .. } if text == "和"));

        // User deletes `和` manually with Backspace
        let _ = engine.process_key(&KeyEvent::special(keysym::BACKSPACE, KeyModifiers::none()), None);

        // User immediately retypes `he` -> automatically flips to English `he`
        let _ = engine.process_key(&KeyEvent::from_char('h'), None);
        let _ = engine.process_key(&KeyEvent::from_char('e'), None);
        let commit2 = engine.process_key(&KeyEvent::special(keysym::SPACE, KeyModifiers::none()), None);
        assert!(matches!(commit2, EngineAction::Commit { ref text, .. } if text == "he"));
    }
}
