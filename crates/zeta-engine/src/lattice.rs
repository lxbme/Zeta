//! Incoming syllable arcs. Positions are byte offsets in the unmodified input.

use crate::{Bundle, FixedSpan, SyllableId};

pub(crate) struct Syllable {
    pub from: usize,
    pub id: SyllableId,
}

// An unprotected separator belongs to the following syllable. A quote
// consumed by a preceding literal must stay on that literal's path.
pub(crate) fn anchor(raw: &str, start: usize, floor: usize) -> Option<usize> {
    let from = start - usize::from(start > floor && raw.as_bytes()[start - 1] == b'\'');
    (start == 0 || from != 0).then_some(from)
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
            let from = anchor(raw, start, floor)?;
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
        if span.keys.start < last {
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
