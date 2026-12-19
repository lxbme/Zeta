use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::config::ZetaConfig;

const BUILTIN_TECH_CORE: &str = include_str!("../../../data/lexicon/tech_core.txt");
const BUILTIN_ENGLISH_COMMON: &str = include_str!("../../../data/lexicon/english_common.txt");
const BUILTIN_PHRASES: &str = include_str!("../../../data/lexicon/phrases.tsv");

/// Tiered, frequency-ranked English, Technical, and Phrase Lexicon with morphological
/// inflection support and SymSpell edit-distance-1 typo recovery.
#[derive(Debug, Clone)]
pub struct EnglishLexicon {
    /// All known English/tech/user words (lowercase).
    words: HashSet<String>,
    /// Tier 2 frequency ranks (1 = most frequent, from `english_common.txt` line order).
    word_ranks: HashMap<String, u32>,
    /// Tier 1: high-frequency programming / AI / DevOps / productivity tokens.
    strong_tech_words: HashSet<String>,
    /// Tier 3: user-defined custom words from `~/.config/zeta/user_words.txt` or extra files.
    user_words: HashSet<String>,
    /// Words that are valid in BOTH English and full Mandarin Pinyin (`he`, `ai`, `can`, etc.).
    ambiguous_with_pinyin: HashSet<String>,
    /// Common shell/CLI command heads for Terminal L0 pass-through.
    cli_commands: HashSet<String>,
    /// Unspaced compact phrase -> component words (e.g. `"codereview"` -> `["code", "review"]`).
    compact_phrases: HashMap<String, Vec<String>>,
    /// Spaced phrase bigram table: prev word -> set of valid next words (e.g. `"check"` -> `{"in", "out", "up"}`).
    bigram_phrases: HashMap<String, HashSet<String>>,
    /// Priority-ordered SymSpell vocabulary for fast edit-distance-1 typo recovery.
    symspell_vocab: Vec<String>,
    /// SymSpell 1-char deletion key -> indices into `symspell_vocab` (sorted by priority).
    symspell_deletes: HashMap<String, Vec<u32>>,
}

impl Default for EnglishLexicon {
    fn default() -> Self {
        Self::new_builtin()
    }
}

impl EnglishLexicon {
    pub fn new_builtin() -> Self {
        let mut lex = Self {
            words: HashSet::with_capacity(32768),
            word_ranks: HashMap::with_capacity(32768),
            strong_tech_words: HashSet::with_capacity(1536),
            user_words: HashSet::new(),
            ambiguous_with_pinyin: HashSet::with_capacity(2048),
            cli_commands: default_cli_commands(),
            compact_phrases: HashMap::with_capacity(256),
            bigram_phrases: HashMap::with_capacity(256),
            symspell_vocab: Vec::new(),
            symspell_deletes: HashMap::new(),
        };

        lex.load_word_str(BUILTIN_TECH_CORE, true, false);
        lex.load_word_str(BUILTIN_ENGLISH_COMMON, false, false);
        lex.load_phrases_str(BUILTIN_PHRASES);
        lex.rebuild_ambiguous_index();
        lex.rebuild_symspell_index();
        lex
    }

    pub fn from_config(cfg: &ZetaConfig) -> Self {
        let mut lex = Self::new_builtin();

        let user_path = cfg.resolved_user_words_path();
        if user_path.exists() {
            let _ = lex.load_user_file(&user_path);
        }
        for path in &cfg.lexicon.extra_word_files {
            if path.exists() {
                let _ = lex.load_word_file(path, false, true);
            }
        }
        for path in &cfg.lexicon.extra_phrase_files {
            if path.exists() {
                let _ = lex.load_phrases_file(path);
            }
        }
        lex.rebuild_ambiguous_index();
        lex.rebuild_symspell_index();
        lex
    }

    pub fn load_word_file(&mut self, path: &Path, is_tech: bool, is_user: bool) -> std::io::Result<()> {
        let content = std::fs::read_to_string(path)?;
        self.load_word_str(&content, is_tech, is_user);
        Ok(())
    }

    pub fn load_phrases_file(&mut self, path: &Path) -> std::io::Result<()> {
        let content = std::fs::read_to_string(path)?;
        self.load_phrases_str(&content);
        Ok(())
    }

