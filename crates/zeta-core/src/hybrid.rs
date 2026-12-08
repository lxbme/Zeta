use std::collections::HashSet;

use crate::config::LexiconConfig;
use crate::context::{ContextTracker, is_cjk};
use crate::lexicon::{
    EnglishLexicon, has_doubled_vowel, is_valid_full_pinyin_sequence, looks_like_valid_pinyin_chars,
};
use crate::memory::MemoryStore;
use crate::pinyin::PinyinEngine;
use crate::types::{AppCategory, Candidate, CandidateLang, CandidateSource, SubMode};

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
    let mut candidates: Vec<Candidate> = Vec::new();
    let lower = raw_input.to_ascii_lowercase();
    let valid_full_py = is_valid_full_pinyin_sequence(&lower);
    let has_case_boundary = lexicon.has_pinyin_case_boundary(raw_input);

    // 1. Lookup gentle SQLite correction memory (applied AFTER base candidates so a single
    //    correction gently nudges ranking without hard-locking out other valid words or skipping L2).
    let mem_entry = memory.lookup(ctx.app_category, ctx.sub_mode, raw_input);
    let strong_memory_override = mem_entry.as_ref().is_some_and(|m| m.count >= 3);

    // 2. Context priors
    let (zh_prior, en_prior) = match (ctx.app_category, ctx.sub_mode) {
        (AppCategory::CodeEditor, SubMode::CommentBilingual) => (0.04, 0.02),
        (AppCategory::Terminal, SubMode::BilingualSoft) => (0.02, 0.03),
        (AppCategory::ChatWriting | AppCategory::MarkdownDoc, SubMode::BilingualAuto) => {
            (0.05, 0.00)
        }
        _ => (-0.10, 0.15),
    };

    // 3. Session hotword & Spaced Phrase Bigram lookup
    let session_match = ctx.session_lexicon.lookup(raw_input);
    let phrase_bigram_hit = ctx
        .prev_ascii_word()
        .is_some_and(|prev| lexicon.is_phrase_continuation(prev, raw_input));

    let mut eng_score = lexicon.english_shape_score(raw_input) + en_prior;
    let mut eng_text = if lex_cfg.preserve_case {
        raw_input.to_string()
    } else {
        lower.clone()
    };
    let mut eng_source = CandidateSource::EnglishLexicon;
    let mut eng_comment: Option<String> = None;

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
        if !valid_full_py || raw_input.len() >= 6 {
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

    // 4. Chinese candidates from librime (only if input contains pure ASCII letters)
    let rime_cands = if raw_input.bytes().all(|b| b.is_ascii_alphabetic()) {
        pinyin.query(&lower, 27)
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
        let score = (rc.score + zh_prior + rime_penalty + repeat_discount - (idx as f32) * 0.012)
            .max(0.02);
        candidates.push(Candidate {
            text: rc.text.clone(),
            raw_input: raw_input.to_string(),
            lang: CandidateLang::Chinese,
            score,
            source: CandidateSource::Rime,
            comment: rc.comment.clone(),
        });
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

    // 6. Unspaced bilingual mixed-split & case-boundary candidates
    // IRONCLAD RULE: never split a word that is ALREADY a known English word (e.g. `replace`, `hello`)
    // unless it has an explicit Chinese-pinyin -> Capitalized case boundary (e.g. `shangchuandaoGithub`).
    let is_known_english = lexicon.contains(&lower) && !has_case_boundary;
    if !is_known_english
        && raw_input.len() >= 4
        && raw_input.len() <= 48
        && raw_input.bytes().all(|b| b.is_ascii_alphabetic())
    {
        for mixed in synthesize_mixed_candidates(raw_input, ctx, pinyin, lexicon, lex_cfg) {
            candidates.push(mixed);
        }
    }

    // 6b. Apply gentle, recency-decayed SQLite memory bias without blocking L2 until reinforced (count >= 3)
    if let Some(mem) = mem_entry {
        let recency = mem.recency_factor();
        let target_floor = match mem.count {
            0 | 1 => 0.90 + 0.04 * recency, // gentle nudge (~0.94): competitive with Rime, L2 still arbitrates
            2 => 0.94 + 0.06 * recency,     // moderate (~1.00): still allows L2 context check
            _ => 1.02 + 0.08 * recency,     // strong (>=3 corrections): trusted personal default
        };
        let bonus = match mem.count {
            0 | 1 => 0.08 * recency,
            2 => 0.16 * recency,
            _ => 0.26 * recency,
        };
        if let Some(existing) = candidates.iter_mut().find(|c| c.text == mem.preferred_text) {
            existing.score = (existing.score + bonus).max(target_floor);
            if mem.count >= 3 {
                existing.source = CandidateSource::Memory;
            }
            if existing.comment.is_none() {
                existing.comment = Some("习惯".to_string());
            }
        } else {
            candidates.push(Candidate {
                text: mem.preferred_text,
                raw_input: raw_input.to_string(),
                lang: mem.preferred_lang,
                score: target_floor,
                source: if mem.count >= 3 {
                    CandidateSource::Memory
                } else {
                    CandidateSource::RawFallback
                },
                comment: Some("习惯".to_string()),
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
                for (end, text, span_score, is_phrase) in &by_start[i] {
                    let span_len = end - i;
                    // Reward longer real English spans and phrases; mild penalty per extra switch
                    let gain = (span_len as f32) * (*span_score) * 1.24
                        + if *is_phrase { 1.2 } else { 0.0 }
                        - 0.45;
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
    for (rank_idx, (_, path)) in completed.into_iter().take(2).enumerate() {
        let mut rendered_tokens: Vec<(String, bool)> = Vec::new();
        let mut ok = true;
        let mut avg_eng_score = 0.0f32;
        let mut eng_count = 0usize;
        let mut has_phrase = false;

        for piece in &path {
            match piece {
                MixedPiece::Pinyin { start, end } => {
                    let py = &lower[*start..*end];
                    let maybe_zh = pinyin
                        .query(py, 1)
                        .into_iter()
                        .find(|c| !c.text.eq_ignore_ascii_case(py) && c.text.chars().any(is_cjk))
                        .map(|c| c.text);
                    let Some(zh) = maybe_zh else {
                        ok = false;
                        break;
                    };
                    rendered_tokens.push((zh, true));
                }
                MixedPiece::English {
                    text,
                    score,
                    is_phrase,
                } => {
                    rendered_tokens.push((text.clone(), false));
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

        let joined = join_mixed_tokens(&rendered_tokens, lex_cfg.auto_space_cjk_latin);
        // Preserve DP path rank so multi-English paths with higher DP score stay ahead
        let base_score = if has_phrase {
            1.04
        } else {
            (0.97 + (avg_eng_score - 0.88).max(0.0) * 0.5).min(1.03)
        };
        let final_score = (base_score - (rank_idx as f32) * 0.04).max(0.85);

        out.push(Candidate {
            text: joined,
            raw_input: raw_input.to_string(),
            lang: CandidateLang::Mixed,
            score: final_score,
            source: CandidateSource::HybridSplit,
            comment: Some(if has_phrase {
                "短语混排".to_string()
            } else {
                "中英混排".to_string()
            }),
        });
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
    // 3. Input has a synthesized hybrid mixed candidate (unless unambiguous case-boundary)
    if candidates.iter().any(|c| c.source == CandidateSource::HybridSplit)
        && !lexicon.has_pinyin_case_boundary(raw_input)
    {
        return true;
    }
    false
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
}
