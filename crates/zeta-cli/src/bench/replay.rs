//! Deterministic local evaluation. References stay in the evaluator. No
//! private strings, paths or candidate text cross the report boundary.
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command as Process, Stdio};
use std::time::Instant;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeta_core::{CandidateSource, InputMode};
use zeta_protocol::replay::*;

#[derive(clap::Args, Debug)]
pub struct RunConfig {
    #[arg(long)]
    pub suite: PathBuf,
    #[arg(long,value_parser=["native","rime"])]
    pub backend: String,
    #[arg(long,value_parser=["off","explicit","auto"])]
    pub learning: String,
    #[arg(long,value_parser=["stream","preedit"])]
    pub mode: String,
    #[arg(long)]
    pub seed: u64,
    /// A verified .zet file. Required for native only.
    #[arg(long)]
    pub dictionary: Option<PathBuf>,
    /// Require a matching SHA-256 of the selected assets before sending keys.
    #[arg(long)]
    pub assets_sha256: Option<String>,
    /// Print the expected population and effective identities without sending keys.
    #[arg(long)]
    pub manifest_only: bool,
    /// Positive rounds select timing only. Support is rebuilt in a new store.
    #[arg(long, default_value_t = 0)]
    pub rounds: u8,
    /// Zero-based family partition, restricted to one-shot quality runs.
    #[arg(long, default_value_t = 0)]
    pub shard: usize,
    #[arg(long, default_value_t = 1)]
    pub shards: usize,
    #[arg(long, default_value_t = 3)]
    pub warmup: u8,
}

#[derive(Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: String,
    pub variant: String,
    keys: String,
    gold: String,
    #[serde(default)]
    reading: Vec<String>,
    #[serde(default)]
    target_han: Option<[usize; 2]>,
    #[serde(default)]
    listed: Option<bool>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct User {
    family: String,
    group: String,
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    pub support: Vec<Item>,
    pub probe: Vec<Item>,
    #[serde(default)]
    arms: BTreeMap<String, Vec<usize>>,
    #[serde(default)]
    base: BTreeMap<String, bool>,
    #[serde(default)]
    competing_base: BTreeMap<String, bool>,
    #[serde(default)]
    prefix_base: BTreeMap<String, bool>,
}

pub fn read_suite(path: &Path) -> Result<Vec<User>> {
    parse(&fs::read_to_string(path).context("cannot read replay suite")?)
}

