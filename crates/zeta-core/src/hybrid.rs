use std::collections::HashSet;

use crate::config::LexiconConfig;
use crate::context::{ContextTracker, is_cjk};
use crate::lexicon::{
    EnglishLexicon, has_doubled_vowel, is_valid_full_pinyin_sequence, looks_like_valid_pinyin_chars,
};
use crate::memory::{MemoryEntry, MemoryStore};
use crate::pinyin::PinyinEngine;
use crate::types::{AppCategory, Candidate, CandidateLang, CandidateSource, SubMode};

/// Exact, unambiguous lexical evidence from the composition's pinned view.
/// Zero scores prove a lexical edge but do not bias the Rime ranking.
#[derive(Default)]
pub struct RimeMatches {
    pub legacy: Option<MemoryEntry>,
    pub words: Vec<(zeta_engine::LexemeKey, f32)>,
}

pub trait RimeView: Send + Sync {
    fn lookup(&self, raw: &str, legacy: Option<MemoryEntry>) -> RimeMatches;
}

#[derive(Debug, Clone)]
pub struct FusionResult {
    pub candidates: Vec<Candidate>,
    /// Whether L2 LLM reranking / rewriting should be triggered asynchronously.
    pub needs_llm: bool,
}

#[derive(Debug, Clone)]
enum MixedPiece {
    Pinyin {
        start: usize,
        end: usize,
    },
    English {
        text: String,
        score: f32,
        is_phrase: bool,
        start: usize,
    },
}

