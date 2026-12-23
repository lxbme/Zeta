use super::{Instant, is_partial_echo};
use zeta_types::{KeyModifiers, input::LogicalKey as Key};

/// Predicted prefix while the editor catches up. Keep the actual snapshot in
/// EditorState separate for destructive edits and learning confirmation.
#[derive(Default)]
pub struct TextContext {
    pub before: Option<String>,
    predicted_at: Option<Instant>,
    before_edit: Option<String>,
}

impl TextContext {
    pub fn is_predicted(&self) -> bool {
        self.predicted_at.is_some()
    }

    pub fn cursor_moved_back(&mut self) {
        if self.before_edit.is_none() {
            self.predicted_at = None;
        }
    }

    pub fn observe(&mut self, echo: Option<String>, force: bool) {
        if force
            || !is_partial_echo(
                self.before.as_deref(),
                echo.as_deref(),
                self.predicted_at,
                self.before_edit.as_deref(),
            )
        {
            self.before = echo;
            self.predicted_at = None;
            self.before_edit = None;
        }
    }

    pub fn replace(&mut self, original: Option<String>, deleted: usize, inserted: &str) {
        self.before_edit = original;
        if let Some(before) = &self.before_edit {
            let mut prefix = before.clone();
            for _ in 0..deleted {
                if prefix.pop().is_none() {
                    break;
                }
            }
            prefix.push_str(inserted);
            self.before = Some(prefix);
            self.predicted_at = Some(Instant::now());
        }
    }

    pub fn forward(&mut self, key: Key, mods: KeyModifiers, track_missing: bool) {
        self.predicted_at = None;
        if mods.has_non_shift() {
            // Some editors report neither Select All nor deletion of the last
            // line. Old text must not become the prefix of the next word.
            if mods.ctrl && !mods.alt && !mods.super_key && matches!(key, Key::Character('a' | 'A'))
            {
                self.observe(None, true);
            }
            return;
        }
        match key {
            Key::Backspace => {
                if let Some(prefix) = &mut self.before {
                    self.before_edit = Some(prefix.clone());
                    prefix.pop();
                    self.predicted_at = Some(Instant::now());
                }
            }
            Key::Enter | Key::KeypadEnter => {
                if let Some(prefix) = &mut self.before {
                    prefix.push('\n');
                }
            }
            Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End | Key::Delete => {
                self.observe(None, true)
            }
            Key::Character(c @ ' '..='~') => {
                if track_missing {
                    self.before.get_or_insert_with(String::new);
                }
                if let Some(prefix) = &mut self.before {
                    prefix.push(c);
                    self.predicted_at = Some(Instant::now());
                }
            }
            _ => {}
        }
    }
}
