mod bench;
mod init;

use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use bench::BenchSummary;
use clap::{Parser, Subcommand, ValueEnum};
use serde::Deserialize;
use zeta_core::{
    DownloadMirror, EngineAction, InputMode, KeyEvent, KeyModifiers, LlmStrategy, LlmTrigger,
    MemoryStore, MockPinyinEngine, PinyinEngine, SemanticApplyMode, ThemeConfig, WindowInfo,
    ZetaConfig, ZetaEngine, keysym,
};
use zeta_llm::LlmClient;
use zeta_protocol::ipc::async_roundtrip;
use zeta_protocol::{PersonalCommand, PersonalKey, PersonalLanguage, PersonalResult};
use zeta_protocol::{
    CheckSeverity, DaemonRequest, DaemonResponse, DoctorCheck, DoctorReport, LocalBackendMode,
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
    /// Isolated local comparison using the matching sibling daemon.
    Replay(zeta_cli::replay::RunConfig),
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
        /// Exit with an error if any case fails or the suite is empty
        #[arg(long)]
        strict: bool,
        /// Fail if the actual pinyin backend differs (e.g. mock or librime)
        #[arg(long)]
        require_backend: Option<String>,
        /// Emit one JSON object per case and a final summary on stdout
        #[arg(long)]
        jsonl: bool,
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
    /// Inspect legacy corrections or migrate them to the personal dictionary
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
    /// Preview or import trusted legacy words via the daemon. The old database is preserved.
    Migrate {
        #[arg(long, required_unless_present = "apply", conflicts_with = "apply")]
        dry_run: bool,
        #[arg(long, required_unless_present = "dry_run")]
        apply: bool,
        #[arg(long)]
        socket: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// List recent legacy corrections only
    List {
        #[arg(short, long, default_value_t = 30)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Forget all legacy entries for this raw input across scenarios
    Forget { raw: String },
    /// Clear the legacy correction table only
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

/// Offline sandbox and fixed-case comparisons do not consult a live user
/// database. Share the validated dictionary, never a session's search state.
struct OfflineDecoder {
    legacy: Arc<dyn PinyinEngine>,
    dictionary: Option<Arc<zeta_engine::Bundle>>,
    lexicon: Arc<zeta_core::EnglishLexicon>,
}

impl OfflineDecoder {
    fn load(config: &ZetaConfig, mock: bool) -> Result<Self> {
        let dictionary = if !mock && config.general.decoder == zeta_core::DecoderKind::Native {
            let path = config.general.dictionary_path.as_deref()
                .context("native decoding requires general.dictionary_path")?;
            Some(Arc::new(zeta_engine::Bundle::open(path)?))
        } else {
            None
        };
        let legacy = if dictionary.is_some() {
            Arc::new(zeta_core::RawPinyinEngine) as Arc<dyn PinyinEngine>
        } else {
            build_pinyin(config, mock)?
        };
        Ok(Self {
            legacy,
            dictionary,
            lexicon: Arc::new(zeta_core::EnglishLexicon::from_config(config)),
        })
    }

    fn name(&self) -> &'static str {
        if self.dictionary.is_some() { "native" } else { self.legacy.name() }
    }

    fn session(&self, cfg: ZetaConfig) -> Result<ZetaEngine> {
        let mut engine = ZetaEngine::new_with_lexicon(
            cfg,
            self.legacy.clone(),
            self.lexicon.clone(),
            Arc::new(MemoryStore::open_in_memory()?),
        );
        if let Some(dictionary) = &self.dictionary {
            engine.set_native(dictionary.clone(), Arc::new(zeta_engine::EmptyView));
        }
        Ok(engine)
    }
}

fn build_pinyin(config: &ZetaConfig, force_mock: bool) -> Result<Arc<dyn PinyinEngine>> {
    if force_mock {
        return Ok(Arc::new(MockPinyinEngine::default()));
    }
    #[cfg(feature = "rime")]
    {
        // Use a separate user dir for CLI benchmarks/sandbox so it never contends with a live zeta-daemon's Rime LevelDB lock.
        let user_dir = std::env::temp_dir().join("zeta-cli-rime-user");
        let rime = RimePinyinEngine::new(
            &config.general.rime_shared_data_dir,
            &user_dir,
            &config.general.rime_schema,
        )
        .context("librime unavailable")?;
        Ok(Arc::new(rime))
    }
    #[cfg(not(feature = "rime"))]
    {
        let _ = config;
        anyhow::bail!("built without the rime feature")
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Commands::Replay(mut cfg) = cli.command {
        anyhow::ensure!(!cli.mock_pinyin, "mock replay is unsupported");
        if let Some(path) = cli.config {
            // Only explicit package configuration is meaningful offline.
            // Never load a profile, socket, default config or user path.
            anyhow::ensure!(
                cfg.backend == "native" && cfg.dictionary.is_none(),
                "specify one dictionary source for native replay"
            );
            #[derive(Deserialize)]
            struct Assets {
                general: General,
            }
            #[derive(Deserialize)]
            struct General {
                dictionary_path: PathBuf,
            }
            let raw = std::fs::read_to_string(path)?;
            let assets: Assets = toml::from_str(&raw)
                .map_err(|_| anyhow::anyhow!("expected general.dictionary_path"))?;
            cfg.dictionary = Some(assets.general.dictionary_path);
        }
        return bench::replay(&cfg);
    }
    let config = ZetaConfig::load_or_default(cli.config.as_deref())?;

    match cli.command {
        Commands::Replay(_) => unreachable!(),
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
            strict,
            require_backend,
            jsonl,
        } => {
            let mut cfg = config;
            if stream {
                cfg.general.input_mode = InputMode::StreamReplace;
            }
            let summary = cmd_bench(
                cfg,
                cli.mock_pinyin,
                file,
                llm_profile,
                compare_strategies,
                jsonl,
            )
            .await?;
            if strict {
                summary.validate(require_backend.as_deref())
            } else {
                summary.validate_backend(require_backend.as_deref())
            }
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
    /// Suspend automatic learning for this daemon. Manual collection remains enabled.
    Pause,
    /// Resume automatic learning.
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
            picker: None,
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
                "{:?} | paused={} visible={} saved={} pending={} read_only={} save_error={}",
                reply.result,
                s.paused,
                s.visible,
                s.saved,
                s.pending_writes,
                s.read_only,
                s.save_error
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

/// Preserve offline legacy administration only for a missing daemon.
/// Never replay a refused or possibly completed mutation against a local DB.
async fn legacy_admin(config: &ZetaConfig, req: &DaemonRequest) -> Result<Option<DaemonResponse>> {
    match send_daemon_request(config, None, req).await {
        Ok(DaemonResponse::Error { message }) => anyhow::bail!("{message}"),
        Ok(response) => Ok(Some(response)),
        Err(error)
            if error.downcast_ref::<std::io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                )
            }) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

async fn cmd_memory(config: &ZetaConfig, action: MemoryCmd) -> Result<()> {
    let db_path = config.resolved_memory_db_path();
    match action {
        MemoryCmd::Migrate {
            apply,
            socket,
            json,
            ..
        } => {
            match send_daemon_request(config, socket, &DaemonRequest::MigrateMemory { apply })
                .await?
            {
                DaemonResponse::MemoryMigration { counts } => {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&counts)?);
                    } else {
                        println!(
                            "Scanned {} rows, {} trusted, {} ambiguous, {} sentence, {} bilingual, {} invalid",
                            counts.scanned,
                            counts.trusted,
                            counts.ambiguous,
                            counts.sentence,
                            counts.bilingual,
                            counts.invalid
                        );
                        println!(
                            "{} duplicates, {} suppressed, {} eligible, {} imported",
                            counts.duplicates, counts.suppressed, counts.eligible, counts.imported
                        );
                    }
                }
                DaemonResponse::Error { message } => anyhow::bail!("migration failed: {message}"),
                _ => anyhow::bail!("the daemon does not support migration"),
            }
        }
        MemoryCmd::List { limit, json } => {
            let entries = match legacy_admin(config, &DaemonRequest::ListMemory { limit }).await? {
                Some(DaemonResponse::MemoryList { entries }) => entries,
                Some(_) => anyhow::bail!("unexpected legacy memory response"),
                None => MemoryStore::open_legacy_if_present(&db_path)?
                    .map(|db| db.list_entries(limit))
                    .transpose()?
                    .unwrap_or_default()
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
                    .collect(),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&entries)?);
                return Ok(());
            }
            if entries.is_empty() {
                println!("Legacy memory DB ({}) is empty.", db_path.display());
            } else {
                println!("Legacy memory DB: {}", db_path.display());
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
            let n = match legacy_admin(config, &DaemonRequest::ForgetMemory { raw: raw.clone() })
                .await?
            {
                Some(DaemonResponse::MemoryModified { deleted }) => deleted,
                Some(_) => anyhow::bail!("unexpected legacy memory response"),
                None => MemoryStore::open_legacy_if_present(&db_path)?
                    .map(|db| db.forget(&raw))
                    .transpose()?
                    .unwrap_or(0),
            };
            println!("Deleted {n} legacy memory entry(s).");
        }
        MemoryCmd::Clear => {
            let n = match legacy_admin(config, &DaemonRequest::ClearMemory).await? {
                Some(DaemonResponse::MemoryModified { deleted }) => deleted,
                Some(_) => anyhow::bail!("unexpected legacy memory response"),
                None => MemoryStore::open_legacy_if_present(&db_path)?
                    .map(|db| db.clear_all())
                    .transpose()?
                    .unwrap_or(0),
            };
            println!(
                "Cleared {n} legacy memory entry(s) from {}.",
                db_path.display()
            );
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
                    poll_asset_task(config, socket).await?;
                }
            }
            DaemonResponse::Error { message } => bail!("{message}"),
            other => bail!("unexpected response: {other:?}"),
        }
    }
    Ok(())
}

