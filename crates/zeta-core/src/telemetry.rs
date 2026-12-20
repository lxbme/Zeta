use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const MAX_LATENCY_SAMPLES: usize = 256;

/// Zero-plaintext runtime telemetry snapshot shared between `zeta-daemon`, `zeta-cli`, and GUI.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StatsSnapshot {
    pub uptime_secs: u64,
    pub day_key: String,
    pub total_keystrokes: u64,
    pub l0_passthrough: u64,
    pub l1_sync_evals: u64,
    pub l1_latency_p50_us: u64,
    pub l1_latency_p99_us: u64,
    pub stream_replaces: u64,
    pub tab_picks: u64,
    pub undo_flips: u64,
    pub l2_requests: u64,
    pub l2_errors: u64,
    pub l2_latency_p50_ms: u64,
    pub l2_latency_p99_ms: u64,
    pub semantic_triggers: u64,
    pub semantic_suggestions: u64,
    pub semantic_accepts: u64,
    pub semantic_auto_applies: u64,
    pub semantic_ignores: u64,
    pub semantic_undos: u64,
    pub semantic_errors: u64,
    pub semantic_latency_p50_ms: u64,
    pub semantic_latency_p99_ms: u64,
    pub privacy_password_blocks: u64,
    pub privacy_app_blocks: u64,
    pub privacy_secret_blocks: u64,
    pub cloud_daily_requests: u64,
    pub cloud_daily_prompt_tokens: u64,
    pub cloud_daily_completion_tokens: u64,
    pub cloud_daily_estimated_cost_usd: f64,
    pub cloud_budget_tripped: bool,
    pub daily_max_requests: u32,
    pub daily_max_cost_usd: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedCounters {
    day_key: String,
    total_keystrokes: u64,
    l0_passthrough: u64,
    l1_sync_evals: u64,
    stream_replaces: u64,
    tab_picks: u64,
    undo_flips: u64,
    l2_requests: u64,
    l2_errors: u64,
    semantic_triggers: u64,
    semantic_suggestions: u64,
    semantic_accepts: u64,
    semantic_auto_applies: u64,
    semantic_ignores: u64,
    semantic_undos: u64,
    semantic_errors: u64,
    privacy_password_blocks: u64,
    privacy_app_blocks: u64,
    privacy_secret_blocks: u64,
    cloud_daily_requests: u64,
    cloud_daily_prompt_tokens: u64,
    cloud_daily_completion_tokens: u64,
    cloud_daily_estimated_cost_usd: f64,
}

struct TelemetryInner {
    started_at: Instant,
    counters: PersistedCounters,
    l1_latencies_us: VecDeque<u64>,
    l2_latencies_ms: VecDeque<u64>,
    semantic_latencies_ms: VecDeque<u64>,
    writer: Option<mpsc::SyncSender<Option<mpsc::SyncSender<()>>>>,
    dirty_ops: u64,
}

impl TelemetryInner {
    fn ensure_current_day(&mut self) {
        let today = current_utc_day_key();
        if self.counters.day_key != today {
            self.counters.day_key = today;
            self.counters.cloud_daily_requests = 0;
            self.counters.cloud_daily_prompt_tokens = 0;
            self.counters.cloud_daily_completion_tokens = 0;
            self.counters.cloud_daily_estimated_cost_usd = 0.0;
        }
    }

    fn maybe_flush(&mut self) {
        self.dirty_ops += 1;
        if self.dirty_ops >= 25 {
            self.dirty_ops = 0;
            self.request_flush();
        }
    }

    fn request_flush(&self) {
        if let Some(writer) = &self.writer {
            // One pending snapshot is enough. The worker reads the latest
            // counters when it dequeues this notification.
            let _ = writer.try_send(None);
        }
    }
}

fn save_counters(path: &Path, counters: &PersistedCounters) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(counters) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

/// Thread-safe local telemetry & cloud budget tracker.
pub struct TelemetryStore {
    inner: Arc<Mutex<TelemetryInner>>,
}

