use thiserror::Error;

use crate::SYLLABLES;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Lang {
    Chinese,
    English,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum KeyError {
    #[error("missing reading")]
    EmptyReading,
    #[error("unknown syllable at index {index}")]
    InvalidSyllable { index: usize },
    #[error("empty surface or control character in surface")]
    InvalidText,
}

/// Stable identity across dictionary builds. Interned spellings retain syllable
/// boundaries and compare by value even if the dictionary renumbers syllables.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LexemeKey {
    lang: Lang,
    reading: Box<[&'static str]>,
    text: Box<str>,
}

impl LexemeKey {
    /// The language describes the surface. Each reading element is one full
    /// Mandarin syllable from the selected path, including for foreign names.
    pub fn new(lang: Lang, reading: &[&str], text: &str) -> Result<Self, KeyError> {
        if text.trim().is_empty() || text.chars().any(char::is_control) {
            return Err(KeyError::InvalidText);
        }
        if reading.is_empty() {
            return Err(KeyError::EmptyReading);
        }
        let reading = reading
            .iter()
            .enumerate()
            .map(|(index, s)| canonical_syllable(s).ok_or(KeyError::InvalidSyllable { index }))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            lang,
            reading,
            text: text.into(),
        })
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }

    pub fn reading(&self) -> &[&'static str] {
        &self.reading
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

pub(crate) fn canonical_syllable(input: &str) -> Option<&'static str> {
    let normalized;
    let spelling = if input.bytes().all(|byte| byte.is_ascii_lowercase()) {
        input
    } else {
        normalized = input.to_ascii_lowercase().replace(['ü', 'Ü'], "v");
        &normalized
    };
    SYLLABLES
        .binary_search(&spelling)
        .ok()
        .map(|i| SYLLABLES[i])
}
