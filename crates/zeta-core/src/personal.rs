//! Whole-spelling lookup for collected words, independent of the active decoder.
//! Follow only live prefixes in the personal index. Apostrophes are hard boundaries.
use zeta_personal::{Lang, PersonalHit, PersonalView, SYLLABLES, Snapshot, SyllableId};

use crate::{Candidate, CandidateLang, CandidateSource};

pub(crate) fn exact(snapshot: &Snapshot, raw: &str, protect_literal: bool) -> Vec<Candidate> {
    if snapshot.entries().next().is_none()
        || raw.is_empty()
        || raw.len() > 512
        || raw
            .split('\'')
            .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_lowercase()))
    {
        return Vec::new();
    }
    let mut words = Vec::new();
    let mut pending = vec![(raw, Vec::new())];
    let mut budget = 4096usize;
    while let Some((rest, mut prefix)) = pending.pop() {
        for n in 1..=rest.len().min(6) {
            let Ok(id) = SYLLABLES.binary_search(&&rest[..n]) else {
                continue;
            };
            if budget == 0 {
                return Vec::new();
            }
            budget -= 1;
            prefix.push(SyllableId(id as u16));
            let tail = rest[n..].strip_prefix('\'').unwrap_or(&rest[n..]);
            let mut longer = false;
            snapshot.visit(&prefix, &mut |hit| {
                longer |= hit.has_children();
                let PersonalHit::Word { key, .. } = hit else {
                    return;
                };
                if !tail.is_empty() {
                    return;
                }
                // Explicit choices only. Do not apply experimental frequency,
                // bigram or mined-phrase scores to ordinary Rime candidates.
                let Some(entry) = snapshot.entry(key) else {
                    return;
                };
                if !entry.flags.retained && entry.explicit == 0 {
                    return;
                }
                let lang = match key.lang() {
                    Lang::Chinese => CandidateLang::Chinese,
                    Lang::English => CandidateLang::English,
                };
                let score = if protect_literal {
                    0.92
                } else if prefix.len() == 1 {
                    0.99
                } else {
                    1.08
                };
                words.push(Candidate {
                    text: key.text().into(),
                    raw_input: raw.into(),
                    lang,
                    score,
                    source: CandidateSource::Memory,
                    comment: Some("个人词库".into()),
                });
            });
            if longer && !tail.is_empty() {
                pending.push((tail, prefix.clone()));
            }
            prefix.pop();
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_personal::{LexemeKey, PersonalService, VolatileStore};

    #[test]
    fn exact_match_keeps_boundaries_and_forget_is_per_reading() {
        let service = PersonalService::new(Box::new(VolatileStore::new().unwrap())).unwrap();
        let collect = |lang, reading: &[&str], text| {
            let key = LexemeKey::new(lang, reading, text).unwrap();
            assert!(service.collect(&service.view(), key.clone()).accepted());
            key
        };
        let city = collect(Lang::Chinese, &["xi", "an"], "西岸");
        collect(Lang::Chinese, &["xian"], "线");
        collect(Lang::English, &["ze", "ta"], "Zeta");
        let snap = service.snapshot();
        assert_eq!(exact(&snap, "xian", false).len(), 2);
        let words = exact(&snap, "xi'an", false);
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].text, "西岸");
        for raw in ["'xian", "xian'", "x'ian", "xi''an", "XiAn", "西岸"] {
            assert!(exact(&snap, raw, false).is_empty());
        }
        let english = exact(&snap, "zeta", true);
        assert_eq!(english[0].text, "Zeta");
        assert_eq!(english[0].lang, CandidateLang::English);
        assert!(english[0].score < 1.0);
        assert!(service.forget(city).accepted());
        assert_eq!(exact(&snap, "xian", false).len(), 2);
        assert_eq!(exact(&service.snapshot(), "xian", false)[0].text, "线");
        assert!(exact(&service.snapshot(), "xi'an", false).is_empty());
    }
}