impl TelemetryStore {
    pub fn open(persist_path: Option<PathBuf>) -> Self {
        let mut counters = persist_path
            .as_deref()
            .and_then(load_persisted)
            .unwrap_or_default();
        let today = current_utc_day_key();
        if counters.day_key != today {
            counters.day_key = today;
            counters.cloud_daily_requests = 0;
            counters.cloud_daily_prompt_tokens = 0;
            counters.cloud_daily_completion_tokens = 0;
            counters.cloud_daily_estimated_cost_usd = 0.0;
        }
        let inner = Arc::new(Mutex::new(TelemetryInner {
            started_at: Instant::now(),
            counters,
            l1_latencies_us: VecDeque::with_capacity(MAX_LATENCY_SAMPLES),
            l2_latencies_ms: VecDeque::with_capacity(MAX_LATENCY_SAMPLES),
            semantic_latencies_ms: VecDeque::with_capacity(MAX_LATENCY_SAMPLES),
            writer: None,
            dirty_ops: 0,
        }));
        if let Some(path) = persist_path {
            let (writer, queue) = mpsc::sync_channel::<Option<mpsc::SyncSender<()>>>(1);
            let source = Arc::downgrade(&inner);
            std::thread::spawn(move || {
                while let Ok(ack) = queue.recv() {
                    let Some(source) = source.upgrade() else { break };
                    let counters = source.lock().unwrap().counters.clone();
                    save_counters(&path, &counters);
                    if let Some(ack) = ack {
                        let _ = ack.send(());
                    }
                }
            });
            inner.lock().unwrap().writer = Some(writer);
        }
        Self { inner }
    }

    pub fn in_memory() -> Self {
        Self::open(None)
    }

    pub fn record_password_bypass(&self) {
        let mut g = self.inner.lock().unwrap();
        g.counters.total_keystrokes += 1;
        g.counters.l0_passthrough += 1;
        g.counters.privacy_password_blocks += 1;
        g.maybe_flush();
    }

    pub fn record_key_event(
        &self,
        is_passthrough: bool,
        elapsed_us: u64,
        is_stream_replace: bool,
        is_undo_flip: bool,
    ) {
        let mut g = self.inner.lock().unwrap();
        g.counters.total_keystrokes += 1;
        if is_passthrough {
            g.counters.l0_passthrough += 1;
        } else {
            g.counters.l1_sync_evals += 1;
            push_bounded(&mut g.l1_latencies_us, elapsed_us);
        }
        if is_stream_replace {
            g.counters.stream_replaces += 1;
        }
        if is_undo_flip {
            g.counters.undo_flips += 1;
        }
        g.maybe_flush();
    }

    pub fn record_tab_pick(&self) {
        let mut g = self.inner.lock().unwrap();
        g.counters.tab_picks += 1;
        g.maybe_flush();
    }

    pub fn record_l2_result(&self, latency_ms: u64, ok: bool) {
        let mut g = self.inner.lock().unwrap();
        g.counters.l2_requests += 1;
        if ok {
            push_bounded(&mut g.l2_latencies_ms, latency_ms);
        } else {
            g.counters.l2_errors += 1;
        }
        g.maybe_flush();
    }

    pub fn record_semantic_trigger(&self) {
        let mut g = self.inner.lock().unwrap();
        g.counters.semantic_triggers += 1;
        g.maybe_flush();
    }

    pub fn record_semantic_outcome(
        &self,
        latency_ms: u64,
        suggested: bool,
        auto_applied: bool,
        ok: bool,
    ) {
        let mut g = self.inner.lock().unwrap();
        if ok {
            push_bounded(&mut g.semantic_latencies_ms, latency_ms);
            if suggested {
                g.counters.semantic_suggestions += 1;
            }
            if auto_applied {
                g.counters.semantic_auto_applies += 1;
            }
        } else {
            g.counters.semantic_errors += 1;
        }
        g.maybe_flush();
    }

    pub fn record_semantic_accept(&self) {
        let mut g = self.inner.lock().unwrap();
        g.counters.semantic_accepts += 1;
        g.request_flush();
    }

    pub fn record_semantic_ignore(&self) {
        let mut g = self.inner.lock().unwrap();
        g.counters.semantic_ignores += 1;
        g.maybe_flush();
    }

    pub fn record_semantic_undo(&self) {
        let mut g = self.inner.lock().unwrap();
        g.counters.semantic_undos += 1;
        g.request_flush();
    }

