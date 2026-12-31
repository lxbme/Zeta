use std::collections::{HashMap, VecDeque};

use crate::config::ContextConfig;
use crate::lexicon::EnglishLexicon;
use crate::types::{AppCategory, SubMode, WindowInfo};

const MAX_LINE_CHARS: usize = 512;
const MAX_RECENT_LINES: usize = 6;
const MAX_SESSION_HOTWORDS: usize = 256;

#[derive(Debug, Clone)]
struct HotwordEntry {
    canonical: String,
    last_tick: u64,
    hits: u32,
}

/// Extracts and remembers identifiers / literals / recent English words from the active session.
/// Example: typing `print("aaa")` populates `print` and `aaa` so `// dayin aaa` recognizes `aaa`.
#[derive(Debug, Default, Clone)]
pub struct SessionLexicon {
    entries: HashMap<String, HotwordEntry>,
    tick: u64,
}

impl SessionLexicon {
    pub fn observe_text(&mut self, text: &str) {
        self.observe_text_scoped(text, true);
    }

    /// Observes ASCII tokens from text.
    /// In prose/chat (`allow_plain_lowercase = false`), only structured identifiers (CamelCase,
    /// ALLCAPS, snake_case, or alphanumeric like `Zeta`, `Fcitx5`, `stream_replace`) are learned,
    /// preventing mistyped lowercase pinyin or English words from poisoning future Chinese input.
    pub fn observe_text_scoped(&mut self, text: &str, allow_plain_lowercase: bool) {
        let mut token = String::new();
        // A client echoes every intermediate prefix of a URL. Learning those
        // fragments as identifiers can later split "chakan" into "cha 看".
        for word in text.split_whitespace().filter(|w| !is_address_or_path(w)) {
            for ch in word.chars() {
                if ch.is_ascii_alphanumeric() || ch == '_' {
                    token.push(ch);
                } else {
                    self.record_token(&token, allow_plain_lowercase);
                    token.clear();
                }
            }
            self.record_token(&token, allow_plain_lowercase);
            token.clear();
        }
    }

    fn record_token(&mut self, token: &str, allow_plain_lowercase: bool) {
        if token.len() < 2 || token.len() > 32 {
            return;
        }
        if !token.bytes().any(|b| b.is_ascii_alphabetic()) {
            return;
        }
        if !allow_plain_lowercase {
            let has_structure = token
                .bytes()
                .any(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            if !has_structure {
                return;
            }
        }
        self.tick = self.tick.saturating_add(1);
        let key = token.to_ascii_lowercase();
        let entry = self.entries.entry(key).or_insert_with(|| HotwordEntry {
            canonical: token.to_string(),
            last_tick: self.tick,
            hits: 0,
        });
        entry.canonical = token.to_string();
        entry.last_tick = self.tick;
        entry.hits = entry.hits.saturating_add(1);

        if self.entries.len() > MAX_SESSION_HOTWORDS {
            if let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, v)| v.last_tick)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest_key);
            }
        }
    }

    /// Returns `(canonical_casing, boost_score)` if `word` was seen recently in this session.
    pub fn lookup(&self, word: &str) -> Option<(&str, f32)> {
        let key = word.to_ascii_lowercase();
        let entry = self.entries.get(&key)?;
        let age = self.tick.saturating_sub(entry.last_tick);
        let recency = if age <= 12 {
            0.98
        } else if age <= 40 {
            0.92
        } else {
            0.84
        };
        Some((entry.canonical.as_str(), recency))
    }

    pub fn hotwords_iter(&self) -> impl Iterator<Item = (&str, &str, f32)> {
        self.entries.iter().map(|(k, v)| {
            let age = self.tick.saturating_sub(v.last_tick);
            let score = if age <= 12 {
                0.98
            } else if age <= 40 {
                0.92
            } else {
                0.84
            };
            (k.as_str(), v.canonical.as_str(), score)
        })
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.tick = 0;
    }
}

/// Tracks keystrokes Zeta observed on the current line plus recent lines for L2 prefix context.
#[derive(Debug, Default, Clone)]
pub struct LineContextBuffer {
    current_line: String,
    recent_lines: VecDeque<String>,
    in_block_comment: bool,
}

impl LineContextBuffer {
    pub fn push_char(&mut self, ch: char) {
        if ch == '\n' || ch == '\r' {
            self.newline();
            return;
        }
        self.current_line.push(ch);
        self.trim_line();
        self.update_block_comment_state();
    }

    pub fn push_str(&mut self, s: &str) {
        for ch in s.chars() {
            self.push_char(ch);
        }
    }

    pub fn backspace(&mut self, count: usize) {
        for _ in 0..count {
            self.current_line.pop();
        }
        self.update_block_comment_state();
    }

    pub fn newline(&mut self) {
        if !self.current_line.is_empty() {
            self.recent_lines.push_back(std::mem::take(&mut self.current_line));
            while self.recent_lines.len() > MAX_RECENT_LINES {
                self.recent_lines.pop_front();
            }
        }
    }

    pub fn reset_line(&mut self) {
        self.current_line.clear();
    }

