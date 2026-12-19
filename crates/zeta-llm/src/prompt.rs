use zeta_core::hybrid::sentence_options;
use zeta_core::{Candidate, CandidateLang, LlmTrigger, SemanticVerifyTrigger};

pub const RERANK_SYSTEM_PROMPT: &str = "\
你是一个中英文自动切换输入法的候选选择引擎。根据光标前文（Context）和当前选项，只输出最符合语境的选项编号（单个数字，如 1 或 2），不要输出任何其他字符。
规则：
- 仅当前文是连续英文句子（至少包含 2 个以上连续英文单词且无中文，如 \"ask if \"、\"we should \"）时，才优先选英文词；
- 中文句子里夹杂了单个英文技术词（如 \"这个 bug \"、\"用 API \"）后继续打拼音时，仍属于中文语境，优先选中文词（除非当前词本身是明确的技术词或上下文代码标识符）；
- 前文是中文且在聊技术/编程/AI/Git（如 \"切换到 \" + main、\"这个 \" + ai、\"print(\\\"aaa\\\") // 打印 \" + aaa）时，技术词和上下文出现过的标识符优先选英文；
- 如果存在自然的中英混排选项（如 \"打印 aaa\"、\"我写了个 python 脚本\"），优先于纯拼音原文。";

pub const REWRITE_SYSTEM_PROMPT: &str = "\
你是中英文混排输入法解码器。根据前文 Context，将用户敲击的原始 ASCII 拼音/英文序列 Keys 转换为最终要上屏的文本。只输出转换结果本身，不要解释、不要加引号、不要重复前文。
示例：
Context: \"print(\\\"aaa\\\") // \" | Keys: \"dayinaaa\" => 打印 aaa
Context: \"ask if \" | Keys: \"he\" => he
Context: \"我\" | Keys: \"he\" => 和
Context: \"\" | Keys: \"chakanlogrizhi\" => 查看 log 日志";

pub fn sentence_system_prompt(options: &[Candidate]) -> &'static str {
    use zeta_core::CandidateSource::PinyinCorrection;
    let confident = options
        .first()
        .is_some_and(|c| c.source == PinyinCorrection && c.score > 1.01)
        || options
            .iter()
            .all(|c| c.source != PinyinCorrection || c.score < 0.9);
    if confident {
        CAUTIOUS_SENTENCE_PROMPT
    } else {
        "你是中文输入法。输入可能有拼音笔误。根据前文和整句语义，选择最通顺、最符合日常表达的候选句。不要选夹有无意义字母的句子。只输出一个候选编号数字。"
    }
}

const CAUTIOUS_SENTENCE_PROMPT: &str = "你是中文输入法。输入可能有拼音笔误。根据前文和整句语义，选择最通顺、最符合日常表达的候选句。不要选夹有无意义字母的句子。若多个选项同样合理，选排在前面的。只输出一个候选编号数字。";

pub fn select_rerank_options(candidates: &[Candidate]) -> Vec<Candidate> {
    if sentence_options(candidates) {
        // Rime often fills a whole page by varying only the first character.
        // Keep distinct sentence endings and leave room for genuine mixed input.
        let mut selected = Vec::<Candidate>::new();
        let confident_len = candidates
            .first()
            .filter(|c| c.source == zeta_core::CandidateSource::PinyinCorrection && c.score > 1.01)
            .map(|c| c.text.chars().count());
        for c in candidates {
            if c.lang == CandidateLang::Chinese
                && confident_len.is_some_and(|n| c.text.chars().count() > n + 1)
            {
                continue;
            }
            if c.lang == CandidateLang::English || c.text.chars().count() < 4 {
                continue;
            }
            if selected.iter().any(|prev| {
                prev.lang == c.lang
                    && (c.lang == CandidateLang::Mixed
                        || prev.text.chars().skip(1).eq(c.text.chars().skip(1)))
            }) {
                continue;
            }
            selected.push(c.clone());
            if selected.len() == 6 {
                break;
            }
        }
        if selected.len() >= 2 {
            return selected;
        }
    }
    // Short bilingual tokens benefit from one representative per language.
    let mut selected: Vec<Candidate> = Vec::new();
    let mut has_mixed = false;
    let mut has_zh = false;
    let mut has_en = false;

    for c in candidates {
        match c.lang {
            CandidateLang::Mixed if !has_mixed => {
                has_mixed = true;
                selected.push(c.clone());
            }
            CandidateLang::Chinese if !has_zh => {
                has_zh = true;
                selected.push(c.clone());
            }
            CandidateLang::English if !has_en => {
                has_en = true;
                selected.push(c.clone());
            }
            _ => {}
        }
        if selected.len() >= 3 {
            break;
        }
    }
    selected
}