    /// Loads a user lexicon file supporting both single words and tab-separated phrases.
    pub fn load_user_file(&mut self, path: &Path) -> std::io::Result<()> {
        let content = std::fs::read_to_string(path)?;
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.contains('\t') || line.contains(' ') {
                self.load_phrase_line(line);
            } else {
                let w = line.to_ascii_lowercase();
                if !w.is_empty() {
                    self.words.insert(w.clone());
                    self.user_words.insert(w);
                }
            }
        }
        Ok(())
    }

    pub fn add_user_word(&mut self, word: &str) {
        let w = word.trim().to_ascii_lowercase();
        if !w.is_empty() {
            self.words.insert(w.clone());
            self.user_words.insert(w.clone());
            if w.len() >= 2 && !has_doubled_vowel(&w) && is_valid_full_pinyin_sequence(&w) {
                self.ambiguous_with_pinyin.insert(w.clone());
            } else if w.len() >= 4 && w.bytes().all(|b| b.is_ascii_lowercase()) {
                self.index_symspell_word(&w);
            }
        }
    }

    fn load_word_str(&mut self, content: &str, is_tech: bool, is_user: bool) {
        let mut common_rank: u32 = self.word_ranks.len() as u32;
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let word = line.to_ascii_lowercase();
            if word.is_empty() {
                continue;
            }
            self.words.insert(word.clone());
            if is_tech {
                self.strong_tech_words.insert(word.clone());
            } else if !is_user {
                common_rank += 1;
                self.word_ranks.entry(word.clone()).or_insert(common_rank);
            }
            if is_user {
                self.user_words.insert(word);
            }
        }
    }

    fn load_phrases_str(&mut self, content: &str) {
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            self.load_phrase_line(line);
        }
    }

    fn load_phrase_line(&mut self, line: &str) {
        let mut cols = line.split('\t');
        let phrase_raw = cols.next().unwrap_or_default().trim();
        let compact_col = cols.next().map(str::trim).filter(|s| !s.is_empty());

        let parts: Vec<String> = phrase_raw
            .split_whitespace()
            .map(|p| p.to_ascii_lowercase())
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            return;
        }

        // Register spaced bigram pairs (`check` -> `in`, `pull` -> `request`, etc.)
        for win in parts.windows(2) {
            self.bigram_phrases
                .entry(win[0].clone())
                .or_default()
                .insert(win[1].clone());
        }
        for p in &parts {
            self.words.insert(p.clone());
        }

        // Register compact unspaced expansion (`codereview` -> `["code", "review"]`)
        if parts.len() >= 2 {
            let compact = compact_col
                .map(|c| c.to_ascii_lowercase())
                .unwrap_or_else(|| parts.concat());
            if compact.len() >= 4 {
                self.compact_phrases.insert(compact, parts);
            }
        }
    }

    fn rebuild_ambiguous_index(&mut self) {
        self.ambiguous_with_pinyin.clear();
        for w in &self.words {
            if w.len() >= 2 && !has_doubled_vowel(w) && is_valid_full_pinyin_sequence(w) {
                self.ambiguous_with_pinyin.insert(w.clone());
            }
        }
        // Keep `aaa` marked ambiguous with pinyin (`啊啊啊`) for L2 verification
        self.ambiguous_with_pinyin.insert("aaa".to_string());
    }

    fn rebuild_symspell_index(&mut self) {
        self.symspell_vocab.clear();
        self.symspell_deletes.clear();

        let mut candidates: Vec<(u8, u32, String)> = Vec::with_capacity(14000);
        let mut seen: HashSet<String> = HashSet::with_capacity(14000);

        // Priority 0: user words
        for w in &self.user_words {
            if is_symspell_eligible(w) && seen.insert(w.clone()) {
                candidates.push((0, 0, w.clone()));
            }
        }
        // Priority 1: strong tech core
        for w in &self.strong_tech_words {
            if is_symspell_eligible(w) && seen.insert(w.clone()) {
                let rank = self.word_ranks.get(w).copied().unwrap_or(500);
                candidates.push((1, rank, w.clone()));
            }
        }
        // Priority 2: top 12,000 common English words
        for (w, &rank) in &self.word_ranks {
            if rank <= 12_000 && is_symspell_eligible(w) && seen.insert(w.clone()) {
                candidates.push((2, rank, w.clone()));
            }
        }

        candidates.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        self.symspell_vocab.reserve(candidates.len());
        self.symspell_deletes.reserve(candidates.len() * 5);

        for (_, _, w) in candidates {
            self.index_symspell_word(&w);
        }
    }

    fn index_symspell_word(&mut self, word: &str) {
        let idx = self.symspell_vocab.len() as u32;
        self.symspell_vocab.push(word.to_string());
        let bytes = word.as_bytes();
        let mut buf = String::with_capacity(bytes.len().saturating_sub(1));
        for i in 0..bytes.len() {
            buf.clear();
            buf.push_str(&word[..i]);
            buf.push_str(&word[i + 1..]);
            let entry = self.symspell_deletes.entry(buf.clone()).or_default();
            if entry.len() < 8 && !entry.contains(&idx) {
                entry.push(idx);
            }
        }
    }

    pub fn stats(&self) -> (usize, usize, usize, usize) {
        (
            self.words.len(),
            self.strong_tech_words.len(),
            self.compact_phrases.len(),
            self.user_words.len(),
        )
    }

    pub fn contains(&self, word: &str) -> bool {
        self.words.contains(&word.to_ascii_lowercase())
    }

    pub fn common_rank(&self, word: &str) -> Option<u32> {
        self.word_ranks.get(&word.to_ascii_lowercase()).copied()
    }

    /// Lightweight morphological inflection lookup (`-s`, `-es`, `-ies`, `-ed`, `-ied`, `-ing`, `-er`, `-ers`, `-ly`).
    /// Returns the matched base word in `self.words` when `word` is not directly listed.
    pub fn inflection_base(&self, word: &str) -> Option<String> {
        let lower = word.to_ascii_lowercase();
        let len = lower.len();
        if len < 5
            || !lower.bytes().all(|b| b.is_ascii_lowercase())
            || self.words.contains(&lower)
            || is_valid_full_pinyin_sequence(&lower)
        {
            return None;
        }

        // `-ies` -> `-y` (queries -> query, retries -> retry)
        if let Some(stem) = lower.strip_suffix("ies")
            && stem.len() >= 3
        {
            let base = format!("{stem}y");
            if self.words.contains(&base) {
                return Some(base);
            }
        }
        // `-ied` -> `-y` (copied -> copy, applied -> apply)
        if let Some(stem) = lower.strip_suffix("ied")
            && stem.len() >= 3
        {
            let base = format!("{stem}y");
            if self.words.contains(&base) {
                return Some(base);
            }
        }
        // `-ing` -> stem / stem+e / undoubled consonant (updating -> update, logging -> log, running -> run)
        if let Some(stem) = lower.strip_suffix("ing")
            && stem.len() >= 3
        {
            if self.words.contains(stem) {
                return Some(stem.to_string());
            }
            let with_e = format!("{stem}e");
            if self.words.contains(&with_e) {
                return Some(with_e);
            }
            let sb = stem.as_bytes();
            if sb.len() >= 4 && sb[sb.len() - 1] == sb[sb.len() - 2] {
                let undoubled = &stem[..stem.len() - 1];
                if self.words.contains(undoubled) {
                    return Some(undoubled.to_string());
                }
            }
        }
        // `-ed` -> stem / stem+e / undoubled consonant (installed -> install, typed -> type, plugged -> plug)
        if let Some(stem) = lower.strip_suffix("ed")
            && stem.len() >= 3
        {
            if self.words.contains(stem) {
                return Some(stem.to_string());
            }
            let with_e = format!("{stem}e");
            if self.words.contains(&with_e) {
                return Some(with_e);
            }
            let sb = stem.as_bytes();
            if sb.len() >= 4 && sb[sb.len() - 1] == sb[sb.len() - 2] {
                let undoubled = &stem[..stem.len() - 1];
                if self.words.contains(undoubled) {
                    return Some(undoubled.to_string());
                }
            }
        }
        // `-es` -> stem (patches -> patch, branches -> branch)
        if let Some(stem) = lower.strip_suffix("es")
            && stem.len() >= 4
            && self.words.contains(stem)
        {
            return Some(stem.to_string());
        }
        // `-s` -> stem (speakers -> speaker, monitors -> monitor, keycaps -> keycap)
        if let Some(stem) = lower.strip_suffix('s')
            && stem.len() >= 4
            && !stem.ends_with('s')
            && self.words.contains(stem)
        {
            return Some(stem.to_string());
        }
        // `-ers` / `-er` -> stem / stem+e (parsers -> parse, reranker -> rerank)
        if let Some(stem) = lower.strip_suffix("ers").or_else(|| lower.strip_suffix("er"))
            && stem.len() >= 4
        {
            if self.words.contains(stem) {
                return Some(stem.to_string());
            }
            let with_e = format!("{stem}e");
            if self.words.contains(&with_e) {
                return Some(with_e);
            }
        }
        // `-ly` -> stem (cleanly -> clean, atomically -> atomic)
        if let Some(stem) = lower.strip_suffix("ly")
            && stem.len() >= 4
            && self.words.contains(stem)
        {
            return Some(stem.to_string());
        }

        None
    }

    pub fn contains_or_inflected(&self, word: &str) -> bool {
        self.contains(word) || self.inflection_base(word).is_some()
    }

    /// Fast SymSpell edit-distance-1 (Damerau-Levenshtein == 1: substitution, insertion, deletion,
    /// or adjacent transposition) recovery for misspelled English words such as
    /// `volumn` -> `volume`, `micorphone` -> `microphone`, `keybaord` -> `keyboard`.
    pub fn fuzzy_lookup_ed1(&self, raw: &str) -> Option<(String, f32)> {
        let lower = raw.to_ascii_lowercase();
        let len = lower.len();
        if !(4..=24).contains(&len)
            || !lower.bytes().all(|b| b.is_ascii_lowercase())
            || self.contains_or_inflected(&lower)
            || is_valid_full_pinyin_sequence(&lower)
        {
            return None;
        }

        let mut cand_indices: Vec<u32> = Vec::with_capacity(24);
        let mut push_bucket = |bucket: &[u32]| {
            for &idx in bucket {
                if !cand_indices.contains(&idx) {
                    cand_indices.push(idx);
                }
            }
        };

        // 1. Missing 1 letter in query (`volme` -> `volume`)
        if let Some(bucket) = self.symspell_deletes.get(&lower) {
            push_bucket(bucket);
        }

        // 2. Extra 1 letter (`volumee` -> `volume`), 1 substitution (`volumn` -> `volume`),
        //    or 1 adjacent transposition (`micorphone` -> `microphone`)
        let mut del_buf = String::with_capacity(len - 1);
        let mut extra_exact: Option<String> = None;
        for i in 0..len {
            del_buf.clear();
            del_buf.push_str(&lower[..i]);
            del_buf.push_str(&lower[i + 1..]);
            if self.is_high_priority_fuzzy_target(&del_buf) && extra_exact.is_none() {
                extra_exact = Some(del_buf.clone());
            }
            if let Some(bucket) = self.symspell_deletes.get(&del_buf) {
                push_bucket(bucket);
            }
        }

        let q_bytes = lower.as_bytes();
        let mut best: Option<(String, f32)> = None;

        let mut consider = |cand: &str| {
            let c_bytes = cand.as_bytes();
            if !damerau_levenshtein_is_1(q_bytes, c_bytes) {
                return;
            }
            let base: f32 = if self.user_words.contains(cand) {
                0.94
            } else if self.strong_tech_words.contains(cand) {
                0.92
            } else if let Some(&rank) = self.word_ranks.get(cand) {
                if rank <= 2_000 {
                    0.91
                } else if rank <= 6_000 {
                    0.89
                } else if rank <= 12_000 {
                    0.87
                } else {
                    0.83
                }
            } else {
                0.83
            };
            let same_len_bonus = if c_bytes.len() == q_bytes.len() { 0.04 } else { 0.0 };
            let first_match_bonus = if c_bytes[0] == q_bytes[0] { 0.04 } else { -0.04 };
            let long_word_bonus = if c_bytes.len() >= 6 { 0.02 } else { 0.0 };
            let score = (base + same_len_bonus + first_match_bonus + long_word_bonus).min(0.98);

            let min_threshold = if len == 4 { 0.93 } else { 0.89 };
            if score < min_threshold {
                return;
            }
            if best.as_ref().is_none_or(|(_, s)| score > *s) {
                best = Some((cand.to_string(), score));
            }
        };

        if let Some(ref extra) = extra_exact {
            consider(extra);
        }
        for idx in cand_indices {
            if let Some(cand) = self.symspell_vocab.get(idx as usize) {
                consider(cand);
            }
        }

        let (matched, score) = best?;
        let formatted = match_case_style(raw, &matched);
        Some((formatted, score))
    }

    fn is_high_priority_fuzzy_target(&self, lower: &str) -> bool {
        if !is_symspell_eligible(lower) {
            return false;
        }
        self.user_words.contains(lower)
            || self.strong_tech_words.contains(lower)
            || self.word_ranks.get(lower).is_some_and(|&r| r <= 12_000)
    }

    pub fn is_strong_tech(&self, word: &str) -> bool {
        self.strong_tech_words.contains(&word.to_ascii_lowercase())
    }

    pub fn is_user_word(&self, word: &str) -> bool {
        self.user_words.contains(&word.to_ascii_lowercase())
    }

    pub fn is_ambiguous_with_pinyin(&self, word: &str) -> bool {
        self.ambiguous_with_pinyin
            .contains(&word.to_ascii_lowercase())
    }

    /// Split a registered product with explicit Chinese verb or noun boundaries.
    pub(crate) fn technical_parts<'a>(
        &self,
        raw: &'a str,
    ) -> Option<(&'static str, &'a str, &'static str)> {
        const LEFT: &[(&str, &str)] = &[
            ("shiyong", "使用"),
            ("anzhuang", "安装"),
            ("dakai", "打开"),
            ("peizhi", "配置"),
            ("gengxin", "更新"),
            ("xiazai", "下载"),
            ("shengji", "升级"),
            ("yong", "用"),
            ("", ""),
        ];
        const RIGHT: &[(&str, &str)] = &[
            ("peizhi", "配置"),
            ("kaifa", "开发"),
            ("banben", "版本"),
            ("chajian", "插件"),
            ("mingling", "命令"),
            ("fuwu", "服务"),
            ("xiangmu", "项目"),
            ("jiaoben", "脚本"),
            ("jiekou", "接口"),
            ("", ""),
        ];
        for &(prefix, left) in LEFT {
            let Some(rest) = raw.strip_prefix(prefix) else {
                continue;
            };
            for &(suffix, right) in RIGHT {
                let Some(word) = rest.strip_suffix(suffix) else {
                    continue;
                };
                if word.len() < 2
                    || word == raw
                    || !(self.is_strong_tech(word) || self.is_user_word(word))
                {
                    continue;
                }
                return Some((left, word, right));
            }
        }
        None
    }

    pub fn is_cli_command(&self, word: &str) -> bool {
        self.cli_commands.contains(&word.to_ascii_lowercase())
    }

    /// Returns true if `(prev_word, cur_word)` forms a registered English phrase bigram
    /// (e.g. `check` + `in`, `pull` + `request`, `code` + `review`, `dry` + `run`).
    pub fn is_phrase_continuation(&self, prev_word: &str, cur_word: &str) -> bool {
        let prev = prev_word.to_ascii_lowercase();
        let cur = cur_word.to_ascii_lowercase();
        self.bigram_phrases
            .get(&prev)
            .is_some_and(|nexts| nexts.contains(&cur))
    }

    /// Expands a compact unspaced phrase like `"codereview"` -> `"code review"` or `"CodeReview"` -> `"Code Review"`,
    /// preserving the user's exact letter casing when `preserve_case` is enabled.
    pub fn expand_compact_phrase(&self, raw_slice: &str, preserve_case: bool) -> Option<String> {
        let lower = raw_slice.to_ascii_lowercase();
        let parts = self.compact_phrases.get(&lower)?;
        if !preserve_case {
            return Some(parts.join(" "));
        }

        // Slice original `raw_slice` along component lengths when lengths match
        let total_len: usize = parts.iter().map(|p| p.len()).sum();
        if total_len == raw_slice.len() && raw_slice.is_ascii() {
            let mut out = Vec::with_capacity(parts.len());
            let mut pos = 0;
            for p in parts {
                out.push(&raw_slice[pos..pos + p.len()]);
                pos += p.len();
            }
            Some(out.join(" "))
        } else {
            Some(parts.join(" "))
        }
    }

    /// Evaluates whether a lowercase span `slice_lower` is safe and eligible to be extracted
    /// as an English/Phrase token inside an unspaced bilingual string.
    /// Returns `Some((score, is_phrase))` when allowed.
    pub fn embedded_span_score(
        &self,
        raw_slice: &str,
        full_raw_is_valid_pinyin: bool,
    ) -> Option<(f32, bool)> {
        let lower = raw_slice.to_ascii_lowercase();
        let len = lower.len();
        if len < 2 {
            return None;
        }
        let span_is_full_py = is_valid_full_pinyin_sequence(&lower);

        // 1. Compact English phrases (`codereview`, `pullrequest`, `checkin`, `unittest`, `kvcache`)
        if self.compact_phrases.contains_key(&lower) && (!span_is_full_py || len >= 6) {
            return Some((0.99, true));
        }

        // 2. Tier 3 User custom words
        if self.user_words.contains(&lower) {
            if !full_raw_is_valid_pinyin || (len >= 3 && !span_is_full_py) {
                return Some((0.97, false));
            }
        }

        // 3. Tier 1 Strong Tech Core
        if self.strong_tech_words.contains(&lower) {
            // Short tech acronyms like `api`/`abi`/`ota` happen to split as `a+pi` in pinyin DP,
            // so explicitly allow them when the overall raw string is already non-full-pinyin mixed.
            const TECH_ACRONYM_OVERRIDE: &[&str] = &["api", "abi", "ota"];
            if !span_is_full_py || (!full_raw_is_valid_pinyin && TECH_ACRONYM_OVERRIDE.contains(&lower.as_str())) {
                if !full_raw_is_valid_pinyin {
                    // Non-full-pinyin tech word inside a non-full-pinyin mixed string (`log`, `pr`, `bug`, `api`, `docker`, `python`)
                    let score = if len >= 4 { 0.96 } else if len == 3 { 0.95 } else { 0.91 };
                    return Some((score, false));
                } else if len >= 5 {
                    // Even if full string somehow parses as pinyin, long non-pinyin tech words are safe
                    return Some((0.94, false));
                }
            } else if !full_raw_is_valid_pinyin && len >= 5 {
                return Some((0.88, false));
            }
        }

        // 4. Tier 2 Frequency-Ranked Common English (strict anti-oversplit):
        //    - Top 5,000 high-freq words: allow len >= 4 when non-full-pinyin
        //    - Mid/long-tail (rank > 5,000): require len >= 5 when non-full-pinyin
        if !full_raw_is_valid_pinyin && !span_is_full_py {
            if let Some(&rank) = self.word_ranks.get(&lower) {
                if rank <= 5_000 && len >= 4 {
                    let score = if len >= 6 { 0.90 } else { 0.88 };
                    return Some((score, false));
                } else if len >= 5 {
                    let score = if len >= 7 {
                        0.88
                    } else if len == 6 {
                        0.86
                    } else {
                        0.84
                    };
                    return Some((score, false));
                }
            } else if len >= 4 && self.words.contains(&lower) {
                return Some((0.88, false));
            }

            // 5. Morphological inflection fallback (`speakers`, `installed`, `benchmarks`, `keyboards`)
            if len >= 5
                && let Some(base) = self.inflection_base(&lower)
            {
                if self.user_words.contains(&base) || self.strong_tech_words.contains(&base) {
                    return Some((0.94, false));
                }
                if self.word_ranks.get(&base).is_some_and(|&r| r <= 8_000) {
                    return Some((0.86, false));
                }
            }
        }

        None
    }

    /// Heuristic score in [0.0, 1.0] indicating how strongly `raw` looks like English / code.
    pub fn english_shape_score(&self, raw: &str) -> f32 {
        if raw.is_empty() {
            return 0.0;
        }
        let has_upper = raw.bytes().any(|b| b.is_ascii_uppercase());
        let has_lower = raw.bytes().any(|b| b.is_ascii_lowercase());
        let has_digit = raw.bytes().any(|b| b.is_ascii_digit());
        let has_code_sym = raw
            .bytes()
            .any(|b| matches!(b, b'_' | b'-' | b'.' | b'/' | b':' | b'$' | b'@'));

        if has_code_sym || has_digit {
            if self.has_numeric_pinyin_boundary(raw) {
                return 0.65;
            }
            return 0.96;
        }
        // ALL CAPS acronym like `API`, `PR`, `LLM`
        if raw.len() >= 2 && raw.bytes().all(|b| b.is_ascii_uppercase()) {
            return 0.94;
        }
        // camelCase or PascalCase with internal uppercase, unless it starts with a Chinese pinyin prefix
        if has_upper && has_lower && raw.bytes().skip(1).any(|b| b.is_ascii_uppercase()) {
            if !self.has_pinyin_case_boundary(raw) {
                return 0.95;
            }
        }

        let lower = raw.to_ascii_lowercase();
        let valid_full_py = is_valid_full_pinyin_sequence(&lower);

        if self.compact_phrases.contains_key(&lower) && !valid_full_py {
            return 0.95;
        }
        if self.user_words.contains(&lower) && !valid_full_py {
            return 0.96;
        }
        if self.is_strong_tech(&lower) {
            return if valid_full_py && self.is_ambiguous_with_pinyin(&lower) {
                0.78
            } else {
                0.95
            };
        }
        if self.contains(&lower) {
            return if valid_full_py && self.is_ambiguous_with_pinyin(&lower) {
                0.55
            } else if !valid_full_py {
                if self.word_ranks.get(&lower).is_some_and(|&r| r > 8_000) {
                    0.89
                } else {
                    0.93
                }
            } else {
                0.86
            };
        }
        if !valid_full_py && self.inflection_base(&lower).is_some() {
            return 0.90;
        }

        // Phonotactic check: only treat as English-shaped if NOT a valid full pinyin sequence
        if !valid_full_py && !looks_like_valid_pinyin_chars(&lower) {
            return if self.has_pinyin_case_boundary(raw) {
                0.65
            } else {
                0.80
            };
        }

        0.18
    }

    /// Detects if an ALL-CAPS acronym starting at `start` (len >= 2) immediately transitions
    /// into a lowercase Mandarin pinyin run (len >= 2), while rejecting PascalCase code
    /// identifiers such as `HTTPCode`, `JSONData`, `DNSCache`, `DNSZeta`, `HTTPSomeWord`, `APIs`.
    /// Returns `Some(upper_end)` (the exclusive end index of the ALL-CAPS acronym).
    pub fn acronym_pinyin_split_end(&self, raw: &str, start: usize) -> Option<usize> {
        let bytes = raw.as_bytes();
        let n = bytes.len();
        if start >= n || !bytes[start].is_ascii_uppercase() {
            return None;
        }
        let mut upper_end = start;
        while upper_end < n && bytes[upper_end].is_ascii_uppercase() {
            upper_end += 1;
        }
        let upper_len = upper_end - start;
        if upper_len < 2 || upper_end >= n || !bytes[upper_end].is_ascii_lowercase() {
            return None;
        }
        let mut tail_end = upper_end;
        while tail_end < n && bytes[tail_end].is_ascii_lowercase() {
            tail_end += 1;
        }
        let tail = &raw[upper_end..tail_end];
        if tail.len() < 2 || has_doubled_vowel(tail) || !is_valid_full_pinyin_sequence(tail) {
            return None;
        }
        // Reject known English/tech suffixes like `DNSdata`, `DNSnode`, `DNSenv`, `myJSONdata`
        if self.is_strong_tech(tail) || (tail.len() >= 4 && self.contains(tail)) {
            return None;
        }

        // Guard against PascalCase identifiers combining an acronym with a capitalized English word:
        // e.g. `HTTPCode` (`HTTPC` + `ode` -> `Code`), `JSONData` (`Data`), `DNSCache` (`Cache`),
        // `HTTPSomeWord` (`HTTP` + `Some`), `DNSZeta` (`DNS` + unknown consonant+vowel word `Zeta`).
        let last_plus_tail = raw[upper_end - 1..tail_end].to_ascii_lowercase();
        let prefix_lower = raw[start..upper_end].to_ascii_lowercase();
        let shorter_lower = raw[start..upper_end - 1].to_ascii_lowercase();
        let prefix_known = self.contains(&prefix_lower)
            || self.is_strong_tech(&prefix_lower)
            || self.is_user_word(&prefix_lower);
        let shorter_known = upper_len >= 3
            && (self.contains(&shorter_lower)
                || self.is_strong_tech(&shorter_lower)
                || self.is_user_word(&shorter_lower));
        let looks_like_pascal_word = if self.contains(&last_plus_tail)
            || self.is_strong_tech(&last_plus_tail)
            || self.is_user_word(&last_plus_tail)
        {
            !prefix_known || shorter_known
        } else {
            !prefix_known
                && shorter_known
                && matches!(tail.as_bytes()[0], b'a' | b'e' | b'o')
        };
        if looks_like_pascal_word {
            return None;
        }

        Some(upper_end)
    }

    /// Detects mixed-language case boundaries in both directions:
    /// 1. Lowercase Mandarin pinyin prefix -> Capitalized English/brand (`shangchuandaoGithub`, `dakaiVSCode`, `woxielegePythonjiaoben`)
    /// 2. Uppercase/mixed-case English acronym or brand -> lowercase Mandarin pinyin (`DNSfuwu`, `APIjiekou`,
    ///    `MCPfuwu`, `VSCodechajian`, `GitHubxiangmu`, `macOSxitong`, `iOSkaifa`, `ChatGPTduihua`)
    ///
    /// Strictly preserves true camelCase / PascalCase code identifiers like `useState`,
    /// `getElementById`, `myVar`, `KeyEvent`, `HTTPCode`, `JSONData`, `DNSCache`, `HTTPServer`, `APIs`.
    pub fn has_pinyin_case_boundary(&self, raw: &str) -> bool {
        let bytes = raw.as_bytes();
        let n = bytes.len();
        if n < 4 || !bytes.iter().all(|b| b.is_ascii_alphabetic()) {
            return false;
        }
        let has_upper = bytes.iter().any(|b| b.is_ascii_uppercase());
        let has_lower = bytes.iter().any(|b| b.is_ascii_lowercase());
        if !has_upper || !has_lower {
            return false;
        }
        // Never split a token that is itself a known single English/brand word (e.g. `VSCode`, `GitHub`, `TypeScript`)
        let whole_lower = raw.to_ascii_lowercase();
        if self.contains(&whole_lower)
            || self.is_strong_tech(&whole_lower)
            || self.is_user_word(&whole_lower)
        {
            return false;
        }

        // 1. Lowercase Chinese pinyin prefix -> Capitalized English/brand (`shangchuandaoGithub`, `dakaiVSCode`)
        if bytes[0].is_ascii_lowercase()
            && let Some(first_upper) = bytes.iter().position(|b| b.is_ascii_uppercase())
            && first_upper >= 2
        {
            let prefix = &raw[..first_upper];
            // Prefix must be pure lowercase full Mandarin pinyin and NOT a common English identifier prefix
            // (`get`, `set`, `use`, `is`, `my`, `on`, `to`, `do`, `go`).
            if is_valid_full_pinyin_sequence(prefix)
                && (matches!(prefix, "yong" | "zai" | "ba" | "ge")
                    || prefix.len() > 4
                    || !self.contains(prefix))
            {
                return true;
            }
        }

        // 2a. Known mixed-case brand / compact phrase prefix (with internal uppercase, not ALL-CAPS)
        //     -> lowercase Mandarin pinyin (`VSCodechajian`, `GitHubxiangmu`, `OpenAIjiekou`, `macOSxitong`, `iOSkaifa`).
        let max_prefix = (n - 2).min(24);
        for end in (3..=max_prefix).rev() {
            if !bytes[end].is_ascii_lowercase() {
                continue;
            }
            let prefix = &raw[..end];
            // Skip pure ALL-CAPS prefixes so they go through the PascalCase guard in 2b (`HTTPSomeWord`, `USData`).
            if prefix.bytes().all(|b| b.is_ascii_uppercase()) {
                continue;
            }
            // Require an uppercase letter after index 0 so ordinary single-capitalized English words never trigger.
            if !prefix.bytes().skip(1).any(|b| b.is_ascii_uppercase()) {
                continue;
            }
            let prefix_lower = prefix.to_ascii_lowercase();
            let prefix_known = self.contains(&prefix_lower)
                || self.is_strong_tech(&prefix_lower)
                || self.is_user_word(&prefix_lower)
                || self.compact_phrases.contains_key(&prefix_lower);
            if !prefix_known {
                continue;
            }
            let next_upper = bytes[end..]
                .iter()
                .position(|b| b.is_ascii_uppercase())
                .map(|rel| end + rel)
                .unwrap_or(n);
            let tail = &raw[end..next_upper];
            if tail.len() >= 2
                && !has_doubled_vowel(tail)
                && is_valid_full_pinyin_sequence(tail)
                && !self.is_strong_tech(tail)
                && !(tail.len() >= 4 && self.contains(tail))
            {
                return true;
            }
        }

        // 2b. ALL-CAPS acronym run (len >= 2) -> lowercase Mandarin pinyin
        //     (`DNSfuwu`, `APIjiekou`, `AIgongju`, `MCPfuwu`, `XYZfuwu`, `ChatGPTduihua`).
        let mut i = 0;
        while i < n {
            if !bytes[i].is_ascii_uppercase() {
                i += 1;
                continue;
            }
            if self.acronym_pinyin_split_end(raw, i).is_some() {
                return true;
            }
            while i < n && bytes[i].is_ascii_uppercase() {
                i += 1;
            }
        }

        false
    }

    /// Detects a numeric or semver prefix starting at `start` (e.g. `0.1.1`, `v0.1.1`, `2026`, `4060`)
    /// immediately followed by a lowercase Mandarin pinyin run (len >= 2), while preserving
    /// units/specs/hex/filenames (`100px`, `50ms`, `16gb`, `0xface`, `3.14e2`, `v0.1.1.tar.gz`, `v0.1.1beta`).
    /// Returns `Some(num_end)` (exclusive end index of the numeric/version token).
    pub fn numeric_pinyin_split_end(&self, raw: &str, start: usize) -> Option<usize> {
        let bytes = raw.as_bytes();
        let n = bytes.len();
        if start >= n {
            return None;
        }

        let mut pos = start;
        // Optional `v`/`V` version prefix immediately before a digit (`v0.1.1banben`)
        if matches!(bytes[pos], b'v' | b'V') {
            if pos + 1 >= n || !bytes[pos + 1].is_ascii_digit() {
                return None;
            }
            pos += 1;
        }
        if !bytes[pos].is_ascii_digit() {
            return None;
        }

        // Consume digits + optional `.digits` segments (must end on a digit)
        while pos < n && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        while pos + 1 < n && bytes[pos] == b'.' && bytes[pos + 1].is_ascii_digit() {
            pos += 1; // '.'
            while pos < n && bytes[pos].is_ascii_digit() {
                pos += 1;
            }
        }
        let num_end = pos;
        if num_end >= n || !bytes[num_end].is_ascii_lowercase() {
            return None;
        }

        // Reject hex/binary/octal literals (`0x...`, `0b...`, `0o...`)
        if num_end - start == 1
            && bytes[start] == b'0'
            && matches!(bytes[num_end], b'x' | b'b' | b'o')
        {
            return None;
        }

        let mut tail_end = num_end;
        while tail_end < n && bytes[tail_end].is_ascii_lowercase() {
            tail_end += 1;
        }
        // Reject if immediately followed by `.` or `/` or `:` or digit (e.g. `0.1.1beta.tar.gz`, `3.14e2`)
        if tail_end < n
            && (matches!(bytes[tail_end], b'.' | b'/' | b':' | b'_' | b'-')
                || bytes[tail_end].is_ascii_digit())
        {
            return None;
        }

        let tail = &raw[num_end..tail_end];
        if tail.len() < 2
            || has_doubled_vowel(tail)
            || !is_valid_full_pinyin_sequence(tail)
            || is_numeric_unit_or_tag(tail)
            || self.is_strong_tech(tail)
            || (tail.len() >= 4 && self.contains(tail))
        {
            return None;
        }

        Some(num_end)
    }

    /// Returns true if `raw` contains a clean numeric/version-to-pinyin boundary
    /// (e.g. `0.1.1banben`, `v0.1.1banben`, `2026nian`, `woyongdeshi0.1.1banben`),
    /// while rejecting URLs, file paths, domains, and code identifiers.
    pub fn has_numeric_pinyin_boundary(&self, raw: &str) -> bool {
        let bytes = raw.as_bytes();
        let n = bytes.len();
        if n < 3
            || !bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'.')
            || !bytes.iter().any(|b| b.is_ascii_digit())
            || !bytes.iter().any(|b| b.is_ascii_lowercase())
        {
            return false;
        }
        // Check numeric/version prefix at index 0 (`0.1.1banben`, `v0.1.1banben`, `2026nian`)
        if self.numeric_pinyin_split_end(raw, 0).is_some() {
            return true;
        }
        // Check lowercase pinyin prefix -> numeric/version -> pinyin (`woyongdeshi0.1.1banben`)
        if bytes[0].is_ascii_lowercase() {
            if let Some(first_digit) = bytes.iter().position(|b| b.is_ascii_digit()) {
                let num_start = first_digit;
                if num_start >= 3 && matches!(bytes[num_start - 1], b'v' | b'V') {
                    // Check if prefix before `v` is valid pinyin (`woyongdeshiv0.1.1banben`)
                    if is_valid_full_pinyin_sequence(&raw[..num_start - 1])
                        && self.numeric_pinyin_split_end(raw, num_start - 1).is_some()
                    {
                        return true;
                    }
                }
                if num_start >= 2
                    && is_valid_full_pinyin_sequence(&raw[..num_start])
                    && !(self.contains(&raw[..num_start]) && num_start <= 4)
                    && self.numeric_pinyin_split_end(raw, num_start).is_some()
                {
                    return true;
                }
            }
        }
        false
    }
}