    pub fn reset_all(&mut self) {
        self.current_line.clear();
        self.recent_lines.clear();
        self.in_block_comment = false;
    }

    /// Reconciles with Wayland/IME surrounding text when available.
    /// Explicitly clears the line buffer when the client reports an empty field (`Some("")`).
    pub fn reconcile_surrounding(&mut self, surrounding_before: Option<&str>) {
        let Some(before) = surrounding_before else {
            return;
        };
        if before.is_empty() {
            self.current_line.clear();
            self.in_block_comment = false;
            return;
        }
        let last_line = before.rsplit('\n').next().unwrap_or(before);
        self.current_line = last_line.chars().rev().take(MAX_LINE_CHARS).collect::<Vec<_>>().into_iter().rev().collect();
        self.update_block_comment_state();
    }

    pub fn current_line(&self) -> &str {
        &self.current_line
    }

    pub fn in_block_comment(&self) -> bool {
        self.in_block_comment
    }

    /// Builds a bounded prefix string (up to `max_chars`) for L2 LLM context.
    pub fn prefix_context(&self, max_chars: usize) -> String {
        let mut combined = String::new();
        for line in &self.recent_lines {
            combined.push_str(line);
            combined.push('\n');
        }
        combined.push_str(&self.current_line);

        let chars: Vec<char> = combined.chars().collect();
        if chars.len() <= max_chars {
            combined
        } else {
            chars[chars.len() - max_chars..].iter().collect()
        }
    }

    fn trim_line(&mut self) {
        let count = self.current_line.chars().count();
        if count > MAX_LINE_CHARS {
            let skip = count - MAX_LINE_CHARS;
            self.current_line = self.current_line.chars().skip(skip).collect();
        }
    }

    fn update_block_comment_state(&mut self) {
        // Track /* ... */ balance within current line
        let line = &self.current_line;
        if let Some(open_pos) = line.rfind("/*") {
            let close_pos = line.rfind("*/");
            if close_pos.is_none_or(|c| c < open_pos) {
                self.in_block_comment = true;
                return;
            }
        }
        if line.contains("*/") {
            self.in_block_comment = false;
        }
    }
}

/// Standalone L0 context tracker combining window metadata, line buffer, and dynamic hotwords.
#[derive(Debug, Clone)]
pub struct ContextTracker {
    pub window: WindowInfo,
    pub app_category: AppCategory,
    pub sub_mode: SubMode,
    pub line_buf: LineContextBuffer,
    pub session_lexicon: SessionLexicon,
    /// Optional manual override within current line (e.g., user toggled soft bilingual in terminal).
    manual_bilingual_override: bool,
}

impl Default for ContextTracker {
    fn default() -> Self {
        Self {
            window: WindowInfo::default(),
            app_category: AppCategory::ChatWriting,
            sub_mode: SubMode::BilingualAuto,
            line_buf: LineContextBuffer::default(),
            session_lexicon: SessionLexicon::default(),
            manual_bilingual_override: false,
        }
    }
}

impl ContextTracker {
    pub fn set_window(&mut self, window: WindowInfo, cfg: &ContextConfig) {
        let changed = self.window.app_class != window.app_class
            || self.window.app_title != window.app_title;
        self.window = window;
        self.app_category = classify_window(&self.window, cfg);
        if changed {
            self.line_buf.reset_line();
            self.manual_bilingual_override = false;
        }
        self.refresh_sub_mode();
    }

    fn is_code_hotword_context(&self) -> bool {
        matches!(
            self.app_category,
            AppCategory::CodeEditor | AppCategory::Terminal
        ) || self.sub_mode == SubMode::InlineCodePassThrough
    }

    pub fn reconcile_surrounding(&mut self, surrounding_before: Option<&str>) {
        if let Some(before) = surrounding_before {
            self.line_buf.reconcile_surrounding(Some(before));
            self.refresh_sub_mode();
            if !before.is_empty() {
                let allow_lower = self.is_code_hotword_context();
                self.session_lexicon.observe_text_scoped(before, allow_lower);
            }
        }
    }

    pub fn observe_committed(&mut self, text: &str) {
        self.line_buf.push_str(text);
        if text.contains('\n') {
            self.manual_bilingual_override = false;
        }
        self.refresh_sub_mode();
        let allow_lower = self.is_code_hotword_context();
        self.session_lexicon.observe_text_scoped(text, allow_lower);
    }

    pub fn observe_passthrough_char(&mut self, ch: char) {
        self.line_buf.push_char(ch);
        if ch == '\n' || ch == '\r' {
            self.manual_bilingual_override = false;
        }
        let was_code = self.is_code_hotword_context();
        self.refresh_sub_mode();
        if !ch.is_ascii_alphanumeric() && ch != '_' {
            let allow_lower = was_code || self.is_code_hotword_context();
            self.session_lexicon
                .observe_text_scoped(self.line_buf.current_line(), allow_lower);
        }
    }

    pub fn observe_backspace(&mut self, count: usize) {
        self.line_buf.backspace(count);
        self.refresh_sub_mode();
    }

