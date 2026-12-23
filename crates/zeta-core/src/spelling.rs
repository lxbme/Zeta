//! Incremental, bounded search over alternative syllable boundaries and spellings.
//! The graph contains pinyin only. Rime still decodes every surviving sentence.
use crate::lexicon::SYLLABLES;
use crate::{Candidate, CandidateLang, CandidateSource, PinyinEngine, context::is_cjk};
use std::{collections::HashMap, sync::LazyLock};

const WIDTH: usize = 24;
const MAX_QUERIES: usize = 5;
const MAX_EDITS: usize = 2;

#[derive(Clone, Copy)]
struct Edge {
    id: usize,
    penalty: i32,
}

// Index observed spellings once. Never scan the full syllable inventory per key.
static EDGES: LazyLock<HashMap<String, Vec<Edge>>> = LazyLock::new(|| {
    let mut map = HashMap::<String, Vec<Edge>>::new();
    for (id, &s) in SYLLABLES.iter().enumerate() {
        let mut add = |key: String, penalty: i32| {
            let edges = map.entry(key).or_default();
            if let Some(e) = edges.last_mut().filter(|e| e.id == id) {
                e.penalty = e.penalty.min(penalty);
            } else {
                edges.push(Edge { id, penalty });
            }
        };
        add(s.into(), 0);
        if s.len() < 2 {
            continue;
        }
        for (a, b) in [("zh", "z"), ("ch", "c"), ("sh", "s"), ("n", "l")] {
            for (from, to) in [(a, b), (b, a)] {
                if let Some(rest) = s.strip_prefix(from) {
                    if !rest.starts_with('h') {
                        add(format!("{to}{rest}"), 55);
                    }
                }
            }
        }
        if s.ends_with("ng") {
            add(s[..s.len() - 1].into(), 55);
        }
        if s.ends_with('n') {
            add(format!("{s}g"), 55);
        }
        for (i, c) in s.char_indices() {
            let mut doubled = s.to_string();
            doubled.insert(i, c);
            add(doubled, 19);
            if s.len() >= 3 {
                let mut omitted = s.to_string();
                omitted.remove(i);
                add(omitted, if i == 0 { 83 } else { 63 });
            }
            if i > 0 {
                let mut swapped = s.as_bytes().to_vec();
                swapped.swap(i - 1, i);
                add(String::from_utf8(swapped).unwrap(), 30);
            }
            // QWERTY row offsets in quarter-key units.
            let keys = |letter| {
                [(0, "qwertyuiop"), (1, "asdfghjkl"), (3, "zxcvbnm")]
                    .into_iter()
                    .enumerate()
                    .find_map(|(row, (offset, letters))| {
                        letters.find(letter).map(|col| (row, 4 * col + offset))
                    })
                    .unwrap()
            };
            let (row, col) = keys(c);
            for other in 'a'..='z' {
                let (r, k) = keys(other);
                if c != other && r.abs_diff(row) <= 1 && k.abs_diff(col) <= 4 {
                    let mut typo = s.to_string();
                    typo.replace_range(i..i + 1, &other.to_string());
                    add(typo, 65);
                }
                if i > 0 && s.len() >= 3 {
                    let mut extra = s.to_string();
                    extra.insert(i, other);
                    add(extra, 81);
                }
            }
        }
    }
    map
});

#[derive(Default, Clone)]
struct Path {
    keys: String,
    last: Option<usize>,
    cost: i32,
    edits: usize,
    last_edit: usize,
    // A session learns from explicit choices only. Track a single unambiguous edit.
    change: Option<(String, usize)>,
}

#[derive(Default)]
pub(crate) struct SpellingSearch {
    raw: String,
    columns: Vec<Vec<Path>>,
    choices: HashMap<String, (String, usize)>,
    learned: HashMap<(String, usize), u8>,
}

impl SpellingSearch {
    pub fn reset(&mut self) {
        self.raw.clear();
        self.columns.clear();
        self.choices.clear();
    }

    pub fn learn(&mut self, raw: &str, text: &str) {
        if raw == self.raw
            && let Some(key) = self.choices.get(text)
        {
            let n = self.learned.entry(key.clone()).or_default();
            *n = (*n + 1).min(3);
            self.columns.clear();
        }
    }

