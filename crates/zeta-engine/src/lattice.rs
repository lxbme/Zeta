//! Incoming syllable arcs. Positions are byte offsets in the unmodified input.

use crate::{Bundle, FixedSpan, SyllableId};

pub(crate) struct Syllable {
    pub from: usize,
    pub id: SyllableId,
}

// Keep intermediate columns independent of the following character. After a
// separator, the next syllable links back to the column *before* the quote.
pub(crate) fn anchor(raw: &str, start: usize) -> usize {
    start - usize::from(start > 0 && raw.as_bytes()[start - 1] == b'\'')
}

pub(crate) fn incoming<'a>(
    bundle: &'a Bundle,
    raw: &'a str,
    floor: usize,
    end: usize,
) -> impl Iterator<Item = Syllable> + 'a {
    // "zhuang" is a single syllable. This bound never limits word length.
    raw[floor..end]
        .char_indices()
        .rev()
        .take(6)
        .take_while(|(_, c)| c.is_ascii_alphabetic() || matches!(c, 'ü' | 'Ü'))
        .filter_map(move |(i, _)| {
            let start = floor + i;
            let from = anchor(raw, start);
            if start > 0 && from == 0 {
                return None;
            }
            let id = bundle.syllable(&raw[start..end])?;
            Some(Syllable { from, id })
        })
}

pub(crate) fn valid_selection(raw: &str, spans: &[FixedSpan]) -> bool {
    let mut last = 0;
    for span in spans {
        let Some(input) = raw.get(span.keys.clone()) else {
            return false;
        };
        if span.keys.start < last || (span.keys.start == 1 && raw.starts_with('\'')) {
            return false;
        }
        let mut chars = input.chars().peekable();
        for (i, syllable) in span.key.reading().iter().enumerate() {
            if i > 0 {
                chars.next_if_eq(&'\'');
            }
            for expected in syllable.chars() {
                let Some(c) = chars.next() else {
                    return false;
                };
                let actual = match c {
                    'ü' | 'Ü' => 'v',
                    _ => c.to_ascii_lowercase(),
                };
                if actual != expected {
                    return false;
                }
            }
        }
        if chars.next().is_some() {
            return false;
        }
        last = span.keys.end;
    }
    true
}