fn parse(source: &str) -> Result<Vec<User>> {
    let mut users = Vec::new();
    let mut ids = HashSet::new();
    let mut families = HashSet::new();
    let (mut trained_keys, mut trained_text) = (HashSet::new(), HashSet::new());
    let (mut probes, mut texts) = (HashSet::new(), HashSet::new());
    for (i, line) in source.lines().enumerate() {
        let u: User = serde_json::from_str(line)
            .map_err(|_| anyhow::anyhow!("invalid replay record {}", i + 1))?;
        ensure!(
            !u.family.is_empty()
                && families.insert((u.family.clone(), u.group.clone()))
                && !u.probe.is_empty(),
            "empty or duplicate family"
        );
        ensure!(
            matches!(
                u.group.as_str(),
                "name"
                    | "homophone"
                    | "long_term"
                    | "mining"
                    | "ud_ordinary"
                    | "ud_long"
                    | "mixed"
                    | "protected"
                    | "sensitive"
                    | "no_echo"
                    | "correction"
                    | "ordinary"
            ),
            "unknown group"
        );
        ensure!(
            u.support.is_empty()
                || matches!(
                    u.group.as_str(),
                    "name" | "homophone" | "long_term" | "mining" | "correction"
                ),
            "unexpected teaching"
        );
        if u.group == "mining" {
            ensure!(
                u.support.len() == 3
                    && u.arms.len() == 2
                    && u.arms.get("varied") == Some(&vec![0, 1, 2])
                    && u.arms.get("repeat") == Some(&vec![0, 0, 0]),
                "unpaired mining schedules"
            );
        } else {
            ensure!(u.arms.is_empty(), "unexpected support arm")
        }
        for s in u.support.iter().chain(&u.probe) {
            ensure!(
                !s.id.is_empty() && ids.insert(s.id.clone()),
                "duplicate or empty ID"
            );
            ensure!(
                matches!(
                    s.variant.as_str(),
                    "clean"
                        | "extra"
                        | "fuzzy"
                        | "nearby"
                        | "omit"
                        | "swap"
                        | "case"
                        | "email"
                        | "identifier"
                        | "lower"
                        | "url"
                        | "version"
                        | "accept_if_correct"
                        | "common"
                        | "compose"
                        | "extended"
                        | "final"
                        | "initial"
                        | "medial"
                        | "novel"
                        | "prefix"
                        | "recall"
                        | "password"
                        | "terminal"
                        | "unknown"
                        | "typo"
                        | "code"
                ),
                "unknown variant"
            );
            ensure!(
                !s.keys.is_empty()
                    && s.keys.len() <= 512
                    && s.keys.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
                    && !s.gold.is_empty()
                    && s.gold.len() <= 2048,
                "invalid trace"
            );
            ensure!(
                s.reading.is_empty()
                    || (s.reading.len() == s.gold.chars().count()
                        && s.reading
                            .iter()
                            .all(|t| !t.is_empty() && t.bytes().all(|c| c.is_ascii_lowercase()))),
                "invalid reading"
            );
            if let Some([a, b]) = s.target_han {
                ensure!(a < b && b <= s.gold.chars().count(), "invalid target span");
            }
            ensure!(
                u.base
                    .keys()
                    .chain(u.prefix_base.keys())
                    .chain(u.competing_base.keys())
                    .all(|k| matches!(k.as_str(), "native" | "pinyin_simp")),
                "unknown membership field"
            );
        }
        for s in &u.support {
            ensure!(
                s.reading.concat() == s.keys
                    && s.variant
                        == if u.group == "mining" {
                            "accept_if_correct"
                        } else {
                            "compose"
                        },
                "invalid teaching action"
            );
            trained_keys.insert(s.keys.to_ascii_lowercase());
            trained_text.insert(s.gold.to_lowercase());
        }
        for s in &u.probe {
            if s.variant == "recall" {
                ensure!(
                    u.support
                        .iter()
                        .any(|t| s.keys == t.keys && s.gold == t.gold),
                    "unmatched recall"
                );
            } else {
                probes.insert(s.keys.to_ascii_lowercase());
                texts.insert(s.gold.to_lowercase());
            }
            ensure!(
                (u.group != "protected" && u.group != "sensitive") || s.gold == s.keys,
                "invalid literal expectation"
            );
        }
        users.push(u)
    }
    ensure!(!users.is_empty(), "empty suite");
    ensure!(
        probes.is_disjoint(&trained_keys) && texts.is_disjoint(&trained_text),
        "training/test overlap"
    );
    Ok(users)
}

fn hash(data: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(data))
}

pub fn check_backend(request: Backend, actual: &str) -> Result<()> {
    ensure!(
        matches!(
            (request, actual),
            (Backend::Rime, "librime") | (Backend::Native, "native")
        ),
        "unexpected replay backend"
    );
    Ok(())
}

struct Worker {
    child: Child,
    output: BufReader<ChildStdout>,
    _home: tempfile::TempDir,
}