    pub fn observe_cursor_jump(&mut self) {
        self.line_buf.reset_line();
        self.manual_bilingual_override = false;
        self.refresh_sub_mode();
    }

    pub fn toggle_manual_bilingual(&mut self) {
        self.manual_bilingual_override = !self.manual_bilingual_override;
        self.refresh_sub_mode();
    }

    pub fn refresh_sub_mode(&mut self) {
        if self.manual_bilingual_override {
            self.sub_mode = SubMode::BilingualSoft;
            return;
        }
        self.sub_mode = infer_sub_mode(
            self.app_category,
            self.line_buf.current_line(),
            self.line_buf.in_block_comment(),
        );
    }

    /// Returns the immediately preceding ASCII word before trailing whitespace on the current line
    /// (e.g. `"帮我 check "` -> `Some("check")`) for English phrase Bigram boosting.
    pub fn prev_ascii_word(&self) -> Option<&str> {
        self.prev_ascii_word_before("")
    }

    /// Like `prev_ascii_word`, but strips an active in-progress `active_raw` suffix from `line_buf`
    /// (needed in `stream_replace` mode where keystrokes are already appended to `line_buf`).
    pub fn prev_ascii_word_before(&self, active_raw: &str) -> Option<&str> {
        let before = self.line_before_active(active_raw);
        let trimmed = before.trim_end_matches(|c: char| c == ' ' || c == '\t');
        if trimmed.len() == before.len() {
            // Require at least one space between previous word and current token
            return None;
        }
        let word = trimmed
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()?;
        if word.len() >= 2 && word.bytes().all(|b| b.is_ascii_alphabetic()) {
            Some(word)
        } else {
            None
        }
    }

    /// Returns true when the text on the current line before `active_raw` clearly forms an
    /// English sentence context (e.g. `"we should "`, `"how to "`, `"please "`), with no CJK.
    pub fn is_english_sentence_context_before(&self, active_raw: &str) -> bool {
        let before = self.line_before_active(active_raw);
        if before.is_empty() || before.chars().any(is_cjk) {
            return false;
        }
        if !before.ends_with(|c: char| c == ' ' || c == '\t') {
            return false;
        }
        let words: Vec<&str> = before
            .split_whitespace()
            .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphabetic() && c != '\''))
            .filter(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphabetic() || b == b'\''))
            .collect();
        if words.len() >= 2 {
            return true;
        }
        if let Some(w) = words.first() {
            let lower = w.to_ascii_lowercase();
            return matches!(
                lower.as_str(),
                "please"
                    | "i"
                    | "should"
                    | "would"
                    | "could"
                    | "must"
                    | "will"
                    | "let's"
                    | "don't"
                    | "can't"
                    | "won't"
                    | "doesn't"
                    | "didn't"
                    | "need"
                    | "want"
                    | "try"
                    | "ask"
                    | "run"
                    | "use"
                    | "sudo"
            );
        }
        false
    }

    /// Returns true when the text on the current line before `active_raw` is Chinese prose
    /// (contains CJK, and is not currently inside a multi-word English tail like `"中文：we should "`).
    pub fn is_chinese_prose_context_before(&self, active_raw: &str) -> bool {
        let before = self.line_before_active(active_raw);
        let Some((last_cjk_byte, last_cjk_ch)) = before
            .char_indices()
            .rev()
            .find(|(_, ch)| is_cjk(*ch))
        else {
            return false;
        };
        let tail = &before[last_cjk_byte + last_cjk_ch.len_utf8()..];
        let trailing_en_words = tail
            .split_whitespace()
            .filter(|w| {
                let clean = w.trim_matches(|c: char| !c.is_ascii_alphabetic() && c != '\'');
                !clean.is_empty() && clean.bytes().all(|b| b.is_ascii_alphabetic() || b == b'\'')
            })
            .count();
        trailing_en_words < 2
    }

    pub(crate) fn line_before_active<'a>(&'a self, active_raw: &str) -> &'a str {
        let line = self.line_buf.current_line();
        if !active_raw.is_empty() {
            line.strip_suffix(active_raw).unwrap_or(line)
        } else {
            line
        }
    }

    /// Returns true if the current preedit + incoming char strongly indicates code/URL/CLI token
    /// that should bypass Chinese composition.
    pub fn should_force_english_token(
        &self,
        preedit: &str,
        lexicon: &EnglishLexicon,
    ) -> bool {
        if preedit.is_empty() {
            return false;
        }
        if preedit.starts_with("http://") || preedit.starts_with("https://") {
            return true;
        }
        if preedit
            .bytes()
            .any(|b| matches!(b, b'_' | b'/' | b'\\' | b':' | b'.' | b'-'))
        {
            if lexicon.has_numeric_pinyin_boundary(preedit) {
                return false;
            }
            return true;
        }
        // camelCase / PascalCase with internal uppercase, UNLESS it is Chinese pinyin + Capitalized English
        // (e.g. `shangchuandaoGithub`, `dakaiVSCode`, `woxielegePythonjiaoben`).
        let has_upper_after_first = preedit.bytes().skip(1).any(|b| b.is_ascii_uppercase());
        if has_upper_after_first
            && !lexicon.has_pinyin_case_boundary(preedit)
            && lexicon.technical_parts(preedit).is_none()
        {
            return true;
        }
        if self.app_category == AppCategory::Terminal && lexicon.is_cli_command(preedit) {
            return true;
        }
        false
    }

    /// Context-aware punctuation adaptation (full-width Chinese vs half-width ASCII).
    pub fn adapt_punctuation(&self, ch: char, last_commit_was_chinese: bool) -> char {
        if self.sub_mode.is_pass_through() {
            return ch;
        }

        let line = self.line_buf.current_line();
        let prev = line.chars().last();

        // Leading `.` on an empty/whitespace-only line (e.g. `.env`, `.gitignore`, `./run.sh`)
        // must remain half-width ASCII since Chinese sentences never start with `。`.
        if ch == '.' && line.trim().is_empty() {
            return ch;
        }

        // Keep ASCII punctuation immediately after digits, URL schemes, path/code tokens, or ASCII words
        if let Some(p) = prev {
            if p.is_ascii_digit() && matches!(ch, '.' | ':' | ',') {
                return ch;
            }
            if matches!(p, '/' | ':' | '.' | '_' | '-' | '\\') {
                return ch;
            }
            if p.is_ascii_alphabetic() {
                // `.` / `:` / `/` immediately following an ASCII letter almost always belong to
                // filenames, domains, URLs, or member access (`ZetaIME.app`, `foo.bar`, `http://`),
                // regardless of stale Chinese state from earlier text or another window.
                if matches!(ch, '.' | ':' | '/') {
                    return ch;
                }
                if !last_commit_was_chinese && matches!(ch, '(' | ')') {
                    return ch;
                }
            }
        }

        // Only map to full-width when recent context is Chinese or we're in bilingual auto/comment
        let line_has_cjk = line.chars().any(is_cjk);
        if !last_commit_was_chinese && !line_has_cjk {
            return ch;
        }

        match ch {
            ',' => '，',
            '.' => '。',
            '?' => '？',
            '!' => '！',
            ':' => '：',
            ';' => '；',
            '(' => '（',
            ')' => '）',
            _ => ch,
        }
    }
}

