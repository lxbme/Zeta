//! Resource selection is independent of session lifetime. An active engine
//! holds its own package and personal view through the composition boundary.
use std::collections::BTreeMap;
use std::sync::Arc;

use zeta_core::{
    CandidateLang, DecoderKind, MemoryEntry, PinyinEngine,
    hybrid::{RimeMatches, RimeView},
};
use zeta_engine::Bundle;
use zeta_personal::LearningView;

use crate::migration::exact_words;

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
            if snapshot.meta().generation != 0 {
                return false;
            }
            if entry.preferred_lang != CandidateLang::Chinese {
                return !entry.preferred_text.chars().all(zeta_core::context::is_han);
            }
            if snapshot.meta().legacy_suppressed() {
                return false;
            }
            match unique.get(&entry.preferred_text) {
                Some(Some((key, _))) => snapshot.entry(key).is_none() && snapshot.barrier(key) == 0,
                // A profile without a dictionary can still use its original
                // preferences until there might be a forgotten lexical key.
                _ => snapshot.meta().seq == 0,
            }
        });
        RimeMatches {
            legacy,
            words: unique.into_values().flatten().collect(),
        }
    }
}