fn is_symspell_eligible(word: &str) -> bool {
    word.len() >= 4
        && word.len() <= 24
        && word.bytes().all(|b| b.is_ascii_lowercase())
        && !is_valid_full_pinyin_sequence(word)
}

pub(crate) fn damerau_levenshtein_is_1(a: &[u8], b: &[u8]) -> bool {
    let la = a.len();
    let lb = b.len();
    if la == lb {
        let mut diffs: [usize; 3] = [0; 3];
        let mut count = 0usize;
        for i in 0..la {
            if a[i] != b[i] {
                if count >= 2 {
                    return false;
                }
                diffs[count] = i;
                count += 1;
            }
        }
        match count {
            1 => true, // 1 substitution (`volumn` -> `volume`)
            2 => {
                // 1 adjacent transposition (`micorphone` -> `microphone`)
                diffs[1] == diffs[0] + 1
                    && a[diffs[0]] == b[diffs[1]]
                    && a[diffs[1]] == b[diffs[0]]
            }
            _ => false,
        }
    } else if la + 1 == lb || lb + 1 == la {
        let (short, long) = if la < lb { (a, b) } else { (b, a) };
        let mut i = 0;
        let mut j = 0;
        let mut skipped = false;
        while i < short.len() && j < long.len() {
            if short[i] == long[j] {
                i += 1;
                j += 1;
            } else if !skipped {
                skipped = true;
                j += 1;
            } else {
                return false;
            }
        }
        true
    } else {
        false
    }
}