async fn poll_asset_task(config: &ZetaConfig, socket: Option<PathBuf>) -> Result<()> {
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        let resp = send_daemon_request(config, socket.clone(), &DaemonRequest::GetAssets).await?;
        let DaemonResponse::Assets { status } = resp else {
            break;
        };
        let Some(task) = status.active_task else {
            break;
        };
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
    Ok(())
}

async fn cmd_sandbox(
    config: ZetaConfig,
    mock_pinyin: bool,
    app_class: String,
    app_title: String,
) -> Result<()> {
    let decoder = OfflineDecoder::load(&config, mock_pinyin)?;
    let llm = LlmClient::new(config.llm.clone());
    let mut engine = decoder.session(config)?;
    engine.set_window(WindowInfo {
        app_class,
        app_title,
    });

    println!("Zeta Interactive Sandbox (pinyin={})", decoder.name());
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
    jsonl: bool,
) -> Result<BenchSummary> {
    let raw = std::fs::read_to_string(&file)
        .with_context(|| format!("reading benchmark cases from {}", file.display()))?;
    let cases: Vec<BenchCase> = serde_json::from_str(&raw)?;
    let decoder = OfflineDecoder::load(&config, mock_pinyin)?;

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

    let mut summary = BenchSummary::new(decoder.name());
    if !jsonl {
        println!(
            "=== Zeta Benchmark Suite ({} cases, pinyin={}) ===\n",
            cases.len(),
            decoder.name()
        );
    }

    for (label, strat) in strategies {
        if !jsonl {
            println!("--- Strategy: {label} ---");
        }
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
            let mut case_cfg = config.clone();
            if strat.is_none() {
                case_cfg.llm.active_profile = "disabled".into();
            }
            let mut engine = decoder.session(case_cfg)?;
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

            if summary.record(case, &label, &output, jsonl) {
                passed += 1;
            }
        }

        if jsonl {
            continue;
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

    if jsonl {
        println!("{}", serde_json::to_string(&summary)?);
    }
    Ok(summary)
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
                    poll_asset_task(config, socket).await?;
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

#[cfg(test)]
mod native_tests {
    use super::*;

    #[tokio::test]
    async fn native_cli_missing_package_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = ZetaConfig::default();
        config.general.decoder = zeta_core::DecoderKind::Native;
        config.general.dictionary_path = Some(dir.path().join("missing"));
        config.general.memory_db_path = Some(dir.path().join("legacy.db"));
        assert!(OfflineDecoder::load(&config, false).is_err());
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }
    #[tokio::test]
    async fn native_cli_uses_only_private_socket() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        use zeta_protocol::ipc::AsyncIpcListener;
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let socket = dir.path().join("native.sock");
        #[cfg(windows)]
        let socket = PathBuf::from(format!(r"\\.\pipe\zeta-native-{}", std::process::id()));
        let mut listener = AsyncIpcListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let stream = listener.accept().await.unwrap();
            let mut reader = tokio::io::BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert!(matches!(serde_json::from_str(&line).unwrap(), DaemonRequest::Ping));
            let reply = DaemonResponse::Pong {
                protocol_version: zeta_protocol::PROTOCOL_VERSION,
                version: "test".into(),
                pinyin_engine: "native".into(),
                llm_profile: "disabled".into(),
                verified_edits_v1: true,
                daemon_epoch: Some(14),
            };
            let mut bytes = serde_json::to_vec(&reply).unwrap();
            bytes.push(b'\n');
            reader.get_mut().write_all(&bytes).await.unwrap();
            listener.cleanup();
        });
        let mut cfg = ZetaConfig::default();
        cfg.general.socket_path = Some(socket);
        cfg.general.memory_db_path = Some(dir.path().join("legacy.db"));
        let response = send_daemon_request(&cfg, None, &DaemonRequest::Ping).await.unwrap();
        assert!(matches!(response, DaemonResponse::Pong { pinyin_engine, llm_profile,
            verified_edits_v1: true, .. } if pinyin_engine == "native" && llm_profile == "disabled"));
        server.await.unwrap();
        assert!(!cfg.resolved_memory_db_path().exists());
        assert!(!dir.path().join("personal-v1.db").exists());
    }

    #[tokio::test]
    async fn migration_cli_requires_one_action_and_never_opens_local_storage() {
        for args in [vec![], vec!["--dry-run", "--apply"]] {
            assert!(
                Cli::try_parse_from(["zeta-cli", "memory", "migrate"].into_iter().chain(args))
                    .is_err()
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = ZetaConfig::default();
        cfg.general.memory_db_path = Some(dir.path().join("legacy.db"));
        #[cfg(unix)]
        let socket = dir.path().join("no-daemon.sock");
        #[cfg(windows)]
        let socket = PathBuf::from(format!(r"\\.\pipe\zeta-no-daemon-{}", std::process::id()));
        cfg.general.socket_path = Some(socket);
        for flag in ["--dry-run", "--apply"] {
            let command = Cli::try_parse_from(["zeta-cli", "memory", "migrate", flag, "--json"])
                .unwrap()
                .command;
            let Commands::Memory { action } = command else {
                panic!()
            };
            assert!(cmd_memory(&cfg, action).await.is_err());
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn migration_real_bench_never_substitutes_mock() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = ZetaConfig::default();
        cfg.general.rime_shared_data_dir = dir.path().join("missing");
        assert!(OfflineDecoder::load(&cfg, false).is_err());
        assert_eq!(OfflineDecoder::load(&cfg, true).unwrap().name(), "mock");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn migration_legacy_admin_daemon_errors_never_trigger_local_fallback() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = ZetaConfig::default();
        cfg.general.socket_path = Some(dir.path().join("admin.sock"));
        cfg.general.memory_db_path = Some(dir.path().join("old.db"));
        let db = MemoryStore::open(&cfg.resolved_memory_db_path()).unwrap();
        db.record_correction(
            zeta_core::AppCategory::ChatWriting,
            zeta_core::SubMode::BilingualAuto,
            "pr",
            "PR",
            zeta_core::CandidateLang::English,
        )
        .unwrap();
        let mut listener =
            zeta_protocol::ipc::AsyncIpcListener::bind(&cfg.resolved_socket_path()).unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let mut reader = tokio::io::BufReader::new(listener.accept().await.unwrap());
                reader.read_line(&mut String::new()).await.unwrap();
                let mut bytes = serde_json::to_vec(&DaemonResponse::Error {
                    message: "legacy unavailable".into(),
                })
                .unwrap();
                bytes.push(b'\n');
                reader.get_mut().write_all(&bytes).await.unwrap();
            }
            listener.cleanup();
        });
        for cmd in [
            MemoryCmd::List {
                limit: 10,
                json: true,
            },
            MemoryCmd::Forget { raw: "pr".into() },
            MemoryCmd::Clear,
        ] {
            assert!(
                cmd_memory(&cfg, cmd)
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("legacy unavailable")
            );
        }
        server.await.unwrap();
        assert_eq!(db.list_entries(10).unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn migration_legacy_admin_offline_distinguishes_missing_and_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = ZetaConfig::default();
        cfg.general.socket_path = Some(dir.path().join("absent.sock"));
        let path = dir.path().join("old.db");
        cfg.general.memory_db_path = Some(path.clone());
        cmd_memory(&cfg, MemoryCmd::Clear).await.unwrap();
        assert!(!path.exists());
        std::fs::write(&path, b"invalid").unwrap();
        assert!(cmd_memory(&cfg, MemoryCmd::Clear).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"invalid");
        std::fs::remove_file(&path).unwrap();
        let db = MemoryStore::open(&path).unwrap();
        db.record_correction(
            zeta_core::AppCategory::ChatWriting,
            zeta_core::SubMode::BilingualAuto,
            "pr",
            "PR",
            zeta_core::CandidateLang::English,
        )
        .unwrap();
        cmd_memory(&cfg, MemoryCmd::Forget { raw: "pr".into() })
            .await
            .unwrap();
        assert!(db.list_entries(10).unwrap().is_empty());
    }
}

#[cfg(test)]
mod personal_tests {
    use super::*;

    #[tokio::test]
    async fn personal_cli_is_daemon_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = ZetaConfig::default();
        config.general.memory_db_path = Some(dir.path().join("legacy.db"));
        #[cfg(unix)]
        let socket = dir.path().join("absent.sock");
        #[cfg(windows)]
        let socket = PathBuf::from(format!(r"\\.\pipe\zeta-absent-{}", std::process::id()));
        let cli = Cli::try_parse_from([
            "zeta-cli", "personal", "collect", "你好", "ni'hao", "--json",
        ])
        .unwrap();
        let Commands::Personal {
            action, json: true, ..
        } = cli.command
        else {
            panic!()
        };
        assert!(
            cmd_personal(&config, Some(socket), true, action)
                .await
                .is_err()
        );
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }
}
