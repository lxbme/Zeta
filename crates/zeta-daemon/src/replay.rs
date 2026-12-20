//! Offline execution only. No listeners, config loading, discovery, fallback
//! or general-purpose daemon operations are reachable through this pipe.
use std::io::{BufRead, Read, Write};
use std::{env, fs, io};

use anyhow::{bail, ensure};
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use zeta_core::{Candidate, DecoderKind, KeyModifiers, Outcome, RawPinyinEngine};
use zeta_personal::{PersonalService, ServiceOptions, SqliteStore};
use zeta_protocol::{EditEvidence, EditReceipt, VerifiedKey, replay::*};

use super::*;

fn read<T: DeserializeOwned>(input: &mut impl BufRead) -> Result<T> {
    let mut frame = Vec::new();
    input.take(16384).read_until(b'\n', &mut frame)?;
    ensure!(frame.last() == Some(&b'\n'), "truncated replay command");
    serde_json::from_slice(&frame).map_err(|_| anyhow::anyhow!("invalid replay command"))
}

fn send(reply: Reply) -> Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &reply)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

fn hash(data: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(data))
}

#[cfg(feature = "rime")]
fn hashes(root: &Path, names: &[&str]) -> Result<String> {
    let mut bytes = Vec::new();
    for name in names {
        let data = fs::read(root.join(name))?;
        // librime's only run-local YAML value is the mtime of the
        // automatically generated default.custom file. Hash its actual
        // content separately and ignore only its numeric timestamp.
        if name.ends_with(".yaml") {
            let yaml = std::str::from_utf8(&data)?;
            let content = yaml
                .lines()
                .map(|line| {
                    if line
                        .strip_prefix("    default.custom: ")
                        .is_some_and(|x| x.parse::<u64>().is_ok())
                    {
                        "    default.custom: <mtime>"
                    } else {
                        line
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            bytes.extend(Sha256::digest(content));
        } else {
            bytes.extend(Sha256::digest(data));
        }
    }
    Ok(hash(bytes))
}

#[cfg(feature = "rime")]
fn spelling_pin(shared: &Path) -> Result<Option<String>> {
    match fs::read_to_string(shared.join("cn_dicts/base.dict.yaml")) {
        Ok(text) => Ok(Some(hash(text))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

struct Assets {
    root: PathBuf,
    identity: Identity,
    pinyin: Arc<dyn PinyinEngine>,
    bundle: Option<Arc<zeta_engine::Bundle>>,
    lexicon: Arc<EnglishLexicon>,
    config: ZetaConfig,
}

impl Assets {
    fn load(root: PathBuf, open: Open) -> Result<Self> {
        let mut config = ZetaConfig::default();
        config.general.input_mode = open.mode;
        config.general.stream_fallback_apps.clear();
        config.llm.active_profile = "disabled".into();
        config.llm.semantic_verifier.enabled = false;
        let mut id = Identity {
            version: env!("CARGO_PKG_VERSION").into(),
            release: !cfg!(debug_assertions),
            worker: hash(fs::read(env::current_exe()?)?),
            backend: String::new(),
            mode: open.mode,
            learning: open.learning,
            assets: String::new(),
            digest: None,
            schema: None,
            deployment: None,
        };
        let bundle;
        let pinyin: Arc<dyn PinyinEngine> = match open.backend {
            Backend::Native => {
                config.general.decoder = DecoderKind::Native;
                let path = open.dictionary.context("missing dictionary")?;
                ensure!(path.is_absolute() && path.is_file(), "invalid dictionary");
                let bytes = fs::read(&path)?;
                id.assets = hash(&bytes);
                let loaded = zeta_engine::Bundle::open(&path)?;
                ensure!(loaded.digest() == id.assets, "dictionary changed");
                id.digest = Some(loaded.digest().into());
                bundle = Some(Arc::new(loaded));
                Arc::new(RawPinyinEngine)
            }
            #[cfg(feature = "rime")]
            Backend::Rime => {
                ensure!(
                    open.learning == Policy::Off && open.dictionary.is_none(),
                    "unsupported Rime condition"
                );
                bundle = None;
                config.general.decoder = DecoderKind::Rime;
                let shared = Path::new("/usr/share/rime-data");
                let area = root.join("rime");
                // Query-only engine. The shim clears composition after every
                // lookup, never commits a choice or updates the user database.
                let spelling = spelling_pin(shared)?;
                let rime = RimePinyinEngine::new(shared, &area, "pinyin_simp")?;
                ensure!(
                    spelling == spelling_pin(shared)?,
                    "Rime spelling input changed"
                );
                ensure!(rime.schema() == "pinyin_simp", "unexpected Rime schema");
                id.schema = Some(rime.schema().into());
                id.deployment = Some(hashes(
                    &area,
                    &[
                        "default.custom.yaml",
                        "build/default.yaml",
                        "build/pinyin_simp.schema.yaml",
                    ],
                )?);
                let maps = fs::read_to_string("/proc/self/maps")?;
                let library = maps
                    .lines()
                    .filter_map(|s| s.split_whitespace().last())
                    .find(|s| s.starts_with('/') && s.contains("/librime.so."))
                    .context("missing librime mapping")?;
                let system = hashes(
                    shared,
                    &[
                        "pinyin_simp.schema.yaml",
                        "pinyin_simp.dict.yaml",
                        "default.yaml",
                        "build/pinyin_simp.prism.bin",
                        "build/pinyin_simp.reverse.bin",
                        "build/pinyin_simp.table.bin",
                        "build/pinyin_simp.schema.yaml",
                        library,
                    ],
                )?;
                // Optional spelling bigrams affect fusion. Pin exact bytes
                // and distinguish an absent input from an empty dictionary.
                id.assets = hash(serde_json::to_vec(&(system, spelling))?);
                Arc::new(rime)
            }
            #[cfg(not(feature = "rime"))]
            Backend::Rime => bail!("librime unavailable"),
        };
        let decision = backend::choose_backend(
            config.general.decoder,
            &backend::Assets {
                dictionary: bundle.as_ref(),
                pinyin: pinyin.as_ref(),
            },
        );
        ensure!(decision.reason.is_none(), "backend fallback");
        id.backend = decision.name.into();
        Ok(Self {
            root,
            identity: id,
            pinyin,
            bundle,
            lexicon: Arc::new(EnglishLexicon::new_builtin()),
            config,
        })
    }

    async fn user(&self, epoch: u64, path: &Path) -> Result<Arc<DaemonState>> {
        let mut options = ServiceOptions::default();
        if self.identity.learning != Policy::Auto {
            options.mining_capacity = 0
        }
        let store = Box::new(SqliteStore::open(path)?);
        let service = PersonalService::with_clock(store, options, || 1_798_000_000)?;
        let state = Arc::new(DaemonState {
            learning: learning::Learning::new(service),
            daemon_epoch: epoch,
            config_path: None,
            runtime: RwLock::new(RuntimeBundle {
                dictionary: self.bundle.clone(),
                config: self.config.clone(),
                lexicon: self.lexicon.clone(),
                llm: Arc::new(LlmClient::new(self.config.llm.clone())),
                reload_count: 0,
                last_reload_error: None,
            }),
            pinyin: self.pinyin.clone(),
            rime_assets: None,
            memory: Arc::new(MemoryStore::open_in_memory()?),
            legacy_error: None,
            telemetry: Arc::new(TelemetryStore::open(None)),
            sidecar: Arc::new(ManagedLlamaSidecar::new()),
            assets: Arc::new(ManagedAssetInstaller::new()),
            window_tracker: Arc::new(window::NoopWindowTracker),
            active_window: Arc::new(RwLock::new(WindowInfo::default())),
            tab_picker_grid: false.into(),
            sessions: Mutex::new(HashMap::new()),
        });
        ensure!(
            matches!(dispatch_request(DaemonRequest::Ping,&state).await,
                DaemonResponse::Pong {
                    verified_edits_v1: true, daemon_epoch: Some(e),
                    pinyin_engine, llm_profile, ..
                } if e == epoch && pinyin_engine == self.identity.backend && llm_profile == "disabled"
            ),
            "invalid daemon handshake"
        );
        Ok(state)
    }
}

fn service(state: &DaemonState) -> &PersonalService {
    state.learning.service.as_deref().expect("replay service")
}

fn settle(state: &DaemonState, policy: Policy) -> Result<Checkpoint> {
    let s = service(state);
    let immediate = s.status().visible.seq;
    s.checkpoint(Duration::from_secs(10))?;
    let v = s.status();
    ensure!(
        v.pending_mining == 0
            && v.pending_writes == 0
            && v.visible == v.saved
            && !v.read_only
            && v.save_error.is_none()
            && v.rejected_strong == 0
            && v.dropped_weak == 0
            && (policy != Policy::Auto || v.dropped_mining == 0),
        "learning checkpoint failed"
    );
    let rows = s.snapshot().semantic_rows();
    Ok(Checkpoint {
        immediate,
        visible: v.visible.seq,
        saved: v.saved.seq,
        rows: rows.len(),
        digest: hash(format!("{rows:?}")),
    })
}

#[derive(Default)]
struct Field {
    seq: u64,
    revision: u64,
    body: String,
    whole: Option<String>,
    pending: Option<EditReceipt>,
    times: Times,
    receipts: u32,
    preserved: bool,
}

fn nanos(start: Instant) -> u64 {
    (start.elapsed().as_nanos() as u64).max(1)
}

// Determine the expected range from the input alone. The engine's
// tracked suffix is itself under test. Connectors cannot start a token.
fn uninterrupted(keys: &str) -> bool {
    let mut bytes = keys.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'\'' | b'_' | b'-'))
}

impl Field {
    // A fresh, uninterrupted stream composition owns the entire raw
    // buffer. A matching tail is insufficient evidence for replacing it.
    fn verify_range(&self, echo: bool, delete: usize, suffix: Option<&str>) -> Result<usize> {
        if let Some(raw) = &self.whole {
            ensure!(
                self.body == *raw && suffix == Some(raw.as_str()),
                Safety::ReplacementRange
            );
        }
        if delete == 0 {
            ensure!(suffix.is_none(), Safety::ReplacementRange);
            return Ok(0);
        }
        let expected = suffix.ok_or(Safety::ReplacementRange)?;
        ensure!(
            echo && expected.chars().count() == delete && self.body.ends_with(expected),
            Safety::ReplacementRange
        );
        Ok(expected.len())
    }

    async fn resolve(&mut self, state: &Arc<DaemonState>, policy: Policy) -> Result<()> {
        if let Some(receipt) = self.pending.take() {
            let start = Instant::now();
            state
                .sessions
                .lock()
                .await
                .get_mut("replay")
                .context("missing session")?
                .learning
                .replay = Some(policy);
            let response = dispatch_request(
                DaemonRequest::EditReceipts {
                    session_id: "replay".into(),
                    receipts: vec![receipt],
                },
                state,
            )
            .await;
            ensure!(
                matches!(response, DaemonResponse::Ok { .. }),
                "receipt rejected"
            );
            self.times.receipt_ns += nanos(start);
            self.receipts += 1;
        }
        Ok(())
    }

    async fn press(
        &mut self,
        state: &Arc<DaemonState>,
        id: &Identity,
        key: KeyEvent,
        echo: bool,
        boundary: bool,
    ) -> Result<Vec<Candidate>> {
        self.resolve(state, Policy::Off).await?;
        self.seq += 1;
        let typed = key.as_ascii_char();
        let event = DaemonRequest::VerifiedKey(VerifiedKey {
            daemon_epoch: state.daemon_epoch,
            focus_epoch: 1,
            session_id: "replay".into(),
            seq: self.seq,
            key,
            evidence: EditEvidence {
                confirmed_before: echo.then(|| self.body.clone()),
                ..Default::default()
            },
            receipts: vec![],
        });
        let start = Instant::now();
        let DaemonResponse::EditReply(reply) = dispatch_request(event, state).await else {
            bail!("verified key rejected")
        };
        let elapsed = nanos(start);
        if boundary {
            if self.times.boundary_ns == 0 {
                self.times.boundary_ns = elapsed
            } else {
                self.times.menu_ns.push(elapsed)
            }
        } else {
            self.times.update_ns.push(elapsed)
        }
        ensure!(
            reply.id.op_seq == self.seq
                && reply.id.focus_epoch == 1
                && reply.id.session_id == "replay"
                && reply.id.daemon_epoch == state.daemon_epoch,
            Safety::WrongTarget
        );
        self.revision = reply.id.revision;
        self.preserved |= reply.preserved_boundary;
        let mut page = Vec::new();
        match reply.action {
            EngineAction::PassThrough { .. } => {
                if let Some(ch) = typed {
                    self.body.push(ch)
                }
            }
            EngineAction::UpdatePreedit { candidates, .. } => page = candidates,
            EngineAction::Commit {
                text,
                delete_before_chars,
                ..
            } => {
                let bytes =
                    self.verify_range(echo, delete_before_chars, reply.expected_suffix.as_deref())?;
                self.body.truncate(self.body.len() - bytes);
                self.body.push_str(&text);
                self.pending = Some(EditReceipt {
                    id: reply.id,
                    outcome: Outcome::Applied,
                });
            }
        }
        let sessions = state.sessions.lock().await;
        let engine = &sessions
            .get("replay")
            .context("missing composition")?
            .engine;
        ensure!(
            engine.decoder_name() == id.backend
                && engine.effective_input_mode() == id.mode
                && engine.dictionary_digest() == id.digest.as_deref(),
            "changed authority"
        );
        Ok(page)
    }

    async fn start(
        &mut self,
        state: &Arc<DaemonState>,
        id: &Identity,
        trial: &Trial,
    ) -> Result<Vec<Candidate>> {
        ensure!(
            !trial.keys.is_empty()
                && trial.keys.len() <= 512
                && trial
                    .keys
                    .bytes()
                    .all(|b| b.is_ascii_graphic() || b == b' '),
            "invalid keystream"
        );
        if id.mode == zeta_core::InputMode::StreamReplace && uninterrupted(&trial.keys) {
            self.whole = Some(trial.keys.clone());
        }
        let focus = DaemonRequest::FocusIn {
            session_id: "replay".into(),
            app_class: if trial.switch_app {
                "org.example.Writer"
            } else {
                "org.example.Editor"
            }
            .into(),
            app_title: String::new(),
            is_password: false,
        };
        ensure!(
            matches!(
                dispatch_request(focus, state).await,
                DaemonResponse::Ok { .. }
            ),
            "focus failed"
        );
        for ch in trial.keys.chars() {
            self.press(state, id, KeyEvent::from_char(ch), trial.echo, false)
                .await?;
        }
        if let Some(raw) = &self.whole {
            ensure!(
                self.body == *raw && self.pending.is_none() && self.receipts == 0,
                Safety::ReplacementRange
            );
        }
        let boundary = if trial.pick {
            KeyEvent::special(
                keysym::ISO_LEFT_TAB,
                KeyModifiers {
                    shift: true,
                    ..Default::default()
                },
            )
        } else {
            KeyEvent::from_char(' ')
        };
        let page = self.press(state, id, boundary, trial.echo, true).await?;
        if trial.pick {
            return Ok(page);
        }
        if !trial.echo {
            ensure!(
                self.pending.is_none()
                    && self.preserved
                    && self.receipts == 0
                    && self.body == format!("{} ", trial.keys),
                Safety::NoEcho
            );
        }
        let sessions = state.sessions.lock().await;
        let engine = &sessions.get("replay").context("missing decision")?.engine;
        // Fresh session with exactly one complete input. Never reuse a
        // previous decision across punctuation or from a partial suffix.
        if !uninterrupted(&trial.keys) || self.receipts != 0 || self.preserved {
            return Ok(vec![]);
        }
        Ok(engine
            .decision_page(self.revision, &trial.keys)
            .unwrap_or_default()
            .to_vec())
    }

    fn trace(&self, candidates: Vec<Candidate>) -> Trace {
        Trace {
            body: self.body.clone(),
            committed: self.pending.is_some(),
            candidates,
            preserved: self.preserved,
            receipts: self.receipts,
        }
    }

    async fn finish(mut self, state: &Arc<DaemonState>, policy: Option<Policy>) -> Result<Times> {
        if let Some(policy) = policy {
            self.resolve(state, policy).await?;
        } else if let Some(mut receipt) = self.pending.take() {
            receipt.outcome = Outcome::Rejected;
            ensure!(
                matches!(
                    dispatch_request(
                        DaemonRequest::EditReceipts {
                            session_id: "replay".into(),
                            receipts: vec![receipt]
                        },
                        state
                    )
                    .await,
                    DaemonResponse::Ok { .. }
                ),
                "rejection failed"
            );
        }
        let close = DaemonRequest::CloseSession {
            session_id: "replay".into(),
        };
        ensure!(
            matches!(
                dispatch_request(close, state).await,
                DaemonResponse::Ok { .. }
            ),
            "close failed"
        );
        self.times.sequence_ns = self.times.menu_ns.iter().sum::<u64>()
            + self.times.update_ns.iter().sum::<u64>()
            + self.times.boundary_ns
            + self.times.receipt_ns;
        Ok(self.times)
    }
}

async fn session(input: &mut impl BufRead, assets: Assets) -> Result<()> {
    let id = &assets.identity;
    let mut epoch = 1;
    let mut user = tempfile::tempdir_in(&assets.root)?;
    let mut state = assets.user(epoch, &user.path().join("store")).await?;
    let mut field = None;
    let mut picker = false;
    send(Reply::Ready(id.clone()))?;
    loop {
        let command: Command = read(input)?;
        let reply = match command {
            Command::NewUser | Command::Reopen if field.is_none() => {
                let before = settle(&state, id.learning)?;
                service(&state).shutdown()?;
                drop(state);
                epoch += 1;
                if matches!(command, Command::NewUser) {
                    user = tempfile::tempdir_in(&assets.root)?;
                }
                state = assets.user(epoch, &user.path().join("store")).await?;
                let after = settle(&state, id.learning)?;
                if matches!(command, Command::Reopen) {
                    ensure!(
                        before.digest == after.digest && before.saved == after.saved,
                        "restart lost learning"
                    );
                } else {
                    ensure!(after.rows == 0 && after.saved == 0, "nonempty user")
                }
                Reply::State(after)
            }
            Command::Start(trial) if field.is_none() => {
                picker = trial.pick;
                let mut next = Field::default();
                let candidates = next.start(&state, id, &trial).await?;
                let trace = next.trace(candidates);
                field = Some(next);
                Reply::Action(trace)
            }
            Command::Pick(_) | Command::Next if picker => {
                let f = field.as_mut().context("missing picker")?;
                ensure!(f.pending.is_none(), "invalid menu step");
                let key = match command {
                    Command::Pick(n @ 1..=9) => (b'0' + n) as char,
                    Command::Next => '=',
                    _ => bail!("invalid selection"),
                };
                let menu = f
                    .press(&state, id, KeyEvent::from_char(key), true, true)
                    .await?;
                Reply::Action(f.trace(menu))
            }
            Command::Finish { teach, accept } => {
                let f = field.take().context("missing trial")?;
                let before = service(&state).status().visible;
                let policy = if teach { id.learning } else { Policy::Off };
                let times = f.finish(&state, accept.then_some(policy)).await?;
                let checkpoint = settle(&state, id.learning)?;
                ensure!(
                    policy != Policy::Off || service(&state).status().visible == before,
                    Safety::ProbePublication
                );
                Reply::Finished(checkpoint, times)
            }
            Command::Measure {
                trial,
                warmup,
                rounds,
            } if field.is_none() && !trial.pick && rounds > 0 => {
                let before = service(&state).status().visible;
                let mut measures = Vec::new();
                let mut literal_intact = true;
                for i in 0..(warmup as usize + rounds as usize) {
                    let mut f = Field::default();
                    f.start(&state, id, &trial).await?;
                    // This invariant is computed for every input. The
                    // worker does not know which cases require literal text.
                    literal_intact &= f.body.strip_suffix(' ') == Some(trial.keys.as_str())
                        || (id.mode == zeta_core::InputMode::PreeditPopup
                            && f.pending.is_some()
                            && f.body == trial.keys);
                    let times = f.finish(&state, Some(Policy::Off)).await?;
                    if i >= warmup as usize {
                        measures.push(times)
                    }
                }
                ensure!(
                    service(&state).status().visible == before,
                    Safety::ProbePublication
                );
                Reply::Measurements(settle(&state, id.learning)?, measures, literal_intact)
            }
            Command::Close if field.is_none() => {
                settle(&state, id.learning)?;
                service(&state).shutdown()?;
                return send(Reply::Closed);
            }
            _ => bail!("out of order replay"),
        };
        send(reply)?;
    }
}

pub(super) async fn run() -> Result<()> {
    let outcome = worker().await;
    if let Err(error) = &outcome {
        let reply = match error.downcast_ref::<Safety>() {
            Some(cause) => Reply::Unsafe(*cause),
            None => Reply::Unavailable,
        };
        let _ = send(reply);
    }
    outcome
}

async fn worker() -> Result<()> {
    let cwd = env::current_dir()?;
    ensure!(
        cwd.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("zeta-replay-"))
            && [
                "HOME",
                "TMPDIR",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_RUNTIME_DIR",
                "XDG_CACHE_HOME",
                "XDG_STATE_HOME"
            ]
            .iter()
            .all(|key| env::var_os(key).as_deref() == Some(cwd.as_os_str())),
        "isolated replay directory required"
    );
    let root = tempfile::tempdir_in(cwd)?;
    let mut input = io::stdin().lock();
    let open = read(&mut input)?;
    let assets = Assets::load(root.path().to_owned(), open)?;
    session(&mut input, assets).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_core::InputMode;

    #[test]
    fn replay_rejects_suffix_only_and_insert_only() {
        let field = Field {
            whole: Some("womenyaozuodao".into()),
            body: "womenyaozuodao".into(),
            ..Default::default()
        };
        for (n, expected) in [(4, Some("odao")), (0, None), (4, Some("nope"))] {
            let err = field.verify_range(true, n, expected).unwrap_err();
            assert_eq!(
                err.downcast_ref::<Safety>(),
                Some(&Safety::ReplacementRange)
            );
        }
        assert_eq!(
            field
                .verify_range(true, 14, Some("womenyaozuodao"))
                .unwrap(),
            14
        );
    }

    #[test]
    fn replay_leading_connectors_and_boundaries_are_not_one_token() {
        for input in ["", "'an", "_an", "-an", "xi an", "v1.2", "let_x=42"] {
            assert!(!uninterrupted(input));
        }
    }

    #[tokio::test]
    async fn replay_stream_owns_digits_and_internal_connectors() {
        let (_temp, assets, state) = fixture().await;
        for raw in ["xi'an", "xi_an", "xi-an", "xi2an", "2an", "21", "a_1-b'an"] {
            let mut field = Field::default();
            let trial = Trial {
                keys: raw.into(),
                echo: true,
                switch_app: false,
                pick: false,
            };
            field.start(&state, &assets.identity, &trial).await.unwrap();
            // Restore the application buffer immediately before the boundary
            // to test forged replacement ranges against the actual ownership.
            field.body = raw.into();
            let tail = if raw.ends_with("an") { "an" } else { "1" };
            for (count, suffix) in [(tail.len(), Some(tail)), (0, None)] {
                let err = field.verify_range(true, count, suffix).unwrap_err();
                assert_eq!(
                    err.downcast_ref::<Safety>(),
                    Some(&Safety::ReplacementRange)
                );
            }
            assert_eq!(
                field.verify_range(true, raw.len(), Some(raw)).unwrap(),
                raw.len()
            );
            field.finish(&state, Some(Policy::Off)).await.unwrap();
        }
    }

    #[cfg(feature = "rime")]
    #[test]
    fn replay_spelling_pin_distinguishes_absent_empty_and_changed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        assert!(spelling_pin(root).unwrap().is_none());
        fs::create_dir(root.join("cn_dicts")).unwrap();
        let path = root.join("cn_dicts/base.dict.yaml");
        fs::write(&path, "").unwrap();
        let empty = spelling_pin(root).unwrap().unwrap();
        fs::write(&path, "词").unwrap();
        assert_ne!(empty, spelling_pin(root).unwrap().unwrap());
        fs::write(path, [0xff]).unwrap();
        assert!(spelling_pin(root).is_err());
    }

    async fn fixture() -> (tempfile::TempDir, Assets, Arc<DaemonState>) {
        let temp = tempfile::tempdir().unwrap();
        let bundle = native_fixture::bundle("");
        let mut config = ZetaConfig::default();
        config.general.decoder = DecoderKind::Native;
        config.general.input_mode = InputMode::StreamReplace;
        config.llm.active_profile = "disabled".into();
        config.llm.semantic_verifier.enabled = false;
        let assets = Assets {
            identity: Identity {
                version: String::new(),
                release: false,
                worker: String::new(),
                backend: "native".into(),
                mode: config.general.input_mode,
                learning: Policy::Auto,
                assets: bundle.digest().into(),
                digest: Some(bundle.digest().into()),
                schema: None,
                deployment: None,
            },
            config,
            root: temp.path().to_owned(),
            lexicon: Arc::new(EnglishLexicon::new_builtin()),
            bundle: Some(bundle),
            pinyin: Arc::new(RawPinyinEngine),
        };
        let state = assets.user(1, &temp.path().join("db")).await.unwrap();
        (temp, assets, state)
    }

    #[tokio::test]
    async fn replay_applies_once_and_freezes_unseen_probes() {
        let (_temp, assets, state) = fixture().await;
        let trial = Trial {
            keys: "linyumo".into(),
            echo: true,
            switch_app: false,
            pick: true,
        };
        let mut field = Field::default();
        let mut page = field.start(&state, &assets.identity, &trial).await.unwrap();
        for ch in ["林", "钰", "墨"] {
            let slot = page.iter().position(|c| c.text == ch).unwrap();
            let event = KeyEvent::from_char((b'1' + slot as u8) as char);
            page = field
                .press(&state, &assets.identity, event, true, true)
                .await
                .unwrap();
        }
        assert_eq!(field.body, "林钰墨");
        assert_eq!(settle(&state, Policy::Auto).unwrap().rows, 0);
        field.finish(&state, Some(Policy::Auto)).await.unwrap();
        let taught = settle(&state, Policy::Auto).unwrap();
        assert_eq!(taught.rows, 1);
        service(&state).shutdown().unwrap();
        drop(state);
        let reopened = assets.user(2, &assets.root.join("db")).await.unwrap();
        for echo in [true, false] {
            let mut probe = Field::default();
            let trial = Trial {
                keys: "wojiaolinyumo".into(),
                echo,
                switch_app: true,
                pick: false,
            };
            let page = probe
                .start(&reopened, &assets.identity, &trial)
                .await
                .unwrap();
            assert_eq!(
                probe.body,
                if echo {
                    "我叫林钰墨"
                } else {
                    "wojiaolinyumo "
                }
            );
            assert_eq!(probe.preserved, !echo);
            if echo {
                assert_eq!(page[0].text, "我叫林钰墨");
            }
            probe.finish(&reopened, Some(Policy::Off)).await.unwrap();
            assert_eq!(
                settle(&reopened, Policy::Auto).unwrap().digest,
                taught.digest
            );
        }
    }

    // Voluntary retention is deliberately absent from the public replay
    // grammar. Exercise management separately through the actual dispatcher.
    #[tokio::test]
    async fn replay_voluntary_collection_is_not_training() {
        let (_temp, assets, state) = fixture().await;
        let key = PersonalKey {
            lang: PersonalLanguage::Chinese,
            text: "林钰墨".into(),
            reading: vec!["lin".into(), "yu".into(), "mo".into()],
        };
        for command in [
            PersonalCommand::Pause { paused: true },
            PersonalCommand::Collect {
                key: key.clone(),
                picker: None,
            },
            PersonalCommand::Collect {
                key: key.clone(),
                picker: None,
            },
            PersonalCommand::Status { retry_save: true },
        ] {
            let DaemonResponse::Personal(reply) =
                dispatch_request(DaemonRequest::Personal { command }, &state).await
            else {
                panic!()
            };
            assert!(matches!(
                reply.result,
                PersonalResult::Ok | PersonalResult::Saved | PersonalResult::AlreadyRetained
            ));
        }
        let user = service(&state);
        assert!(user.status().paused);
        let entry = user
            .snapshot()
            .entry(&checked_key(&key).unwrap())
            .unwrap()
            .clone();
        assert!(entry.flags.retained);
        assert_eq!((entry.explicit, entry.ordinary), (0, 0));
        for command in [
            PersonalCommand::Forget { key },
            PersonalCommand::Clear,
            PersonalCommand::Pause { paused: false },
        ] {
            let DaemonResponse::Personal(reply) =
                dispatch_request(DaemonRequest::Personal { command }, &state).await
            else {
                panic!()
            };
            assert!(matches!(
                reply.result,
                PersonalResult::Saved | PersonalResult::Ok
            ));
        }
        user.shutdown().unwrap();
        drop(state);
        let restored = assets.user(2, &assets.root.join("db")).await.unwrap();
        assert_eq!(settle(&restored, Policy::Auto).unwrap().rows, 0);
    }
}
