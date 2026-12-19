use super::{Candidate, CandidateLang, InputMode, PinyinBadge, ZetaEngine};

impl ZetaEngine {
    /// Reuse the same ranked candidate that Space will commit.
    pub fn current_pinyin_badge(&self) -> Option<PinyinBadge> {
        if self.config.general.input_mode != InputMode::StreamBadge
            || self.stream_word.is_empty()
            || self.effective_input_mode() != InputMode::StreamBadge
            || self.is_password_field
        {
            return None;
        }
        let top = self.candidates.first()?;
        let (highlight_start, highlight_end) =
            compute_pinyin_highlight_range(&self.stream_word, top)?;
        Some(PinyinBadge {
            raw: self.stream_word.clone(),
            highlight_start,
            highlight_end,
            preview: top.text.clone(),
        })
    }
}

/// Computes the `(highlight_start, highlight_end)` byte range inside `raw` that Zeta classifies
/// as potential Chinese pinyin. Returns `None` when `raw` would stay plain ASCII English.
fn compute_pinyin_highlight_range(raw: &str, top: &Candidate) -> Option<(usize, usize)> {
    if raw.len() < 2 {
        return None;
    }
    match top.lang {
        CandidateLang::English => None,
        CandidateLang::Chinese => Some((0, raw.len())),
        CandidateLang::Mixed => {
            let raw_bytes = raw.as_bytes();
            let top_trimmed = top.text.trim();
            let top_bytes = top_trimmed.as_bytes();

            let mut start = 0usize;
            let mut top_start = 0usize;
            while start < raw_bytes.len()
                && top_start < top_bytes.len()
                && raw_bytes[start].is_ascii_alphabetic()
                && top_bytes[top_start].is_ascii_alphabetic()
                && raw_bytes[start].eq_ignore_ascii_case(&top_bytes[top_start])
            {
                start += 1;
                top_start += 1;
            }
            let prefix_boundary_ok = start > 0
                && (top_start == top_bytes.len() || !top_bytes[top_start].is_ascii_alphabetic());
            if !prefix_boundary_ok {
                start = 0;
                top_start = 0;
            }

            let mut end = raw_bytes.len();
            let mut top_end = top_bytes.len();
            while end > start
                && top_end > top_start
                && raw_bytes[end - 1].is_ascii_alphabetic()
                && top_bytes[top_end - 1].is_ascii_alphabetic()
                && raw_bytes[end - 1].eq_ignore_ascii_case(&top_bytes[top_end - 1])
            {
                end -= 1;
                top_end -= 1;
            }
            let suffix_boundary_ok = end < raw_bytes.len()
                && (top_end == 0 || !top_bytes[top_end - 1].is_ascii_alphabetic());
            if !suffix_boundary_ok {
                end = raw_bytes.len();
            }

            if start < end {
                Some((start, end))
            } else {
                Some((0, raw.len()))
            }
        }
    }
}