pub fn is_han(ch: char) -> bool {
    matches!(ch as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
        | 0x20000..=0x2A6DF | 0x2A700..=0x2EE5F | 0x2F800..=0x2FA1F | 0x30000..=0x3347F)
}

pub fn is_cjk(ch: char) -> bool {
    is_han(ch) || matches!(ch as u32, 0x3000..=0x303F | 0xFF00..=0xFFEF)
}

/// Classifies `AppCategory` purely from window class and title (standalone, no editor plugin).
/// Windows reports executable names. Desktop IDs on other platforms may instead
/// contain a vendor prefix, e.g. `dev.zed.Zed`.
pub fn classify_window(win: &WindowInfo, cfg: &ContextConfig) -> AppCategory {
    let class_l = win.app_class.to_ascii_lowercase();
    let title_l = win.app_title.to_ascii_lowercase();
    let class_tokens: Vec<&str> = class_l
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();

    let matches_any = |patterns: &[String]| -> bool {
        patterns.iter().any(|pat| {
            let p = pat.to_ascii_lowercase();
            if let Some(stem) = class_l.strip_suffix(".exe") {
                // Match "Code.exe" and "Code - Insiders.exe", but not "T3 Code (Beta).exe".
                class_l == p
                    || stem == p
                    || stem
                        .strip_prefix(&p)
                        .is_some_and(|suffix| !p.is_empty() && suffix.starts_with([' ', '-', '_']))
            } else if p.contains('-') || p.contains('_') || p.contains('.') {
                class_l == p || class_l.contains(&p)
            } else {
                class_l == p || class_tokens.iter().any(|t| *t == p)
            }
        })
    };

    let title_is_markdown = has_any_ext(&title_l, &[".md", ".mdx", ".txt", ".rst", ".org"]);
    let title_is_code = has_any_ext(
        &title_l,
        &[
            ".rs", ".py", ".ts", ".tsx", ".js", ".jsx", ".go", ".c", ".cc", ".cpp", ".h", ".hpp",
            ".java", ".kt", ".swift", ".zig", ".sh", ".zsh", ".bash", ".toml", ".yaml", ".yml",
            ".json", ".sql", ".lua", ".css", ".html", ".nix", ".cmake",
        ],
    );
    let title_is_tui_editor = title_l.contains("nvim")
        || title_l.contains("neovim")
        || title_l.contains("vim ")
        || title_l.starts_with("vim")
        || title_l.contains("helix")
        || title_l.contains("hx ");

    if matches_any(&cfg.markdown_apps) {
        return AppCategory::MarkdownDoc;
    }

    if matches_any(&cfg.terminal_apps) {
        if title_is_markdown {
            return AppCategory::MarkdownDoc;
        }
        if title_is_tui_editor || title_is_code {
            return AppCategory::CodeEditor;
        }
        return AppCategory::Terminal;
    }

    if matches_any(&cfg.editor_apps) {
        if title_is_markdown {
            return AppCategory::MarkdownDoc;
        }
        return AppCategory::CodeEditor;
    }

    if title_is_markdown {
        return AppCategory::MarkdownDoc;
    }

    AppCategory::ChatWriting
}