fn match_case_style(template: &str, replacement: &str) -> String {
    if template.len() >= 2 && template.bytes().all(|b| b.is_ascii_uppercase()) {
        return replacement.to_ascii_uppercase();
    }
    if template
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_uppercase())
    {
        let mut chars = replacement.chars();
        if let Some(first) = chars.next() {
            let mut out = String::with_capacity(replacement.len());
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
            return out;
        }
    }
    replacement.to_string()
}

fn is_numeric_unit_or_tag(s: &str) -> bool {
    matches!(
        s,
        "px" | "ms"
            | "kb"
            | "mb"
            | "gb"
            | "tb"
            | "hz"
            | "khz"
            | "mhz"
            | "ghz"
            | "fps"
            | "dpi"
            | "rem"
            | "em"
            | "vw"
            | "vh"
            | "pt"
            | "pc"
            | "mm"
            | "cm"
            | "km"
            | "kg"
            | "mg"
            | "ml"
            | "db"
            | "ma"
            | "mah"
            | "wh"
            | "kwh"
            | "am"
            | "pm"
            | "st"
            | "nd"
            | "rd"
            | "th"
            | "min"
            | "sec"
            | "hr"
            | "hrs"
            | "rc"
            | "alpha"
            | "beta"
            | "dev"
            | "pre"
            | "post"
            | "final"
            | "lts"
            | "pro"
            | "max"
            | "mini"
            | "plus"
            | "ultra"
            | "air"
            | "se"
            | "ti"
            | "super"
            | "xt"
            | "xtx"
            | "bit"
            | "bits"
            | "byte"
            | "bytes"
            | "bin"
            | "hex"
            | "oct"
            | "utf"
            | "sha"
            | "md"
            | "mp"
            | "png"
            | "jpg"
            | "svg"
            | "pdf"
            | "zip"
            | "tar"
            | "gz"
            | "rs"
            | "ts"
            | "js"
            | "py"
            | "go"
            | "sh"
            | "exe"
            | "deb"
            | "rpm"
            | "dmg"
            | "iso"
            | "img"
            | "log"
            | "tmp"
            | "bak"
            | "cfg"
            | "env"
            | "mod"
            | "ai"
            | "ui"
            | "os"
            | "io"
            | "ip"
            | "id"
            | "en"
            | "zh"
            | "cn"
            | "us"
    )
}

