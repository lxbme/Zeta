//! cargo run --release -p zeta-cli --example long_pinyin -- [--ai] [--validation] > results.jsonl
//! Replay every prefix. Only the final revision can reach the local model, simulating
//! a pause at the end. Report key processing separately from inference and debounce.
use anyhow::Result;
use serde_json::json;
use std::{path::Path, sync::Arc, time::Instant};
use zeta_core::*;
use zeta_llm::LlmClient;
use zeta_rime::RimePinyinEngine;

fn cases() -> Vec<(&'static str, String, &'static str)> {
    let mut cases = vec![];
    if std::env::args().any(|a| a == "--validation") {
        for row in include_str!("../../../benchmarks/long_pinyin_validation.tsv")
            .lines()
            .filter(|s| !s.starts_with('#'))
        {
            let fields: Vec<_> = row.split('\t').collect();
            let &[want, clean, typo] = fields.as_slice() else {
                panic!("{row}")
            };
            cases.push(("clean", clean.to_string(), want));
            cases.push(("typo", typo.to_string(), want));
        }
        return cases;
    }
    for row in include_str!("../../../benchmarks/long_pinyin.tsv")
        .lines()
        .filter(|s| !s.starts_with('#'))
    {
        let fields: Vec<_> = row.split('\t').collect();
        let &[want, left, word, right, nearby, fuzzy] = fields.as_slice() else {
            panic!("{row}")
        };
        let mut swap = word.as_bytes().to_vec();
        let i = if word.len() > 3 && word.ends_with("ng") {
            word.len() - 2
        } else {
            1
        };
        swap.swap(i, i + 1);
        let mut missing = word.to_string();
        missing.remove(1);
        let mut extra = word.to_string();
        extra.insert(1, word.as_bytes()[1] as char);
        for (kind, typo) in [
            ("clean", word),
            ("swap", std::str::from_utf8(&swap).unwrap()),
            ("omit", &missing),
            ("extra", &extra),
            ("nearby", nearby),
            ("fuzzy", fuzzy),
        ] {
            cases.push((kind, format!("{left}{typo}{right}"), want));
        }
        cases.push((
            "double",
            format!("{left}{extra}{}{}", &right[..1], right),
            want,
        ));
    }
    for (keys, want) in [
        ("woxielegepythonjiaoben", "我写了个 python 脚本"),
        ("chakanlogrizhi", "查看 log 日志"),
        ("shangchuandaoGithub", "上传到 Github"),
        ("woyongdeshiPython", "我用的是 Python"),
        ("dayinaaa", "打印 aaa"),
        ("shiyongDocker", "使用 Docker"),
        ("chakanAPIwendang", "查看 API 文档"),
        ("wozaishiyongGitHub", "我在使用 GitHub"),
        ("configuration", "configuration"),
        ("documentation", "documentation"),
        ("implementation", "implementation"),
        ("authentication", "authentication"),
        ("OpenAI", "OpenAI"),
        ("TypeScript", "TypeScript"),
        ("getUserName", "getUserName"),
        ("HTTPServer", "HTTPServer"),
    ] {
        cases.push(("control", keys.to_string(), want));
    }
    cases
}

#[tokio::main]
async fn main() -> Result<()> {
    let ai = std::env::args().any(|a| a == "--ai");
    let mut cfg = ZetaConfig::load_or_default(Some(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../config/zeta.local-ollama.toml"
    ))))?;
    cfg.general.input_mode = InputMode::StreamReplace;
    let client = LlmClient::new(cfg.llm.clone());
    let rime = Arc::new(RimePinyinEngine::new(
        &default_rime_ice_dir(),
        &std::env::temp_dir().join("zeta-long-pinyin"),
        "rime_ice",
    )?);
    let lex = Arc::new(EnglishLexicon::new_builtin());
    let memory = Arc::new(MemoryStore::open_in_memory()?);
    for (kind, keys, want) in cases() {
        let mut engine =
            ZetaEngine::new_with_lexicon(cfg.clone(), rime.clone(), lex.clone(), memory.clone());
        engine.set_window(WindowInfo {
            app_class: "obsidian".into(),
            app_title: "note".into(),
        });
        let mut us = Vec::new();
        let mut last = None;
        let mut triggers = 0;
        for ch in keys.chars() {
            let event = KeyEvent::from_char(ch);
            let start = Instant::now();
            let action = engine.process_key(&event, None);
            us.push(start.elapsed().as_micros());
            last = match action {
                EngineAction::PassThrough { llm_trigger, .. }
                | EngineAction::UpdatePreedit { llm_trigger, .. } => llm_trigger,
                _ => None,
            };
            triggers += usize::from(last.is_some());
        }
        let options: Vec<_> = engine.candidates().iter().map(|c| c.text.clone()).collect();
        let rank = options.iter().position(|c| c == want).map(|i| i + 1);
        let mut ai_us = None;
        let mut error = None;
        if ai && let Some(t) = &last {
            let start = Instant::now();
            match client.infer(t, None, None).await {
                Ok(out) => {
                    engine.apply_llm_result(out.revision, out.text, false);
                }
                Err(e) => error = Some(e.to_string()),
            }
            ai_us = Some(start.elapsed().as_micros());
        }
        let top = engine
            .candidates()
            .first()
            .map(|c| c.text.as_str())
            .unwrap_or(&keys);
        println!(
            "{}",
            json!({"kind":kind,"keys":keys,"want":want,"rank":rank,"top":top,"options":options,"us":us,"triggers":triggers,"trigger":last.is_some(),"ai_us":ai_us,"error":error})
        );
    }
    Ok(())
}
