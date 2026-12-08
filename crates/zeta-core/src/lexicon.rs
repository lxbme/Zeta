use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::config::ZetaConfig;

const BUILTIN_TECH_CORE: &str = include_str!("../../../data/lexicon/tech_core.txt");
const BUILTIN_ENGLISH_COMMON: &str = include_str!("../../../data/lexicon/english_common.txt");
const BUILTIN_PHRASES: &str = include_str!("../../../data/lexicon/phrases.tsv");

/// Tiered English, Technical, and Phrase Lexicon for fast L1 scoring and zero-oversplit mixed decoding.
#[derive(Debug, Clone)]
pub struct EnglishLexicon {
    /// All known English/tech/user words (lowercase).
    words: HashSet<String>,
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
}

impl Default for EnglishLexicon {
    fn default() -> Self {
        Self::new_builtin()
    }
}

impl EnglishLexicon {
    pub fn new_builtin() -> Self {
        let mut lex = Self {
            words: HashSet::with_capacity(4096),
            strong_tech_words: HashSet::with_capacity(1024),
            user_words: HashSet::new(),
            ambiguous_with_pinyin: HashSet::with_capacity(256),
            cli_commands: default_cli_commands(),
            compact_phrases: HashMap::with_capacity(256),
            bigram_phrases: HashMap::with_capacity(256),
        };

        lex.load_word_str(BUILTIN_TECH_CORE, true, false);
        lex.load_word_str(BUILTIN_ENGLISH_COMMON, false, false);
        lex.load_phrases_str(BUILTIN_PHRASES);
        lex.rebuild_ambiguous_index();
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
            self.user_words.insert(w);
        }
    }

    fn load_word_str(&mut self, content: &str, is_tech: bool, is_user: bool) {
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
            if w.len() >= 2
                && w.len() <= 6
                && !has_doubled_vowel(w)
                && is_valid_full_pinyin_sequence(w)
            {
                self.ambiguous_with_pinyin.insert(w.clone());
            }
        }
        // Keep `aaa` marked ambiguous with pinyin (`啊啊啊`) for L2 verification
        self.ambiguous_with_pinyin.insert("aaa".to_string());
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

        // 4. Tier 2 Common English (strict anti-oversplit: only when full string is NOT valid full pinyin,
        //    word len >= 4, and word itself is NOT valid full pinyin)
        if !full_raw_is_valid_pinyin && len >= 4 && !span_is_full_py && self.words.contains(&lower)
        {
            return Some((0.88, false));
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
                0.93
            } else {
                0.86
            };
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
                && !(self.contains(prefix) && prefix.len() <= 4)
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
    let n = s.len();
    let mut dp = vec![false; n + 1];
    dp[0] = true;
    for i in 0..n {
        if !dp[i] {
            continue;
        }
        let max_len = (n - i).min(6);
        for len in 1..=max_len {
            if is_valid_pinyin_syllable(&s[i..i + len]) {
                dp[i + len] = true;
            }
        }
    }
    dp[n]
}

fn is_valid_pinyin_syllable(syl: &str) -> bool {
    const SYLLABLES: &[&str] = &[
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
    SYLLABLES.binary_search(&syl).is_ok()
}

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
}