fn default_cli_commands() -> HashSet<String> {
    [
        "git", "cd", "ls", "ll", "la", "pwd", "cat", "bat", "less", "more", "head", "tail",
        "grep", "rg", "fd", "find", "fzf", "sed", "awk", "cut", "sort", "uniq", "wc", "xargs",
        "cp", "mv", "rm", "mkdir", "rmdir", "touch", "ln", "chmod", "chown", "tar", "zip",
        "unzip", "gzip", "zstd", "ssh", "scp", "rsync", "curl", "wget", "ping", "dig", "ip",
        "ss", "nc", "nmap", "ps", "top", "htop", "btop", "kill", "pkill", "df", "du", "free",
        "lsblk", "mount", "umount", "sudo", "su", "pacman", "yay", "paru", "systemctl",
        "journalctl", "hyprctl", "cargo", "rustc", "rustup", "python", "python3", "pip", "uv",
        "node", "npm", "pnpm", "npx", "bun", "deno", "go", "cmake", "ninja", "make", "gcc",
        "g++", "clang", "gdb", "lldb", "docker", "podman", "kubectl", "helm", "terraform",
        "nvim", "vim", "vi", "nano", "hx", "code", "zed", "tmux", "screen", "man", "which",
        "whereis", "env", "export", "alias", "source", "echo", "printf", "exit", "clear",
        "history", "fcitx5", "ollama", "llama-server", "sqlite3", "jq", "yq",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

/// Returns true if a lowercase ASCII word contains a doubled vowel (`aa`, `ee`, `ii`, `oo`, `uu`),
/// which occurs heavily in English (`foo`, `see`, `free`, `loop`, `root`, `tree`, `keep`)
/// and virtually never in genuine Mandarin pinyin words.
pub fn has_doubled_vowel(s: &str) -> bool {
    s.contains("aa") || s.contains("ee") || s.contains("ii") || s.contains("oo") || s.contains("uu")
}

/// Exact Mandarin Pinyin full-syllable segmentation check (DP over all ~410 valid syllables).
/// Distinguishes genuine full pinyin (`dayin`, `xiufu`, `jintian`, `henkuai`, `fangjian`) from English
/// words that Rime only matches via initial-letter 简拼 (`bug`, `fix`, `git`, `log`, `pr`, `const`).
pub fn is_valid_full_pinyin_sequence(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    // Embedded English scoring checks hundreds of overlapping spans per key.
    // Walk one trie instead of binary-searching every possible substring.
    #[derive(Default)]
    struct Node {
        children: [usize; 26],
        terminal: bool,
    }
    static TRIE: std::sync::LazyLock<Vec<Node>> = std::sync::LazyLock::new(|| {
        let mut nodes = vec![Node::default()];
        for syllable in SYLLABLES {
            let mut pos = 0;
            for b in syllable.bytes() {
                let i = (b - b'a') as usize;
                if nodes[pos].children[i] == 0 {
                    nodes[pos].children[i] = nodes.len();
                    nodes.push(Node::default());
                }
                pos = nodes[pos].children[i];
            }
            nodes[pos].terminal = true;
        }
        nodes
    });
    let nodes = &*TRIE;
    // No syllable exceeds six letters, so seven rolling positions suffice.
    let mut reachable = [false; 7];
    reachable[0] = true;
    for start in 0..s.len() {
        if !std::mem::take(&mut reachable[start % 7]) {
            continue;
        }
        let mut pos = 0;
        for (offset, &b) in s.as_bytes()[start..].iter().enumerate() {
            pos = nodes[pos].children[(b - b'a') as usize];
            if pos == 0 {
                break;
            }
            if nodes[pos].terminal {
                reachable[(start + offset + 1) % 7] = true;
            }
        }
    }
    reachable[s.len() % 7]
}

pub fn is_pinyin_syllable(s: &str) -> bool {
    SYLLABLES.binary_search(&s).is_ok()
}

pub(crate) const SYLLABLES: &[&str] = &[
        "a", "ai", "an", "ang", "ao",
        "ba", "bai", "ban", "bang", "bao", "bei", "ben", "beng", "bi", "bian", "biao", "bie", "bin", "bing", "bo", "bu",
        "ca", "cai", "can", "cang", "cao", "ce", "cei", "cen", "ceng", "cha", "chai", "chan", "chang", "chao", "che", "chen", "cheng", "chi", "chong", "chou", "chu", "chua", "chuai", "chuan", "chuang", "chui", "chun", "chuo", "ci", "cong", "cou", "cu", "cuan", "cui", "cun", "cuo",
        "da", "dai", "dan", "dang", "dao", "de", "dei", "den", "deng", "di", "dia", "dian", "diao", "die", "ding", "diu", "dong", "dou", "du", "duan", "dui", "dun", "duo",
        "e", "ei", "en", "eng", "er",
        "fa", "fan", "fang", "fei", "fen", "feng", "fiao", "fo", "fou", "fu",
        "ga", "gai", "gan", "gang", "gao", "ge", "gei", "gen", "geng", "gong", "gou", "gu", "gua", "guai", "guan", "guang", "gui", "gun", "guo",
        "ha", "hai", "han", "hang", "hao", "he", "hei", "hen", "heng", "hong", "hou", "hu", "hua", "huai", "huan", "huang", "hui", "hun", "huo",
        "ji", "jia", "jian", "jiang", "jiao", "jie", "jin", "jing", "jiong", "jiu", "ju", "juan", "jue", "jun",
        "ka", "kai", "kan", "kang", "kao", "ke", "kei", "ken", "keng", "kong", "kou", "ku", "kua", "kuai", "kuan", "kuang", "kui", "kun", "kuo",
        "la", "lai", "lan", "lang", "lao", "le", "lei", "leng", "li", "lia", "lian", "liang", "liao", "lie", "lin", "ling", "liu", "lo", "long", "lou", "lu", "luan", "lue", "lun", "luo", "lv", "lve",
        "ma", "mai", "man", "mang", "mao", "me", "mei", "men", "meng", "mi", "mian", "miao", "mie", "min", "ming", "miu", "mo", "mou", "mu",
        "na", "nai", "nan", "nang", "nao", "ne", "nei", "nen", "neng", "ni", "nian", "niang", "niao", "nie", "nin", "ning", "niu", "nong", "nou", "nu", "nuan", "nue", "nun", "nuo", "nv", "nve",
        "o", "ou",
        "pa", "pai", "pan", "pang", "pao", "pei", "pen", "peng", "pi", "pian", "piao", "pie", "pin", "ping", "po", "pou", "pu",
        "qi", "qia", "qian", "qiang", "qiao", "qie", "qin", "qing", "qiong", "qiu", "qu", "quan", "que", "qun",
        "ran", "rang", "rao", "re", "ren", "reng", "ri", "rong", "rou", "ru", "rua", "ruan", "rui", "run", "ruo",
        "sa", "sai", "san", "sang", "sao", "se", "sen", "seng", "sha", "shai", "shan", "shang", "shao", "she", "shei", "shen", "sheng", "shi", "shou", "shu", "shua", "shuai", "shuan", "shuang", "shui", "shun", "shuo", "si", "song", "sou", "su", "suan", "sui", "sun", "suo",
        "ta", "tai", "tan", "tang", "tao", "te", "tei", "teng", "ti", "tian", "tiao", "tie", "ting", "tong", "tou", "tu", "tuan", "tui", "tun", "tuo",
        "wa", "wai", "wan", "wang", "wei", "wen", "weng", "wo", "wu",
        "xi", "xia", "xian", "xiang", "xiao", "xie", "xin", "xing", "xiong", "xiu", "xu", "xuan", "xue", "xun",
        "ya", "yan", "yang", "yao", "ye", "yi", "yin", "ying", "yo", "yong", "you", "yu", "yuan", "yue", "yun",
        "za", "zai", "zan", "zang", "zao", "ze", "zei", "zen", "zeng", "zha", "zhai", "zhan", "zhang", "zhao", "zhe", "zhei", "zhen", "zheng", "zhi", "zhong", "zhou", "zhu", "zhua", "zhuai", "zhuan", "zhuang", "zhui", "zhun", "zhuo", "zi", "zong", "zou", "zu", "zuan", "zui", "zun", "zuo",
];

/// Rough fast check for letter patterns that cannot appear in standard Mandarin Pinyin.
pub fn looks_like_valid_pinyin_chars(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    const NON_PINYIN_CLUSTERS: &[&str] = &[
        "th", "ck", "wh", "ph", "gh", "str", "spr", "scr", "pr", "tr", "br", "cr", "dr", "fr",
        "gr", "pl", "cl", "fl", "gl", "bl", "sl", "sw", "tw", "dw", "sp", "st", "sk", "sm", "sn",
        "kn", "wr", "pt", "ct", "ft", "lt", "nt", "rt", "mp", "nk", "rk", "lk", "rd", "ld", "nd",
        "rb", "lb", "rg", "lg", "rv", "lv", "rl", "rm", "rn", "rp", "rs", "rx", "zz", "ss", "tt",
        "pp", "bb", "dd", "ff", "gg", "kk", "ll", "mm", "rr", "vv", "ww", "xx",
    ];
    for cluster in NON_PINYIN_CLUSTERS {
        if s.contains(cluster) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_lexicon_loads_tiers_and_phrases() {
        let lex = EnglishLexicon::default();
        let (words, tech, phrases, _) = lex.stats();
        assert!(words > 2000, "expected >2000 words, got {words}");
        assert!(tech > 500, "expected >500 tech words, got {tech}");
        assert!(phrases > 120, "expected >120 compact phrases, got {phrases}");

        assert!(lex.is_phrase_continuation("check", "in"));
        assert!(lex.is_phrase_continuation("pull", "request"));
        assert_eq!(
            lex.expand_compact_phrase("CodeReview", true).as_deref(),
            Some("Code Review")
        );
        assert_eq!(
            lex.expand_compact_phrase("codereview", true).as_deref(),
            Some("code review")
        );
        assert!(words > 25_000, "expected frequency-expanded >25k words, got {words}");
        assert!(lex.contains("microphone"));
        assert!(lex.contains("screenshot"));
        assert!(lex.contains("clipboard"));
        assert!(lex.contains("workspace"));
        assert!(lex.contains("timestamp"));
        assert!(lex.common_rank("volume").is_some_and(|r| r < 2_000));

        // Morphological inflection lookup
        assert!(lex.contains_or_inflected("speakers"));
        assert!(lex.contains_or_inflected("benchmarks"));
        assert!(lex.contains_or_inflected("rerankers"));
        assert!(lex.contains_or_inflected("unplugged"));

        // SymSpell ED-1 typo recovery
        assert_eq!(lex.fuzzy_lookup_ed1("volumn").map(|(w, _)| w).as_deref(), Some("volume"));
        assert_eq!(lex.fuzzy_lookup_ed1("Volumn").map(|(w, _)| w).as_deref(), Some("Volume"));
        assert_eq!(lex.fuzzy_lookup_ed1("micorphone").map(|(w, _)| w).as_deref(), Some("microphone"));
        assert_eq!(lex.fuzzy_lookup_ed1("keybaord").map(|(w, _)| w).as_deref(), Some("keyboard"));
        // Valid pinyin must never be fuzzy-rewritten to English
        assert_eq!(lex.fuzzy_lookup_ed1("banben"), None);
        assert_eq!(lex.fuzzy_lookup_ed1("zhanyong"), None);

        // Numeric / semver boundary detection
        assert!(lex.has_numeric_pinyin_boundary("0.1.1banben"));
        assert!(lex.has_numeric_pinyin_boundary("v0.1.1banben"));
        assert!(lex.has_numeric_pinyin_boundary("woyongdeshi0.1.1banben"));
        assert!(lex.has_numeric_pinyin_boundary("2026nian"));
        assert!(!lex.has_numeric_pinyin_boundary("100px"));
        assert!(!lex.has_numeric_pinyin_boundary("50ms"));
        assert!(!lex.has_numeric_pinyin_boundary("16gb"));
        assert!(!lex.has_numeric_pinyin_boundary("0xface"));
        assert!(!lex.has_numeric_pinyin_boundary("v0.1.1.tar.gz"));
        assert!(!lex.has_numeric_pinyin_boundary("v0.1.1beta"));
    }

    #[test]
    fn case_boundary_distinguishes_pinyin_plus_brand_from_camelcase_code() {
        let lex = EnglishLexicon::default();
        assert!(lex.has_pinyin_case_boundary("shangchuandaoGithub"));
        assert!(lex.has_pinyin_case_boundary("dakaiVSCode"));
        assert!(lex.has_pinyin_case_boundary("woxielegePythonjiaoben"));

        // Uppercase/mixed-case acronym or brand prefix -> lowercase Mandarin pinyin
        for mixed in [
            "DNSfuwu",
            "APIjiekou",
            "AIgongju",
            "PRtijiao",
            "HTTPqingqiu",
            "MCPfuwu",
            "XYZfuwu",
            "QPSxianzhi",
            "DNSfuwuAPI",
            "DNShe",
            "DNSde",
            "VSCodechajian",
            "GitHubxiangmu",
            "OpenAIjiekou",
            "macOSxitong",
            "iOSkaifa",
            "TypeScriptdaima",
            "CodeReviewwenti",
            "ChatGPTduihua",
        ] {
            assert!(
                lex.has_pinyin_case_boundary(mixed),
                "expected `{mixed}` to detect pinyin case boundary"
            );
        }

        // True camelCase / PascalCase code identifiers, plurals, brands, and ordinary words must NOT trigger
        for english in [
            "useState",
            "getElementById",
            "myVar",
            "KeyEvent",
            "isValid",
            "HTTPCode",
            "JSONData",
            "DNSCache",
            "DNSNode",
            "DNSMode",
            "DNSName",
            "URLBase",
            "CPUFan",
            "HTTPServer",
            "JSONParser",
            "UIView",
            "HTTPSomeWord",
            "USData",
            "DNSZeta",
            "DNS",
            "API",
            "APIs",
            "URLs",
            "DNSes",
            "VSCode",
            "GitHub",
            "OpenAI",
            "TypeScript",
            "macOS",
            "iOS",
            "DNSdata",
            "DNSnode",
            "DNSenv",
            "myJSONdata",
            "Sonata",
            "Hello",
            "Nihao",
        ] {
            assert!(
                !lex.has_pinyin_case_boundary(english),
                "expected `{english}` NOT to trigger pinyin case boundary"
            );
        }
    }

    #[test]
    fn all_syllables_and_joined_pairs_are_reachable() {
        for s in SYLLABLES {
            assert!(is_valid_full_pinyin_sequence(s), "{s}");
            assert!(is_valid_full_pinyin_sequence(&format!("wo{s}ni")));
        }
        for s in ["", "quZhong", "woqu123", "q", "中", "xiangzz"] {
            assert!(!is_valid_full_pinyin_sequence(s));
        }
    }
}