fn has_any_ext(title_lower: &str, exts: &[&str]) -> bool {
    for ext in exts {
        if let Some(idx) = title_lower.find(ext) {
            let end = idx + ext.len();
            let boundary_ok = title_lower[end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_ascii_alphanumeric());
            if boundary_ok {
                return true;
            }
        }
    }
    false
}

/// Standalone lexical sub-mode inference over the current line before cursor.
pub fn infer_sub_mode(app: AppCategory, line: &str, in_block_comment: bool) -> SubMode {
    match app {
        AppCategory::CodeEditor => {
            if in_block_comment || line_has_open_comment(line) {
                if line_in_inline_code_expr(line) {
                    SubMode::InlineCodePassThrough
                } else {
                    SubMode::CommentBilingual
                }
            } else {
                SubMode::CodePassThrough
            }
        }
        AppCategory::Terminal => {
            if terminal_line_in_message_quote(line) {
                SubMode::BilingualSoft
            } else {
                SubMode::CodePassThrough
            }
        }
        AppCategory::MarkdownDoc | AppCategory::ChatWriting => {
            if line_in_inline_code_expr(line) {
                SubMode::InlineCodePassThrough
            } else {
                SubMode::BilingualAuto
            }
        }
    }
}

/// Checks whether the cursor at the end of `line` sits inside a line comment (`//`, `# `, `-- `)
/// or an unclosed `/*` block comment, respecting string quotes like `print("http://a")`.
fn line_has_open_comment(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut in_backtick = false;
    let mut in_block = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_block {
            if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_block = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if in_single || in_double || in_backtick {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if in_single && b == b'\'' {
                in_single = false;
            } else if in_double && b == b'"' {
                in_double = false;
            } else if in_backtick && b == b'`' {
                in_backtick = false;
            }
            i += 1;
            continue;
        }

        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'`' => in_backtick = true,
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                // `//` comment outside string quotes
                return true;
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                in_block = true;
                i += 2;
                continue;
            }
            b'-' if i + 2 < bytes.len() && bytes[i + 1] == b'-' && bytes[i + 2] == b' ' => {
                // SQL / Lua / Haskell `-- ` comment
                return true;
            }
            b'#' => {
                // Distinguish Python/Shell/YAML `# ` comment from `#include` / `#[derive]` / `#define`
                let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
                let next_is_comment = i + 1 == bytes.len()
                    || bytes[i + 1].is_ascii_whitespace()
                    || bytes[i + 1] == b'#';
                if prev_ok && next_is_comment {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }

    in_block
}

/// Detects terminal message contexts like `git commit -m "xiufu...` or `echo "nihao`.
fn terminal_line_in_message_quote(line: &str) -> bool {
    let trimmed = line.trim_start();
    let looks_like_message_cmd = trimmed.contains("commit -m")
        || trimmed.contains("commit -am")
        || trimmed.contains("--message")
        || trimmed.starts_with("echo ")
        || trimmed.starts_with("printf ");
    if !looks_like_message_cmd {
        return false;
    }
    // Check if there is an unclosed double or single quote
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for ch in line.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_double {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
        }
    }
    in_double || in_single
}

/// Only the ASCII suffix belongs to the literal in e.g. 网址是example.com.
fn is_address_or_path(word: &str) -> bool {
    // Keep composing after 中文/ and 中文/英文/. Check the earlier segments
    // too, so a Han directory name in /home/文档/ does not end a path.
    if let Some((left, raw)) = word.rsplit_once('/')
        && raw.bytes().all(|b| b.is_ascii_alphabetic() || b == b'\'')
        && left.split('/').all(|part| part.ends_with(is_han))
    {
        return false;
    }
    let token = word.rsplit(|c: char| !c.is_ascii()).next().unwrap_or("");
    let host = token.split([':', '?', '#']).next().unwrap_or("");
    token.contains('@')
        || token.contains("://")
        || token.contains('\\')
        || (token.contains('/') && !token.starts_with("//") && !token.starts_with("/*"))
        || (token.contains('+')
            && token
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric))
        || token.starts_with("localhost:")
        || (host.as_bytes().first().is_some_and(u8::is_ascii_digit)
            && host.parse::<std::net::Ipv4Addr>().is_ok())
        || ((!token.starts_with('.') || token == word) && is_dot_code_or_filename(host))
}