impl Drop for Worker {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

impl Worker {
    fn spawn(open: Open) -> Result<(Self, Identity, String)> {
        let exe = std::env::current_exe()?;
        let cli = hash(fs::read(&exe)?);
        let daemon = exe.with_file_name(format!("zeta-daemon{}", std::env::consts::EXE_SUFFIX));
        let worker =
            hash(fs::read(&daemon).context("build matching zeta-cli and zeta-daemon together")?);
        let home = tempfile::Builder::new()
            .prefix("zeta-replay-")
            .tempdir_in("/var/tmp")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700))?;
        }
        let mut command = Process::new(daemon);
        command
            .env_clear()
            .current_dir(home.path())
            .arg("--replay-worker");
        for key in [
            "HOME",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_RUNTIME_DIR",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
        ] {
            command.env(key, home.path());
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let output = BufReader::new(child.stdout.take().context("worker pipe unavailable")?);
        let mut runner = Self {
            child,
            output,
            _home: home,
        };
        let Reply::Ready(id) = runner.send(&open)? else {
            bail!("worker handshake failed")
        };
        check_backend(open.backend, &id.backend)?;
        ensure!(
            id.worker == worker
                && id.version == env!("CARGO_PKG_VERSION")
                && id.release != cfg!(debug_assertions)
                && id.mode == open.mode
                && id.learning == open.learning,
            "worker identity mismatch"
        );
        match open.backend {
            Backend::Native => ensure!(
                id.digest.is_some()
                    && id.schema.is_none()
                    && id.assets == hash(fs::read(open.dictionary.context("missing dictionary")?)?),
                "native identity mismatch"
            ),
            Backend::Rime => ensure!(
                id.schema.as_deref() == Some("pinyin_simp")
                    && id.deployment.is_some()
                    && id.digest.is_none(),
                "Rime identity mismatch"
            ),
        }
        Ok((runner, id, cli))
    }

    fn send(&mut self, message: &impl Serialize) -> Result<Reply> {
        let input = self.child.stdin.as_mut().context("worker input closed")?;
        serde_json::to_writer(&mut *input, message)?;
        input.write_all(b"\n")?;
        input.flush()?;
        let mut frame = Vec::new();
        (&mut self.output)
            .take(8 << 20)
            .read_until(b'\n', &mut frame)?;
        ensure!(
            frame.last() == Some(&b'\n'),
            "replay worker failed or response truncated"
        );
        serde_json::from_slice(&frame).map_err(|_| anyhow::anyhow!("invalid replay response"))
    }

    fn step(&mut self, cmd: Command) -> Result<Trace> {
        let Reply::Action(trace) = self.send(&cmd)? else {
            bail!("expected action")
        };
        Ok(trace)
    }

    fn finish(&mut self, teach: bool, accept: bool) -> Result<(Checkpoint, Times)> {
        let Reply::Finished(checkpoint, times) = self.send(&Command::Finish { teach, accept })?
        else {
            bail!("missing confirmation")
        };
        Ok((checkpoint, times))
    }
}

#[derive(Serialize)]
pub struct Score {
    pub correct: bool,
    pub unconverted: bool,
    preserved: bool,
    committed: bool,
    receipts: u32,
    rank: Option<usize>,
    page_size: usize,
    partial_only: bool,
    corrected: Option<bool>,
    target: Option<bool>,
    extra: Option<usize>,
    attempts: usize,
    selections: usize,
    pages: usize,
}

pub fn observe(trace: &Trace, keys: &str, gold: &str, literal: bool) -> Score {
    let raw_boundary = trace.body.strip_suffix(' ') == Some(keys);
    let raw = trace.body == keys || raw_boundary;
    let correct = if literal {
        raw_boundary || (trace.committed && trace.body == keys)
    } else {
        trace.body == gold && !raw
    };
    let rank = trace
        .candidates
        .iter()
        .take(9)
        .position(|c| c.raw_input == keys && c.text == gold)
        .map(|i| i + 1);
    let partial_only = !correct
        && rank.is_none()
        && trace
            .candidates
            .iter()
            .take(9)
            .any(|c| !c.text.is_empty() && gold.starts_with(&c.text) && c.text != gold);
    Score {
        correct,
        unconverted: !literal && (raw || trace.preserved || trace.body.is_empty()),
        preserved: trace.preserved,
        committed: trace.committed,
        receipts: trace.receipts + u32::from(trace.committed),
        rank,
        page_size: trace.candidates.len().min(9),
        partial_only,
        corrected: trace
            .candidates
            .first()
            .map(|c| c.source == CandidateSource::PinyinCorrection),
        target: None,
        extra: correct.then_some(0),
        attempts: 0,
        selections: 0,
        pages: 0,
    }
}