    pub fn record_privacy_block(&self, reason: &str) {
        let mut g = self.inner.lock().unwrap();
        if reason.contains("credential") || reason.contains("secret") {
            g.counters.privacy_secret_blocks += 1;
        } else {
            g.counters.privacy_app_blocks += 1;
        }
        g.maybe_flush();
    }

    /// Checks whether a cloud request is permitted under the daily soft circuit breaker.
    pub fn check_cloud_budget(&self, max_requests: u32, max_cost_usd: f64) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap();
        g.ensure_current_day();
        if max_requests > 0 && g.counters.cloud_daily_requests >= max_requests as u64 {
            return Err(format!(
                "daily cloud request limit reached ({}/{})",
                g.counters.cloud_daily_requests, max_requests
            ));
        }
        if max_cost_usd > 0.0 && g.counters.cloud_daily_estimated_cost_usd >= max_cost_usd {
            return Err(format!(
                "daily cloud cost cap reached (${:.4}/${:.4})",
                g.counters.cloud_daily_estimated_cost_usd, max_cost_usd
            ));
        }
        Ok(())
    }

    pub fn record_cloud_usage(
        &self,
        model: &str,
        prompt_tokens: u64,
        completion_tokens: u64,
    ) {
        let mut g = self.inner.lock().unwrap();
        g.ensure_current_day();
        g.counters.cloud_daily_requests += 1;
        g.counters.cloud_daily_prompt_tokens += prompt_tokens;
        g.counters.cloud_daily_completion_tokens += completion_tokens;
        g.counters.cloud_daily_estimated_cost_usd +=
            estimate_cloud_cost_usd(model, prompt_tokens, completion_tokens);
        g.request_flush();
    }

    pub fn snapshot(&self, daily_max_requests: u32, daily_max_cost_usd: f64) -> StatsSnapshot {
        let mut g = self.inner.lock().unwrap();
        g.ensure_current_day();
        let budget_tripped = (daily_max_requests > 0
            && g.counters.cloud_daily_requests >= daily_max_requests as u64)
            || (daily_max_cost_usd > 0.0
                && g.counters.cloud_daily_estimated_cost_usd >= daily_max_cost_usd);

        StatsSnapshot {
            uptime_secs: g.started_at.elapsed().as_secs(),
            day_key: g.counters.day_key.clone(),
            total_keystrokes: g.counters.total_keystrokes,
            l0_passthrough: g.counters.l0_passthrough,
            l1_sync_evals: g.counters.l1_sync_evals,
            l1_latency_p50_us: percentile(&g.l1_latencies_us, 50),
            l1_latency_p99_us: percentile(&g.l1_latencies_us, 99),
            stream_replaces: g.counters.stream_replaces,
            tab_picks: g.counters.tab_picks,
            undo_flips: g.counters.undo_flips,
            l2_requests: g.counters.l2_requests,
            l2_errors: g.counters.l2_errors,
            l2_latency_p50_ms: percentile(&g.l2_latencies_ms, 50),
            l2_latency_p99_ms: percentile(&g.l2_latencies_ms, 99),
            semantic_triggers: g.counters.semantic_triggers,
            semantic_suggestions: g.counters.semantic_suggestions,
            semantic_accepts: g.counters.semantic_accepts,
            semantic_auto_applies: g.counters.semantic_auto_applies,
            semantic_ignores: g.counters.semantic_ignores,
            semantic_undos: g.counters.semantic_undos,
            semantic_errors: g.counters.semantic_errors,
            semantic_latency_p50_ms: percentile(&g.semantic_latencies_ms, 50),
            semantic_latency_p99_ms: percentile(&g.semantic_latencies_ms, 99),
            privacy_password_blocks: g.counters.privacy_password_blocks,
            privacy_app_blocks: g.counters.privacy_app_blocks,
            privacy_secret_blocks: g.counters.privacy_secret_blocks,
            cloud_daily_requests: g.counters.cloud_daily_requests,
            cloud_daily_prompt_tokens: g.counters.cloud_daily_prompt_tokens,
            cloud_daily_completion_tokens: g.counters.cloud_daily_completion_tokens,
            cloud_daily_estimated_cost_usd: g.counters.cloud_daily_estimated_cost_usd,
            cloud_budget_tripped: budget_tripped,
            daily_max_requests,
            daily_max_cost_usd,
        }
    }

    pub fn reset(&self) {
        let mut g = self.inner.lock().unwrap();
        g.counters = PersistedCounters {
            day_key: current_utc_day_key(),
            ..Default::default()
        };
        g.l1_latencies_us.clear();
        g.l2_latencies_ms.clear();
        g.semantic_latencies_ms.clear();
        drop(g);
        self.flush();
    }

    pub fn flush(&self) {
        let writer = self.inner.lock().unwrap().writer.clone();
        if let Some(writer) = writer {
            let (tx, rx) = mpsc::sync_channel(0);
            if writer.send(Some(tx)).is_ok() {
                let _ = rx.recv();
            }
        }
    }
}

