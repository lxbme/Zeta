//! Literal arcs compete with Mandarin words. Protected ranges cannot be
//! crossed, including by a correction. Personal evidence never joins over one.

use std::ops::Range;

use crate::{DecodeInput, Lang, LexemeKey, PathSegment};

#[derive(Debug, Clone, PartialEq)]
pub struct LiteralSpan {
    /// Half-open byte range in the original input.
    pub keys: Range<usize>,
    /// Display form supplied by the caller's lexicon.
    pub text: String,
    /// Additive log score, bounded to [-64, 8]. Higher favours this reading.
    pub language_prior: f32,
    /// Protect this range verbatim. Ignores the supplied display form.
    pub passthrough: bool,
}

// A small offline seed. The host can provide its own technical vocabulary,
// phrase normalization and user-dictionary hits without an engine dependency.
const TECH: &[&str] = &[
    "api", "code", "docker", "git", "github", "http", "json", "linux", "log", "python", "review",
    "rust", "sql", "vscode",
];

fn punctuation(c: char) -> bool {
    matches!(
        c,
        ',' | '，' | '.' | '。' | '!' | '！' | '?' | '？' | ':' | '：' | ';' | '；'
    )
}

fn protected(raw: &str, keys: Range<usize>) -> LiteralSpan {
    LiteralSpan {
        text: raw[keys.clone()].into(),
        keys,
        language_prior: 0.,
        passthrough: true,
    }
}

fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

#[derive(Default)]
pub(crate) struct Literals {
    /// Sorted by end. Several competing spellings may reach one column.
    pub arcs: Vec<LiteralSpan>,
    barriers: Vec<Range<usize>>,
}

impl Literals {
    pub fn prepare(input: &DecodeInput) -> Option<Self> {
        let raw = &input.raw;
        if input.literals.len() > 512 {
            return None;
        }
        let mut arcs = Vec::new();
        for span in &input.literals {
            let original = raw.get(span.keys.clone())?;
            if original.is_empty() || !span.language_prior.is_finite() {
                return None;
            }
            if span.passthrough {
                arcs.push(protected(raw, span.keys.clone()));
            } else if span.text.len() > 512
                || span.text.trim().is_empty()
                || span.text.chars().any(char::is_control)
            {
                return None;
            } else {
                arcs.push(span.clone());
            }
        }

        let lower = raw.to_ascii_lowercase();
        let mut skip = 0;
        for (i, c) in raw.char_indices() {
            if i < skip {
                continue;
            }
            if let Some(span) = input
                .literals
                .iter()
                .find(|s| s.passthrough && s.keys.start == i)
            {
                skip = span.keys.end;
                continue;
            }
            // Hostnames, addresses and identifiers need an explicit range
            // before we can safely mix anything with them.
            if matches!(c, '@' | '/' | '\\' | '_') || (c == '.' && i + 1 < raw.len()) {
                return None;
            }
            let tail = &lower[i..];
            let version = tail.strip_prefix('v').unwrap_or(tail);
            if version.starts_with(|c: char| c.is_ascii_digit()) {
                // Dotted versions, including v1 and v1.2.3, are atomic.
                let mut n = tail.len() - version.len();
                let mut digits = 0;
                for b in version.bytes() {
                    if b.is_ascii_digit() {
                        digits += 1;
                    } else if b == b'.'
                        && digits > 0
                        && tail.as_bytes().get(n + 1).is_some_and(u8::is_ascii_digit)
                    {
                        digits = 0;
                    } else {
                        break;
                    }
                    n += 1;
                }
                if !tail.starts_with('v') && !tail[..n].contains('.') {
                    return None;
                }
                skip = i + n;
                if !arcs.iter().any(|s| s.keys == (i..skip)) {
                    arcs.push(protected(raw, i..skip));
                }
                continue;
            }
            if punctuation(c) {
                let keys = i..i + c.len_utf8();
                if !arcs.iter().any(|s| s.keys == keys) {
                    arcs.push(protected(raw, keys));
                }
                continue;
            }
            for word in TECH {
                if tail.starts_with(word) {
                    let keys = i..i + word.len();
                    if !input.literals.iter().any(|s| s.keys == keys) {
                        arcs.push(LiteralSpan {
                            text: raw[keys.clone()].to_owned(),
                            keys,
                            language_prior: -2.,
                            passthrough: false,
                        });
                    }
                }
            }
        }
        // Unknown camelCase boundaries indicate an identifier. A recognized
        // brand (including internal capitals) supplies its own literal arc.
        for (i, pair) in raw.as_bytes().windows(2).enumerate() {
            if pair[0].is_ascii_lowercase()
                && pair[1].is_ascii_uppercase()
                && !arcs.iter().any(|s| s.keys.contains(&(i + 1)))
            {
                return None;
            }
        }

        arcs.sort_unstable_by(|a, b| {
            (a.keys.end, a.keys.start, &a.text)
                .cmp(&(b.keys.end, b.keys.start, &b.text))
                .then_with(|| b.language_prior.total_cmp(&a.language_prior))
        });
        let mut barriers: Vec<_> = input
            .fixed
            .iter()
            .map(|s| s.keys.clone())
            .chain(
                arcs.iter()
                    .filter(|s| s.passthrough)
                    .map(|s| s.keys.clone()),
            )
            .collect();
        barriers.sort_by_key(|r| r.start);
        if barriers.windows(2).any(|pair| overlaps(&pair[0], &pair[1])) {
            return None;
        }
        arcs.retain(|s| s.passthrough || !barriers.iter().any(|r| overlaps(r, &s.keys)));
        Some(Self { arcs, barriers })
    }