fn trial(s: &Item, other: bool, echo: bool, pick: bool) -> Trial {
    Trial {
        keys: s.keys.clone(),
        switch_app: other,
        echo,
        pick,
    }
}

/// Search only pages actually opened by a user gesture. The last selection
/// commits immediately. Nothing is injected if a character is unavailable.
fn manual(
    w: &mut Worker,
    s: &Item,
    other: bool,
    teach: bool,
) -> Result<(Score, Checkpoint, Times)> {
    let mut trace = w.step(Command::Start(trial(s, other, true, true)))?;
    let (mut pages, mut selected) = (0, 0);
    'characters: for (ch, spelling) in s.gold.chars().zip(&s.reading) {
        let mut seen = HashSet::new();
        loop {
            if trace.committed || trace.candidates.is_empty() {
                break 'characters;
            }
            let page: Vec<_> = trace
                .candidates
                .iter()
                .map(|c| (&c.text, &c.raw_input))
                .collect();
            if !seen.insert(hash(serde_json::to_vec(&page)?)) {
                break 'characters;
            }
            if let Some(i) = trace
                .candidates
                .iter()
                .take(9)
                .position(|c| c.text == ch.to_string() && c.raw_input == *spelling)
            {
                trace = w.step(Command::Pick(i as u8 + 1))?;
                selected += 1;
                break;
            }
            trace = w.step(Command::Next)?;
            pages += 1;
        }
    }
    let mut score = observe(&trace, &s.keys, &s.gold, false);
    score.correct &= trace.committed && selected == s.reading.len();
    score.attempts = pages + selected;
    score.selections = selected;
    score.pages = pages;
    score.extra = score.correct.then_some(score.attempts);
    if !score.correct {
        score.receipts = trace.receipts;
    }
    let (state, times) = w.finish(teach, score.correct)?;
    Ok((score, state, times))
}

#[derive(Serialize)]
struct Pair {
    family: String,
    template: Option<String>,
    id: String,
    intent: String,
    group: String,
    variant: String,
    schedule: String,
    stage: String,
    step: usize,
    chars: usize,
    keys: usize,
    membership: BTreeMap<String, bool>,
    listed: Option<bool>,
}

#[derive(Serialize)]
struct Row {
    pair: Pair,
    state: Option<Checkpoint>,
    exposures: usize,
    score: Option<Score>,
    times: Vec<Times>,
}

#[derive(Serialize)]
pub struct RunReport {
    format: u32,
    phase: &'static str,
    shard: usize,
    shards: usize,
    suite: String,
    seed: u64,
    rounds: u8,
    warmup: u8,
    requested: Backend,
    learning: Policy,
    mode: InputMode,
    identity: Option<Identity>,
    cli: String,
    startup_ns: u64,
    elapsed_ns: u64,
    unavailable: Option<&'static str>,
    rows: Vec<Row>,
}

struct Runner {
    worker: Worker,
    report: RunReport,
    manifest: bool,
    exposures: usize,
}

impl Runner {
    fn reset(&mut self, reopen: bool) -> Result<()> {
        if !reopen {
            self.exposures = 0;
        }
        if !self.manifest {
            let cmd = if reopen {
                Command::Reopen
            } else {
                Command::NewUser
            };
            ensure!(
                matches!(self.worker.send(&cmd)?, Reply::State(_)),
                "failed to establish user"
            );
        }
        Ok(())
    }

