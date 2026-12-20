use crate::WordId;
use crate::asset::Word;

/// One extra bucket gives personal-only words a finite base score.
pub struct Model {
    unseen: f32,
    rows: Vec<Row>,
    continuations: Vec<(WordId, f32)>,
}

struct Row {
    unigram: f32,
    backoff: f32,
    start: usize,
}

impl Model {
    /// Counts are sorted by (history, continuation) and validated on load.
    /// Interpolation uses four pseudo-observations from the unigram model.
    /// A history with n observations has lambda = n / (n + 4).
    pub(crate) fn new(words: &[Word], pairs: &[(WordId, WordId, u64)]) -> Self {
        const PRIOR: f64 = 4.0;
        let mass = |w: &Word| w.frequency.unwrap_or(0) as f64 + 1.0;
        let total = 1.0 + words.iter().map(mass).sum::<f64>();
        let mut continuations = Vec::with_capacity(pairs.len());
        let mut rows = Vec::with_capacity(words.len());
        let mut remaining = pairs;
        for (i, word) in words.iter().enumerate() {
            let n = remaining
                .iter()
                .take_while(|(left, _, _)| left.0 as usize == i)
                .count();
            let (seen, rest) = remaining.split_at(n);
            remaining = rest;
            let norm = PRIOR + seen.iter().map(|p| p.2 as f64).sum::<f64>();
            rows.push(Row {
                unigram: (mass(word) / total).ln() as f32,
                backoff: (PRIOR / norm).ln() as f32,
                start: continuations.len(),
            });
            for &(_, next, count) in seen {
                let base = mass(&words[next.0 as usize]) / total;
                let conditional = (count as f64 + PRIOR * base) / norm;
                continuations.push((next, conditional.ln() as f32));
            }
        }
        Self {
            unseen: (1.0 / total).ln() as f32,
            rows,
            continuations,
        }
    }

    pub fn log_prob(&self, prev: Option<WordId>, word: WordId) -> f32 {
        let Some(current) = self.rows.get(word.0 as usize) else {
            return self.unseen_log_prob(prev);
        };
        let Some(i) = prev
            .map(|id| id.0 as usize)
            .filter(|&i| i < self.rows.len())
        else {
            return current.unigram;
        };
        let row = &self.rows[i];
        let end = self
            .rows
            .get(i + 1)
            .map_or(self.continuations.len(), |r| r.start);
        let seen = &self.continuations[row.start..end];
        match seen.binary_search_by_key(&word, |p| p.0) {
            Ok(index) => seen[index].1,
            Err(_) => row.backoff + current.unigram,
        }
    }

    pub fn unseen_log_prob(&self, prev: Option<WordId>) -> f32 {
        self.unseen
            + prev
                .and_then(|id| self.rows.get(id.0 as usize))
                .map_or(0.0, |row| row.backoff)
    }

    pub fn unigram_only(&self) -> bool {
        self.continuations.is_empty()
    }
}