    pub fn ending(&self, end: usize) -> &[LiteralSpan] {
        &self.arcs[self.arcs.partition_point(|s| s.keys.end < end)
            ..self.arcs.partition_point(|s| s.keys.end <= end)]
    }

    /// The earliest legal start for Mandarin arcs at this endpoint.
    pub fn floor(&self, end: usize) -> usize {
        let before = self.barriers.partition_point(|r| r.start < end);
        self.barriers[..before].last().map_or(0, |r| r.end.min(end))
    }
}

/// Require an exact path across case transitions. In an identifier such as
/// getLog, a valid technical suffix never authorizes "correcting" the prefix.
pub(crate) fn case_boundary(raw: &str) -> bool {
    raw.as_bytes()
        .windows(2)
        .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase())
}

pub(crate) fn language(key: Option<&LexemeKey>, text: &str) -> Option<Lang> {
    match key {
        Some(key) => Some(key.lang()),
        None if text == "'" || text.starts_with(punctuation) => None,
        None => Some(Lang::English),
    }
}

pub(crate) fn space_between(left: Option<Lang>, right: Option<Lang>, auto_space: bool) -> bool {
    match (left, right) {
        (Some(Lang::English), Some(Lang::English)) => true,
        (Some(l), Some(r)) => auto_space && l != r,
        _ => false,
    }
}

pub(crate) fn render(segments: &[PathSegment], input: &DecodeInput) -> String {
    // Technical fragments alone do not imply word breaks in an identifier.
    if input.literals.is_empty()
        && input.fixed.is_empty()
        && case_boundary(&input.raw)
        && !segments
            .iter()
            .any(|s| s.key.as_ref().is_some_and(|k| k.lang() == Lang::Chinese))
    {
        return input.raw.clone();
    }
    let auto_space = input.auto_space_cjk_latin;
    let mut output = String::new();
    let mut previous = None;
    for s in segments {
        let language = language(s.key.as_ref(), &s.text);
        if space_between(previous, language, auto_space) {
            output.push(' ');
        }
        output.push_str(&s.text);
        previous = language;
    }
    output
}
