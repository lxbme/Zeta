mod hyprland;
mod protocol;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, RwLock};
use tokio::task::AbortHandle;
use zeta_core::{
    EngineAction, KeyEvent, LlmStrategy, MemoryStore, MockPinyinEngine, PinyinEngine,
    SemanticApplyMode, WindowInfo, ZetaConfig, ZetaEngine,
};
use zeta_llm::LlmClient;
use zeta_rime::RimePinyinEngine;

use crate::protocol::{DaemonRequest, DaemonResponse};

#[derive(Parser, Debug)]
#[command(name = "zeta-daemon", about = "Zeta LLM bilingual IME daemon")]
struct Args {
    /// Optional path to config.toml
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// Override Unix socket path
    #[arg(short, long)]
    socket: Option<PathBuf>,
    /// Use built-in mock pinyin engine instead of librime
    #[arg(long)]
    mock_pinyin: bool,
}

struct SessionEntry {
    engine: ZetaEngine,
    pending_llm: Option<AbortHandle>,
    pending_semantic: Option<AbortHandle>,
    async_update: Option<DaemonResponse>,
}

struct DaemonState {
    config: ZetaConfig,
    pinyin: Arc<dyn PinyinEngine>,
    memory: Arc<MemoryStore>,
    llm: Arc<LlmClient>,
    hypr_window: Arc<RwLock<WindowInfo>>,
    sessions: Mutex<HashMap<String, SessionEntry>>,
}

impl DaemonState {
    fn create_session_entry(&self) -> SessionEntry {
        SessionEntry {
            engine: ZetaEngine::new(
                self.config.clone(),
                self.pinyin.clone(),
                self.memory.clone(),
            ),
            pending_llm: None,
            pending_semantic: None,
            async_update: None,
        }
    }

    async fn resolve_window(
        &self,
        provided_class: &str,
        provided_title: &str,
    ) -> WindowInfo {
        let hypr = self.hypr_window.read().await;
        let app_class = if !provided_class.is_empty() {
            provided_class.to_string()
        } else {
            hypr.app_class.clone()
        };
        let app_title = if !provided_title.is_empty() {
            provided_title.to_string()
        } else {
            hypr.app_title.clone()
        };
        WindowInfo {
            app_class,
            app_title,
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "zeta_daemon=info,zeta_core=info,zeta_llm=info".into()),
        )
        .init();

    let args = Args::parse();
    let config = ZetaConfig::load_or_default(args.config.as_deref())?;
    let socket_path = args.socket.unwrap_or_else(|| config.resolved_socket_path());

    let pinyin: Arc<dyn PinyinEngine> = if args.mock_pinyin {
        tracing::info!("using mock pinyin engine");
        Arc::new(MockPinyinEngine::default())
    } else {
        let user_dir = config.resolved_rime_user_dir();
        match RimePinyinEngine::new(
            &config.general.rime_shared_data_dir,
            &user_dir,
            &config.general.rime_schema,
        ) {
            Ok(engine) => Arc::new(engine),
            Err(e) => {
                tracing::warn!(error = %e, "failed to initialize librime, falling back to mock pinyin");
                Arc::new(MockPinyinEngine::default())
            }
        }
    };

    let db_path = config.resolved_memory_db_path();
    let memory = Arc::new(MemoryStore::open(&db_path)?);
    let llm = Arc::new(LlmClient::new(config.llm.clone()));
    let hypr_window = Arc::new(RwLock::new(WindowInfo::default()));
    hyprland::spawn_hyprland_watcher(hypr_window.clone());

    let state = Arc::new(DaemonState {
        config,
        pinyin,
        memory,
        llm,
        hypr_window,
        sessions: Mutex::new(HashMap::new()),
    });

    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if socket_path.exists() {
        let _ = std::fs::remove_file(&socket_path);
    }

    let listener = UnixListener::bind(&socket_path)
        .with_context(|| format!("binding unix socket {}", socket_path.display()))?;
    tracing::info!(
        socket = %socket_path.display(),
        pinyin = state.pinyin.name(),
        llm_profile = %state.config.llm.active_profile,
        "zeta-daemon listening"
    );

    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _)) => {
                        let st = state.clone();
                        tokio::spawn(async move {
                            if let Err(e) = handle_connection(stream, st).await {
                                tracing::debug!(error = %e, "client connection closed");
                            }
                        });
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "socket accept failed");
                    }
                }
            }
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("shutting down zeta-daemon");
                break;
            }
        }
    }

    let _ = std::fs::remove_file(&socket_path);
    Ok(())
}