/// Detects inline code contexts inside chat / markdown / comments so typing code snippets
/// like `print("aaa")`, `foo.bar(1, 2)`, `std::vec::Vec`, `arr[0]`, `` `code` ``, or `https://...`
/// stays uninterrupted half-width ASCII without full-width punctuation or spurious popups.
pub fn line_in_inline_code_expr(line: &str) -> bool {
    // 1. Unclosed inline markdown backtick `` `... `` (with safety valve so a stray backtick
    //    followed by CJK or long prose never locks the entire paragraph into English pass-through)
    let backticks = line.bytes().filter(|&b| b == b'`').count();
    if backticks % 2 == 1 {
        if let Some(last_bt) = line.rfind('`') {
            let tail = &line[last_bt + 1..];
            if !tail.chars().any(is_cjk) && tail.chars().count() <= 64 {
                return true;
            }
        }
    }

    // 2. Active URL or member/path chain at end of line without trailing whitespace
    if !line.is_empty() && !line.ends_with(char::is_whitespace) {
        if let Some(last_word) = line.split_whitespace().last() {
            if is_address_or_path(last_word)
                || last_word.starts_with("--")
                || (last_word.starts_with('-')
                    && line
                        .split_whitespace()
                        .next()
                        .is_some_and(crate::lexicon::is_cli_command))
            {
                return true;
            }
            // Member/scope/path chain immediately following an ASCII identifier (e.g. `std::vec::Vec`, `obj->field`)
            if (last_word.contains("::") || last_word.contains("->"))
                && last_word.len() > 2
                && last_word.as_bytes()[0].is_ascii_alphabetic()
                && last_word.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-' | b'>' | b'.')
                })
            {
                return true;
            }
        }
    }

    // 3. Balanced scan for code call/index expressions: `ident(...)` or `ident[...]`
    // Only starts a code call when `(` or `[` immediately follows an ASCII identifier/closer (`print(`, `arr[`, `fn()(`),
    // so prose like `这是(说明` is NOT misclassified as a code expression.
    let chars: Vec<char> = line.chars().collect();
    let mut code_paren_depth: usize = 0;
    let mut code_bracket_depth: usize = 0;
    let mut last_open_idx: usize = 0;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    for i in 0..chars.len() {
        let ch = chars[i];
        if escaped {
            escaped = false;
            continue;
        }
        if in_double || in_single {
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if in_double && ch == '"' {
                in_double = false;
            } else if in_single && ch == '\'' {
                in_single = false;
            }
            continue;
        }

        let prev_is_code_atom = i > 0
            && (chars[i - 1].is_ascii_alphanumeric()
                || matches!(chars[i - 1], '_' | ')' | ']' | '>' | '(' | '['));

        match ch {
            '(' if code_paren_depth > 0 || prev_is_code_atom => {
                if code_paren_depth == 0 && code_bracket_depth == 0 {
                    last_open_idx = i;
                }
                code_paren_depth += 1;
            }
            ')' if code_paren_depth > 0 => {
                code_paren_depth -= 1;
            }
            '[' if code_bracket_depth > 0 || prev_is_code_atom => {
                if code_paren_depth == 0 && code_bracket_depth == 0 {
                    last_open_idx = i;
                }
                code_bracket_depth += 1;
            }
            ']' if code_bracket_depth > 0 => {
                code_bracket_depth -= 1;
            }
            '"' if code_paren_depth > 0 || code_bracket_depth > 0 => {
                in_double = true;
            }
            '\'' if code_paren_depth > 0 || code_bracket_depth > 0 => {
                in_single = true;
            }
            _ => {}
        }
    }

    if code_paren_depth > 0 || code_bracket_depth > 0 || in_double || in_single {
        // Safety valve: if the user typed CJK or >48 chars after an unclosed `(`,
        // treat it as prose rather than locking the entire rest of the line into English.
        let tail = &chars[last_open_idx..];
        let has_cjk_after = tail.iter().copied().any(is_cjk);
        if has_cjk_after || tail.len() > 48 {
            return false;
        }
        return true;
    }
    false
}