/// L1 Hybrid Candidate Fusion:
/// Merges SQLite user corrections, `librime` Chinese candidates, English lexicon + session hotwords,
/// spaced phrase bigrams (`check in`, `pull request`), case-boundary mixed inputs (`shangchuandaoGithub`),
/// and multi-segment DP unspaced mixed splits (`chakanlogrizhi`, `yongdockerbushuapi`, `zhegecodereviewzenmeyang`).
pub fn fuse_candidates(
    raw_input: &str,
    ctx: &ContextTracker,
    pinyin: &dyn PinyinEngine,
    lexicon: &EnglishLexicon,
    memory: &MemoryStore,
    lex_cfg: &LexiconConfig,
    forced_lang: Option<CandidateLang>,
) -> FusionResult {
    fuse_with_search(
        raw_input,
        ctx,
        pinyin,
        lexicon,
        &RimeMatches {
            legacy: memory.lookup(ctx.app_category, ctx.sub_mode, raw_input),
            words: Vec::new(),
        },
        lex_cfg,
        forced_lang,
        &mut Default::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn fuse_with_search(
    raw_input: &str,
    ctx: &ContextTracker,
    pinyin: &dyn PinyinEngine,
    lexicon: &EnglishLexicon,
    memory: &RimeMatches,
    lex_cfg: &LexiconConfig,
    forced_lang: Option<CandidateLang>,
    search: &mut crate::spelling::SpellingSearch,
) -> FusionResult {
    let mut candidates: Vec<Candidate> = Vec::new();
    let lower = raw_input.to_ascii_lowercase();
    let separated = lower.contains('\'') && lower.split('\'').all(is_valid_full_pinyin_sequence);
    let valid_full_py = separated || is_valid_full_pinyin_sequence(&lower);
    let has_case_boundary = lexicon.has_pinyin_case_boundary(raw_input);

    // 1. Lookup gentle SQLite correction memory.
    //    For bilingual-ambiguous words (`make`/`马克`, `mini`/`迷你`, `he`/`和`, `can`/`餐`),
    //    NEVER hard-lock or skip L2 LLM arbitration (`strong_memory_override = false`).
    let is_bilingual_ambiguous = lexicon.is_ambiguous_with_pinyin(&lower) && valid_full_py;
    let previous = ctx.prev_ascii_word_before(raw_input);
    let command = previous.is_some_and(|w| lexicon.is_cli_command(w));
    let in_chinese_prose = ctx.is_chinese_prose_context_before(raw_input);
    let in_english_sentence = ctx.is_english_sentence_context_before(raw_input)
        || (!in_chinese_prose
            && previous.is_some_and(|w| lexicon.contains_or_inflected(w) || command));
    let mem_entry = memory.legacy.clone();
    let strong_memory_override =
        !is_bilingual_ambiguous && mem_entry.as_ref().is_some_and(|m| m.count >= 3);

    // 2. Context priors
    let (zh_prior, en_prior) = match (ctx.app_category, ctx.sub_mode) {
        (AppCategory::CodeEditor, SubMode::CommentBilingual) => (0.04, 0.02),
        (AppCategory::Terminal, SubMode::BilingualSoft) => (0.02, 0.03),
        (AppCategory::ChatWriting | AppCategory::MarkdownDoc, SubMode::BilingualAuto) => {
            (0.05, 0.00)
        }
        _ => (-0.10, 0.15),
    };
    // 3. Session hotword & Spaced Phrase Bigram lookup (works in both popup and stream modes)
    let session_match = ctx.session_lexicon.lookup(raw_input);
    let phrase_bigram_hit =
        previous.is_some_and(|prev| lexicon.is_phrase_continuation(prev, raw_input));

    let mut eng_score = lexicon.english_shape_score(raw_input) + en_prior;
    let mut eng_text = if lex_cfg.preserve_case {
        raw_input.to_string()
    } else {
        lower.clone()
    };
    let mut eng_source = CandidateSource::EnglishLexicon;
    let mut eng_comment: Option<String> = None;

    // Preserve explicit spellings and common English words, while keeping short
    // homophones (he / 和, you / 有) available for Chinese prose.
    let known_english = lexicon.contains_or_inflected(&lower);
    let prefer_literal = lexicon.is_user_word(&lower)
        || (lexicon.is_strong_tech(&lower)
            && !matches!(lower.as_str(), "make" | "feishu")
            && (lower.len() >= 3 || raw_input != lower))
        || (known_english && (in_english_sentence || raw_input != lower))
        || (!in_chinese_prose && lower == "are")
        || (matches!(
            lower.as_str(),
            "ms" | "kg" | "gb" | "mb" | "kb" | "hz" | "px"
        ) && ctx
            .line_before_active(raw_input)
            .ends_with(|c: char| c.is_ascii_digit()))
        || (lexicon.common_rank(&lower).is_some_and(|r| r <= 3000)
            && ((!in_chinese_prose && matches!(lower.as_str(), "can" | "run" | "one" | "she"))
                || (lower.len() >= 4
                    && !matches!(
                        lower.as_str(),
                        "women" | "name" | "like" | "mini" | "make" | "long" | "song"
                    ))));
    if prefer_literal {
        eng_score = eng_score.max(1.025);
    }

    if phrase_bigram_hit {
        eng_score = eng_score.max(1.02);
        eng_comment = Some("英文短语".to_string());
    }

    if let Some((canonical, hot_score)) = session_match {
        if hot_score + en_prior > eng_score {
            eng_score = hot_score + en_prior;
            eng_text = if lex_cfg.preserve_case && raw_input.bytes().any(|b| b.is_ascii_uppercase())
            {
                raw_input.to_string()
            } else {
                canonical.to_string()
            };
            eng_source = CandidateSource::SessionHotword;
            eng_comment = Some("上下文热词".to_string());
        }
    }

    // 3b. Whole-token compact phrase expansion (e.g. typing `codereview` -> `code review`)
    if let Some(expanded) = lexicon.expand_compact_phrase(raw_input, lex_cfg.preserve_case) {
        if !command && (!valid_full_py || raw_input.len() >= 6) {
            candidates.push(Candidate {
                text: expanded,
                raw_input: raw_input.to_string(),
                lang: CandidateLang::English,
                score: 0.99 + en_prior,
                source: CandidateSource::EnglishLexicon,
                comment: Some("英文短语".to_string()),
            });
        }
    }

    // Explicit syllable separators must reach Rime unchanged. English contractions
    // and incomplete segments never enter the decoder.
    let rime_cands = if separated || raw_input.bytes().all(|b| b.is_ascii_alphabetic()) {
        // For an incomplete long spelling, one page of literal readings leaves
        // time for full-sentence corrections. Complete input keeps all pages.
        let limit = if !valid_full_py && raw_input.len() >= 12 {
            9
        } else {
            27
        };
        pinyin.query(&lower, limit)
    } else {
        Vec::new()
    };

    let rime_penalty = if has_case_boundary {
        -0.35
    } else if has_doubled_vowel(&lower) && lexicon.contains(&lower) {
        -0.35
    } else if !valid_full_py && !looks_like_valid_pinyin_chars(&lower) {
        -0.38
    } else if !valid_full_py && (lexicon.contains(&lower) || lexicon.is_strong_tech(&lower)) {
        -0.38
    } else {
        0.0
    };

    for (idx, rc) in rime_cands.iter().enumerate() {
        if rc.text.eq_ignore_ascii_case(raw_input) {
            continue;
        }
        let repeat_discount = if raw_input.len() >= 3
            && raw_input
                .bytes()
                .all(|b| b.eq_ignore_ascii_case(&raw_input.as_bytes()[0]))
        {
            -0.18
        } else {
            0.0
        };
        let score =
            (rc.score + zh_prior + rime_penalty + repeat_discount - (idx as f32) * 0.012).max(0.02);
        candidates.push(Candidate {
            text: rc.text.clone(),
            raw_input: raw_input.to_string(),
            lang: CandidateLang::Chinese,
            score,
            source: CandidateSource::Rime,
            comment: rc.comment.clone(),
        });
    }

    let before = ctx.line_before_active(raw_input);
    if valid_full_py && raw_input == lower {
        add_chinese_terms(&mut candidates, raw_input, before, pinyin);
    }

    if let Some(c) = short_pinyin(raw_input, valid_full_py, known_english) {
        candidates.push(c);
    }

    // 5. Add English candidate (always keep raw ASCII reachable!)
    candidates.push(Candidate {
        text: eng_text,
        raw_input: raw_input.to_string(),
        lang: CandidateLang::English,
        score: eng_score.max(0.10),
        source: eng_source,
        comment: eng_comment,
    });

    // 6. Unspaced bilingual mixed-split, case-boundary, numeric/version-prefix, and typo/OOV fallback candidates
    // IRONCLAD RULE: never split a word that is ALREADY a known (or inflected) English word (e.g. `replace`, `hello`, `installed`)
    // unless it has an explicit Chinese-pinyin -> Capitalized case boundary (e.g. `shangchuandaoGithub`).
    let is_known_english = known_english && !has_case_boundary;
    let has_numeric_boundary = lexicon.has_numeric_pinyin_boundary(raw_input);
    let pure_alpha = raw_input.bytes().all(|b| b.is_ascii_alphabetic());
    if !is_known_english
        && raw_input.len() <= 48
        && raw_input.bytes().all(|b| b.is_ascii_alphanumeric())
        && let Some(mixed) = technical_mixed(raw_input, lexicon, lex_cfg)
    {
        candidates.push(mixed);
    }
    if !is_known_english
        && raw_input.len() <= 48
        && ((pure_alpha && raw_input.len() >= 4) || (has_numeric_boundary && raw_input.len() >= 3))
    {
        let mut mixed_cands =
            synthesize_mixed_candidates(raw_input, ctx, pinyin, lexicon, lex_cfg);
        if mixed_cands.is_empty() && pure_alpha && !valid_full_py && raw_input.len() >= 5 {
            mixed_cands = synthesize_fuzzy_or_oov_mixed_candidates(
                raw_input, pinyin, lexicon, lex_cfg,
            );
        }
        candidates.extend(mixed_cands);
    }

    if (12..=96).contains(&raw_input.len())
        && raw_input.bytes().all(|b| b.is_ascii_lowercase())
        && !is_known_english
        && !prefer_literal
        && !in_english_sentence
        && !strong_memory_override
        && session_match.is_none()
        && forced_lang != Some(CandidateLang::English)
        && !candidates.iter().any(|c| {
            c.lang == CandidateLang::Mixed
                && c.text
                    .split(|ch: char| !ch.is_ascii_alphabetic())
                    .any(|word| {
                        word.len() >= 3
                            && raw_input.contains(word)
                            && (lexicon.is_strong_tech(word) || lexicon.is_user_word(word))
                    })
        })
    {
        search.add_candidates(raw_input, pinyin, &mut candidates, valid_full_py);
    }

    // 6b. Apply gentle, recency-decayed SQLite memory bias without blocking L2 until reinforced (count >= 3).
    //     For bilingual-ambiguous words (`make`/`马克`, `mini`/`迷你`), keep memory context-aware and soft:
    //     - In Chinese prose (`买一支 make`, `这个很 mini`), never let remembered English overpower Chinese.
    //     - In neutral/empty context, cap English floor so Chinese stays immediately adjacent and L2 arbitrates.
    if let Some(mem) = mem_entry {
        let recency = mem.recency_factor();
        let soft_ambig_en_in_zh =
            is_bilingual_ambiguous && mem.preferred_lang == CandidateLang::English && in_chinese_prose;
        let soft_ambig_en = is_bilingual_ambiguous && mem.preferred_lang == CandidateLang::English;

        let (target_floor, bonus) = if soft_ambig_en_in_zh {
            // Chinese prose protects `马克` / `迷你` from English lock-in; L2 still arbitrates when relevant.
            (0.0, 0.04 * recency)
        } else if soft_ambig_en {
            // Neutral/empty context: gentle nudge only, never hard-lock out Chinese (`马克`/`迷你`) or bypass L2.
            let floor = match mem.count {
                0 | 1 => 0.88 + 0.04 * recency,
                2 => 0.91 + 0.04 * recency,
                _ => 0.93 + 0.04 * recency,
            };
            let b = match mem.count {
                0 | 1 => 0.06 * recency,
                2 => 0.10 * recency,
                _ => 0.14 * recency,
            };
            (floor, b)
        } else {
            let floor = match mem.count {
                0 | 1 => 0.90 + 0.04 * recency, // gentle nudge (~0.94): competitive with Rime, L2 still arbitrates
                2 => 0.94 + 0.06 * recency,     // moderate (~1.00): still allows L2 context check
                _ => 1.02 + 0.08 * recency,     // strong (>=3 corrections): trusted personal default
            };
            let b = match mem.count {
                0 | 1 => 0.08 * recency,
                2 => 0.16 * recency,
                _ => 0.26 * recency,
            };
            (floor, b)
        };
        if let Some(existing) = candidates.iter_mut().find(|c| c.text == mem.preferred_text) {
            existing.score = (existing.score + bonus).max(target_floor);
            if mem.count >= 3 && !is_bilingual_ambiguous {
                existing.source = CandidateSource::Memory;
            }
            if existing.comment.is_none() && !soft_ambig_en_in_zh {
                existing.comment = Some("习惯".to_string());
            }
        } else if !soft_ambig_en_in_zh {
            candidates.push(Candidate {
                text: mem.preferred_text,
                raw_input: raw_input.to_string(),
                lang: mem.preferred_lang,
                score: target_floor,
                source: if mem.count >= 3 && !is_bilingual_ambiguous {
                    CandidateSource::Memory
                } else {
                    CandidateSource::RawFallback
                },
                comment: Some("习惯".to_string()),
            });
        }
    }

    // Personal hits share the existing bilingual arbitration. Exact
    // dictionary-only matches must not turn Rime into a second decoder.
    for (word, evidence) in &memory.words {
        if *evidence <= 0. {
            continue;
        }
        // Approach the cap gradually so one correction cannot tie eight.
        // Preserve a stronger existing score and count each preference once.
        let cap = if prefer_literal || in_english_sentence || has_case_boundary || command {
            0.92
        } else if word.reading().len() == 1 {
            0.99
        } else {
            1.1
        };
        let floor = (0.92 + 0.18 * evidence / (1. + evidence)).min(cap);
        if let Some(c) = candidates.iter_mut().find(|c| c.text == word.text()) {
            c.score = c.score.max(floor);
            if word.lang() == zeta_engine::Lang::English {
                c.lang = word.lang().into();
                c.source = CandidateSource::Memory;
            }
        } else {
            candidates.push(Candidate {
                text: word.text().to_owned(),
                raw_input: raw_input.to_owned(),
                lang: word.lang().into(),
                score: floor,
                source: CandidateSource::Memory,
                comment: Some("习惯".into()),
            });
        }
    }

    // 7. Apply forced language override (used by implicit retype-flip or Tab/Undo)
    if let Some(forced) = forced_lang {
        for c in &mut candidates {
            if c.lang == forced
                || (forced == CandidateLang::Chinese && c.lang == CandidateLang::Mixed)
            {
                c.score += 0.60;
            }
        }
    }

    // Deduplicate by text keeping highest score, while ALWAYS preserving the raw English candidate
    // so Undo & Flip (`Alt+Backspace`) and Tab cycling can never lose the original ASCII input.
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut seen = HashSet::new();
    candidates.retain(|c| seen.insert(c.text.clone()));
    if candidates.len() > 27 {
        let raw_en = candidates
            .iter()
            .find(|c| c.lang == CandidateLang::English && c.text.eq_ignore_ascii_case(raw_input))
            .cloned();
        candidates.truncate(27);
        if let Some(en_cand) = raw_en {
            if !candidates
                .iter()
                .any(|c| c.lang == CandidateLang::English && c.text.eq_ignore_ascii_case(raw_input))
            {
                candidates.pop();
                candidates.push(en_cand);
            }
        }
    }

    let needs_llm = should_trigger_llm(
        raw_input,
        &candidates,
        lexicon,
        session_match.is_some(),
        phrase_bigram_hit,
        strong_memory_override,
    );

    FusionResult {
        candidates,
        needs_llm,
    }
}

/// Expand initials or a single typo in common phrases. Never reinterpret an
/// existing English word, a full spelling, or a code identifier as a typo.
fn short_pinyin(raw: &str, full: bool, known: bool) -> Option<Candidate> {
    struct Entry {
        spelling: String,
        initials: String,
        text: &'static str,
    }
    static TERMS: std::sync::LazyLock<Vec<Entry>> = std::sync::LazyLock::new(|| {
        include_str!("../../../data/lexicon/short_pinyin.tsv")
            .lines()
            .filter(|s| !s.starts_with('#'))
            .filter_map(|line| {
                let (py, text) = line.split_once('\t')?;
                Some(Entry {
                    spelling: py.replace(' ', ""),
                    initials: py
                        .split_whitespace()
                        .filter_map(|p| p.chars().next())
                        .collect(),
                    text,
                })
            })
            .collect()
    });
    if full || !(2..=24).contains(&raw.len()) || !raw.bytes().all(|c| c.is_ascii_lowercase()) {
        return None;
    }
    let initials = TERMS.iter().find(|e| e.initials == raw);
    let entry = if let Some(e) = initials {
        e
    } else {
        if known || raw.len() < 5 {
            return None;
        }
        let mut matches = TERMS.iter().filter(|e| {
            e.spelling.len() >= 5
                && e.spelling.starts_with(&raw[..1])
                && crate::lexicon::damerau_levenshtein_is_1(raw.as_bytes(), e.spelling.as_bytes())
        });
        let first = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        first
    };
    Some(Candidate {
        raw_input: raw.into(),
        text: entry.text.into(),
        lang: CandidateLang::Chinese,
        // Do not shadow technical abbreviations or the schema's time shortcut.
        score: if known || raw == "sj" { 0.79 } else { 1.015 },
        source: CandidateSource::RawFallback,
        comment: Some(
            if initials.is_some() {
                "简拼"
            } else {
                "拼音纠错"
            }
            .into(),
        ),
    })
}

/// Domain terms, contextual homophones and optional lower-ranked characters.
/// Apply only on complete syllables. A suffix must follow a decodable prefix.
fn add_chinese_terms(
    candidates: &mut Vec<Candidate>,
    raw: &str,
    before: &str,
    pinyin: &dyn PinyinEngine,
) {
    // Prefer attested collocations. Only propose a substitution for a
    // listed homophone in a matching phrase, never edit arbitrary prose.
    let mut best = candidates
        .first()
        .map(|c| c.text.clone())
        .unwrap_or_default();
    for line in include_str!("../../../data/lexicon/chinese.tsv").lines() {
        if line.starts_with('#') {
            continue;
        }
        let Some((spelling, fields)) = line.split_once('\t') else {
            continue;
        };
        let (term, context) = fields.split_once('\t').unwrap_or((fields, ""));
        if let Some(variant) = context.strip_prefix('=') {
            if raw.contains(spelling) {
                if variant.is_empty() {
                    for c in candidates
                        .iter_mut()
                        .take(9)
                        .filter(|c| c.text.contains(term))
                    {
                        c.score += 0.14;
                    }
                } else if best.contains(variant) {
                    best = best.replacen(variant, term, 1);
                }
            }
            continue;
        }
        let Some(prefix) = raw.strip_suffix(spelling) else {
            continue;
        };
        let optional = context == "+";
        let short_suffix = !prefix.is_empty() && spelling.len() < 5;
        let cues = || {
            context
                .split('|')
                .filter(|s| !short_suffix || s.chars().count() >= 2)
        };
        let mut text = String::new();
        if !prefix.is_empty() {
            // A short homophone inside an unbroken word needs a strong
            // context, e.g. "想去西安" but not "在西安" for "在线".
            if optional
                || (short_suffix && cues().next().is_none())
                || !is_valid_full_pinyin_sequence(prefix)
            {
                continue;
            }
            let Some(first) = pinyin.query(prefix, 1).into_iter().next() else {
                continue;
            };
            if !first.text.chars().all(is_cjk) {
                continue;
            }
            text = first.text;
        }
        let left = if prefix.is_empty() { before } else { &text };
        if !optional && !context.is_empty() && !cues().any(|s| left.ends_with(s)) {
            continue;
        }
        text.push_str(term);
        candidates.push(Candidate {
            text,
            raw_input: raw.into(),
            lang: CandidateLang::Chinese,
            score: if optional { 0.71 } else { 1.02 },
            source: CandidateSource::RawFallback,
            comment: Some("补充词库".into()),
        });
    }
    if let Some(first) = candidates.first()
        && !best.is_empty()
        && best != first.text
    {
        candidates.push(Candidate {
            text: best,
            score: 1.025,
            comment: Some("上下文".into()),
            source: CandidateSource::RawFallback,
            ..first.clone()
        });
    }
}

/// A registered product between common Chinese verbs and nouns is stronger
/// evidence than abbreviation matches, especially for short names and digits.
fn technical_mixed(raw: &str, lexicon: &EnglishLexicon, cfg: &LexiconConfig) -> Option<Candidate> {
    let (left, word, right) = lexicon.technical_parts(raw)?;
    let word = if cfg.preserve_case {
        word.to_owned()
    } else {
        word.to_ascii_lowercase()
    };
    let mut tokens = Vec::new();
    if !left.is_empty() {
        tokens.push((left.to_owned(), true));
    }
    tokens.push((word, false));
    if !right.is_empty() {
        tokens.push((right.to_owned(), true));
    }
    Some(Candidate {
        text: join_mixed_tokens(&tokens, cfg.auto_space_cjk_latin),
        raw_input: raw.to_owned(),
        lang: CandidateLang::Mixed,
        score: 1.055,
        source: CandidateSource::HybridSplit,
        comment: Some("技术词混排".into()),
    })
}

/// Multi-segment DP mixed-language decoder + case-boundary splitter.
/// Handles:
///   - `shangchuandaoGithub` -> `上传到 Github` (case-boundary, preserves exact casing)
///   - `dakaiVSCode` -> `打开 VSCode`
///   - `woxielegePythonjiaoben` -> `我写了个 Python 脚本`
///   - `chakanlogrizhi` -> `查看 log 日志`
///   - `geiwotiyigepr` -> `给我提一个 pr`
///   - `yongdockerbushuapi` -> `用 docker 部署 api` (multiple English words in one sequence!)
///   - `zhegecodereviewzenmeyang` -> `这个 code review 怎么样` (compact phrase expansion!)
/// While strictly avoiding false splits on pure Chinese full-pinyin words (`fangjian`, `shangban`, `henkuai`).
fn synthesize_mixed_candidates(
    raw_input: &str,
    ctx: &ContextTracker,
    pinyin: &dyn PinyinEngine,
    lexicon: &EnglishLexicon,
    lex_cfg: &LexiconConfig,
) -> Vec<Candidate> {
    let lower = raw_input.to_ascii_lowercase();
    let n = raw_input.len();
    let full_raw_is_valid_py =
        raw_input.bytes().all(|b| b.is_ascii_lowercase()) && is_valid_full_pinyin_sequence(&lower);

    // Collect candidate English/Phrase/Case-Boundary spans `(start, end, display_text, score, is_phrase)`
    let mut eng_spans: Vec<(usize, usize, String, f32, bool)> = Vec::new();

    // A) Case-boundary proper/brand spans (e.g. `Github` in `shangchuandaoGithub`, `VSCode` in `dakaiVSCode`,
    //    `Python` in `woxielegePythonjiaoben`).
    collect_case_boundary_spans(raw_input, lexicon, lex_cfg, &mut eng_spans);

    // A2) Numeric / semver prefix spans followed by pinyin (e.g. `0.1.1banben`, `v0.1.1banben`, `2026nian`, `woyongdeshi0.1.1banben`).
    collect_numeric_boundary_spans(raw_input, lexicon, &mut eng_spans);

    // B) Session hotwords (e.g. `aaa` in `dayinaaa`)
    for (hot_lower, canonical, hot_score) in ctx.session_lexicon.hotwords_iter() {
        if hot_lower.len() < 2 || hot_lower.len() >= n {
            continue;
        }
        if full_raw_is_valid_py && hot_lower.len() <= 2 && is_valid_full_pinyin_sequence(hot_lower)
        {
            continue;
        }
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(hot_lower) {
            let start = search_from + rel;
            let end = start + hot_lower.len();
            let display = if lex_cfg.preserve_case
                && raw_input[start..end]
                    .bytes()
                    .any(|b| b.is_ascii_uppercase())
            {
                raw_input[start..end].to_string()
            } else {
                canonical.to_string()
            };
            eng_spans.push((start, end, display, hot_score + 0.04, false));
            search_from = start + 1;
        }
    }

    // C) Tiered lexicon + compact phrase spans
    for start in 0..n {
        let max_len = (n - start).min(20);
        for len in 2..=max_len {
            if len == n {
                continue;
            }
            let end = start + len;
            let raw_slice = &raw_input[start..end];
            if let Some((score, is_phrase)) =
                lexicon.embedded_span_score(raw_slice, full_raw_is_valid_py)
            {
                let display = if is_phrase {
                    lexicon
                        .expand_compact_phrase(raw_slice, lex_cfg.preserve_case)
                        .unwrap_or_else(|| raw_slice.to_string())
                } else if lex_cfg.preserve_case {
                    raw_slice.to_string()
                } else {
                    raw_slice.to_ascii_lowercase()
                };
                eng_spans.push((start, end, display, score, is_phrase));
            }
        }
    }

    if eng_spans.is_empty() {
        return Vec::new();
    }

    // Deduplicate identical `(start, end, display)` keeping highest score
    eng_spans.sort_by(|a, b| b.3.total_cmp(&a.3));
    let mut span_dedup = HashSet::new();
    eng_spans.retain(|s| span_dedup.insert((s.0, s.1, s.2.clone())));

    // Precompute valid full-pinyin transitions `is_py[i][j]` for fast DP
    let mut by_start: Vec<Vec<(usize, String, f32, bool)>> = vec![Vec::new(); n];
    for (s, e, text, score, is_phrase) in eng_spans {
        by_start[s].push((e, text, score, is_phrase));
    }

    // DP state: best path ending at `pos` with `(has_pinyin, eng_count <= 3)`
    // Index state as `state = (has_py as usize) * 4 + eng_count` (8 states per position).
    let mut dp: Vec<[Option<(f32, Vec<MixedPiece>)>; 8]> = vec![std::array::from_fn(|_| None); n + 1];
    dp[0][0] = Some((0.0, Vec::new()));

    for i in 0..n {
        for st in 0..8 {
            let Some((cur_score, cur_path)) = dp[i][st].clone() else {
                continue;
            };
            let has_py = (st / 4) != 0;
            let eng_cnt = st % 4;

            // Transition 1: English / Phrase / Proper span starting at `i`
            if eng_cnt < 3 {
                let prev_eng = match cur_path.last() {
                    Some(MixedPiece::English {
                        text: prev_text,
                        is_phrase: prev_phrase,
                        ..
                    }) => Some((prev_text.as_str(), *prev_phrase)),
                    _ => None,
                };
                for (end, text, span_score, is_phrase) in &by_start[i] {
                    let span_len = end - i;
                    // Penalize splitting adjacent unspaced English spans that are neither a registered
                    // phrase bigram nor an explicit case boundary (prevents `micro` + `phone` beating `microphone`).
                    let adjacent_non_phrase_penalty = if let Some((prev_text, prev_phrase)) = prev_eng {
                        let is_bigram = prev_phrase
                            || *is_phrase
                            || lexicon.is_phrase_continuation(prev_text, text)
                            || raw_input.as_bytes()[i].is_ascii_uppercase();
                        if is_bigram { 0.0 } else { 1.4 }
                    } else {
                        0.0
                    };
                    // Reward longer real English spans and phrases; mild penalty per extra switch
                    let gain = (span_len as f32) * (*span_score) * 1.24
                        + if *is_phrase { 1.2 } else { 0.0 }
                        - 0.45
                        - adjacent_non_phrase_penalty;
                    let next_st = (has_py as usize) * 4 + (eng_cnt + 1);
                    let next_score = cur_score + gain;
                    if dp[*end][next_st]
                        .as_ref()
                        .is_none_or(|(best, _)| next_score > *best)
                    {
                        let mut next_path = cur_path.clone();
                        next_path.push(MixedPiece::English {
                            text: text.clone(),
                            score: *span_score,
                            is_phrase: *is_phrase,
                            start: i,
                        });
                        dp[*end][next_st] = Some((next_score, next_path));
                    }
                }
            }

            // Transition 2: Valid full-pinyin segment `lower[i..j]` (len >= 2, lowercase at boundaries)
            // Requiring len >= 2 prevents 1-letter vowel junk splits like `hell` + `o(哦)` or `replac` + `e(额)`.
            // Avoid merging two adjacent pinyin segments back-to-back to keep path canonical.
            let last_was_pinyin = matches!(cur_path.last(), Some(MixedPiece::Pinyin { .. }));
            if !last_was_pinyin && raw_input.as_bytes()[i].is_ascii_lowercase() {
                for end in (i + 1)..=n {
                    // Stop if an uppercase char appears inside a pinyin segment (must split at case boundary!)
                    if !raw_input.as_bytes()[end - 1].is_ascii_lowercase() {
                        break;
                    }
                    if end - i < 2 {
                        continue;
                    }
                    // Only split before `n` or before a position that actually starts an English span
                    if end < n && by_start[end].is_empty() {
                        continue;
                    }
                    let py_slice = &lower[i..end];
                    if !is_valid_full_pinyin_sequence(py_slice) {
                        continue;
                    }
                    let gain = (end - i) as f32 * 0.92;
                    let next_st = 4 + eng_cnt;
                    let next_score = cur_score + gain;
                    if dp[end][next_st]
                        .as_ref()
                        .is_none_or(|(best, _)| next_score > *best)
                    {
                        let mut next_path = cur_path.clone();
                        next_path.push(MixedPiece::Pinyin { start: i, end });
                        dp[end][next_st] = Some((next_score, next_path));
                    }
                }
            }
        }
    }

    // Collect valid mixed paths ending at `n` with `has_py == true` and `eng_cnt >= 1`
    let mut completed: Vec<(f32, Vec<MixedPiece>)> = Vec::new();
    for eng_cnt in 1..=3 {
        if let Some(entry) = dp[n][4 + eng_cnt].clone() {
            completed.push(entry);
        }
    }
    completed.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut out = Vec::new();
    let mut emitted_texts: HashSet<String> = HashSet::new();
    for (rank_idx, (_, path)) in completed.into_iter().take(2).enumerate() {
        // Each slot stores `(is_cjk, variants)` where Chinese pinyin segments fetch Top-4 homophones
        // so `Tab` cycling and L2/L3 semantic verification can disambiguate homophones like
        // `你卖的 microphone 到了吗` vs `你买的 microphone 到了吗`.
        let mut slot_variants: Vec<(bool, Vec<String>)> = Vec::new();
        let mut ok = true;
        let mut avg_eng_score = 0.0f32;
        let mut eng_count = 0usize;
        let mut has_phrase = false;
        let mut prev_eng_meta: Option<(String, bool)> = None;

        for piece in &path {
            match piece {
                MixedPiece::Pinyin { start, end } => {
                    let py = &lower[*start..*end];
                    let zh_limit = if rank_idx == 0 { 4 } else { 1 };
                    let mut zh_alts: Vec<String> = Vec::new();
                    for c in pinyin.query(py, zh_limit) {
                        if !c.text.eq_ignore_ascii_case(py)
                            && c.text.chars().any(is_cjk)
                            && !zh_alts.contains(&c.text)
                        {
                            zh_alts.push(c.text);
                        }
                    }
                    if zh_alts.is_empty() {
                        ok = false;
                        break;
                    }
                    slot_variants.push((true, zh_alts));
                    prev_eng_meta = None;
                }
                MixedPiece::English {
                    text,
                    score,
                    is_phrase,
                    start,
                } => {
                    // Never force-insert a space between two adjacent unspaced lowercase English pieces
                    // unless they form a registered phrase bigram or an explicit case boundary.
                    // This protects OOV compound words (`openclaw`, `screenlock`, `microphone`) from oversplitting.
                    let merge_with_prev = if let Some((ref prev_text, prev_phrase)) = prev_eng_meta {
                        !prev_phrase
                            && !*is_phrase
                            && !lexicon.is_phrase_continuation(prev_text, text)
                            && !raw_input.as_bytes()[*start].is_ascii_uppercase()
                    } else {
                        false
                    };
                    if merge_with_prev {
                        if let Some((_, last_variants)) = slot_variants.last_mut() {
                            if let Some(last_tok) = last_variants.first_mut() {
                                last_tok.push_str(text);
                            }
                        }
                    } else {
                        slot_variants.push((false, vec![text.clone()]));
                    }
                    prev_eng_meta = Some((text.clone(), *is_phrase));
                    avg_eng_score += *score;
                    eng_count += 1;
                    has_phrase |= *is_phrase;
                }
            }
        }

        if !ok || eng_count == 0 {
            continue;
        }
        avg_eng_score /= eng_count as f32;

        // Preserve DP path rank so multi-English paths with higher DP score stay ahead
        let base_score = if has_phrase {
            1.04
        } else {
            (0.97 + (avg_eng_score - 0.88).max(0.0) * 0.5).min(1.03)
        };
        let final_score = (base_score - (rank_idx as f32) * 0.04).max(0.85);
        let comment = Some(if has_phrase {
            "短语混排".to_string()
        } else {
            "中英混排".to_string()
        });

        // Primary Top-1 combination
        let primary_tokens: Vec<(String, bool)> = slot_variants
            .iter()
            .map(|(is_cjk_tok, vs)| (vs[0].clone(), *is_cjk_tok))
            .collect();
        let primary_joined = join_mixed_tokens(&primary_tokens, lex_cfg.auto_space_cjk_latin);
        if emitted_texts.insert(primary_joined.clone()) {
            out.push(Candidate {
                text: primary_joined,
                raw_input: raw_input.to_string(),
                lang: CandidateLang::Mixed,
                score: final_score,
                source: CandidateSource::HybridSplit,
                comment: comment.clone(),
            });
        }

        // For the best DP path, synthesize single-segment Chinese homophone alternatives
        // (up to 4 extra variants) so `Tab` and L2/L3 semantic verifier can fix `你卖的` -> `你买的`.
        if rank_idx == 0 {
            let mut extra_count = 0usize;
            for alt_rank in 1..4 {
                for (slot_idx, (is_cjk_tok, vs)) in slot_variants.iter().enumerate() {
                    if !*is_cjk_tok || alt_rank >= vs.len() {
                        continue;
                    }
                    let mut alt_tokens = primary_tokens.clone();
                    alt_tokens[slot_idx].0 = vs[alt_rank].clone();
                    let alt_joined = join_mixed_tokens(&alt_tokens, lex_cfg.auto_space_cjk_latin);
                    if emitted_texts.insert(alt_joined.clone()) {
                        extra_count += 1;
                        let alt_score =
                            (final_score - 0.015 * (extra_count as f32)).max(0.84);
                        out.push(Candidate {
                            text: alt_joined,
                            raw_input: raw_input.to_string(),
                            lang: CandidateLang::Mixed,
                            score: alt_score,
                            source: CandidateSource::HybridSplit,
                            comment: comment.clone(),
                        });
                        if extra_count >= 4 {
                            break;
                        }
                    }
                }
                if extra_count >= 4 {
                    break;
                }
            }
        }
    }

    out
}

/// Finds capitalized English / brand spans inside mixed case inputs like:
///   - `shangchuandaoGithub`    -> `(13, 19, "Github")`
///   - `dakaiVSCode`            -> `(5, 11, "VSCode")`
///   - `woxielegePythonjiaoben` -> `(9, 15, "Python")`
///   - `yongCodeReviewjiancha`  -> `(4, 14, "Code Review")`
///   - `DNSfuwu`                -> `(0, 3, "DNS")`
///   - `XYZfuwu`                -> `(0, 3, "XYZ")`
///   - `DNSfuwuAPI`             -> `(0, 3, "DNS")`, `(7, 10, "API")`
///   - `ChatGPTduihua`          -> `(0, 7, "ChatGPT")`
fn collect_case_boundary_spans(
    raw: &str,
    lexicon: &EnglishLexicon,
    lex_cfg: &LexiconConfig,
    out: &mut Vec<(usize, usize, String, f32, bool)>,
) {
    let bytes = raw.as_bytes();
    let n = bytes.len();
    if !bytes.iter().any(|b| b.is_ascii_uppercase()) {
        return;
    }

    let mut i = 0;
    while i < n {
        if !bytes[i].is_ascii_uppercase() {
            i += 1;
            continue;
        }
        // Only treat as a case-boundary token if preceded by lowercase pinyin (or start of string with pinyin later)
        let preceded_by_lower = i > 0 && bytes[i - 1].is_ascii_lowercase();
        if !preceded_by_lower && i != 0 {
            i += 1;
            continue;
        }

        // 1. Check longest lexicon word or compact phrase starting at `i` (handles `woxielegePythonjiaoben`, `DNSfuwu`, `VSCodechajian`)
        let mut matched_lexicon = false;
        let max_len = (n - i).min(24);
        for len in (2..=max_len).rev() {
            let end = i + len;
            let slice = &raw[i..end];
            let lower = slice.to_ascii_lowercase();
            // If there is a trailing lowercase suffix, check up to the next uppercase letter (so multi-segment
            // inputs like `DNSfuwuAPI` split cleanly) and apply the acronym PascalCase guard for ALL-CAPS runs.
            let boundary_ok = if end == n || bytes[end].is_ascii_uppercase() {
                true
            } else if slice.bytes().all(|b| b.is_ascii_uppercase()) {
                lexicon.acronym_pinyin_split_end(raw, i) == Some(end)
            } else {
                let next_upper = bytes[end..]
                    .iter()
                    .position(|b| b.is_ascii_uppercase())
                    .map(|rel| end + rel)
                    .unwrap_or(n);
                let tail = &raw[end..next_upper];
                tail.len() >= 2
                    && !has_doubled_vowel(tail)
                    && is_valid_full_pinyin_sequence(tail)
                    && !lexicon.is_strong_tech(tail)
                    && !(tail.len() >= 4 && lexicon.contains(tail))
            };
            if !boundary_ok {
                continue;
            }
            if let Some(expanded) = lexicon.expand_compact_phrase(slice, lex_cfg.preserve_case) {
                out.push((i, end, expanded, 1.02, true));
                matched_lexicon = true;
                break;
            }
            if lexicon.contains(&lower) || lexicon.is_strong_tech(&lower) || lexicon.is_user_word(&lower)
            {
                let disp = if lex_cfg.preserve_case {
                    slice.to_string()
                } else {
                    lower
                };
                out.push((i, end, disp, 1.00, false));
                matched_lexicon = true;
                break;
            }
        }

        // 2a. Fallback for unknown ALL-CAPS acronyms followed by valid lowercase pinyin
        //     (e.g. `XYZfuwu`, `QPSxianzhi`, `zhegeXYZfuwu`).
        if !matched_lexicon && let Some(upper_end) = lexicon.acronym_pinyin_split_end(raw, i) {
            let slice = &raw[i..upper_end];
            let disp = if lex_cfg.preserve_case {
                slice.to_string()
            } else {
                slice.to_ascii_lowercase()
            };
            out.push((i, upper_end, disp, 0.98, false));
            matched_lexicon = true;
        }

        // 2b. Compound CamelCase+ALLCAPS brand starting at 0 before lowercase pinyin (e.g. `ChatGPTduihua` -> `ChatGPT 对话`).
        if i > 0
            && bytes[0].is_ascii_uppercase()
            && bytes[1..i].iter().all(|b| b.is_ascii_lowercase())
            && let Some(upper_end) = lexicon.acronym_pinyin_split_end(raw, i)
        {
            let slice = &raw[0..upper_end];
            let disp = if lex_cfg.preserve_case {
                slice.to_string()
            } else {
                slice.to_ascii_lowercase()
            };
            out.push((0, upper_end, disp, 1.00, false));
        }

        // 3. Fallback for unknown trailing proper nouns / CamelCase brands like `shangchuandaoMyRepo` or `dakaiVSCode`:
        //    consume contiguous PascalCase / ALL-CAPS token up to end of string (when preceded by valid lowercase pinyin).
        if !matched_lexicon && preceded_by_lower {
            let end = n;
            if end - i >= 2 {
                let slice = &raw[i..end];
                let disp = if lex_cfg.preserve_case {
                    slice.to_string()
                } else {
                    slice.to_ascii_lowercase()
                };
                out.push((i, end, disp, 0.98, false));
            }
        }

        // Advance past this uppercase run
        i += 1;
        while i < n && bytes[i].is_ascii_uppercase() {
            i += 1;
        }
    }
}

/// Finds numeric / semver prefix spans followed by lowercase Mandarin pinyin:
///   - `0.1.1banben`            -> `(0, 5, "0.1.1")`
///   - `v0.1.1banben`           -> `(0, 6, "v0.1.1")`
///   - `2026nian`               -> `(0, 4, "2026")`
///   - `woyongdeshi0.1.1banben` -> `(11, 16, "0.1.1")`
fn collect_numeric_boundary_spans(
    raw: &str,
    lexicon: &EnglishLexicon,
    out: &mut Vec<(usize, usize, String, f32, bool)>,
) {
    let bytes = raw.as_bytes();
    let n = bytes.len();
    if !bytes.iter().any(|b| b.is_ascii_digit()) {
        return;
    }

    let mut i = 0;
    while i < n {
        if let Some(num_end) = lexicon.numeric_pinyin_split_end(raw, i) {
            out.push((i, num_end, raw[i..num_end].to_string(), 1.00, false));
            i = num_end;
        } else {
            i += 1;
        }
    }
}

/// Fallback mixed decoder when exact DP finds no full-coverage path:
/// 1. Pass 1 (SymSpell ED-1 typo recovery): strips valid full-pinyin prefix/suffix around a
///    misspelled English word (`volumnshiduoshao` -> `volume 是多少`, `dangqiandevolumnshiduoshao` -> `当前的 volume 是多少`),
///    emitting both the spell-corrected mixed candidate and the raw-island mixed candidate.
/// 2. Pass 2 (Unknown OOV English island): when an unrecorded English/tool name is glued to a
///    strong multi-syllable pinyin prefix/suffix (e.g. `niriwmzenmeyang` -> `niriwm 怎么样`),
///    recovers the surrounding Chinese instead of collapsing the entire string to raw ASCII.
fn synthesize_fuzzy_or_oov_mixed_candidates(
    raw_input: &str,
    pinyin: &dyn PinyinEngine,
    lexicon: &EnglishLexicon,
    lex_cfg: &LexiconConfig,
) -> Vec<Candidate> {
    let lower = raw_input.to_ascii_lowercase();
    let n = lower.len();
    if n < 5 {
        return Vec::new();
    }

    // Collect valid full-pinyin prefix end positions (0 or >= 2) and suffix start positions (n or <= n - 2)
    let mut valid_prefixes = vec![0usize];
    for p in 2..=n.saturating_sub(3) {
        if raw_input.as_bytes()[..p]
            .iter()
            .all(|b| b.is_ascii_lowercase())
            && is_valid_full_pinyin_sequence(&lower[..p])
        {
            valid_prefixes.push(p);
        }
    }

    let mut valid_suffixes = vec![n];
    for s in 3..=n.saturating_sub(2) {
        if raw_input.as_bytes()[s..]
            .iter()
            .all(|b| b.is_ascii_lowercase())
            && is_valid_full_pinyin_sequence(&lower[s..])
        {
            valid_suffixes.push(s);
        }
    }

    // Helper to render `(prefix_py, eng_text, suffix_py)` via Rime
    let render = |p: usize, eng_text: &str, s: usize| -> Option<String> {
        let mut tokens: Vec<(String, bool)> = Vec::with_capacity(3);
        if p > 0 {
            let py = &lower[..p];
            let zh = pinyin
                .query(py, 1)
                .into_iter()
                .find(|c| !c.text.eq_ignore_ascii_case(py) && c.text.chars().any(is_cjk))
                .map(|c| c.text)?;
            tokens.push((zh, true));
        }
        tokens.push((eng_text.to_string(), false));
        if s < n {
            let py = &lower[s..];
            let zh = pinyin
                .query(py, 1)
                .into_iter()
                .find(|c| !c.text.eq_ignore_ascii_case(py) && c.text.chars().any(is_cjk))
                .map(|c| c.text)?;
            tokens.push((zh, true));
        }
        Some(join_mixed_tokens(&tokens, lex_cfg.auto_space_cjk_latin))
    };

    // Pass 1: SymSpell ED-1 typo recovery on embedded English island.
    // Collect & rank all valid candidates (strongly preferring longer matched English words
    // and penalizing lone-vowel boundary stealing like `o`+`nedaolema` or `zhege`+`o`).
    let mut fuzzy_candidates: Vec<(f32, usize, usize, String)> = Vec::new();
    for &p in &valid_prefixes {
        for &s in &valid_suffixes {
            if p == 0 && s == n {
                continue;
            }
            if s <= p {
                continue;
            }
            let island_len = s - p;
            if !(4..=24).contains(&island_len) {
                continue;
            }
            let raw_island = &raw_input[p..s];
            if let Some((corrected, fscore)) = lexicon.fuzzy_lookup_ed1(raw_island) {
                let py_chars = p + (n - s);
                // Guard against accidentally stealing a 2-letter syllable off a standalone English typo
                if py_chars < 3 && island_len <= 5 {
                    continue;
                }
                let boundary_penalty = lone_vowel_boundary_penalty(&lower, p, s);
                let rank_score = fscore * 10.0
                    + (island_len as f32) * 0.40
                    + (py_chars as f32) * 0.08
                    - boundary_penalty;
                let display = if lex_cfg.preserve_case {
                    corrected
                } else {
                    corrected.to_ascii_lowercase()
                };
                fuzzy_candidates.push((rank_score, p, s, display));
            }
        }
    }
    fuzzy_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));

    for (_, p, s, corrected) in fuzzy_candidates.into_iter().take(6) {
        let mut out = Vec::new();
        if let Some(joined_fixed) = render(p, &corrected, s) {
            out.push(Candidate {
                text: joined_fixed,
                raw_input: raw_input.to_string(),
                lang: CandidateLang::Mixed,
                score: 0.99,
                source: CandidateSource::HybridSplit,
                comment: Some("拼写纠错".to_string()),
            });
        }
        let raw_island = if lex_cfg.preserve_case {
            raw_input[p..s].to_string()
        } else {
            lower[p..s].to_string()
        };
        if !raw_island.eq_ignore_ascii_case(&corrected)
            && let Some(joined_raw) = render(p, &raw_island, s)
        {
            out.push(Candidate {
                text: joined_raw,
                raw_input: raw_input.to_string(),
                lang: CandidateLang::Mixed,
                score: 0.93,
                source: CandidateSource::HybridSplit,
                comment: Some("中英混排".to_string()),
            });
        }
        if !out.is_empty() {
            return out;
        }
    }

    // Pass 2: Unknown OOV English island fallback (strictly guarded against mangling standalone English words)
    let mut oov_candidates: Vec<(f32, usize, usize)> = Vec::new();
    for &p in &valid_prefixes {
        if p > 0 && (p < 4 || lexicon.contains(&lower[..p])) {
            continue;
        }
        for &s in &valid_suffixes {
            if s < n && (n - s < 4 || lexicon.contains(&lower[s..])) {
                continue;
            }
            if p == 0 && s == n {
                continue;
            }
            if s <= p {
                continue;
            }
            let island_len = s - p;
            if !(4..=20).contains(&island_len) {
                continue;
            }
            let py_chars = p + (n - s);
            // Require strong multi-syllable pinyin evidence (>= 6 chars on one side, or >= 4 on both sides)
            let strong_py = (p >= 6) || (n - s >= 6) || (p >= 4 && n - s >= 4);
            if !strong_py {
                continue;
            }
            let island_lower = &lower[p..s];
            let ends_with_non_pinyin_final = island_lower
                .bytes()
                .last()
                .is_some_and(|b| !matches!(b, b'a' | b'e' | b'i' | b'o' | b'u' | b'n' | b'g' | b'r'));
            let has_english_shape = !is_valid_full_pinyin_sequence(island_lower)
                && (!looks_like_valid_pinyin_chars(island_lower)
                    || has_doubled_vowel(island_lower)
                    || island_lower.contains('v')
                    || ends_with_non_pinyin_final);
            if !has_english_shape {
                continue;
            }
            let boundary_penalty = lone_vowel_boundary_penalty(&lower, p, s);
            let compound_bonus = if is_two_word_english_compound(island_lower, lexicon) {
                6.0
            } else {
                0.0
            };
            let score = (py_chars as f32) + compound_bonus - boundary_penalty;
            oov_candidates.push((score, p, s));
        }
    }
    oov_candidates.sort_by(|a, b| b.0.total_cmp(&a.0));

    for (_, p, s) in oov_candidates.into_iter().take(6) {
        let island_disp = if lex_cfg.preserve_case {
            raw_input[p..s].to_string()
        } else {
            lower[p..s].to_string()
        };
        if let Some(joined) = render(p, &island_disp, s) {
            return vec![Candidate {
                text: joined,
                raw_input: raw_input.to_string(),
                lang: CandidateLang::Mixed,
                score: 0.94,
                source: CandidateSource::HybridSplit,
                comment: Some("中英混排".to_string()),
            }];
        }
    }

    Vec::new()
}

