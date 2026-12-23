//! Decisions shared by input frontends. Offsets use UTF-8 bytes. Deletion counts use Unicode scalar values.
//! Native adapters publish snapshots and execute the resulting edits.
use std::time::{Duration, Instant};
pub mod collection;
pub mod learning;
pub mod popup;
mod session;
pub mod voice;
pub use session::{Edit, Effect, Field, FieldChange, Panel};
mod text;
pub use text::TextContext;

/// The daemon's revision is meaningful only for the current input focus.
#[derive(Default)]
pub struct Session {
    pub field: Field,
    pub context: TextContext,
    pub virtual_backspace: bool,
    focus: u64,
    revision: Option<u64>,
}

impl Session {
    pub fn focus(&self) -> u64 {
        self.focus
    }

    pub fn change_focus(&mut self) {
        self.context.observe(None, true);
        self.focus = self.focus.wrapping_add(1);
        self.invalidate();
    }

    pub fn invalidate(&mut self) {
        self.revision = None;
    }
    pub fn set_revision(&mut self, revision: u64) {
        self.revision = Some(revision);
    }
    pub fn accepts(&self, revision: u64) -> bool {
        self.revision == Some(revision)
    }

    pub fn allows_edit(&self, revision: u64, before: Option<&str>, suffix: &str) -> bool {
        self.accepts(revision) && (suffix.is_empty() || before.is_some_and(|s| s.ends_with(suffix)))
    }
}

#[derive(Debug, Default, Clone)]
pub struct EditorState {
    pub active: bool,
    pub surrounding_text: String,
    pub surrounding_cursor: usize,
    pub surrounding_anchor: usize,
    pub has_surrounding: bool,
    pub ordinary_text: bool,
    pub has_content_type: bool,
    pub learning_suspended: bool,
    pub in_batch: bool,
    pub fresh_surrounding: bool,
    pub is_password: bool,
    pub is_address: bool,
}

impl EditorState {
    // The protocol counts bytes. Never ask the client to erase an unconfirmed
    // range, a selection, or part of a multi-byte character.
    pub fn delete_bytes(&self, before: Option<&str>, chars: usize) -> Option<u32> {
        let before = before?;
        if !self.has_surrounding
            || self.surrounding_cursor != self.surrounding_anchor
            || self.surrounding_text.get(..self.surrounding_cursor) != Some(before)
        {
            return None;
        }
        let (start, _) = before.char_indices().rev().nth(chars.checked_sub(1)?)?;
        (before.len() - start).try_into().ok()
    }
}

// A delayed surrounding-text echo can arrive between two forwarded keys.
// Keep our newer prefix briefly, but accept actual changes and cursor moves.
// The original client report remains available for deletion validation.
pub fn is_partial_echo(
    local: Option<&str>,
    echo: Option<&str>,
    predicted: Option<Instant>,
    before_edit: Option<&str>,
) -> bool {
    matches!((local, echo, predicted), (Some(local), Some(echo), Some(at))
        if at.elapsed() < Duration::from_millis(25)
            && (before_edit.is_some_and(|s| s.starts_with(echo))
                || (local != echo && local.starts_with(echo))))
}

pub fn extract_utf8_prefix(text: &str, byte_pos: usize) -> String {
    let mut end = byte_pos.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}