pub fn build_rerank_prompt(trigger: &LlmTrigger, options: &[Candidate]) -> String {
    if sentence_options(&trigger.candidates) {
        let mut out = format!("前文：{}\n候选句：\n", trigger.prefix_context);
        for (i, c) in options.iter().enumerate() {
            out.push_str(&format!("{}. {}\n", i + 1, c.text));
        }
        out.push_str("只回复一个数字。");
        return out;
    }
    let mut out = String::new();
    out.push_str("示例1:\nContext: \"ask if \"\nKeys: he\n1. 和\n2. he\n答案: 2\n\n");
    out.push_str("示例2:\nContext: \"我\"\nKeys: he\n1. 和\n2. he\n答案: 1\n\n");
    out.push_str("示例3:\nContext: \"切换到 \"\nKeys: main\n1. 买呢\n2. main\n答案: 2\n\n");
    out.push_str("示例4:\nContext: \"print(\\\"aaa\\\") // \"\nKeys: dayinaaa\n1. 打印 aaa\n2. 打印\n3. dayinaaa\n答案: 1\n\n");
    out.push_str("现在请选择:\nContext: \"");
    out.push_str(&trigger.prefix_context);
    out.push_str("\"\nKeys: ");
    out.push_str(&trigger.raw_input);
    out.push('\n');
    for (idx, c) in options.iter().enumerate() {
        out.push_str(&format!("{}. {}\n", idx + 1, c.text));
    }
    out.push_str("答案:");
    out
}

pub fn build_rewrite_prompt(trigger: &LlmTrigger) -> String {
    format!(
        "Context: \"{}\" | Keys: \"{}\" =>",
        trigger.prefix_context, trigger.raw_input
    )
}

/// Extracts the selected candidate text from a rerank LLM response (e.g. `"2"`, `"2."`, `"答案: 1"`).
pub fn parse_rerank_response(reply: &str, options: &[Candidate]) -> Option<String> {
    let trimmed = reply.trim();
    for tok in trimmed.split(|c: char| !c.is_ascii_digit()) {
        if tok.is_empty() {
            continue;
        }
        if let Ok(num) = tok.parse::<usize>() {
            if num >= 1 && num <= options.len() {
                return Some(options[num - 1].text.clone());
            }
        }
    }
    for c in options {
        if trimmed == c.text {
            return Some(c.text.clone());
        }
    }
    None
}

pub fn parse_rewrite_response(reply: &str) -> Option<String> {
    let first_line = reply
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .trim_start_matches("=>")
        .trim()
        .trim_matches('"')
        .trim_matches('`')
        .trim();
    if first_line.is_empty() {
        None
    } else {
        Some(first_line.to_string())
    }
}

pub const SEMANTIC_VERIFY_SYSTEM_PROMPT: &str = "\
你是中英文输入法的异步语义校验器。
你会收到：
- Window：用户刚输入的最近上下文（可能包含同音错词或中英文误判）
- Glossary：用户本会话最近手动改过的词（强参考）
- Editable：窗口末尾可修改的词列表，格式为 `id: 当前词 (原输入=raw | 候选=[...])`

任务：判断 Editable 中是否有**明显的**同音错词或中英文误判。
严格规则：
1. 如果当前词在语境下通顺合理，或者不确定，必须只输出：OK
2. 只有在语境明显不通、且候选列表中有明显更合理的词时，输出：`id:目标词`（如 `1:语义`），不要输出任何解释或多余符号。
3. 目标词必须来自该 id 的候选列表。
4. 替换中文词时必须与原输入完整对应（绝不能把四字词截断成两字词，也不能随意增删字数）。
5. 宁可漏改，绝不误改本来正确的词。";

pub fn build_semantic_verify_prompt(trigger: &SemanticVerifyTrigger) -> String {
    let glossary = if trigger.glossary.is_empty() {
        "无".to_string()
    } else {
        trigger.glossary.join(", ")
    };
    let mut out = String::new();
    out.push_str(&format!("Window: {}\n", trigger.window_text));
    out.push_str(&format!("Glossary: {glossary}\n"));
    out.push_str("Editable:\n");
    for tok in &trigger.editable_tokens {
        let cands = tok
            .candidates
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "{}: {} (原输入={} | 候选=[{}])\n",
            tok.id, tok.committed_text, tok.raw_input, cands
        ));
    }
    out.push_str("输出:");
    out
}