/// Penalizes fuzzy/OOV splits where the prefix ends in a stolen lone vowel syllable (`zhege`+`o`)
/// or the suffix starts with a stolen lone vowel syllable (`o`+`nedaolema`, `e`+`daolema`).
fn lone_vowel_boundary_penalty(lower: &str, p: usize, s: usize) -> f32 {
    let bytes = lower.as_bytes();
    let n = bytes.len();
    let mut penalty = 0.0f32;
    if p >= 3
        && matches!(bytes[p - 1], b'a' | b'e' | b'o')
        && is_valid_full_pinyin_sequence(&lower[..p - 1])
    {
        penalty += 2.5;
    }
    if s + 3 <= n
        && matches!(bytes[s], b'a' | b'e' | b'o')
        && is_valid_full_pinyin_sequence(&lower[s + 1..])
    {
        penalty += 2.5;
    }
    penalty
}

/// Returns true if `word` splits cleanly into two known English words of length >= 3 (e.g. `open` + `claw`).
fn is_two_word_english_compound(word: &str, lexicon: &EnglishLexicon) -> bool {
    let n = word.len();
    if n < 6 {
        return false;
    }
    for split in 3..=(n - 3) {
        if lexicon.contains(&word[..split]) && lexicon.contains(&word[split..]) {
            return true;
        }
    }
    false
}