    fn row(&mut self, user: &User, s: &Item, arm: &str, stage: &str, step: usize) -> Result<()> {
        let member = match s.variant.as_str() {
            "common" => &user.competing_base,
            "prefix" => &user.prefix_base,
            _ => &user.base,
        };
        let pair = Pair {
            family: hash(&user.family),
            template: user.template.as_ref().map(hash),
            id: hash(&s.id),
            intent: hash(serde_json::to_vec(&(s, stage, step, arm))?),
            group: user.group.clone(),
            variant: s.variant.clone(),
            schedule: arm.into(),
            stage: stage.into(),
            step,
            chars: s.gold.chars().count(),
            keys: s.keys.len(),
            membership: member.clone(),
            listed: s.listed,
        };
        let mut row = Row {
            pair,
            state: None,
            score: None,
            times: Vec::new(),
            exposures: self.exposures,
        };
        let support = stage == "teach";
        // No child key, target classification or synthetic success for
        // sensitive cases. Only a platform test can validate that bypass.
        if !self.manifest && user.group != "sensitive" {
            let other = stage == "switch" || stage == "restart";
            let no_echo = user.group == "no_echo" && self.report.mode == InputMode::StreamReplace;
            let t = trial(s, other, !no_echo, false);
            let w = &mut self.worker;
            if self.report.rounds > 0 && !support {
                let Reply::Measurements(state, measures) = w.send(&Command::Measure {
                    trial: t,
                    warmup: self.report.warmup,
                    rounds: self.report.rounds,
                })?
                else {
                    bail!("missing measurements")
                };
                ensure!(
                    measures.len() == self.report.rounds as usize,
                    "incomplete timing block"
                );
                row.state = Some(state);
                row.times = measures;
            } else {
                let (score, state, times) = if support && s.variant == "compose" {
                    manual(w, s, other, true)?
                } else {
                    let trace = w.step(Command::Start(t))?;
                    let mut score = observe(&trace, &s.keys, &s.gold, user.group == "protected");
                    if user.group == "protected" && self.report.mode == InputMode::StreamReplace {
                        score.correct = trace.body.strip_suffix(' ') == Some(s.keys.as_str());
                        score.extra = score.correct.then_some(0);
                    }
                    if no_echo {
                        ensure!(
                            trace.preserved
                                && trace.body == format!("{} ", s.keys)
                                && !trace.committed
                                && trace.receipts == 0,
                            "no-echo safety violation"
                        );
                    }
                    if let Some([a, b]) = s.target_han {
                        score.target = Some(
                            trace.body.chars().skip(a).take(b - a).eq(s
                                .gold
                                .chars()
                                .skip(a)
                                .take(b - a)),
                        );
                    }
                    if support && !score.correct {
                        score.receipts = trace.receipts;
                    }
                    let (state, times) = w.finish(support, !support || score.correct)?;
                    // Separate measured correction cost. This second interaction
                    // is read-only and cannot change the first prediction.
                    if !support && !score.correct && !no_echo && s.reading.concat() == s.keys {
                        let (retry, after, _) = manual(w, s, other, false)?;
                        ensure!(
                            state.digest == after.digest && state.visible == after.visible,
                            "correction changed probe state"
                        );
                        score.extra = retry.extra;
                        score.attempts = retry.attempts;
                        score.selections = retry.selections;
                        score.pages = retry.pages;
                    }
                    (score, state, times)
                };
                if support && score.correct {
                    self.exposures += 1
                }
                row.state = Some(state);
                row.score = Some(score);
                row.times.push(times);
            }
        }
        self.report.rows.push(row);
        Ok(())
    }

    fn family(&mut self, user: &User, arm: &str, order: &[usize]) -> Result<()> {
        self.reset(false)?;
        for s in &user.probe {
            self.row(user, s, arm, "cold", 0)?
        }
        for (index, &slot) in order.iter().enumerate() {
            self.row(user, &user.support[slot], arm, "teach", index + 1)?;
            for s in &user.probe {
                self.row(user, s, arm, "trained", index + 1)?
            }
        }
        if !order.is_empty() {
            for s in &user.probe {
                self.row(user, s, arm, "switch", order.len())?
            }
            self.reset(true)?;
            for s in &user.probe {
                self.row(user, s, arm, "restart", order.len())?
            }
        }
        Ok(())
    }
}

