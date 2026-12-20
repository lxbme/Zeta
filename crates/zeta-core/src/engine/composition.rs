//! Per-session composition, shared by the inline and popup presentations.
use crate::InputMode;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Manual,
    Automatic,
}

/// Both ranges are half-open. Keys index the original UTF-8 input in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedSpan {
    pub keys: Range<usize>,
    pub syllables: Range<usize>,
    pub text: String,
    pub origin: Origin,
}

#[derive(Debug)]
pub enum InputEvent<'a> {
    Append {
        ch: char,
        mode: InputMode,
    },
    Backspace,
    SoftReset,
    /// The old target cannot be trusted, even when its window name is unchanged.
    Interrupt,
    /// Check permission before finishing or cancelling the current composition.
    /// Only fresh, same-target, application-confirmed text is valid here.
    Boundary {
        confirmed_before: Option<&'a str>,
    },
    Cancel,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    Continue,
    /// The active range is intact. The caller may decode and finish this input.
    Replace,
    /// Pass the original boundary through once and leave existing text alone.
    Preserve,
}

#[derive(Default)]
pub struct Composition {
    id: u64,
    revision: u64,
    raw: String,
    mode: Option<InputMode>,
    pub(super) focus_epoch: Option<u64>,
    needs_echo: bool,
    interrupted: bool,
    readings: Vec<&'static str>,
    spans: Vec<SelectedSpan>,
}

impl Composition {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn mode(&self) -> Option<InputMode> {
        self.mode
    }

    pub fn selected_spans(&self) -> &[SelectedSpan] {
        &self.spans
    }

    pub fn selected_readings(&self) -> &[&'static str] {
        &self.readings[..self.consumed()]
    }

    pub(super) fn needs_echo(&self) -> bool {
        self.needs_echo || self.interrupted
    }

    pub(super) fn revise(&mut self) -> u64 {
        self.revision = self.revision.wrapping_add(1);
        self.revision
    }

    pub fn advance(&mut self, event: InputEvent<'_>) -> Decision {
        match event {
            InputEvent::Append { ch, mode } => {
                if self.raw.is_empty() {
                    self.id = self.id.wrapping_add(1);
                    self.mode = Some(mode);
                }
                self.clear_selection();
                self.raw.push(ch);
            }
            InputEvent::Backspace => {
                self.clear_selection();
                self.raw.pop();
                if self.raw.is_empty() {
                    self.mode = None;
                    self.needs_echo = false;
                }
            }
            InputEvent::SoftReset => {
                self.clear_selection();
                if self.mode == Some(InputMode::StreamReplace) {
                    // Delayed echoes must never shorten the key log.
                    self.needs_echo = true;
                } else {
                    self.raw.clear();
                    self.mode = None;
                }
            }
            InputEvent::Interrupt => {
                let interrupted = self.interrupted || self.mode == Some(InputMode::StreamReplace);
                self.clear();
                self.interrupted = interrupted;
            }
            InputEvent::Boundary { confirmed_before } => {
                if !self.interrupted
                    && !self.raw.is_empty()
                    && (self.mode == Some(InputMode::PreeditPopup)
                        || confirmed_before.is_some_and(|s| s.ends_with(&self.raw)))
                {
                    return Decision::Replace;
                }
                return Decision::Preserve;
            }
            InputEvent::Cancel => self.clear(),
        }
        self.revise();
        Decision::Continue
    }

    fn clear(&mut self) {
        self.clear_selection();
        self.raw.clear();
        self.mode = None;
        self.interrupted = false;
        self.needs_echo = false;
    }

    /// Keep the identity and completed trace available to the commit consumer.
    /// New input, cancellation, focus or privacy changes invalidate them.
    pub(super) fn finish(&mut self) -> String {
        self.mode = None;
        self.needs_echo = false;
        self.interrupted = false;
        std::mem::take(&mut self.raw)
    }

    pub(super) fn begin_selection(&mut self, readings: Vec<&'static str>) {
        self.readings = readings;
        self.spans.clear();
    }

    pub(super) fn clear_selection(&mut self) {
        self.readings.clear();
        self.spans.clear();
    }

    pub(super) fn remaining(&self) -> &[&'static str] {
        &self.readings[self.consumed()..]
    }

    pub(super) fn selected_text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }

    fn consumed(&self) -> usize {
        self.spans.last().map_or(0, |s| s.syllables.end)
    }

    pub(super) fn select(&mut self, consumed: usize, text: &str, committed_raw: Option<&str>) {
        let raw = committed_raw.unwrap_or(&self.raw);
        let syllables = self.consumed()..self.consumed() + consumed;
        // Explicit separators constrain the reading. Count internal separators
        // toward the key range without assigning a leading separator to a word.
        let mut end = self.spans.last().map_or(0, |s| s.keys.end);
        let start = end + usize::from(raw.as_bytes().get(end) == Some(&b'\''));
        for reading in &self.readings[syllables.clone()] {
            end += usize::from(raw.as_bytes().get(end) == Some(&b'\'')) + reading.len();
        }
        self.spans.push(SelectedSpan {
            keys: start..end,
            syllables,
            text: text.to_owned(),
            origin: Origin::Manual,
        });
    }

    pub(super) fn undo_selection(&mut self) {
        self.spans.pop();
    }
}