/// Joins decoded CJK and Latin tokens respecting `auto_space_cjk_latin`.
/// - `auto_space_cjk_latin = true`:  `["查看", "log", "日志"]` -> `"查看 log 日志"`
/// - `auto_space_cjk_latin = false`: `["查看", "log", "日志"]` -> `"查看log日志"`
/// Always keeps a space between two adjacent Latin tokens.
pub fn join_mixed_tokens(tokens: &[(String, bool)], auto_space_cjk_latin: bool) -> String {
    let mut result = String::new();
    let mut prev_is_cjk: Option<bool> = None;

    for (text, is_cjk_tok) in tokens {
        if text.is_empty() {
            continue;
        }
        if let Some(prev_cjk) = prev_is_cjk {
            let need_space = match (prev_cjk, *is_cjk_tok) {
                (true, true) => false,
                (false, false) => true,
                (true, false) | (false, true) => auto_space_cjk_latin,
            };
            if need_space {
                result.push(' ');
            }
        }
        result.push_str(text);
        prev_is_cjk = Some(*is_cjk_tok);
    }
    result
}

/// A genuine sentence choice can also arise from Rime abbreviations without
/// a spelling edit. Ignore the common page of first-character variants.
pub fn sentence_options(candidates: &[Candidate]) -> bool {
    if candidates
        .iter()
        .any(|c| c.source == CandidateSource::PinyinCorrection)
    {
        return true;
    }
    let Some(first) = candidates.first() else {
        return false;
    };
    first.raw_input.len() >= 10
        && first.raw_input.bytes().all(|b| b.is_ascii_lowercase())
        && first.lang == CandidateLang::Chinese
        && first.text.chars().count() >= 5
        && candidates.iter().skip(1).take(4).any(|c| {
            c.lang == CandidateLang::Chinese
                && c.text.chars().count() == first.text.chars().count()
                && !c.text.chars().skip(1).eq(first.text.chars().skip(1))
        })
}