    fn extend(&mut self, input: &str, pinyin: &dyn PinyinEngine) {
        // A backspace or mid-composition edit invalidates only the changed suffix.
        let common = input
            .bytes()
            .zip(self.raw.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        self.columns.truncate(common + 1);
        self.raw.clear();
        self.raw.push_str(input);
        if self.columns.is_empty() {
            self.columns.push(vec![Path::default()]);
        }
        let bigrams = pinyin.bigrams();
        for end in self.columns.len()..=input.len() {
            let mut paths = Vec::new();
            for start in end.saturating_sub(7)..end {
                let observed = &input[start..end];
                let Some(edges) = EDGES.get(observed) else {
                    continue;
                };
                for edge in edges {
                    let s = SYLLABLES[edge.id];
                    let changed = edge.penalty != 0;
                    let learned = if changed && !self.learned.is_empty() {
                        self.learned
                            .get(&(observed.to_owned(), edge.id))
                            .copied()
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    for prev in &self.columns[start] {
                        if changed && prev.edits >= MAX_EDITS {
                            continue;
                        }
                        let pair = prev
                            .last
                            .and_then(|a| bigrams.as_ref().map(|m| m.score(a, edge.id)))
                            .unwrap_or(0);
                        let mut next = prev.clone();
                        next.cost += 36 + edge.penalty - pair - 5 * i32::from(learned);
                        if s.len() == 1 {
                            next.cost += 33;
                        }
                        if changed {
                            next.edits += 1;
                            next.last_edit = end;
                            next.change = Some((observed.to_string(), edge.id));
                        }
                        next.keys.push_str(s);
                        next.last = Some(edge.id);
                        paths.push(next);
                    }
                }
            }
            paths.sort_by_key(|p| p.cost);
            let mut beam = Vec::<Path>::new();
            for p in paths {
                if beam.iter().all(|q| q.keys != p.keys) {
                    beam.push(p);
                    if beam.len() == WIDTH {
                        break;
                    }
                }
            }
            self.columns.push(beam);
        }
    }

    pub fn add_candidates(
        &mut self,
        raw: &str,
        pinyin: &dyn PinyinEngine,
        candidates: &mut Vec<Candidate>,
        full: bool,
    ) {
        self.choices.clear();
        self.extend(raw, pinyin);
        let paths = self.columns.last().unwrap();
        let exact = paths.iter().find(|p| p.edits == 0).map(|p| p.cost);
        let Some(best) = paths.first() else { return };
        // Do not try to "repair" the unfinished last syllable. Require evidence
        // for a correction of already valid pinyin and preserve the literal reading.
        let plausible = paths.iter().filter(|p| {
            p.edits > 0
                && p.last_edit < raw.len()
                && p.keys != raw
                && p.cost <= best.cost + (if !full && best.edits == 1 { 36 } else { 64 })
                && (!full || exact.is_some_and(|c| p.cost <= c + 53))
        });
        for (i, p) in plausible.take(MAX_QUERIES).enumerate() {
            let Some(item) = pinyin.query(&p.keys, 1).into_iter().next() else {
                continue;
            };
            if !item.text.chars().all(is_cjk) || item.text.chars().count() < 4 {
                continue;
            }
            if p.edits == 1
                && let Some(change) = &p.change
            {
                self.choices.insert(item.text.clone(), change.clone());
            }
            let strong =
                (!full || exact.is_some_and(|c| p.cost + 20 < c)) && p.cost <= best.cost + 10;
            let base = if strong {
                1.018
            } else if exact.is_some_and(|c| p.cost > c + 35) {
                0.88
            } else {
                0.975
            };
            let score = base - i as f32 * 0.018;
            candidates.push(Candidate {
                text: item.text,
                raw_input: raw.to_owned(),
                score,
                lang: CandidateLang::Chinese,
                source: CandidateSource::PinyinCorrection,
                comment: Some("拼音纠错".into()),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MockPinyinEngine;

    #[test]
    fn edits_cover_extra_keys_and_vertical_neighbors() {
        for (typed, want) in [
            ("xiua", "xia"),
            ("xka", "xia"),
            ("jign", "jing"),
            ("jin", "jing"),
            ("nian", "lian"),
            ("zang", "zhang"),
            ("shng", "shang"),
        ] {
            assert!(
                EDGES
                    .get(typed)
                    .is_some_and(|edges| edges.iter().any(|e| SYLLABLES[e.id] == want)),
                "{typed}"
            );
        }
    }

    #[test]
    fn incremental_and_cold_search_agree_after_undo_and_retyping() {
        let engine = MockPinyinEngine::default();
        let mut search = SpellingSearch::default();
        for raw in [
            "woqubeijignkaihui",
            "woqubeijign",
            "woqubeijinkaihui",
            "womingtianqubeijing",
        ] {
            search.extend(raw, &engine);
            let mut cold = SpellingSearch::default();
            cold.extend(raw, &engine);
            let keys = |s: &SpellingSearch| {
                s.columns
                    .last()
                    .unwrap()
                    .iter()
                    .map(|p| (p.keys.clone(), p.cost))
                    .collect::<Vec<_>>()
            };
            assert_eq!(keys(&search), keys(&cold));
            assert!(search.columns.iter().all(|c| c.len() <= WIDTH));
        }
    }

    #[test]
    fn learning_requires_manual_confirmation_and_is_bounded() {
        let mut search = SpellingSearch::default();
        let raw = "woqubeijignkaihui";
        let engine = MockPinyinEngine::default();
        let cost = |s: &mut SpellingSearch| {
            s.extend(raw, &engine);
            s.columns
                .last()
                .unwrap()
                .iter()
                .find(|p| p.keys == "woqubeijingkaihui")
                .unwrap()
                .cost
        };
        let initial = cost(&mut search);
        search.choices.insert(
            "我去北京开会".into(),
            ("jign".into(), SYLLABLES.binary_search(&"jing").unwrap()),
        );
        search.learn("stale", "我去北京开会");
        assert_eq!(initial, cost(&mut search));
        search.learn(raw, "我去北京开会");
        let learned = cost(&mut search);
        assert!(learned < initial);
        for _ in 0..20 {
            search.learn(raw, "我去北京开会");
        }
        assert!(cost(&mut search) > initial - 30);
    }
}
