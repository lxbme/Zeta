use zeta_core::{Candidate, CandidateLang, LlmTrigger};

pub const RERANK_SYSTEM_PROMPT: &str = "\
你是一个中英文自动切换输入法的候选选择引擎。根据光标前文（Context）和当前选项，只输出最符合语境的选项编号（单个数字，如 1 或 2），不要输出任何其他字符。
规则：
- 前文是英文句子（如 \"ask if \"、\"we \"、\"return \"）时，优先选英文词；
- 前文是中文且在聊技术/编程/AI/Git（如 \"切换到 \" + main、\"这个 \" + ai、\"print(\\\"aaa\\\") // 打印 \" + aaa）时，技术词和上下文出现过的标识符优先选英文；
- 前文是普通中文句子（如 \"我\" + he）时，优先选中文词；
- 如果存在自然的中英混排选项（如 \"打印 aaa\"、\"我写了个 python 脚本\"），优先于纯拼音原文。";

pub const REWRITE_SYSTEM_PROMPT: &str = "\
你是中英文混排输入法解码器。根据前文 Context，将用户敲击的原始 ASCII 拼音/英文序列 Keys 转换为最终要上屏的文本。只输出转换结果本身，不要解释、不要加引号、不要重复前文。
示例：
Context: \"print(\\\"aaa\\\") // \" | Keys: \"dayinaaa\" => 打印 aaa
Context: \"ask if \" | Keys: \"he\" => he
Context: \"我\" | Keys: \"he\" => 和
Context: \"\" | Keys: \"chakanlogrizhi\" => 查看 log 日志";

/// Selects at most 1 representative top candidate per distinct language intent (Mixed, Chinese, English)
/// so small 0.5B-4B models decide cross-language intent cleanly instead of picking among Chinese homophones.
pub fn select_rerank_options(candidates: &[Candidate]) -> Vec<Candidate> {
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
}