fn should_trigger_llm(
    raw_input: &str,
    candidates: &[Candidate],
    lexicon: &EnglishLexicon,
    has_session_hotword: bool,
    phrase_bigram_hit: bool,
    strong_memory_override: bool,
) -> bool {
    if candidates.len() < 2 || raw_input.len() < 2 {
        return false;
    }
    // Only skip L2 for memory when the user reinforced the same correction >= 3 times
    if strong_memory_override || phrase_bigram_hit {
        return false;
    }
    if sentence_options(candidates) {
        return true;
    }
    // 1. Input is genuinely ambiguous (valid full pinyin AND in English lexicon, e.g. `he`, `ai`, `can`)
    let lower = raw_input.to_ascii_lowercase();
    if (lexicon.is_ambiguous_with_pinyin(&lower) && is_valid_full_pinyin_sequence(&lower))
        || has_session_hotword
    {
        return true;
    }
    // 2. Top two candidates have different languages and close scores
    let top = &candidates[0];
    let second = &candidates[1];
    if top.lang != second.lang && (top.score - second.score).abs() < 0.25 {
        return true;
    }
    // 3. Input has a synthesized hybrid mixed candidate (unless unambiguous case-boundary or numeric-boundary)
    if candidates.iter().any(|c| c.source == CandidateSource::HybridSplit)
        && !lexicon.has_pinyin_case_boundary(raw_input)
        && !lexicon.has_numeric_pinyin_boundary(raw_input)
    {
        return true;
    }
    false
}