/// Returns true for dot-joined filenames, domains, member accesses, or dotfiles
/// (`ZetaIME.app`, `zeta-ime.rs`, `foo.bar`, `.env`, `v0.1.1.tar.gz`, `.`),
/// while returning false for semver/decimal prefixes followed by letters (`0.1.1banben`, `v0.1.1banben`, `2.0banben`).
fn is_dot_code_or_filename(word: &str) -> bool {
    if word == "." {
        return true;
    }
    if !word.contains('.')
        || word.len() < 2
        || word.starts_with("..")
        || !word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        || !word.bytes().any(|b| b.is_ascii_alphabetic())
    {
        return false;
    }
    // Check if everything up to the last dot is pure `[vV]?digits(.digits)*`
    // and the segment after the last dot starts with a digit (e.g. `0.1.1banben`, `v0.1.1b`, `3.14yuan`)
    // or is empty right after a version (`v0.1.`).
    if let Some(last_dot) = word.rfind('.') {
        let head = &word[..last_dot];
        let tail = &word[last_dot + 1..];
        let head_is_semver_prefix = !head.is_empty() && {
            let trimmed = head
                .strip_prefix('v')
                .or_else(|| head.strip_prefix('V'))
                .unwrap_or(head);
            !trimmed.is_empty()
                && trimmed.as_bytes()[0].is_ascii_digit()
                && trimmed
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b == b'.')
        };
        if head_is_semver_prefix && (tail.is_empty() || tail.as_bytes()[0].is_ascii_digit()) {
            // A prerelease suffix such as -rc1 is part of the version,
            // while an unseparated reading (v1.2.3banben) still composes.
            return tail.split_once('-').is_some_and(|(patch, _)| {
                !patch.is_empty() && patch.bytes().all(|b| b.is_ascii_digit())
            });
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_in_surrounding_text_distinguishes_alternatives_from_paths() {
        for line in ["中文/", "中文/ying", "中文/英文/ceshi", "北京/xi'an"] {
            assert!(!line_in_inline_code_expr(line), "{line}");
        }
        for line in ["/文档/ceshi", "src/文档/ceshi", "https://example.com/中文/ceshi"] {
            assert!(line_in_inline_code_expr(line), "{line}");
        }
    }

    #[test]
    fn url_and_mail_prefixes_do_not_become_session_hotwords() {
        let mut tracker = ContextTracker::default();
        for text in ["https://cha", "nihao@gmail.com", "/home/user/ceshi"] {
            tracker.reconcile_surrounding(Some(text));
            tracker.observe_passthrough_char(' ');
        }
        for word in ["cha", "nihao", "gmail", "ceshi"] {
            assert!(tracker.session_lexicon.lookup(word).is_none(), "{word}");
        }
    }

    #[test]
    fn print_aaa_comment_switches_mode_and_extracts_hotword() {
        let cfg = ContextConfig::default();
        let mut tracker = ContextTracker::default();
        tracker.set_window(
            WindowInfo {
                app_class: "code".into(),
                app_title: "main.py - Visual Studio Code".into(),
            },
            &cfg,
        );
        assert_eq!(tracker.app_category, AppCategory::CodeEditor);
        assert_eq!(tracker.sub_mode, SubMode::CodePassThrough);

        for ch in r#"print("aaa") "#.chars() {
            tracker.observe_passthrough_char(ch);
        }
        assert_eq!(tracker.sub_mode, SubMode::CodePassThrough);
        assert!(tracker.session_lexicon.lookup("aaa").is_some());
        assert!(tracker.session_lexicon.lookup("print").is_some());

        for ch in "// ".chars() {
            tracker.observe_passthrough_char(ch);
        }
        assert_eq!(tracker.sub_mode, SubMode::CommentBilingual);

        tracker.observe_passthrough_char('\n');
        assert_eq!(tracker.sub_mode, SubMode::CodePassThrough);
    }

    #[test]
    fn url_inside_string_is_not_comment() {
        assert!(!line_has_open_comment(r#"const url = "https://example.com""#));
        assert!(line_has_open_comment(r#"const url = "https://example.com" // "#));
        assert!(!line_has_open_comment("#include <stdio.h>"));
        assert!(!line_has_open_comment("#[derive(Debug)]"));
        assert!(line_has_open_comment("x = 1  # "));
    }

    #[test]
    fn terminal_commit_message_triggers_soft_bilingual() {
        assert_eq!(
            infer_sub_mode(AppCategory::Terminal, "git status", false),
            SubMode::CodePassThrough
        );
        assert_eq!(
            infer_sub_mode(AppCategory::Terminal, r#"git commit -m ""#, false),
            SubMode::BilingualSoft
        );
        assert_eq!(
            infer_sub_mode(AppCategory::Terminal, r#"git commit -m "done""#, false),
            SubMode::CodePassThrough
        );
    }

    #[test]
    fn kitty_running_nvim_markdown_detected() {
        let cfg = ContextConfig::default();
        assert_eq!(
            classify_window(
                &WindowInfo {
                    app_class: "kitty".into(),
                    app_title: "nvim README.md".into(),
                },
                &cfg
            ),
            AppCategory::MarkdownDoc
        );
        assert_eq!(
            classify_window(
                &WindowInfo {
                    app_class: "kitty".into(),
                    app_title: "nvim main.rs".into(),
                },
                &cfg
            ),
            AppCategory::CodeEditor
        );
        assert_eq!(
            classify_window(
                &WindowInfo {
                    app_class: "kitty".into(),
                    app_title: "~/Projects/Zeta — zsh".into(),
                },
                &cfg
            ),
            AppCategory::Terminal
        );
    }

    #[test]
    fn windows_terminal_passes_shell_keys_through() {
        let mut tracker = ContextTracker::default();
        tracker.set_window(
            WindowInfo {
                app_class: "WindowsTerminal.exe".into(),
                app_title: "PowerShell".into(),
            },
            &ContextConfig::default(),
        );
        assert_eq!(tracker.app_category, AppCategory::Terminal);
        assert_eq!(tracker.sub_mode, SubMode::CodePassThrough);
    }

    #[test]
    fn windows_executable_names_do_not_match_embedded_editor_or_terminal_names() {
        let mut cfg = ContextConfig::default();
        let classify = |name: &str, cfg: &ContextConfig| {
            classify_window(
                &WindowInfo {
                    app_class: name.into(),
                    app_title: String::new(),
                },
                cfg,
            )
        };
        for name in [
            "T3 Code (Beta).exe",
            "T3 Code.exe",
            "Chat-Cursor.exe",
            "My.St.exe",
        ] {
            assert_eq!(classify(name, &cfg), AppCategory::ChatWriting, "{name}");
        }
        for name in [
            "Code.exe",
            "CODE - Insiders.EXE",
            "code-oss.exe",
            "Cursor.exe",
        ] {
            assert_eq!(classify(name, &cfg), AppCategory::CodeEditor, "{name}");
        }
        cfg.editor_apps.push("T3 Code (Beta)".into());
        assert_eq!(
            classify("T3 Code (Beta).exe", &cfg),
            AppCategory::CodeEditor
        );
    }

    #[test]
    fn token_matching_avoids_false_positives_on_t3code_and_telegram() {
        let cfg = ContextConfig::default();
        // `com.t3tools.T3Code` must NOT match editor `"code"`
        assert_eq!(
            classify_window(
                &WindowInfo {
                    app_class: "com.t3tools.T3Code".into(),
                    app_title: "Zeta / LLM 中英文输入自动识别".into(),
                },
                &cfg
            ),
            AppCategory::ChatWriting
        );
        // `telegram-desktop` must NOT match terminal `"st"`
        assert_eq!(
            classify_window(
                &WindowInfo {
                    app_class: "org.telegram.desktop".into(),
                    app_title: "Telegram".into(),
                },
                &cfg
            ),
            AppCategory::ChatWriting
        );
        // Real VS Code / Zed / WezTerm still match cleanly
        assert_eq!(
            classify_window(
                &WindowInfo {
                    app_class: "code-oss".into(),
                    app_title: "main.rs - Code - OSS".into(),
                },
                &cfg
            ),
            AppCategory::CodeEditor
        );
        assert_eq!(
            classify_window(
                &WindowInfo {
                    app_class: "dev.zed.Zed".into(),
                    app_title: "main.rs".into(),
                },
                &cfg
            ),
            AppCategory::CodeEditor
        );
        assert_eq!(
            classify_window(
                &WindowInfo {
                    app_class: "org.wezfurlong.wezterm".into(),
                    app_title: "zsh".into(),
                },
                &cfg
            ),
            AppCategory::Terminal
        );
    }

    #[test]
    fn adapt_punctuation_keeps_ascii_period_after_english_and_line_start() {
        let mut tracker = ContextTracker::default();
        // Leading dot on empty line must stay half-width even with stale last_commit_was_chinese=true
        assert_eq!(tracker.adapt_punctuation('.', true), '.');

        // ASCII identifier (`ZetaIME`) must keep ASCII `.` even if stale flag or earlier CJK is present
        tracker.observe_committed("ZetaIME");
        assert_eq!(tracker.adapt_punctuation('.', true), '.');
        assert_eq!(tracker.adapt_punctuation(':', true), ':');
        assert_eq!(tracker.adapt_punctuation('/', true), '/');

        // Mixed line ending with English word (`打开 ZetaIME`) keeps ASCII `.`
        tracker.line_buf.reset_line();
        tracker.observe_committed("打开 ZetaIME");
        assert_eq!(tracker.adapt_punctuation('.', true), '.');

        // Actual Chinese text keeps full-width `。`
        tracker.line_buf.reset_line();
        tracker.observe_committed("你好");
        assert_eq!(tracker.adapt_punctuation('.', true), '。');
        assert_eq!(tracker.adapt_punctuation(',', true), '，');
    }

    #[test]
    fn reconcile_surrounding_clears_line_buf_on_empty_string_and_tracks_dot_chains() {
        let mut tracker = ContextTracker::default();
        tracker.observe_committed("你好世界");
        assert_eq!(tracker.line_buf.current_line(), "你好世界");

        // Explicit empty surrounding text from client clears stale CJK buffer
        tracker.reconcile_surrounding(Some(""));
        assert_eq!(tracker.line_buf.current_line(), "");

        // Dot-joined domains/filenames/dotfiles stay in InlineCodePassThrough across the full suffix
        assert!(line_in_inline_code_expr("ZetaIME."));
        assert!(line_in_inline_code_expr("ZetaIME.a"));
        assert!(line_in_inline_code_expr("ZetaIME.app"));
        assert!(line_in_inline_code_expr("打开 zeta-ime.app"));
        assert!(line_in_inline_code_expr(".env"));
        assert!(line_in_inline_code_expr("."));
        assert!(!line_in_inline_code_expr("ZetaIME.app "));
        assert!(!line_in_inline_code_expr("你好。"));
        assert!(!line_in_inline_code_expr("..."));

        // Semver / decimal numbers followed by pinyin must NOT trigger InlineCodePassThrough
        assert!(!line_in_inline_code_expr("我用的是 0.1.1b"));
        assert!(!line_in_inline_code_expr("0.1.1banben"));
        assert!(!line_in_inline_code_expr("v0.1.1banben"));
        assert!(!line_in_inline_code_expr("我用的是 2.0banben"));
        // Real versioned archive filenames still stay in InlineCodePassThrough
        assert!(line_in_inline_code_expr("v0.1.1.tar.gz"));
    }
}