fn load_persisted(path: &Path) -> Option<PersistedCounters> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn push_bounded(buf: &mut VecDeque<u64>, val: u64) {
    if buf.len() >= MAX_LATENCY_SAMPLES {
        buf.pop_front();
    }
    buf.push_back(val);
}

fn percentile(buf: &VecDeque<u64>, pct: usize) -> u64 {
    if buf.is_empty() {
        return 0;
    }
    let mut sorted: Vec<u64> = buf.iter().copied().collect();
    sorted.sort_unstable();
    let idx = ((sorted.len() - 1) * pct) / 100;
    sorted[idx]
}

/// Estimates USD cost per request from OpenRouter/provider list prices (USD per 1M tokens).
pub fn estimate_cloud_cost_usd(model: &str, prompt_tokens: u64, completion_tokens: u64) -> f64 {
    let lower = model.to_ascii_lowercase();
    let (in_per_m, out_per_m) = if lower.contains("qwen3-235b") {
        (0.071, 0.10)
    } else if lower.contains("qwen3-30b") {
        (0.08, 0.28)
    } else if lower.contains("gemini-3.1-flash-lite") || lower.contains("gemini-2.5-flash-lite") {
        (0.25, 1.50)
    } else if lower.contains("gemini-2.5-flash") {
        (0.30, 2.50)
    } else if lower.contains("gpt-4o-mini") {
        (0.15, 0.60)
    } else {
        (0.25, 1.00)
    };
    (prompt_tokens as f64 / 1_000_000.0) * in_per_m
        + (completion_tokens as f64 / 1_000_000.0) * out_per_m
}

/// Converts Unix timestamp to `YYYY-MM-DD` (UTC) without external date dependencies.
pub fn current_utc_day_key() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let z = (secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_circuit_breaker_and_percentiles_work() {
        let store = TelemetryStore::in_memory();
        for v in [100, 200, 300, 400, 1000] {
            store.record_key_event(false, v, true, false);
        }
        store.record_password_bypass();
        store.record_cloud_usage("qwen/qwen3-235b-a22b-2507", 500, 10);
        store.record_cloud_usage("qwen/qwen3-235b-a22b-2507", 500, 10);

        assert!(store.check_cloud_budget(5, 0.50).is_ok());
        assert!(store.check_cloud_budget(2, 0.50).is_err());

        let snap = store.snapshot(2, 0.50);
        assert_eq!(snap.l1_sync_evals, 5);
        assert_eq!(snap.l1_latency_p50_us, 300);
        assert_eq!(snap.privacy_password_blocks, 1);
        assert_eq!(snap.cloud_daily_requests, 2);
        assert!(snap.cloud_budget_tripped);
        assert!(snap.cloud_daily_estimated_cost_usd > 0.0);
    }

    #[test]
    fn native_telemetry_coalesces_without_waiting_for_the_writer() {
        let blocked = TelemetryStore::in_memory();
        let (writer, queue) = mpsc::sync_channel(1);
        blocked.inner.lock().unwrap().writer = Some(writer);
        for _ in 0..100 {
            blocked.record_key_event(true, 1, false, false);
            blocked.record_semantic_accept();
        }
        assert!(queue.try_recv().unwrap().is_none());
        assert!(queue.try_recv().is_err());
        assert_eq!(blocked.snapshot(0, 0.).total_keystrokes, 100);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("stats.json");
        let store = TelemetryStore::open(Some(file.clone()));
        for _ in 0..101 {
            store.record_key_event(true, 1, false, false);
        }
        store.flush();
        assert_eq!(load_persisted(&file).unwrap().total_keystrokes, 101);
        store.reset();
        assert_eq!(load_persisted(&file).unwrap().total_keystrokes, 0);
    }
}