/// Parses a semantic verification reply (`OK` or `<id>:<replacement>`).
/// Enforces strict candidate-membership validation to guarantee zero hallucinations.
pub fn parse_semantic_verify_response(
    reply: &str,
    trigger: &SemanticVerifyTrigger,
) -> Option<(u64, String)> {
    let first_line = reply.trim().lines().next()?.trim();
    if first_line.is_empty() || first_line.to_ascii_uppercase().starts_with("OK") {
        return None;
    }
    let (left, right) = first_line
        .split_once(':')
        .or_else(|| first_line.split_once('：'))?;
    let digits: String = left.chars().filter(|c| c.is_ascii_digit()).collect();
    let token_id: u64 = digits.parse().ok()?;
    let target = right
        .trim()
        .trim_matches(|c| matches!(c, '`' | '"' | '\'' | ' '))
        .to_string();
    if target.is_empty() {
        return None;
    }
    let tok = trigger.editable_tokens.iter().find(|t| t.id == token_id)?;
    if tok.committed_text == target {
        return None;
    }
    if tok.candidates.iter().any(|c| c == &target) {
        Some((token_id, target))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_core::{CandidateLang, CandidateSource};

    #[test]
    fn parses_rerank_number_or_direct_text() {
        let cands = vec![
            Candidate {
                text: "啊啊啊".into(),
                raw_input: "aaa".into(),
                lang: CandidateLang::Chinese,
                score: 0.9,
                source: CandidateSource::Rime,
                comment: None,
            },
            Candidate {
                text: "aaa".into(),
                raw_input: "aaa".into(),
                lang: CandidateLang::English,
                score: 0.85,
                source: CandidateSource::EnglishLexicon,
                comment: None,
            },
        ];
        assert_eq!(parse_rerank_response("2", &cands).as_deref(), Some("aaa"));
        assert_eq!(
            parse_rerank_response("答案: 2.", &cands).as_deref(),
            Some("aaa")
        );
        assert_eq!(
            parse_rerank_response("aaa", &cands).as_deref(),
            Some("aaa")
        );
    }

    #[test]
    fn parses_semantic_verify_and_rejects_hallucinations() {
        use zeta_core::{AppCategory, SemanticTokenRecord, SubMode};

        let trigger = SemanticVerifyTrigger {
            revision: 7,
            window_text: "增加一个予以验证步骤".into(),
            glossary: vec!["yuyi->语义".into()],
            editable_tokens: vec![SemanticTokenRecord {
                id: 3,
                raw_input: "yuyi".into(),
                committed_text: "予以".into(),
                trailing_punct: None,
                candidates: vec!["予以".into(), "语义".into(), "寓意".into(), "yuyi".into()],
                lang: CandidateLang::Chinese,
            }],
            app_class: "firefox".into(),
            app_category: AppCategory::ChatWriting,
            sub_mode: SubMode::BilingualAuto,
        };
        assert_eq!(parse_semantic_verify_response("OK", &trigger), None);
        assert_eq!(
            parse_semantic_verify_response("3:语义", &trigger),
            Some((3, "语义".into()))
        );
        assert_eq!(
            parse_semantic_verify_response("3： 语义", &trigger),
            Some((3, "语义".into()))
        );
        // Must reject candidate not in pool or unchanged text
        assert_eq!(parse_semantic_verify_response("3:予以", &trigger), None);
        assert_eq!(parse_semantic_verify_response("3:胡说八道", &trigger), None);
    }

    #[test]
    fn long_typo_keeps_chinese_alternatives_and_filters_prefix_noise() {
        let options: Vec<_> = [
            "我明天要去背进开会",
            "握明天要去背进开会",
            "我明天要去北京开会",
        ]
        .into_iter()
        .map(|text| Candidate {
            text: text.into(),
            raw_input: "womingtianyaoqubeijinkaihui".into(),
            lang: CandidateLang::Chinese,
            score: 0.95,
            source: CandidateSource::Rime,
            comment: None,
        })
        .collect();
        let selected = select_rerank_options(&options);
        assert_eq!(
            selected.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            ["我明天要去背进开会", "我明天要去北京开会"]
        );
    }
}
