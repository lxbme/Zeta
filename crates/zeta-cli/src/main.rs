use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use zeta_core::{
    EngineAction, InputMode, KeyEvent, KeyModifiers, LlmStrategy, LlmTrigger, MemoryStore,
    MockPinyinEngine, PinyinEngine, WindowInfo, ZetaConfig, ZetaEngine, keysym,
};
use zeta_llm::LlmClient;
use zeta_rime::RimePinyinEngine;

#[derive(Parser, Debug)]
#[command(name = "zeta-cli", about = "Zeta interactive sandbox and benchmark CLI")]
struct Cli {
    /// Optional config.toml path
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// Use mock pinyin engine instead of librime
    #[arg(long)]
    mock_pinyin: bool,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Interactive typing sandbox to test L0/L1/L2, Undo&Flip, and scenarios
    Sandbox {
        #[arg(long, default_value = "code")]
        app_class: String,
        #[arg(long, default_value = "main.py - Visual Studio Code")]
        app_title: String,
        /// Enable English-default Stream-and-Replace mode
        #[arg(long)]
        stream: bool,
    },
    /// Run automated accuracy & latency benchmark suite
    Bench {
        /// Path to benchmark JSON file
        #[arg(short, long, default_value = "benchmarks/cases.json")]
        file: PathBuf,
        /// Optional LLM profile name from config (e.g. local_llamacpp, remote_ollama, openrouter)
        #[arg(long)]
        llm_profile: Option<String>,
        /// Compare both Rerank and Rewrite strategies when LLM is enabled
        #[arg(long)]
        compare_strategies: bool,
        /// Force Stream-and-Replace input mode during benchmark
        #[arg(long)]
        stream: bool,
    },
    /// Inspect or clean local SQLite correction memory
    Memory {
        #[command(subcommand)]
        action: MemoryCmd,
    },
    /// Ping running zeta-daemon over Unix socket
    Ping {
        #[arg(short, long)]
        socket: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
enum MemoryCmd {
    /// List recent learned correction entries
    List {
        #[arg(short, long, default_value_t = 30)]
        limit: usize,
    },
    /// Forget all entries for a raw input key
    Forget { raw: String },
    /// Clear the entire correction memory table
    Clear,
}

#[derive(Debug, Deserialize)]
struct BenchCase {
    name: String,
    app_class: String,
    app_title: String,
    /// Raw simulated keystroke stream. Supports special tokens: `<ENTER>`, `<TAB>`, `<ALT+BS>`, `<BS>`
    keystrokes: String,
    expected: String,
    #[serde(default)]
    category: String,
}

fn build_pinyin(config: &ZetaConfig, force_mock: bool) -> Arc<dyn PinyinEngine> {
    if force_mock {
        return Arc::new(MockPinyinEngine::default());
    }
    // Use a separate user dir for CLI benchmarks/sandbox so it never contends with a live zeta-daemon's Rime LevelDB lock.
    let user_dir = std::env::temp_dir().join("zeta-cli-rime-user");
    match RimePinyinEngine::new(
        &config.general.rime_shared_data_dir,
        &user_dir,
        &config.general.rime_schema,
    ) {
        Ok(r) => Arc::new(r),
        Err(e) => {
            eprintln!("[warn] librime init failed ({e}); using mock pinyin engine");
            Arc::new(MockPinyinEngine::default())
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let config = ZetaConfig::load_or_default(cli.config.as_deref())?;

    match cli.command {
        Commands::Ping { socket } => cmd_ping(&config, socket).await,
        Commands::Memory { action } => cmd_memory(&config, action),
        Commands::Sandbox {
            app_class,
            app_title,
            stream,
        } => {
            let mut cfg = config;
            if stream {
                cfg.general.input_mode = InputMode::StreamReplace;
            }
            cmd_sandbox(cfg, cli.mock_pinyin, app_class, app_title).await
        }
        Commands::Bench {
            file,
            llm_profile,
            compare_strategies,
            stream,
        } => {
            let mut cfg = config;
            if stream {
                cfg.general.input_mode = InputMode::StreamReplace;
            }
            cmd_bench(cfg, cli.mock_pinyin, file, llm_profile, compare_strategies).await
        }
    }
}

fn cmd_memory(config: &ZetaConfig, action: MemoryCmd) -> Result<()> {
    let db_path = config.resolved_memory_db_path();
    let store = MemoryStore::open(&db_path)?;
    match action {
        MemoryCmd::List { limit } => {
            let entries = store.list_entries(limit)?;
            if entries.is_empty() {
                println!("Memory DB ({}) is empty.", db_path.display());
            } else {
                println!("Memory DB: {}", db_path.display());
                for e in entries {
                    println!(
                        "  [{}/{}] {:?} -> {:?} ({:?}, count={})",
                        e.app_category,
                        e.sub_mode,
                        e.raw_input,
                        e.preferred_text,
                        e.preferred_lang,
                        e.count
                    );
                }
            }
        }
        MemoryCmd::Forget { raw } => {
            let n = store.forget(&raw)?;
            println!("Deleted {n} memory entry(s) for {:?}.", raw);
        }
        MemoryCmd::Clear => {
            let n = store.clear_all()?;
            println!("Cleared {n} memory entry(s) from {}.", db_path.display());
        }
    }
    Ok(())
}

async fn cmd_ping(config: &ZetaConfig, socket: Option<PathBuf>) -> Result<()> {
    let path = socket.unwrap_or_else(|| config.resolved_socket_path());
    let stream = UnixStream::connect(&path)
        .await
        .with_context(|| format!("connecting to zeta-daemon at {}", path.display()))?;
    let (reader, mut writer) = stream.into_split();
    writer.write_all(b"{\"op\":\"status\"}\n").await?;
    writer.flush().await?;
    let mut line = String::new();
    let mut br = BufReader::new(reader);
    br.read_line(&mut line).await?;
    println!("{}", line.trim());
    Ok(())
}

async fn cmd_sandbox(
    config: ZetaConfig,
    mock_pinyin: bool,
    app_class: String,
    app_title: String,
) -> Result<()> {
    let pinyin = build_pinyin(&config, mock_pinyin);
    let memory = Arc::new(MemoryStore::open_in_memory()?);
    let llm = LlmClient::new(config.llm.clone());
    let mut engine = ZetaEngine::new(config, pinyin.clone(), memory);
    engine.set_window(WindowInfo {
        app_class,
        app_title,
    });

    println!("Zeta Interactive Sandbox (pinyin={})", pinyin.name());
    println!("Commands:");
    println!("  :app <class> <title...>   Switch active window");
    println!("  :undo                     Trigger Alt+Backspace (Undo & Flip)");
    println!("  :reset                    Clear buffer");
    println!("  :quit                     Exit");
    println!("Type any line (supports <ALT+BS>, <TAB>, <ENTER>, <BS>) and press Enter to simulate:");

    let mut buffer = String::new();
    let stdin = io::stdin();
    loop {
        print!(
            "\n[{} | {}] > ",
            engine.ctx.sub_mode.badge(),
            engine.ctx.window.app_class
        );
        io::stdout().flush()?;
        let mut line = String::new();
        if stdin.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == ":quit" || trimmed == ":q" {
            break;
        }
        if trimmed == ":reset" {
            buffer.clear();
            engine.reset();
            engine.ctx.line_buf.reset_all();
            println!("(buffer cleared)");
            continue;
        }
        if trimmed == ":undo" {
            let ev = KeyEvent::special(
                keysym::BACKSPACE,
                KeyModifiers {
                    alt: true,
                    ..Default::default()
                },
            );
            apply_event_to_buffer(&mut engine, &ev, None, &mut buffer, None, None).await;
            println!("Output: {buffer}");
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix(":app ") {
            let mut parts = rest.splitn(2, ' ');
            let cls = parts.next().unwrap_or_default().to_string();
            let title = parts.next().unwrap_or_default().to_string();
            engine.set_window(WindowInfo {
                app_class: cls,
                app_title: title,
            });
            buffer.clear();
            println!(
                "Switched -> category={:?}, sub_mode={:?}",
                engine.ctx.app_category, engine.ctx.sub_mode
            );
            continue;
        }

        let llm_opt = if llm.is_enabled() { Some(&llm) } else { None };
        let tokens = tokenize_keystrokes(trimmed);
        for tok in tokens {
            apply_event_to_buffer(&mut engine, &tok.event, tok.raw_char, &mut buffer, llm_opt, None)
                .await;
        }
        // Flush any remaining preedit preview
        if !engine.preedit().is_empty() {
            println!("Preedit: {} | Candidates:", engine.preedit());
            for (i, c) in engine.candidates().iter().enumerate() {
                println!(
                    "  {}. {} [{:?}/{:?} score={:.2}]",
                    i + 1,
                    c.text,
                    c.lang,
                    c.source,
                    c.score
                );
            }
        }
        println!("Output: {buffer}");
    }
    Ok(())
}

async fn cmd_bench(
    mut config: ZetaConfig,
    mock_pinyin: bool,
    file: PathBuf,
    llm_profile: Option<String>,
    compare_strategies: bool,
) -> Result<()> {
    let raw = std::fs::read_to_string(&file)
        .with_context(|| format!("reading benchmark cases from {}", file.display()))?;
    let cases: Vec<BenchCase> = serde_json::from_str(&raw)?;
    let pinyin = build_pinyin(&config, mock_pinyin);

    if let Some(ref prof) = llm_profile {
        config.llm.active_profile = prof.clone();
    }

    let strategies: Vec<(String, Option<LlmStrategy>)> = if llm_profile.is_some() {
        if compare_strategies {
            vec![
                ("L0+L1 (Offline)".into(), None),
                (
                    format!("L0+L1+L2 Rerank ({})", config.llm.active_profile),
                    Some(LlmStrategy::Rerank),
                ),
                (
                    format!("L0+L1+L2 Rewrite ({})", config.llm.active_profile),
                    Some(LlmStrategy::Rewrite),
                ),
            ]
        } else {
            vec![(
                format!(
                    "L0+L1+L2 {:?} ({})",
                    config.llm.strategy, config.llm.active_profile
                ),
                Some(config.llm.strategy),
            )]
        }
    } else {
        vec![("L0+L1 (Standalone)".into(), None)]
    };

    println!(
        "=== Zeta Benchmark Suite ({} cases, pinyin={}) ===\n",
        cases.len(),
        pinyin.name()
    );

    for (label, strat) in strategies {
        println!("--- Strategy: {label} ---");
        let llm = LlmClient::new(config.llm.clone());
        // Warm up model in VRAM before measuring latency
        if let Some(s) = strat {
            let warmup_trigger = LlmTrigger {
                revision: 0,
                prefix_context: "hello ".into(),
                raw_input: "he".into(),
                app_class: "firefox".into(),
                app_category: zeta_core::AppCategory::ChatWriting,
                sub_mode: zeta_core::SubMode::BilingualAuto,
                candidates: vec![
                    zeta_core::Candidate {
                        text: "和".into(),
                        raw_input: "he".into(),
                        lang: zeta_core::CandidateLang::Chinese,
                        score: 0.9,
                        source: zeta_core::CandidateSource::Rime,
                        comment: None,
                    },
                    zeta_core::Candidate {
                        text: "he".into(),
                        raw_input: "he".into(),
                        lang: zeta_core::CandidateLang::English,
                        score: 0.8,
                        source: zeta_core::CandidateSource::EnglishLexicon,
                        comment: None,
                    },
                ],
            };
            let _ = llm.infer(&warmup_trigger, Some(s), None).await;
        }
        let mut passed = 0usize;
        let mut pass_through_us: Vec<u128> = Vec::new();
        let mut compose_us: Vec<u128> = Vec::new();
        let mut llm_latencies_ms: Vec<u64> = Vec::new();
        let mut llm_errors = 0usize;

        for case in &cases {
            let memory = Arc::new(MemoryStore::open_in_memory()?);
            let mut case_cfg = config.clone();
            if strat.is_none() {
                case_cfg.llm.active_profile = "disabled".into();
            }
            let mut engine = ZetaEngine::new(case_cfg, pinyin.clone(), memory);
            engine.set_window(WindowInfo {
                app_class: case.app_class.clone(),
                app_title: case.app_title.clone(),
            });

            let mut output = String::new();
            let mut pending_trigger: Option<LlmTrigger> = None;
            let tokens = tokenize_keystrokes(&case.keystrokes);
            for tok in tokens {
                // Simulate debounced L2 firing once right before commit (Space / punctuation)
                let is_commit_boundary = tok.event.keyval == keysym::SPACE
                    || tok
                        .raw_char
                        .is_some_and(|c| c.is_ascii_punctuation() && !matches!(c, '\'' | '_' | '-'));

                if is_commit_boundary && !engine.active_raw().is_empty() {
                    if let Some(s) = strat {
                        let maybe_trig = pending_trigger.take().or_else(|| {
                            // In Rewrite mode, also test non-split long preedits (e.g. `chakanlogrizhi`)
                            if s == LlmStrategy::Rewrite && engine.active_raw().len() >= 4 {
                                Some(LlmTrigger {
                                    revision: engine.revision(),
                                    prefix_context: engine
                                        .ctx
                                        .line_buf
                                        .prefix_context(config.llm.max_context_chars),
                                    raw_input: engine.active_raw().to_string(),
                                    app_class: engine.ctx.window.app_class.clone(),
                                    app_category: engine.ctx.app_category,
                                    sub_mode: engine.ctx.sub_mode,
                                    candidates: engine.candidates().to_vec(),
                                })
                            } else {
                                None
                            }
                        });
                        if let Some(trigger) = maybe_trig {
                            match llm.infer(&trigger, Some(s), None).await {
                                Ok(outcome) => {
                                    llm_latencies_ms.push(outcome.latency_ms);
                                    let _ = engine.apply_llm_result(
                                        outcome.revision,
                                        outcome.text,
                                        outcome.strategy == LlmStrategy::Rewrite,
                                    );
                                }
                                Err(_) => {
                                    llm_errors += 1;
                                }
                            }
                        }
                    }
                }

                let t0 = Instant::now();
                let action = engine.process_key(&tok.event, None);
                let elapsed_us = t0.elapsed().as_micros();

                match action {
                    EngineAction::PassThrough { llm_trigger, .. } => {
                        pending_trigger = llm_trigger;
                        pass_through_us.push(elapsed_us);
                        if tok.event.keyval == keysym::BACKSPACE {
                            output.pop();
                        } else if tok.event.keyval == keysym::RETURN {
                            output.push('\n');
                        } else if let Some(ch) = tok.raw_char {
                            output.push(ch);
                        }
                    }
                    EngineAction::Commit {
                        text,
                        delete_before_chars,
                        ..
                    } => {
                        pending_trigger = None;
                        compose_us.push(elapsed_us);
                        for _ in 0..delete_before_chars {
                            output.pop();
                        }
                        output.push_str(&text);
                    }
                    EngineAction::UpdatePreedit { llm_trigger, .. } => {
                        compose_us.push(elapsed_us);
                        pending_trigger = llm_trigger;
                    }
                }
            }

            let ok = output == case.expected;
            if ok {
                passed += 1;
            }
            println!(
                "  [{}] {} ({})\n      got:      {:?}\n      expected: {:?}",
                if ok { "PASS" } else { "FAIL" },
                case.name,
                case.category,
                output,
                case.expected
            );
        }

        let acc = (passed as f64 / cases.len().max(1) as f64) * 100.0;
        println!(
            "\nSummary [{label}]: {passed}/{} passed ({acc:.1}%)",
            cases.len()
        );
        if !pass_through_us.is_empty() {
            println!(
                "  L0 PassThrough latency: P50={}µs, P99={}µs",
                percentile_u128(&mut pass_through_us, 50),
                percentile_u128(&mut pass_through_us, 99)
            );
        }
        if !compose_us.is_empty() {
            println!(
                "  L1 Hybrid sync latency: P50={}µs, P99={}µs",
                percentile_u128(&mut compose_us, 50),
                percentile_u128(&mut compose_us, 99)
            );
        }
        if !llm_latencies_ms.is_empty() || llm_errors > 0 {
            let p50 = if llm_latencies_ms.is_empty() {
                0
            } else {
                percentile_u64(&mut llm_latencies_ms, 50)
            };
            let p99 = if llm_latencies_ms.is_empty() {
                0
            } else {
                percentile_u64(&mut llm_latencies_ms, 99)
            };
            println!(
                "  L2 LLM async latency:   P50={}ms, P99={}ms (calls={}, errs={})",
                p50,
                p99,
                llm_latencies_ms.len(),
                llm_errors
            );
        }
        println!();
    }

    Ok(())
}

async fn apply_event_to_buffer(
    engine: &mut ZetaEngine,
    ev: &KeyEvent,
    raw_char: Option<char>,
    output: &mut String,
    llm: Option<&LlmClient>,
    strategy: Option<LlmStrategy>,
) {
    match engine.process_key(ev, None) {
        EngineAction::PassThrough { .. } => {
            if ev.keyval == keysym::BACKSPACE {
                output.pop();
            } else if ev.keyval == keysym::RETURN {
                output.push('\n');
            } else if let Some(ch) = raw_char {
                output.push(ch);
            }
        }
        EngineAction::Commit {
            text,
            delete_before_chars,
            ..
        } => {
            for _ in 0..delete_before_chars {
                output.pop();
            }
            output.push_str(&text);
        }
        EngineAction::UpdatePreedit { llm_trigger, .. } => {
            if let (Some(trigger), Some(client)) = (llm_trigger, llm) {
                if let Ok(outcome) = client.infer(&trigger, strategy, None).await {
                    let _ = engine.apply_llm_result(
                        outcome.revision,
                        outcome.text,
                        outcome.strategy == LlmStrategy::Rewrite,
                    );
                }
            }
        }
    }
}

struct SimToken {
    event: KeyEvent,
    raw_char: Option<char>,
}

fn tokenize_keystrokes(input: &str) -> Vec<SimToken> {
    let mut out = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<' {
            if let Some(close_rel) = chars[i..].iter().position(|&c| c == '>') {
                let tag: String = chars[i + 1..i + close_rel].iter().collect();
                let maybe = match tag.as_str() {
                    "ENTER" => Some(SimToken {
                        event: KeyEvent::special(keysym::RETURN, KeyModifiers::none()),
                        raw_char: Some('\n'),
                    }),
                    "TAB" => Some(SimToken {
                        event: KeyEvent::special(keysym::TAB, KeyModifiers::none()),
                        raw_char: None,
                    }),
                    "BS" => Some(SimToken {
                        event: KeyEvent::special(keysym::BACKSPACE, KeyModifiers::none()),
                        raw_char: None,
                    }),
                    "ALT+BS" => Some(SimToken {
                        event: KeyEvent::special(
                            keysym::BACKSPACE,
                            KeyModifiers {
                                alt: true,
                                ..Default::default()
                            },
                        ),
                        raw_char: None,
                    }),
                    "ESC" => Some(SimToken {
                        event: KeyEvent::special(keysym::ESCAPE, KeyModifiers::none()),
                        raw_char: None,
                    }),
                    _ => None,
                };
                if let Some(tok) = maybe {
                    out.push(tok);
                    i += close_rel + 1;
                    continue;
                }
            }
        }

        let ch = chars[i];
        let event = if ch == ' ' {
            KeyEvent::special(keysym::SPACE, KeyModifiers::none())
        } else if ch == '\n' {
            KeyEvent::special(keysym::RETURN, KeyModifiers::none())
        } else {
            KeyEvent::from_char(ch)
        };
        out.push(SimToken {
            event,
            raw_char: Some(ch),
        });
        i += 1;
    }
    out
}

fn percentile_u128(data: &mut [u128], pct: usize) -> u128 {
    data.sort_unstable();
    let idx = ((data.len().saturating_sub(1)) * pct) / 100;
    data[idx]
}

fn percentile_u64(data: &mut [u64], pct: usize) -> u64 {
    data.sort_unstable();
    let idx = ((data.len().saturating_sub(1)) * pct) / 100;
    data[idx]
}