/// Lexical arcs for the native word graph. In particular, don't run Rime,
/// old SQLite correction lookup or sentence fusion over the native result.
pub(crate) fn native_literals(
    raw: &str,
    lexicon: &EnglishLexicon,
    cfg: &LexiconConfig,
    ctx: &ContextTracker,
) -> Vec<zeta_engine::LiteralSpan> {
    use zeta_engine::LiteralSpan;
    if raw.len() > 512 || raw.is_empty() || !raw.is_ascii() {
        return Vec::new();
    }
    if ctx.should_force_english_token(raw, lexicon) {
        return vec![LiteralSpan {
            keys: 0..raw.len(),
            text: raw.into(),
            language_prior: 0.,
            passthrough: true,
        }];
    }
    let lower = raw.to_ascii_lowercase();
    let pinyin = is_valid_full_pinyin_sequence(&lower);
    let mut spans = Vec::new();
    for start in 0..raw.len() {
        for end in start + 2..=raw.len().min(start + 32) {
            let word = &lower[start..end];
            let whole = start == 0 && end == raw.len();
            let original = &raw[start..end];
            if !whole && !lexicon.has_literal_fragment(word, !pinyin || original != word) {
                continue;
            }
            let phrase = lexicon.expand_compact_phrase(original, cfg.preserve_case);
            let prior = if phrase.is_some() || lexicon.is_user_word(word) {
                -1.
            } else if (lexicon.is_strong_tech(word)
                && (!pinyin || original != word)
                && (word.len() >= 3 || original != word))
                || (whole
                    && lexicon.contains(word)
                    && (!pinyin || ctx.is_english_sentence_context_before(raw) || raw != word))
            {
                -2.
            } else {
                continue;
            };
            spans.push(LiteralSpan {
                keys: start..end,
                text: phrase.unwrap_or_else(|| if cfg.preserve_case { original } else { word }.into()),
                language_prior: prior,
                passthrough: false,
            });
            if spans.len() == 512 {
                return spans;
            }
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ContextConfig;
    use crate::pinyin::MockPinyinEngine;
    use crate::types::WindowInfo;

    #[test]
    fn print_aaa_comment_decodes_dayin_and_aaa_correctly() {
        let cfg = ContextConfig::default();
        let lex_cfg = LexiconConfig::default();
        let pinyin = MockPinyinEngine::default();
        let lexicon = EnglishLexicon::default();
        let memory = MemoryStore::open_in_memory().unwrap();
        let mut ctx = ContextTracker::default();
        ctx.set_window(
            WindowInfo {
                app_class: "code".into(),
                app_title: "app.py".into(),
            },
            &cfg,
        );
        for ch in r#"print("aaa") // "#.chars() {
            ctx.observe_passthrough_char(ch);
        }

        let res_dayin = fuse_candidates("dayin", &ctx, &pinyin, &lexicon, &memory, &lex_cfg, None);
        assert_eq!(res_dayin.candidates[0].text, "打印");
        assert_eq!(res_dayin.candidates[0].lang, CandidateLang::Chinese);

        ctx.observe_committed("打印 ");
        let res_aaa = fuse_candidates("aaa", &ctx, &pinyin, &lexicon, &memory, &lex_cfg, None);
        assert_eq!(res_aaa.candidates[0].text, "aaa");
        assert_eq!(res_aaa.candidates[0].lang, CandidateLang::English);
        assert!(res_aaa.needs_llm);
    }

    #[test]
    fn unspaced_mixed_dayinaaa_and_python_script() {
        let cfg = ContextConfig::default();
        let lex_cfg = LexiconConfig::default();
        let pinyin = MockPinyinEngine::default();
        let lexicon = EnglishLexicon::default();
        let memory = MemoryStore::open_in_memory().unwrap();
        let mut ctx = ContextTracker::default();
        ctx.set_window(
            WindowInfo {
                app_class: "code".into(),
                app_title: "app.py".into(),
            },
            &cfg,
        );
        for ch in r#"print("aaa") // "#.chars() {
            ctx.observe_passthrough_char(ch);
        }

        let res = fuse_candidates("dayinaaa", &ctx, &pinyin, &lexicon, &memory, &lex_cfg, None);
        assert_eq!(res.candidates[0].text, "打印 aaa");
        assert_eq!(res.candidates[0].source, CandidateSource::HybridSplit);

        let res2 = fuse_candidates(
            "woxielegepythonjiaoben",
            &ctx,
            &pinyin,
            &lexicon,
            &memory,
            &lex_cfg,
            None,
        );
        assert_eq!(res2.candidates[0].text, "我写了个 python 脚本");
    }

    #[test]
    fn case_boundary_and_configurable_spacing() {
        let cfg = ContextConfig::default();
        let pinyin = MockPinyinEngine::default();
        let lexicon = EnglishLexicon::default();
        let memory = MemoryStore::open_in_memory().unwrap();
        let mut ctx = ContextTracker::default();
        ctx.set_window(
            WindowInfo {
                app_class: "firefox".into(),
                app_title: "Slack".into(),
            },
            &cfg,
        );

        let with_space = LexiconConfig {
            auto_space_cjk_latin: true,
            preserve_case: true,
            ..Default::default()
        };
        let r1 = fuse_candidates(
            "woxielegePythonjiaoben",
            &ctx,
            &pinyin,
            &lexicon,
            &memory,
            &with_space,
            None,
        );
        assert_eq!(r1.candidates[0].text, "我写了个 Python 脚本");

        let no_space = LexiconConfig {
            auto_space_cjk_latin: false,
            preserve_case: true,
            ..Default::default()
        };
        let r2 = fuse_candidates(
            "woxielegePythonjiaoben",
            &ctx,
            &pinyin,
            &lexicon,
            &memory,
            &no_space,
            None,
        );
        assert_eq!(r2.candidates[0].text, "我写了个Python脚本");
    }

    #[test]
    fn spaced_phrase_bigram_locks_english() {
        let cfg = ContextConfig::default();
        let lex_cfg = LexiconConfig::default();
        let pinyin = MockPinyinEngine::default();
        let lexicon = EnglishLexicon::default();
        let memory = MemoryStore::open_in_memory().unwrap();
        let mut ctx = ContextTracker::default();
        ctx.set_window(
            WindowInfo {
                app_class: "firefox".into(),
                app_title: "Slack".into(),
            },
            &cfg,
        );
        ctx.observe_committed("帮我 check ");
        let res = fuse_candidates("in", &ctx, &pinyin, &lexicon, &memory, &lex_cfg, None);
        assert_eq!(res.candidates[0].text, "in");
        assert_eq!(res.candidates[0].lang, CandidateLang::English);
        assert!(!res.needs_llm);
    }

    #[test]
    fn uppercase_prefix_and_brand_mixed_splitting() {
        let cfg = ContextConfig::default();
        let pinyin = MockPinyinEngine::default();
        let lexicon = EnglishLexicon::default();
        let memory = MemoryStore::open_in_memory().unwrap();
        let mut ctx = ContextTracker::default();
        ctx.set_window(
            WindowInfo {
                app_class: "com.t3tools.T3Code".into(),
                app_title: "Chat".into(),
            },
            &cfg,
        );

        let with_space = LexiconConfig {
            auto_space_cjk_latin: true,
            preserve_case: true,
            ..Default::default()
        };
        let cases = [
            ("DNSfuwu", "DNS 服务"),
            ("APIjiekou", "API 接口"),
            ("HTTPqingqiu", "HTTP 请求"),
            ("PRtijiao", "PR 提交"),
            ("AIpeizhi", "AI 配置"),
            ("XYZfuwu", "XYZ 服务"),
            ("zhegeDNSfuwu", "这个 DNS 服务"),
            ("zhegeXYZfuwu", "这个 XYZ 服务"),
            ("DNSfuwuAPI", "DNS 服务 API"),
            ("XYZfuwuABC", "XYZ 服务 ABC"),
            ("VSCodepeizhi", "VSCode 配置"),
            ("GitHubtijiao", "GitHub 提交"),
            ("OpenAIjiekou", "OpenAI 接口"),
            ("macOSpeizhi", "macOS 配置"),
            ("iOSkaifa", "iOS 开发"),
            ("ChatGPTceshi", "ChatGPT 测试"),
            ("CodeReviewwenti", "Code Review 问题"),
            ("Pythonjiaoben", "Python 脚本"),
        ];
        for (raw, expected) in cases {
            let res = fuse_candidates(raw, &ctx, &pinyin, &lexicon, &memory, &with_space, None);
            assert_eq!(
                res.candidates[0].text, expected,
                "unexpected top candidate for `{raw}`: {:?}",
                res.candidates
            );
            assert_eq!(res.candidates[0].lang, CandidateLang::Mixed);
            assert_eq!(res.candidates[0].source, CandidateSource::HybridSplit);
        }

        // Unambiguous uppercase case-boundary inputs should resolve deterministically at L1
        for fast_l1 in ["DNSfuwu", "HTTPqingqiu", "PRtijiao", "VSCodepeizhi", "XYZfuwu"] {
            let res = fuse_candidates(fast_l1, &ctx, &pinyin, &lexicon, &memory, &with_space, None);
            assert!(
                !res.needs_llm,
                "expected `{fast_l1}` to resolve at L1 without redundant LLM call"
            );
        }

        // Configurable spacing (`auto_space_cjk_latin = false`)
        let no_space = LexiconConfig {
            auto_space_cjk_latin: false,
            preserve_case: true,
            ..Default::default()
        };
        let r_nospace = fuse_candidates("DNSfuwu", &ctx, &pinyin, &lexicon, &memory, &no_space, None);
        assert_eq!(r_nospace.candidates[0].text, "DNS服务");
    }

    #[test]
    fn pascal_acronym_code_identifiers_stay_english() {
        let cfg = ContextConfig::default();
        let lex_cfg = LexiconConfig::default();
        let pinyin = MockPinyinEngine::default();
        let lexicon = EnglishLexicon::default();
        let memory = MemoryStore::open_in_memory().unwrap();
        let mut ctx = ContextTracker::default();
        ctx.set_window(
            WindowInfo {
                app_class: "firefox".into(),
                app_title: "Chat".into(),
            },
            &cfg,
        );

        for ident in [
            "HTTPCode",
            "JSONData",
            "DNSCache",
            "DNSNode",
            "HTTPSomeWord",
            "HTTPServer",
            "APIs",
            "VSCode",
            "DNS",
            "DNSdata",
        ] {
            let res = fuse_candidates(ident, &ctx, &pinyin, &lexicon, &memory, &lex_cfg, None);
            assert_eq!(
                res.candidates[0].text, ident,
                "code identifier `{ident}` must stay untouched English, got {:?}",
                res.candidates
            );
            assert_eq!(res.candidates[0].lang, CandidateLang::English);
        }
    }

    #[test]
    fn compound_words_and_oov_compounds_never_oversplit_with_space() {
        let cfg = ContextConfig::default();
        let lex_cfg = LexiconConfig::default();
        let pinyin = MockPinyinEngine::default();
        let lexicon = EnglishLexicon::default();
        let memory = MemoryStore::open_in_memory().unwrap();
        let mut ctx = ContextTracker::default();
        ctx.set_window(
            WindowInfo {
                app_class: "firefox".into(),
                app_title: "Chat".into(),
            },
            &cfg,
        );

        // `microphone` is now in lexicon and must stay intact (never `micro phone`),
        // and Top-K Chinese homophone alternatives are preserved in the candidate pool.
        let r1 = fuse_candidates(
            "nimaidemicrophonedaolema",
            &ctx,
            &pinyin,
            &lexicon,
            &memory,
            &lex_cfg,
            None,
        );
        assert_eq!(r1.candidates[0].text, "你买的 microphone 到了吗");
        assert!(
            r1.candidates
                .iter()
                .any(|c| c.text == "你卖的 microphone 到了吗"),
            "expected Top-K Chinese homophone variant in candidate pool: {:?}",
            r1.candidates
        );

        // `screenshot` / `clipboard` / `workspace` stay single words
        let r2 = fuse_candidates(
            "zhegescreenshotzenmeyang",
            &ctx,
            &pinyin,
            &lexicon,
            &memory,
            &lex_cfg,
            None,
        );
        assert_eq!(r2.candidates[0].text, "这个 screenshot 怎么样");

        // OOV compound word (`openclaw` = `open` + `claw`, not a phrase bigram) stays fused unspaced
        let r3 = fuse_candidates(
            "zhegeopenclawzenmeyang",
            &ctx,
            &pinyin,
            &lexicon,
            &memory,
            &lex_cfg,
            None,
        );
        assert_eq!(r3.candidates[0].text, "这个 openclaw 怎么样");

        // Registered compact phrases (`codereview`) STILL expand with a space
        let r4 = fuse_candidates(
            "zhegecodereviewzenmeyang",
            &ctx,
            &pinyin,
            &lexicon,
            &memory,
            &lex_cfg,
            None,
        );
        assert_eq!(r4.candidates[0].text, "这个 code review 怎么样");
    }

    #[test]
    fn symspell_ed1_and_oov_island_mixed_recovery() {
        let cfg = ContextConfig::default();
        let lex_cfg = LexiconConfig::default();
        let pinyin = MockPinyinEngine::default();
        let lexicon = EnglishLexicon::default();
        let memory = MemoryStore::open_in_memory().unwrap();
        let mut ctx = ContextTracker::default();
        ctx.set_window(
            WindowInfo {
                app_class: "firefox".into(),
                app_title: "Chat".into(),
            },
            &cfg,
        );

        // Misspelled `volumn` -> SymSpell ED-1 recovers `volume` and keeps raw `volumn` as fallback candidate
        let r1 = fuse_candidates(
            "volumnshiduoshao",
            &ctx,
            &pinyin,
            &lexicon,
            &memory,
            &lex_cfg,
            None,
        );
        assert_eq!(r1.candidates[0].text, "volume 是多少");
        assert!(
            r1.candidates.iter().any(|c| c.text == "volumn 是多少"),
            "expected raw-island fallback candidate, got {:?}",
            r1.candidates
        );

        let r2 = fuse_candidates(
            "dangqiandevolumnshiduoshao",
            &ctx,
            &pinyin,
            &lexicon,
            &memory,
            &lex_cfg,
            None,
        );
        assert_eq!(r2.candidates[0].text, "当前的 volume 是多少");

        // Transposition typo `micorphone` -> `microphone`
        let r3 = fuse_candidates(
            "nimaidemicorphonedaolema",
            &ctx,
            &pinyin,
            &lexicon,
            &memory,
            &lex_cfg,
            None,
        );
        assert_eq!(r3.candidates[0].text, "你买的 microphone 到了吗");

        // Unknown OOV tool name glued to strong multi-syllable pinyin recovers surrounding Chinese
        let r4 = fuse_candidates(
            "niriwmzenmeyang",
            &ctx,
            &pinyin,
            &lexicon,
            &memory,
            &lex_cfg,
            None,
        );
        assert_eq!(r4.candidates[0].text, "niriwm 怎么样");
    }

    #[test]
    fn numeric_and_semver_prefix_mixed_splitting() {
        let cfg = ContextConfig::default();
        let lex_cfg = LexiconConfig::default();
        let pinyin = MockPinyinEngine::default();
        let lexicon = EnglishLexicon::default();
        let memory = MemoryStore::open_in_memory().unwrap();
        let mut ctx = ContextTracker::default();
        ctx.set_window(
            WindowInfo {
                app_class: "firefox".into(),
                app_title: "Chat".into(),
            },
            &cfg,
        );

        for (raw, expected) in [
            ("0.1.1banben", "0.1.1 版本"),
            ("v0.1.1banben", "v0.1.1 版本"),
            ("woyongdeshi0.1.1banben", "我用的是 0.1.1 版本"),
            ("2026nian", "2026 年"),
        ] {
            let res = fuse_candidates(raw, &ctx, &pinyin, &lexicon, &memory, &lex_cfg, None);
            assert_eq!(
                res.candidates[0].text, expected,
                "unexpected candidate for `{raw}`: {:?}",
                res.candidates
            );
            assert_eq!(res.candidates[0].lang, CandidateLang::Mixed);
            assert!(!res.needs_llm);
        }

        // Units, hex literals, and filenames must remain untouched English
        for raw in ["100px", "50ms", "16gb", "0xface", "3.14e2", "v0.1.1.tar.gz"] {
            let res = fuse_candidates(raw, &ctx, &pinyin, &lexicon, &memory, &lex_cfg, None);
            assert_eq!(res.candidates[0].text, raw);
            assert_eq!(res.candidates[0].lang, CandidateLang::English);
        }
    }

    #[test]
    fn bilingual_ambiguous_words_never_lock_out_chinese_and_follow_context() {
        let cfg = ContextConfig::default();
        let lex_cfg = LexiconConfig::default();
        let pinyin = MockPinyinEngine::default();
        let lexicon = EnglishLexicon::default();
        let memory = MemoryStore::open_in_memory().unwrap();

        // Simulate user having remembered `make` and `mini` as English 5 times in SQLite!
        for _ in 0..5 {
            memory
                .record_correction(
                    AppCategory::ChatWriting,
                    SubMode::BilingualAuto,
                    "make",
                    "make",
                    CandidateLang::English,
                )
                .unwrap();
            memory
                .record_correction(
                    AppCategory::ChatWriting,
                    SubMode::BilingualAuto,
                    "mini",
                    "mini",
                    CandidateLang::English,
                )
                .unwrap();
        }

        let mut ctx = ContextTracker::default();
        ctx.set_window(
            WindowInfo {
                app_class: "firefox".into(),
                app_title: "Chat".into(),
            },
            &cfg,
        );

        // 1. In Chinese prose, `make` -> `马克` and `mini` -> `迷你` remain reachable & L2 stays active!
        ctx.observe_committed("我买了一个 ");
        let r_make_zh = fuse_candidates("make", &ctx, &pinyin, &lexicon, &memory, &lex_cfg, None);
        assert_eq!(r_make_zh.candidates[0].text, "马克");
        assert!(r_make_zh.needs_llm, "bilingual ambiguous word must never disable L2");

        let r_mini_zh = fuse_candidates("mini", &ctx, &pinyin, &lexicon, &memory, &lex_cfg, None);
        assert_eq!(r_mini_zh.candidates[0].text, "迷你");
        assert!(r_mini_zh.needs_llm);

        // 2. Spaced bigram (`Mac mini` in stream mode where `mini` is already in line_buf) locks English `mini`!
        ctx.line_buf.reset_line();
        ctx.observe_committed("我买了一台 Mac ");
        for ch in "mini".chars() {
            ctx.observe_passthrough_char(ch);
        }
        let r_mac_mini = fuse_candidates("mini", &ctx, &pinyin, &lexicon, &memory, &lex_cfg, None);
        assert_eq!(r_mac_mini.candidates[0].text, "mini");
        assert_eq!(r_mac_mini.candidates[0].lang, CandidateLang::English);

        // 3. Continuous English sentence (`we should make`) naturally chooses English `make`
        ctx.line_buf.reset_line();
        for ch in "we should make".chars() {
            ctx.observe_passthrough_char(ch);
        }
        let r_make_en = fuse_candidates("make", &ctx, &pinyin, &lexicon, &memory, &lex_cfg, None);
        assert_eq!(r_make_en.candidates[0].text, "make");
        assert_eq!(r_make_en.candidates[0].lang, CandidateLang::English);
    }

    #[test]
    fn typo_recovery_preserves_known_technical_islands() {
        let cfg = crate::ZetaConfig::default();
        let lex = EnglishLexicon::new_builtin();
        struct TechPinyin;
        impl PinyinEngine for TechPinyin {
            fn name(&self) -> &'static str {
                "tech-fixture"
            }
            fn query(&self, raw: &str, _: usize) -> Vec<crate::PinyinCandidate> {
                let text = match raw {
                    "chakan" => "查看",
                    "rizhi" => "日志",
                    "chakanlongrizhi" => "查看龙日志",
                    _ => return vec![],
                };
                vec![crate::PinyinCandidate {
                    text: text.into(),
                    comment: None,
                    score: 0.95,
                }]
            }
        }
        let pinyin = TechPinyin;
        let result = fuse_candidates(
            "chakanlogrizhi",
            &ContextTracker::default(),
            &pinyin,
            &lex,
            &MemoryStore::open_in_memory().unwrap(),
            &cfg.lexicon,
            None,
        );
        assert_eq!(result.candidates[0].text, "查看 log 日志");
        assert!(
            !result
                .candidates
                .iter()
                .any(|c| c.source == CandidateSource::PinyinCorrection)
        );
    }

    #[test]
    fn mixed_initials_trigger_semantic_choice_between_sentences() {
        let lex = EnglishLexicon::new_builtin();
        let raw = "wojtyaoqubj";
        let candidates = ["我具体要去北京", "我今天要去北京"].map(|text| Candidate {
            raw_input: raw.into(),
            text: text.into(),
            lang: CandidateLang::Chinese,
            score: 0.95,
            source: CandidateSource::Rime,
            comment: None,
        });
        assert!(should_trigger_llm(
            raw,
            &candidates,
            &lex,
            false,
            false,
            false
        ));
        assert!(!should_trigger_llm(
            raw,
            &candidates,
            &lex,
            false,
            false,
            true
        ));
    }
}