async fn handle_connection(stream: UnixStream, state: Arc<DaemonState>) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();

    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<DaemonRequest>(&line) {
            Ok(req) => dispatch_request(req, &state).await,
            Err(e) => DaemonResponse::Error {
                message: format!("invalid JSON request: {e}"),
            },
        };
        let mut encoded = serde_json::to_string(&resp)?;
        encoded.push('\n');
        writer.write_all(encoded.as_bytes()).await?;
        writer.flush().await?;
    }
    Ok(())
}

async fn dispatch_request(req: DaemonRequest, state: &Arc<DaemonState>) -> DaemonResponse {
    match req {
        DaemonRequest::Ping => DaemonResponse::Pong {
            version: env!("CARGO_PKG_VERSION").to_string(),
            pinyin_engine: state.pinyin.name().to_string(),
            llm_profile: state.config.llm.active_profile.clone(),
        },
        DaemonRequest::Status => {
            let hypr = state.hypr_window.read().await;
            let count = state.sessions.lock().await.len();
            DaemonResponse::Status {
                active_sessions: count,
                hyprland_class: hypr.app_class.clone(),
                hyprland_title: hypr.app_title.clone(),
                pinyin_engine: state.pinyin.name().to_string(),
                llm_profile: state.config.llm.active_profile.clone(),
            }
        }
        DaemonRequest::FocusIn {
            session_id,
            app_class,
            app_title,
        }
        | DaemonRequest::SetContext {
            session_id,
            app_class,
            app_title,
        } => {
            let win = state.resolve_window(&app_class, &app_title).await;
            let mut sessions = state.sessions.lock().await;
            let entry = sessions
                .entry(session_id)
                .or_insert_with(|| state.create_session_entry());
            if let Some(handle) = entry.pending_llm.take() {
                handle.abort();
            }
            if let Some(handle) = entry.pending_semantic.take() {
                handle.abort();
            }
            entry.async_update = None;
            entry.engine.set_window(win);
            DaemonResponse::Ok
        }
        DaemonRequest::Reset { session_id } => {
            let mut sessions = state.sessions.lock().await;
            if let Some(entry) = sessions.get_mut(&session_id) {
                if let Some(handle) = entry.pending_llm.take() {
                    handle.abort();
                }
                if let Some(handle) = entry.pending_semantic.take() {
                    handle.abort();
                }
                entry.async_update = None;
                entry.engine.reset();
            }
            DaemonResponse::Ok
        }
        DaemonRequest::PollAsync {
            session_id,
            revision,
        } => {
            let mut sessions = state.sessions.lock().await;
            if let Some(entry) = sessions.get_mut(&session_id) {
                if let Some(update) = entry.async_update.take() {
                    let upd_rev = match &update {
                        DaemonResponse::AsyncUpdate { revision, .. }
                        | DaemonResponse::SemanticHint { revision, .. }
                        | DaemonResponse::AsyncCommit { revision, .. } => Some(*revision),
                        _ => None,
                    };
                    if upd_rev == Some(revision) {
                        return update;
                    }
                }
            }
            DaemonResponse::NoUpdate
        }
        DaemonRequest::KeyEvent {
            session_id,
            keyval,
            modifiers,
            surrounding_before,
            app_class,
            app_title,
        } => {
            // Refresh window info from Hyprland if the client didn't provide one or Hyprland moved
            let maybe_win = if app_class.is_some() || app_title.is_some() {
                Some(
                    state
                        .resolve_window(
                            app_class.as_deref().unwrap_or_default(),
                            app_title.as_deref().unwrap_or_default(),
                        )
                        .await,
                )
            } else {
                let hypr = state.hypr_window.read().await;
                if !hypr.app_class.is_empty() || !hypr.app_title.is_empty() {
                    Some(hypr.clone())
                } else {
                    None
                }
            };

            let action = {
                let mut sessions = state.sessions.lock().await;
                let entry = sessions
                    .entry(session_id.clone())
                    .or_insert_with(|| state.create_session_entry());

                if let Some(win) = maybe_win {
                    if entry.engine.ctx.window != win && entry.engine.active_raw().is_empty() {
                        entry.engine.set_window(win);
                    }
                }

                // Pure modifier keydowns (Alt_L, Shift_L, Ctrl_L, Super_L) must not abort in-flight
                // async tasks or clear staged semantic suggestions/hints.
                if zeta_core::keysym::is_modifier(keyval) {
                    return DaemonResponse::Action {
                        action: EngineAction::PassThrough {
                            mode_badge: String::new(),
                            llm_trigger: None,
                            semantic_trigger: None,
                        },
                    };
                }

                // Cancel any in-flight L2 or semantic verification request immediately on new keystroke
                if let Some(handle) = entry.pending_llm.take() {
                    handle.abort();
                }
                if let Some(handle) = entry.pending_semantic.take() {
                    handle.abort();
                }
                entry.async_update = None;

                let ev = KeyEvent { keyval, modifiers };
                let action = entry.engine.process_key(&ev, surrounding_before.as_deref());

                // Schedule debounced async L2 inference for BOTH PreeditPopup and StreamReplace modes
                let maybe_trigger = match &action {
                    EngineAction::UpdatePreedit { llm_trigger, .. }
                    | EngineAction::PassThrough { llm_trigger, .. } => llm_trigger.clone(),
                    EngineAction::Commit { .. } => None,
                };
                let maybe_semantic = match &action {
                    EngineAction::Commit {
                        semantic_trigger, ..
                    }
                    | EngineAction::PassThrough {
                        semantic_trigger, ..
                    } => semantic_trigger.clone(),
                    EngineAction::UpdatePreedit { .. } => None,
                };
                if let Some(trig) = maybe_trigger {
                    if state.llm.is_enabled() {
                        let st = state.clone();
                        let sid = session_id.clone();
                        let debounce = Duration::from_millis(state.config.llm.debounce_ms);
                        let join = tokio::spawn(async move {
                            tokio::time::sleep(debounce).await;
                            match st.llm.infer(&trig, None, None).await {
                                Ok(outcome) => {
                                    tracing::debug!(
                                        rev = outcome.revision,
                                        text = %outcome.text,
                                        latency_ms = outcome.latency_ms,
                                        "L2 async result ready"
                                    );
                                    let is_rewrite = outcome.strategy == LlmStrategy::Rewrite;
                                    let mut guard = st.sessions.lock().await;
                                    if let Some(sess) = guard.get_mut(&sid) {
                                        if let Some(EngineAction::UpdatePreedit {
                                            revision,
                                            preedit,
                                            candidates,
                                            selected_index,
                                            mode_badge,
                                            ..
                                        }) = sess.engine.apply_llm_result(
                                            outcome.revision,
                                            outcome.text,
                                            is_rewrite,
                                        ) {
                                            sess.async_update = Some(DaemonResponse::AsyncUpdate {
                                                revision,
                                                preedit,
                                                candidates,
                                                selected_index,
                                                mode_badge,
                                            });
                                        }
                                    }
                                }
                                Err(e) => {
                                    tracing::debug!(error = %e, "L2 async skipped/failed");
                                }
                            }
                        });
                        entry.pending_llm = Some(join.abort_handle());
                    }
                }

                // Schedule idle async high-intelligence sliding-window semantic verification
                if let Some(sem_trig) = maybe_semantic {
                    if state.llm.is_semantic_verifier_enabled() {
                        let st = state.clone();
                        let sid = session_id.clone();
                        let sv_cfg = state.config.llm.semantic_verifier.clone();
                        let idle = Duration::from_millis(sv_cfg.idle_ms);
                        let join = tokio::spawn(async move {
                            tokio::time::sleep(idle).await;
                            match st.llm.verify_semantic(&sem_trig).await {
                                Ok(outcome) => {
                                    tracing::debug!(
                                        rev = outcome.revision,
                                        fix = ?outcome.fix,
                                        latency_ms = outcome.latency_ms,
                                        profile = %outcome.provider_profile,
                                        "semantic verifier finished"
                                    );
                                    let Some((tok_id, replacement)) = outcome.fix else {
                                        return;
                                    };
                                    let mut guard = st.sessions.lock().await;
                                    let Some(sess) = guard.get_mut(&sid) else {
                                        return;
                                    };
                                    let Some(sugg) = sess.engine.prepare_semantic_suggestion(
                                        outcome.revision,
                                        tok_id,
                                        replacement,
                                    ) else {
                                        return;
                                    };
                                    match sv_cfg.apply_mode {
                                        SemanticApplyMode::Suggest => {
                                            sess.async_update =
                                                Some(DaemonResponse::SemanticHint {
                                                    revision: sugg.revision,
                                                    hint: sugg.hint,
                                                    mode_badge: "语义建议".to_string(),
                                                });
                                        }
                                        SemanticApplyMode::AutoApply => {
                                            let expected_suffix = sugg.expected_suffix.clone();
                                            if let Some(EngineAction::Commit {
                                                text,
                                                delete_before_chars,
                                                mode_badge,
                                                hint,
                                                ..
                                            }) = sess.engine.accept_pending_suggestion(None)
                                            {
                                                sess.async_update =
                                                    Some(DaemonResponse::AsyncCommit {
                                                        revision: outcome.revision,
                                                        text,
                                                        delete_before_chars,
                                                        expected_suffix,
                                                        mode_badge,
                                                        hint,
                                                    });
                                            }
                                        }
                                    }
                                }
                                Err(e) => {
                                    tracing::debug!(error = %e, "semantic verifier skipped/failed");
                                }
                            }
                        });
                        entry.pending_semantic = Some(join.abort_handle());
                    }
                }

                action
            };

            DaemonResponse::Action { action }
        }
    }
}
