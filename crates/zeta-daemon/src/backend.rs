//! Resource selection is independent of session lifetime. An active engine
//! holds its own package and personal view through the composition boundary.
use std::collections::BTreeMap;
use std::sync::Arc;

use zeta_core::{
    CandidateLang, DecoderKind, MemoryEntry, PinyinEngine,
    hybrid::{RimeMatches, RimeView},
};
use zeta_engine::{Bundle, Lang, LexemeKey, SYLLABLES};
use zeta_personal::{LearningView, Snapshot};

use crate::migration::{canonical_spelling, exact_words};

pub(crate) struct Assets<'a> {
    pub dictionary: Option<&'a Arc<Bundle>>,
    pub pinyin: &'a dyn PinyinEngine,
}

pub(crate) struct BackendDecision {
    pub name: &'static str,
    pub dictionary: Option<Arc<Bundle>>,
    pub reason: Option<&'static str>,
}

pub(crate) fn choose_backend(requested: DecoderKind, available: &Assets<'_>) -> BackendDecision {
    // Failed replacements never displace the last verified dictionary.
    let dictionary = available.dictionary.cloned();
    let (name, reason) = match requested {
        DecoderKind::Native if dictionary.is_some() => ("native", None),
        DecoderKind::Native
            if available.pinyin.available() && available.pinyin.name() == "librime" =>
        {
            (
                "librime",
                Some("native dictionary unavailable, using librime"),
            )
        }
        DecoderKind::Native => (
            "raw",
            Some("native dictionary and librime unavailable, preserving raw input"),
        ),
        DecoderKind::Rime if available.pinyin.available() => (available.pinyin.name(), None),
        DecoderKind::Rime => ("raw", Some("librime unavailable, preserving raw input")),
    };
    BackendDecision {
        name,
        dictionary,
        reason,
    }
}

pub(crate) struct Compatibility {
    pub dictionary: Option<Arc<Bundle>>,
    pub view: Arc<LearningView>,
}

/// A deleted key may no longer occur in either lexical index. Check all
/// possible exact readings of the old spelling against durable barriers.
/// This check can only veto a bias. It never teaches or chooses a reading.
fn forgotten(snapshot: &Snapshot, raw: &str, lang: Lang, text: &str) -> bool {
    if !snapshot.has_barriers() {
        return false;
    }
    if raw.len() > 256 {
        return true;
    }
    let Some(raw) = canonical_spelling(raw) else {
        return false;
    };
    fn visit(
        snapshot: &Snapshot,
        raw: &str,
        lang: Lang,
        text: &str,
        reading: &mut Vec<&'static str>,
        budget: &mut usize,
    ) -> bool {
        if raw.is_empty() {
            return LexemeKey::new(lang, reading, text).is_ok_and(|k| snapshot.barrier(&k) != 0);
        }
        for end in 1..=raw.len().min(6) {
            let Ok(id) = SYLLABLES.binary_search(&&raw[..end]) else {
                continue;
            };
            if *budget == 0 {
                return true;
            }
            *budget -= 1;
            reading.push(SYLLABLES[id]);
            if visit(
                snapshot,
                raw[end..].trim_start_matches('\''),
                lang,
                text,
                reading,
                budget,
            ) {
                return true;
            }
            reading.pop();
        }
        false
    }
    let mut budget = 4096;
    visit(snapshot, &raw, lang, text, &mut Vec::new(), &mut budget)
}

impl RimeView for Compatibility {
    fn lookup(&self, raw: &str, legacy: Option<MemoryEntry>) -> RimeMatches {
        let snapshot = self.view.snapshot();
        let exact =
            exact_words(raw, self.dictionary.as_deref(), self.view.as_ref()).unwrap_or_default();
        // Multiple canonical keys spelling the same surface are ambiguous.
        // An explicit apostrophe can disambiguate them on a later query.
        let mut unique = BTreeMap::new();
        for (key, score) in exact {
            unique
                .entry(key.text().to_owned())
                .and_modify(|v| *v = None)
                .or_insert(Some((key, score)));
        }
        let legacy = legacy.filter(|entry| {
            // A collected key owns its preference in either language. Do
            // not boost the same surface a second time from an old record.
            if snapshot.meta().generation != 0
                || unique
                    .get(&entry.preferred_text)
                    .is_some_and(|item| match item {
                        Some((key, _)) => snapshot.entry(key).is_some(),
                        None => true, // Competing readings cannot establish a unique bias.
                    })
            {
                return false;
            }
            if entry.preferred_lang != CandidateLang::Chinese {
                return !entry.preferred_text.chars().all(zeta_core::context::is_han)
                    && !forgotten(&snapshot, raw, Lang::English, &entry.preferred_text);
            }
            !snapshot.meta().legacy_suppressed()
                && !forgotten(&snapshot, raw, Lang::Chinese, &entry.preferred_text)
        });
        RimeMatches {
            legacy,
            words: unique.into_values().flatten().collect(),
        }
    }
}
