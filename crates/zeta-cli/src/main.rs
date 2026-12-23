mod init;

use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde::Deserialize;
use zeta_core::{
    DownloadMirror, EngineAction, InputMode, KeyEvent, KeyModifiers, LlmStrategy, LlmTrigger,
    MemoryStore, MockPinyinEngine, PinyinEngine, SemanticApplyMode, ThemeConfig, WindowInfo,
    ZetaConfig, ZetaEngine, keysym,
};
use zeta_llm::LlmClient;
use zeta_protocol::{PersonalCommand, PersonalKey, PersonalLanguage, PersonalResult};
use zeta_protocol::ipc::async_roundtrip;
use zeta_protocol::{
    AssetInstallKind, AssetTaskProgressDto, CheckSeverity, DaemonRequest, DaemonResponse, DoctorCheck,
    DoctorReport, LocalBackendMode,
    PROTOCOL_VERSION, RuntimeBackend, RuntimeConfigPatch,
};
#[cfg(feature = "rime")]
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
    /// Manage the local personal dictionary through the running daemon.
    Personal {
        #[arg(long, global = true)]
        socket: Option<PathBuf>,
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: PersonalCmd,
    },
    /// Inspect or clean local SQLite correction memory
    Memory {
        #[command(subcommand)]
        action: MemoryCmd,
    },
    /// Ping running zeta-daemon and show live runtime status
    Ping {
        #[arg(short, long)]
        socket: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Show live telemetry metrics, latency P50/P99, semantic adoption rate, and cloud budget
    Stats {
        #[arg(short, long)]
        socket: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        /// Reset accumulated counters
        #[arg(long)]
        reset: bool,
    },
    /// Run full system & daemon health diagnostics (shared schema with future GUI)
    Doctor {
        #[arg(short, long)]
        socket: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Atomically hot-reload config.toml and user_words.txt without restarting zeta-daemon
    Reload {
        #[arg(short, long)]
        socket: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Switch active input mode live (`stream` or `popup`)
    Mode {
        #[arg(value_enum)]
        target: ModeArg,
        /// Also persist the change back to config.toml
        #[arg(long)]
        persist: bool,
        #[arg(short, long)]
        socket: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Switch async semantic verifier live (`suggest`, `auto`, or `off`)
    Semantic {
        #[arg(value_enum)]
        target: SemanticArg,
        /// Also persist the change back to config.toml
        #[arg(long)]
        persist: bool,
        #[arg(short, long)]
        socket: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Bootstrap or verify local Zeta configuration and Rime/Wayland assets
    Init {
        /// Check only without creating missing files
        #[arg(long)]
        check: bool,
        /// Ask running zeta-daemon to fetch rime-ice + wanxiang dictionary bundle
        #[arg(long)]
        fetch_dict: bool,
        /// Skip wanxiang N-gram when using --fetch-dict
        #[arg(long)]
        no_wanxiang: bool,
        #[arg(short, long)]
        socket: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Manage self-hosted GGUF models (`llama-server` sidecar) and external Ollama backends
    Models {
        #[command(subcommand)]
        action: ModelsCmd,
    },
    /// Inspect or switch floating capsule theme presets (`~/.config/zeta/theme.toml`)
    Theme {
        #[command(subcommand)]
        action: ThemeCmd,
    },
}

#[derive(Subcommand, Debug)]
enum ModelsCmd {
    /// Show catalog models, installed files, sidecar status, and active backend
    List {
        #[arg(short, long)]
        socket: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Start background GGUF model download via hf-mirror or HuggingFace
    Download {
        /// Model ID (e.g. qwen3-1.7b-q4, qwen3-0.6b-q4, qwen2.5-0.5b-q4)
        model_id: String,
        /// Use official huggingface.co instead of hf-mirror.com
        #[arg(long)]
        official_hf: bool,
        #[arg(short, long)]
        socket: Option<PathBuf>,
    },
    /// Switch local fast backend (`managed`, `ollama`, or `off`)
    Use {
        #[arg(value_enum)]
        backend: BackendArg,
        /// Model ID when using `managed`, or profile name when using `ollama`
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        persist: bool,
        #[arg(short, long)]
        socket: Option<PathBuf>,
    },
    /// Download and install prebuilt llama.cpp (`llama-server` + shared libs) via zeta-daemon
    InstallRuntime {
        #[arg(value_enum, long, default_value = "auto")]
        backend: RuntimeBackendArg,
        #[arg(short, long)]
        socket: Option<PathBuf>,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum RuntimeBackendArg {
    Auto,
    Vulkan,
    Cpu,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum BackendArg {
    Managed,
    Ollama,
    Off,
}

#[derive(Subcommand, Debug)]
enum ThemeCmd {
    /// Show current theme.toml settings
    Show {
        #[arg(long)]
        json: bool,
    },
    /// Apply a built-in preset (`catppuccin-mocha`, `catppuccin-latte`, `tokyo-night`, `minimal-light`)
    Preset {
        name: String,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum ModeArg {
    Stream,
    Popup,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum SemanticArg {
    Suggest,
    Auto,
    Off,
}

#[derive(Subcommand, Debug)]
enum MemoryCmd {
    /// List recent learned correction entries
    List {
        #[arg(short, long, default_value_t = 30)]
        limit: usize,
        #[arg(long)]
        json: bool,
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
    #[cfg(feature = "rime")]
    {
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
    #[cfg(not(feature = "rime"))]
    {
        let _ = config;
        eprintln!("[warn] built without `rime` feature; using mock pinyin engine");
        Arc::new(MockPinyinEngine::default())
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let config = ZetaConfig::load_or_default(cli.config.as_deref())?;

    match cli.command {
        Commands::Ping { socket, json } => cmd_ping(&config, socket, json).await,
        Commands::Stats {
            socket,
            json,
            reset,
        } => cmd_stats(&config, socket, json, reset).await,
        Commands::Doctor { socket, json } => cmd_doctor(&config, socket, json).await,
        Commands::Reload { socket, json } => cmd_reload(&config, socket, json).await,
        Commands::Mode {
            target,
            persist,
            socket,
            json,
        } => {
            let input_mode = match target {
                ModeArg::Stream => InputMode::StreamReplace,
                ModeArg::Popup => InputMode::PreeditPopup,
            };
            cmd_update_runtime(
                &config,
                socket,
                RuntimeConfigPatch {
                    input_mode: Some(input_mode),
                    ..Default::default()
                },
                persist,
                json,
            )
            .await
        }
        Commands::Semantic {
            target,
            persist,
            socket,
            json,
        } => {
            let patch = match target {
                SemanticArg::Suggest => RuntimeConfigPatch {
                    semantic_enabled: Some(true),
                    semantic_apply_mode: Some(SemanticApplyMode::Suggest),
                    ..Default::default()
                },
                SemanticArg::Auto => RuntimeConfigPatch {
                    semantic_enabled: Some(true),
                    semantic_apply_mode: Some(SemanticApplyMode::AutoApply),
                    ..Default::default()
                },
                SemanticArg::Off => RuntimeConfigPatch {
                    semantic_enabled: Some(false),
                    ..Default::default()
                },
            };
            cmd_update_runtime(&config, socket, patch, persist, json).await
        }
        Commands::Init {
            check,
            fetch_dict,
            no_wanxiang,
            socket,
            json,
        } => cmd_init(&config, cli.config, check, fetch_dict, !no_wanxiang, socket, json).await,
        Commands::Models { action } => cmd_models(&config, action).await,
        Commands::Theme { action } => cmd_theme(&config, action).await,
        Commands::Personal {
            socket,
            json,
            action,
        } => cmd_personal(&config, socket, json, action).await,
        Commands::Memory { action } => cmd_memory(&config, action).await,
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

async fn send_daemon_request(
    config: &ZetaConfig,
    socket: Option<PathBuf>,
    req: &DaemonRequest,
) -> Result<DaemonResponse> {
    let path = socket.unwrap_or_else(|| config.resolved_socket_path());
    async_roundtrip(&path, req)
        .await
        .with_context(|| format!("communicating with zeta-daemon at {}", path.display()))
}

#[derive(Subcommand, Debug)]
enum PersonalCmd {
    /// List a page. Use the returned cursor to continue.
    List {
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Retain a word without changing its usage counts.
    Collect(DictionaryWord),
    /// Remove only the specified language, reading and word, including its links.
    Forget(DictionaryWord),
    /// Clear all personal entries and links. Leaves legacy data and user_words.txt intact.
    Clear,
    /// Suspend learning from confirmed Tab picks for this daemon. Manual collection remains enabled.
    Pause,
    /// Resume learning from confirmed Tab picks.
    Resume,
    /// Inspect local storage. Retry failed writes without repeating a mutation.
    Status {
        #[arg(long)]
        retry_save: bool,
    },
}

#[derive(clap::Args, Debug)]
struct DictionaryWord {
    /// Surface text.
    text: String,
    /// Complete syllables separated by spaces or apostrophes, e.g. "ni hao".
    reading: String,
    #[arg(long, default_value = "chinese", value_parser = ["chinese", "english"])]
    lang: String,
}

impl DictionaryWord {
    fn key(self) -> PersonalKey {
        PersonalKey {
            lang: if self.lang == "english" {
                PersonalLanguage::English
            } else {
                PersonalLanguage::Chinese
            },
            text: self.text,
            reading: self
                .reading
                .split_whitespace()
                .flat_map(|part| part.split('\''))
                .map(str::to_owned)
                .collect(),
        }
    }
}

async fn cmd_personal(
    config: &ZetaConfig,
    socket: Option<PathBuf>,
    json: bool,
    action: PersonalCmd,
) -> Result<()> {
    let command = match action {
        PersonalCmd::List { limit, cursor } => PersonalCommand::List { limit, cursor },
        PersonalCmd::Collect(word) => PersonalCommand::Collect {
            key: word.key(),
        },
        PersonalCmd::Forget(word) => PersonalCommand::Forget { key: word.key() },
        PersonalCmd::Clear => PersonalCommand::Clear,
        PersonalCmd::Pause => PersonalCommand::Pause { paused: true },
        PersonalCmd::Resume => PersonalCommand::Pause { paused: false },
        PersonalCmd::Status { retry_save } => PersonalCommand::Status { retry_save },
    };
    let DaemonResponse::Personal(reply) =
        send_daemon_request(config, socket, &DaemonRequest::Personal { command })
            .await
            .map_err(|_| {
                anyhow::anyhow!("personal request failed, check daemon and status before retrying")
            })?
    else {
        bail!("personal commands require a compatible daemon");
    };
    if json {
        println!("{}", serde_json::to_string(&reply)?);
    } else {
        for e in &reply.entries {
            println!(
                "{}\t{}\t{:?}\texplicit={} ordinary={} retained={}",
                e.key.text,
                e.key.reading.join(" "),
                e.key.lang,
                e.explicit,
                e.ordinary,
                e.retained
            );
        }
        if let Some(next) = &reply.next {
            println!("Next cursor: {next}");
        }
        if let Some(s) = &reply.status {
            println!(
                "{:?} | paused={} visible={} saved={} pending={} read_only={} save_error={} tab_enabled={} rime_active={} rime_skipped={}",
                reply.result,
                s.paused,
                s.visible,
                s.saved,
                s.pending_writes,
                s.read_only,
                s.save_error,
                s.tab_enabled,
                s.rime_active,
                s.rime_skipped
            );
        }
    }
    match reply.result {
        PersonalResult::Ok | PersonalResult::Saved | PersonalResult::AlreadyRetained => Ok(()),
        PersonalResult::Pending => bail!("effective, save pending"),
        PersonalResult::Unsaved => bail!("effective but unsaved, use personal status --retry-save"),
        PersonalResult::Stale => bail!("stale snapshot, refresh the list"),
        PersonalResult::Invalid => bail!("invalid word, reading or page size (1–200)"),
        PersonalResult::Rejected => bail!("changes rejected, check personal status"),
        PersonalResult::Unavailable => bail!("local personal storage unavailable"),
    }
}

// Keep legacy correction management independent of the personal dictionary.
// Only fall back to direct SQLite access when no daemon is listening.
async fn delete_memory(config: &ZetaConfig, store: &MemoryStore, raw: Option<&str>) -> Result<usize> {
    let request = match raw {
        Some(raw) => DaemonRequest::ForgetMemory { raw: raw.into() },
        None => DaemonRequest::ClearMemory,
    };
    match async_roundtrip(&config.resolved_socket_path(), &request).await {
        Ok(DaemonResponse::MemoryModified { deleted }) => Ok(deleted),
        Ok(DaemonResponse::Error { message }) => bail!("{message}"),
        Ok(_) => bail!("unexpected response to memory deletion"),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound) => {
            match raw { Some(raw) => store.forget(raw), None => store.clear_all() }
        }
        Err(e) => Err(e.into()),
    }
}

async fn cmd_memory(config: &ZetaConfig, action: MemoryCmd) -> Result<()> {
    let db_path = config.resolved_memory_db_path();
    let store = MemoryStore::open(&db_path)?;
    match action {
        MemoryCmd::List { limit, json } => {
            if let Ok(DaemonResponse::MemoryList { entries }) =
                send_daemon_request(config, None, &DaemonRequest::ListMemory { limit }).await
            {
                if json {
                    println!("{}", serde_json::to_string_pretty(&entries)?);
                    return Ok(());
                }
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
                return Ok(());
            }
            let entries = store.list_entries(limit)?;
            if json {
                let dtos: Vec<_> = entries
                    .into_iter()
                    .map(|e| zeta_protocol::MemoryEntryDto {
                        app_category: e.app_category,
                        sub_mode: e.sub_mode,
                        raw_input: e.raw_input,
                        preferred_text: e.preferred_text,
                        preferred_lang: e.preferred_lang,
                        count: e.count,
                        updated_at: e.updated_at,
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&dtos)?);
                return Ok(());
            }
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
            let n = delete_memory(config, &store, Some(&raw)).await?;
            println!("Deleted {n} memory entry(s) for {:?}.", raw);
        }
        MemoryCmd::Clear => {
            let n = delete_memory(config, &store, None).await?;
            println!("Cleared {n} memory entry(s) from {}.", db_path.display());
        }
    }
    Ok(())
}

async fn cmd_ping(config: &ZetaConfig, socket: Option<PathBuf>, json: bool) -> Result<()> {
    let resp = send_daemon_request(config, socket, &DaemonRequest::Status).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&resp)?);
        return Ok(());
    }
    match resp {
        DaemonResponse::Status {
            protocol_version,
            active_sessions,
            window_tracker,
            hyprland_class,
            pinyin_engine,
            llm_profile,
            input_mode,
            semantic_enabled,
            semantic_apply_mode,
            cloud_budget_tripped,
            last_reload_error,
            ..
        } => {
            println!("Zeta Daemon Online (protocol v{protocol_version})");
            println!("  Mode:     {input_mode:?} | Pinyin: {pinyin_engine} | Tracker: {window_tracker}");
            println!("  L2 Fast:  {llm_profile} | Semantic: enabled={semantic_enabled} ({semantic_apply_mode:?})");
            println!("  Sessions: {active_sessions} | Active Window: '{hyprland_class}'");
            if cloud_budget_tripped {
                println!("  [WARN]    Cloud daily budget guardrail tripped");
            }
            if let Some(err) = last_reload_error {
                println!("  [WARN]    Last config reload error: {err}");
            }
        }
        other => println!("{}", serde_json::to_string_pretty(&other)?),
    }
    Ok(())
}

async fn cmd_stats(
    config: &ZetaConfig,
    socket: Option<PathBuf>,
    json: bool,
    reset: bool,
) -> Result<()> {
    if reset {
        let resp = send_daemon_request(config, socket.clone(), &DaemonRequest::ResetStats).await?;
        if json {
            println!("{}", serde_json::to_string_pretty(&resp)?);
        } else {
            println!("Telemetry counters reset.");
        }
        return Ok(());
    }
    let resp = send_daemon_request(config, socket, &DaemonRequest::GetStats).await?;
    let DaemonResponse::Stats { stats } = resp else {
        bail!("unexpected daemon response: {resp:?}");
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&stats)?);
        return Ok(());
    }
    let accept_denom = stats.semantic_accepts + stats.semantic_ignores;
    let accept_rate = if accept_denom > 0 {
        (stats.semantic_accepts as f64 / accept_denom as f64) * 100.0
    } else {
        0.0
    };
    println!("=== Zeta Telemetry Dashboard (day={}, uptime={}s) ===", stats.day_key, stats.uptime_secs);
    println!(
        "  Keystrokes:  total={} | L0={} | L1={} (P50={}µs, P99={}µs)",
        stats.total_keystrokes,
        stats.l0_passthrough,
        stats.l1_sync_evals,
        stats.l1_latency_p50_us,
        stats.l1_latency_p99_us
    );
    println!(
        "  Actions:     stream_replace={} | tab_picks={} | undo_flips={}",
        stats.stream_replaces, stats.tab_picks, stats.undo_flips
    );
    println!(
        "  L2 Local:    requests={} | errors={} | latency P50={}ms, P99={}ms",
        stats.l2_requests, stats.l2_errors, stats.l2_latency_p50_ms, stats.l2_latency_p99_ms
    );
    println!(
        "  Semantic:    triggers={} | suggestions={} | accepts={} ({:.1}%) | auto_apply={} | ignores={} | undos={} | errors={} | P50={}ms, P99={}ms",
        stats.semantic_triggers,
        stats.semantic_suggestions,
        stats.semantic_accepts,
        accept_rate,
        stats.semantic_auto_applies,
        stats.semantic_ignores,
        stats.semantic_undos,
        stats.semantic_errors,
        stats.semantic_latency_p50_ms,
        stats.semantic_latency_p99_ms
    );
    println!(
        "  Privacy:     password_bypass={} | app_blocks={} | secret_blocks={}",
        stats.privacy_password_blocks, stats.privacy_app_blocks, stats.privacy_secret_blocks
    );
    println!(
        "  Cloud Daily: req={}/{} | tokens={}+{} | est_cost=${:.4}/${:.2} | tripped={}",
        stats.cloud_daily_requests,
        stats.daily_max_requests,
        stats.cloud_daily_prompt_tokens,
        stats.cloud_daily_completion_tokens,
        stats.cloud_daily_estimated_cost_usd,
        stats.daily_max_cost_usd,
        stats.cloud_budget_tripped
    );
    Ok(())
}

async fn cmd_doctor(config: &ZetaConfig, socket: Option<PathBuf>, json: bool) -> Result<()> {
    let report = match send_daemon_request(config, socket.clone(), &DaemonRequest::Doctor).await {
        Ok(DaemonResponse::Doctor { report }) => report,
        Err(e) => {
            let sock = socket.unwrap_or_else(|| config.resolved_socket_path());
            DoctorReport {
                ok: false,
                protocol_version: PROTOCOL_VERSION,
                daemon_version: env!("CARGO_PKG_VERSION").to_string(),
                checks: vec![DoctorCheck {
                    id: "daemon".into(),
                    title: "Zeta Daemon Socket".into(),
                    status: CheckSeverity::Fail,
                    detail: format!("Cannot reach daemon at {}: {e}", sock.display()),
                    hint: Some("Start daemon with `systemctl --user start zeta-daemon`.".into()),
                }],
            }
        }
        Ok(other) => bail!("unexpected doctor response: {other:?}"),
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    println!(
        "=== Zeta Doctor (daemon={}, protocol=v{}, overall={}) ===",
        report.daemon_version,
        report.protocol_version,
        if report.ok { "HEALTHY" } else { "ISSUES FOUND" }
    );
    for c in &report.checks {
        let tag = match c.status {
            CheckSeverity::Ok => "[ OK ]",
            CheckSeverity::Warn => "[WARN]",
            CheckSeverity::Fail => "[FAIL]",
        };
        println!("  {tag} {}: {}", c.title, c.detail);
        if let Some(ref hint) = c.hint {
            println!("         -> {hint}");
        }
    }
    Ok(())
}

async fn cmd_reload(config: &ZetaConfig, socket: Option<PathBuf>, json: bool) -> Result<()> {
    let resp = send_daemon_request(config, socket, &DaemonRequest::ReloadConfig).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&resp)?);
        return Ok(());
    }
    match resp {
        DaemonResponse::Reloaded {
            ok,
            reload_count,
            error,
            config: summary,
        } => {
            if ok {
                println!(
                    "Hot-reloaded config (#{reload_count}): mode={:?}, llm={}, semantic={} ({:?})",
                    summary.input_mode,
                    summary.llm_active_profile,
                    summary.semantic_enabled,
                    summary.semantic_apply_mode
                );
            } else {
                println!(
                    "Reload REJECTED (kept previous live config): {}",
                    error.unwrap_or_else(|| "unknown error".into())
                );
            }
        }
        other => println!("{}", serde_json::to_string_pretty(&other)?),
    }
    Ok(())
}

async fn cmd_update_runtime(
    config: &ZetaConfig,
    socket: Option<PathBuf>,
    patch: RuntimeConfigPatch,
    persist: bool,
    json: bool,
) -> Result<()> {
    let resp = send_daemon_request(
        config,
        socket,
        &DaemonRequest::UpdateRuntimeConfig { patch, persist },
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&resp)?);
        return Ok(());
    }
    match resp {
        DaemonResponse::Config { config: summary } => {
            println!(
                "Updated live runtime config (persisted={persist}): mode={:?}, llm={}, semantic={} ({:?})",
                summary.input_mode,
                summary.llm_active_profile,
                summary.semantic_enabled,
                summary.semantic_apply_mode
            );
        }
        DaemonResponse::Error { message } => bail!("{message}"),
        other => println!("{}", serde_json::to_string_pretty(&other)?),
    }
    Ok(())
}

async fn cmd_init(
    config: &ZetaConfig,
    config_path: Option<PathBuf>,
    check_only: bool,
    fetch_dict: bool,
    include_wanxiang: bool,
    socket: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let report = init::run_init(config, config_path, check_only)?;
    if json && !fetch_dict {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if !json {
        println!(
            "=== Zeta Environment Init (ready={}, check_only={}) ===",
            report.ready, report.check_only
        );
        for s in &report.steps {
            let tag = match s.status {
                init::InitStepStatus::Present => "[ OK ]",
                init::InitStepStatus::Created => "[NEW ]",
                init::InitStepStatus::Missing => "[MISS]",
            };
            println!("  {tag} {:16} {} — {}", s.id, s.path, s.detail);
            if let Some(ref hint) = s.hint {
                println!("         -> {hint}");
            }
        }
    }
    if fetch_dict {
        let resp = send_daemon_request(
            config,
            socket.clone(),
            &DaemonRequest::InstallRimeDict {
                include_wanxiang,
                mirror: None,
            },
        )
        .await?;
        match resp {
            DaemonResponse::AssetTaskStarted { detail, .. } => {
                if json {
                    println!("{}", serde_json::to_string_pretty(&serde_json::json!({
                        "started": true,
                        "dest": detail,
                        "include_wanxiang": include_wanxiang
                    }))?);
                } else {
                    println!("\nStarted Rime dictionary download into {detail}");
                    println!("Monitoring progress...");
                    poll_asset_task(config, socket, AssetInstallKind::RimeDict).await?;
                }
            }
            DaemonResponse::Error { message } => bail!("{message}"),
            other => bail!("unexpected response: {other:?}"),
        }
    }
    Ok(())
}

fn asset_progress(resp: DaemonResponse, expected: AssetInstallKind) -> Result<AssetTaskProgressDto> {
    let status = match resp {
        DaemonResponse::Assets { status } => status,
        DaemonResponse::Error { message } => bail!("{message}"),
        other => bail!("unexpected response while installing assets: {other:?}"),
    };
    status.active_task.filter(|task| task.kind == expected)
        .context("Lost track of the installation. Check the active assets before retrying.")
}

#[test]
fn interrupted_installation_cannot_report_success() {
    let error = DaemonResponse::Error { message: "interrupted".into() };
    let result = asset_progress(error, AssetInstallKind::RimeDict);
    assert_eq!(result.unwrap_err().to_string(), "interrupted");
    assert!(asset_progress(DaemonResponse::NoUpdate, AssetInstallKind::RimeDict).is_err());
}

async fn poll_asset_task(
    config: &ZetaConfig,
    socket: Option<PathBuf>,
    expected: AssetInstallKind,
) -> Result<()> {
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        let resp = send_daemon_request(config, socket.clone(), &DaemonRequest::GetAssets).await?;
        let task = asset_progress(resp, expected)?;
        if task.total_bytes > 0 {
            let mb = task.downloaded_bytes as f64 / (1024.0 * 1024.0);
            let total_mb = task.total_bytes as f64 / (1024.0 * 1024.0);
            eprint!("\r  [{}] {} ({:.1}/{:.1} MB)   ", task.stage, task.message, mb, total_mb);
        } else {
            eprint!("\r  [{}] {}   ", task.stage, task.message);
        }
        let _ = io::stderr().flush();
        if task.stage == "completed" {
            eprintln!();
            println!("Done: {}", task.message);
            return Ok(());
        }
        if task.stage == "failed" {
            eprintln!();
            bail!(
                "Asset install failed: {}",
                task.error.unwrap_or(task.message)
            );
        }
    }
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

async fn cmd_models(config: &ZetaConfig, action: ModelsCmd) -> Result<()> {
    match action {
        ModelsCmd::List { socket, json } => {
            let resp = send_daemon_request(config, socket, &DaemonRequest::GetModels).await?;
            let DaemonResponse::Models { overview } = resp else {
                bail!("unexpected response: {resp:?}");
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&overview)?);
                return Ok(());
            }
            println!(
                "=== Zeta Local Model Hub (active={}, RAM={}GB) ===",
                overview.active_profile, overview.system_ram_gb
            );
            println!(
                "  Sidecar:  state={:?} | llama-server={} | idle_sleep={}s",
                overview.sidecar_state,
                overview
                    .server_bin_path
                    .as_deref()
                    .unwrap_or("not found in PATH / ~/.local/share/zeta/bin"),
                overview.idle_sleep_secs
            );
            if let Some(ref err) = overview.sidecar_error {
                println!("  [Note]    {err}");
            }
            println!("  Profiles: {}", overview.available_profiles.join(", "));
            println!("  Catalog GGUF Models:");
            for m in &overview.models {
                let tag = if m.active {
                    "[ACTIVE]"
                } else if m.installed {
                    "[LOCAL ]"
                } else {
                    "[CLOUD ]"
                };
                println!(
                    "    {tag} {:16} {:28} {:>5}MB  {}",
                    m.entry.id, m.entry.display_name, m.entry.size_mb, m.entry.description
                );
            }
            if let Some(ref dl) = overview.active_download {
                let pct = if dl.total_bytes > 0 {
                    (dl.downloaded_bytes as f64 / dl.total_bytes as f64) * 100.0
                } else {
                    0.0
                };
                println!("  Download: {} — {} ({:.1}%)", dl.model_id, dl.status, pct);
            }
        }
        ModelsCmd::Download {
            model_id,
            official_hf,
            socket,
        } => {
            let mirror = Some(if official_hf {
                DownloadMirror::HuggingFace
            } else {
                DownloadMirror::HfMirror
            });
            let resp = send_daemon_request(
                config,
                socket,
                &DaemonRequest::DownloadModel { model_id, mirror },
            )
            .await?;
            match resp {
                DaemonResponse::DownloadStarted { model_id, url } => {
                    println!("Started background download for '{model_id}' from {url}");
                    println!("Track progress with `zeta-cli models list`.");
                }
                DaemonResponse::Error { message } => bail!("{message}"),
                other => println!("{}", serde_json::to_string_pretty(&other)?),
            }
        }
        ModelsCmd::Use {
            backend,
            target,
            persist,
            socket,
        } => {
            let (mode, model_id, ollama_profile) = match backend {
                BackendArg::Managed => (LocalBackendMode::ManagedLocal, target, None),
                BackendArg::Ollama => (LocalBackendMode::ExternalOllama, None, target),
                BackendArg::Off => (LocalBackendMode::Disabled, None, None),
            };
            let resp = send_daemon_request(
                config,
                socket,
                &DaemonRequest::SelectLocalBackend {
                    mode,
                    model_id,
                    ollama_profile,
                    persist,
                },
            )
            .await?;
            match resp {
                DaemonResponse::Models { overview } => {
                    println!(
                        "Switched local backend -> active_profile={} (sidecar={:?}, persisted={persist})",
                        overview.active_profile, overview.sidecar_state
                    );
                }
                DaemonResponse::Error { message } => bail!("{message}"),
                other => println!("{}", serde_json::to_string_pretty(&other)?),
            }
        }
        ModelsCmd::InstallRuntime { backend, socket } => {
            let rb = match backend {
                RuntimeBackendArg::Auto => RuntimeBackend::Auto,
                RuntimeBackendArg::Vulkan => RuntimeBackend::Vulkan,
                RuntimeBackendArg::Cpu => RuntimeBackend::Cpu,
            };
            let resp = send_daemon_request(
                config,
                socket.clone(),
                &DaemonRequest::InstallLlamaRuntime { backend: Some(rb) },
            )
            .await?;
            match resp {
                DaemonResponse::AssetTaskStarted { detail, .. } => {
                    println!("Installing prebuilt llama-server runtime into {detail}...");
                    poll_asset_task(config, socket, AssetInstallKind::LlamaRuntime).await?;
                }
                DaemonResponse::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
    }
    Ok(())
}

async fn cmd_theme(config: &ZetaConfig, action: ThemeCmd) -> Result<()> {
    match action {
        ThemeCmd::Show { json } => {
            let resp = send_daemon_request(config, None, &DaemonRequest::GetTheme).await;
            let theme = match resp {
                Ok(DaemonResponse::Theme { theme, .. }) => theme,
                _ => ThemeConfig::load_or_default(None)?,
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&theme)?);
            } else {
                println!(
                    "Theme: preset={} | font='{}' {}pt | bg={} | accent={} | semantic={}",
                    theme.preset,
                    theme.font_family,
                    theme.font_size,
                    theme.background,
                    theme.accent_color,
                    theme.semantic_accent_color
                );
            }
        }
        ThemeCmd::Preset { name } => {
            let theme = ThemeConfig::preset(&name);
            let resp = send_daemon_request(
                config,
                None,
                &DaemonRequest::UpdateTheme {
                    theme: theme.clone(),
                    persist: true,
                },
            )
            .await;
            match resp {
                Ok(DaemonResponse::Theme { path, .. }) => {
                    println!(
                        "Applied theme preset '{}' (saved to {}; zeta-wayland hot-reloads in ~2s).",
                        theme.preset,
                        path.as_deref().unwrap_or("~/.config/zeta/theme.toml")
                    );
                }
                _ => {
                    if let Some(p) = ThemeConfig::default_theme_path() {
                        theme.save_to(&p)?;
                        println!("Saved theme preset '{}' to {}.", theme.preset, p.display());
                    }
                }
            }
        }
    }
    Ok(())
}
