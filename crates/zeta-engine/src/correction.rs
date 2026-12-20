//! A spelling lookup for the single allowed edit. Index canonical spellings,
//! never dictionary words or the contents of a composition.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::lattice::anchor;
use crate::{Bundle, SYLLABLES, SyllableId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Correction {
    Fuzzy,
    Transposed,
    Adjacent,
    Missing,
    Extra,
}

impl Correction {
    pub(crate) fn cost(self) -> f32 {
        match self {
            Self::Fuzzy => 5.,
            Self::Transposed => 5.5,
            Self::Adjacent => 6.,
            Self::Missing => 7.,
            Self::Extra => 9.,
        }
    }
}

type Index = HashMap<String, Vec<(&'static str, Correction)>>;

static EDITS: LazyLock<Index> = LazyLock::new(|| {
    let mut index = Index::new();
    for &target in SYLLABLES.iter().filter(|s| s.len() >= 2) {
        let mut record = |typed: String, edit| {
            // Avoid making a single letter a speculative complete syllable.
            if typed.len() >= 2 && typed != target {
                index.entry(typed).or_default().push((target, edit));
            }
        };
        for (a, b) in [
            ("zh", "z"),
            ("ch", "c"),
            ("sh", "s"),
            ("n", "l"),
            ("f", "h"),
            ("x", "s"),
        ] {
            for (from, to) in [(a, b), (b, a)] {
                if let Some(tail) = target.strip_prefix(from) {
                    record(format!("{to}{tail}"), Correction::Fuzzy);
                }
            }
        }
        for (from, to) in [("n", "ng"), ("ng", "n")] {
            if let Some(head) = target.strip_suffix(from) {
                record(format!("{head}{to}"), Correction::Fuzzy);
            }
        }
        for (i, byte) in target.bytes().enumerate() {
            let mut missing = target.to_owned();
            missing.remove(i);
            record(missing, Correction::Missing);
            if i + 1 < target.len() {
                let mut swapped = target.as_bytes().to_vec();
                swapped.swap(i, i + 1);
                record(String::from_utf8(swapped).unwrap(), Correction::Transposed);
            }
            for other in b'a'..=b'z' {
                if adjacent(byte, other) {
                    let mut substituted = target.as_bytes().to_vec();
                    substituted[i] = other;
                    record(
                        String::from_utf8(substituted).unwrap(),
                        Correction::Adjacent,
                    );
                }
            }
        }
    }
    for alternatives in index.values_mut() {
        alternatives.sort_unstable();
        alternatives.dedup_by_key(|(s, _)| *s);
    }
    index
});

fn adjacent(a: u8, b: u8) -> bool {
    // QWERTY rows are staggered by roughly a quarter and half a key.
    fn position(c: u8) -> (i32, i32) {
        for (row, (keys, offset)) in [("qwertyuiop", 0), ("asdfghjkl", 1), ("zxcvbnm", 3)]
            .into_iter()
            .enumerate()
        {
            if let Some(i) = keys.find(char::from(c)) {
                return (row as i32, 4 * i as i32 + offset);
            }
        }
        unreachable!("lowercase ASCII only")
    }
    let (r, x) = position(a);
    let (s, y) = position(b);
    r.abs_diff(s) <= 1 && x.abs_diff(y) <= 4
}

pub(crate) fn incoming(
    bundle: &Bundle,
    raw: &str,
    floor: usize,
    end: usize,
) -> Vec<(usize, SyllableId, Correction)> {
    let mut result = Vec::new();
    // Six letters plus one extra key. Build a normalized suffix in reverse.
    let mut buf = [0u8; 7];
    for (i, (offset, ch)) in raw[floor..end].char_indices().rev().take(7).enumerate() {
        buf[6 - i] = match ch {
            'ü' | 'Ü' => b'v',
            c if c.is_ascii_alphabetic() => c.to_ascii_lowercase() as u8,
            _ => break,
        };
        let start = floor + offset;
        if i == 0 {
            continue;
        }
        let Some(from) = anchor(raw, start, floor) else {
            continue;
        };
        let typed = &buf[6 - i..];
        let spelling = std::str::from_utf8(typed).unwrap();
        let hits = EDITS.get(spelling).map_or(&[][..], Vec::as_slice);
        for &(s, edit) in hits {
            if let Some(id) = bundle.syllable(s) {
                result.push((from, id, edit));
            }
        }

        // Testing up to seven deletions avoids storing every possible extra
        // letter for every possible position in the index.
        if typed.len() >= 3 {
            let mut shorter = [0u8; 6];
            for k in 0..typed.len() {
                if k > 0 && typed[k] == typed[k - 1] {
                    continue;
                }
                shorter[..k].copy_from_slice(&typed[..k]);
                shorter[k..typed.len() - 1].copy_from_slice(&typed[k + 1..]);
                let s = std::str::from_utf8(&shorter[..typed.len() - 1]).unwrap();
                if !hits.iter().any(|(candidate, _)| s == *candidate)
                    && let Some(id) = bundle.syllable(s)
                {
                    result.push((from, id, Correction::Extra));
                }
            }
        }
    }
    result
}