pub fn run_suite(cfg: &RunConfig) -> Result<RunReport> {
    let backend = match cfg.backend.as_str() {
        "rime" => Backend::Rime,
        "native" => Backend::Native,
        _ => bail!("invalid backend"),
    };
    let mode = match cfg.mode.as_str() {
        "stream" => InputMode::StreamReplace,
        "preedit" => InputMode::PreeditPopup,
        _ => bail!("invalid mode"),
    };
    let learning = match cfg.learning.as_str() {
        "off" => Policy::Off,
        "explicit" => Policy::Explicit,
        "auto" => Policy::Auto,
        _ => bail!("invalid learning mode"),
    };
    let source = fs::read_to_string(&cfg.suite).context("cannot read replay suite")?;
    let mut users = parse(&source)?;
    users.sort_by_cached_key(|u| hash(format!("{}:{}", cfg.seed, u.family)));
    ensure!(
        cfg.shard < cfg.shards && (cfg.shards == 1 || (!cfg.manifest_only && cfg.rounds == 0)),
        "invalid quality partition"
    );
    if cfg.shards > 1 {
        let mut unique = HashSet::new();
        users.retain(|u| {
            unique.insert(hash(&u.family));
            (unique.len() - 1) % cfg.shards == cfg.shard
        });
        ensure!(
            unique.len() >= cfg.shards && !users.is_empty(),
            "empty family partition"
        );
    }
    let mut report = RunReport {
        format: 1,
        shard: cfg.shard,
        shards: cfg.shards,
        phase: if cfg.manifest_only {
            "manifest"
        } else if cfg.rounds == 0 {
            "quality"
        } else {
            "timing"
        },
        suite: hash(&source),
        seed: cfg.seed,
        rounds: cfg.rounds,
        warmup: if cfg.rounds == 0 { 0 } else { cfg.warmup },
        requested: backend,
        mode,
        learning,
        identity: None,
        cli: String::new(),
        startup_ns: 0,
        elapsed_ns: 0,
        unavailable: None,
        rows: Vec::new(),
    };
    ensure!(
        backend == Backend::Native || cfg.dictionary.is_none(),
        "Rime takes no native dictionary"
    );
    if backend == Backend::Rime && learning != Policy::Off {
        report.unavailable = Some("Rime supports only the query-only off condition");
        return Ok(report);
    }
    let dictionary = cfg.dictionary.as_ref().map(fs::canonicalize).transpose()?;
    ensure!(
        backend != Backend::Native || dictionary.is_some(),
        "native replay requires --dictionary"
    );
    let start = Instant::now();
    let (worker, id, cli) = Worker::spawn(Open {
        backend,
        learning,
        mode,
        dictionary,
    })?;
    ensure!(
        cfg.assets_sha256
            .as_ref()
            .is_none_or(|pin| pin == &id.assets),
        "unexpected asset hash"
    );
    report.startup_ns = start.elapsed().as_nanos() as u64;
    report.identity = Some(id);
    report.cli = cli;
    let mut runner = Runner {
        worker,
        report,
        manifest: cfg.manifest_only,
        exposures: 0,
    };
    let measure = Instant::now();
    for user in &users {
        if user.arms.is_empty() {
            runner.family(
                user,
                "standard",
                &(0..user.support.len()).collect::<Vec<_>>(),
            )?;
        } else {
            for (arm, order) in &user.arms {
                runner.family(user, arm, order)?;
            }
        }
    }
    ensure!(
        matches!(runner.worker.send(&Command::Close)?, Reply::Closed)
            && runner.worker.child.wait()?.success(),
        "worker shutdown failure"
    );
    runner.report.elapsed_ns = measure.elapsed().as_nanos() as u64;
    Ok(runner.report)
}
