use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, OnceLock};

enum TelemetryMsg {
    Write { path: PathBuf, line: String },
    Flush(mpsc::SyncSender<()>),
}

const TELEMETRY_QUEUE_CAPACITY: usize = 4096;

fn write_batch_grouped(batch: Vec<(PathBuf, String)>) {
    let mut by_path: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for (path, line) in batch {
        by_path.entry(path).or_default().push(line);
    }
    for (path, lines) in by_path {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
            let mut writer = BufWriter::new(file);
            for line in lines {
                let _ = writeln!(writer, "{}", line);
            }
            let _ = writer.flush();
        }
    }
}

fn run_writer_loop(
    rx: mpsc::Receiver<TelemetryMsg>,
    #[cfg(test)] gate: Option<std::sync::Arc<std::sync::Mutex<()>>>,
) {
    while let Ok(first) = rx.recv() {
        #[cfg(test)]
        if let Some(ref lock) = gate {
            let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        }
        let mut batch: Vec<(PathBuf, String)> = Vec::new();
        let mut flushes: Vec<mpsc::SyncSender<()>> = Vec::new();
        let mut push_msg = |msg: TelemetryMsg| match msg {
            TelemetryMsg::Write { path, line } => batch.push((path, line)),
            TelemetryMsg::Flush(ack) => flushes.push(ack),
        };
        push_msg(first);
        while let Ok(next) = rx.try_recv() {
            push_msg(next);
        }
        if !batch.is_empty() {
            write_batch_grouped(batch);
        }
        for ack in flushes {
            let _ = ack.send(());
        }
    }
}

fn spawn_writer(
    name: &str,
    #[cfg(test)] gate: Option<std::sync::Arc<std::sync::Mutex<()>>>,
) -> mpsc::SyncSender<TelemetryMsg> {
    let (tx, rx) = mpsc::sync_channel::<TelemetryMsg>(TELEMETRY_QUEUE_CAPACITY);
    let _ = std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            run_writer_loop(
                rx,
                #[cfg(test)]
                gate,
            );
        });
    tx
}

fn telemetry_sender() -> &'static mpsc::SyncSender<TelemetryMsg> {
    static SENDER: OnceLock<mpsc::SyncSender<TelemetryMsg>> = OnceLock::new();
    SENDER.get_or_init(|| {
        spawn_writer(
            "mem-telemetry-writer",
            #[cfg(test)]
            None,
        )
    })
}

fn flush_sender(sender: &mpsc::SyncSender<TelemetryMsg>) {
    let (ack_tx, ack_rx) = mpsc::sync_channel(1);
    if sender.send(TelemetryMsg::Flush(ack_tx)).is_ok() {
        let _ = ack_rx.recv_timeout(std::time::Duration::from_secs(5));
    }
}

/// Flush any queued telemetry writes to disk before reading stats.
pub fn flush() {
    flush_sender(telemetry_sender());
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ToolCallTelemetry {
    pub timestamp: DateTime<Utc>,
    pub tool_name: String,
    pub response_bytes: usize,
    pub latency_ms: u128,
    pub is_error: bool,
    #[serde(default)]
    pub estimated_tokens: usize,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ToolStats {
    pub count: usize,
    pub total_bytes: usize,
    pub total_latency_ms: u128,
    pub error_count: usize,
    #[serde(default)]
    pub total_estimated_tokens: usize,
}

/// Resolve the telemetry file path.
///
/// Telemetry is per-host runtime state, not knowledge — it must not live under
/// `pkb_root`, which may be a synced directory (see issue #260).
///
/// Resolution order:
/// 1. `$MEM_TELEMETRY_PATH` (explicit override)
/// 2. `$XDG_STATE_HOME/mem/telemetry.jsonl` (Linux default `~/.local/state/mem/...`)
/// 3. `~/.local/state/mem/telemetry.jsonl` (macOS / Windows fallback — `dirs::state_dir()`
///    is `None` outside Linux, so we synthesise the same XDG-style path under `$HOME`).
pub fn telemetry_path() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("MEM_TELEMETRY_PATH") {
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    let base = dirs::state_dir().or_else(|| dirs::home_dir().map(|h| h.join(".local/state")))?;
    Some(base.join("mem").join("telemetry.jsonl"))
}

fn record_call_with_sender(
    sender: &mpsc::SyncSender<TelemetryMsg>,
    path: &Path,
    tool_name: &str,
    response_bytes: usize,
    latency_ms: u128,
    is_error: bool,
) {
    let entry = ToolCallTelemetry {
        timestamp: Utc::now(),
        tool_name: tool_name.to_string(),
        response_bytes,
        latency_ms,
        is_error,
        estimated_tokens: response_bytes / 4,
    };

    if let Ok(json) = serde_json::to_string(&entry) {
        if let Err(err) = sender.try_send(TelemetryMsg::Write {
            path: path.to_path_buf(),
            line: json,
        }) {
            tracing::debug!("telemetry queue full or closed, dropping record_call: {err}");
        }
    }
}

fn record_call_to_path(
    path: &Path,
    tool_name: &str,
    response_bytes: usize,
    latency_ms: u128,
    is_error: bool,
) {
    record_call_with_sender(
        telemetry_sender(),
        path,
        tool_name,
        response_bytes,
        latency_ms,
        is_error,
    );
}

pub fn record_call(tool_name: &str, response_bytes: usize, latency_ms: u128, is_error: bool) {
    let Some(telemetry_path) = telemetry_path() else {
        return;
    };
    record_call_to_path(
        &telemetry_path,
        tool_name,
        response_bytes,
        latency_ms,
        is_error,
    );
}

fn read_stats_from_file(path: &Path) -> HashMap<String, ToolStats> {
    let mut stats: HashMap<String, ToolStats> = HashMap::new();
    if let Ok(file) = File::open(path) {
        let reader = BufReader::new(file);
        for line in reader.lines().map_while(Result::ok) {
            if let Ok(entry) = serde_json::from_str::<ToolCallTelemetry>(&line) {
                let s = stats.entry(entry.tool_name).or_default();
                s.count += 1;
                s.total_bytes += entry.response_bytes;
                s.total_latency_ms += entry.latency_ms;
                s.total_estimated_tokens += if entry.estimated_tokens > 0 {
                    entry.estimated_tokens
                } else {
                    entry.response_bytes / 4
                };
                if entry.is_error {
                    s.error_count += 1;
                }
            }
        }
    }
    stats
}

fn get_stats_from_path_with_sender(
    sender: &mpsc::SyncSender<TelemetryMsg>,
    path: &Path,
) -> HashMap<String, ToolStats> {
    flush_sender(sender);
    read_stats_from_file(path)
}

fn get_stats_from_path(path: &Path) -> HashMap<String, ToolStats> {
    get_stats_from_path_with_sender(telemetry_sender(), path)
}

pub fn get_stats() -> HashMap<String, ToolStats> {
    let Some(telemetry_path) = telemetry_path() else {
        flush();
        return HashMap::new();
    };
    get_stats_from_path(&telemetry_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier, Mutex};

    // Tests in this module mutate the process-wide MEM_TELEMETRY_PATH env var.
    // Serialise them via a mutex since cargo test runs tests in parallel by default
    // and serial_test is not a crate dependency.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvVarGuard {
        key: &'static str,
        prev: Option<OsString>,
    }

    impl EnvVarGuard {
        fn set(key: &'static str, val: &Path) -> Self {
            let prev = std::env::var_os(key);
            std::env::set_var(key, val);
            Self { key, prev }
        }

        fn remove(key: &'static str) -> Self {
            let prev = std::env::var_os(key);
            std::env::remove_var(key);
            Self { key, prev }
        }
    }

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }

    #[test]
    fn telemetry_path_respects_env_override() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let unique = dir.path().join("mem-telemetry-test-override.jsonl");
        let _env = EnvVarGuard::set("MEM_TELEMETRY_PATH", &unique);
        let resolved = telemetry_path().expect("env override resolves");
        assert_eq!(resolved, unique);
    }

    #[test]
    fn telemetry_path_default_is_under_state_dir() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _env = EnvVarGuard::remove("MEM_TELEMETRY_PATH");
        let resolved = telemetry_path().expect("default path resolves on this host");
        assert!(resolved.ends_with("mem/telemetry.jsonl"));
    }

    #[test]
    fn record_and_read_roundtrip_via_env_override() {
        let dir = tempfile::tempdir().expect("tempdir");
        let env_path = dir.path().join("env-telemetry.jsonl");
        {
            let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _env = EnvVarGuard::set("MEM_TELEMETRY_PATH", &env_path);
            let resolved = telemetry_path().expect("env override resolves");
            assert_eq!(resolved, env_path);
        }

        // Write and read against an explicit path so concurrent tests invoking
        // record_call() via MEM_TELEMETRY_PATH cannot pollute these counts.
        let roundtrip_path = dir.path().join("roundtrip-telemetry.jsonl");
        record_call_to_path(&roundtrip_path, "search", 123, 7, false);
        record_call_to_path(&roundtrip_path, "search", 456, 9, true);
        record_call_to_path(&roundtrip_path, "get_document", 10, 1, false);

        let stats = get_stats_from_path(&roundtrip_path);
        let s = stats.get("search").expect("search recorded");
        assert_eq!(s.count, 2);
        assert_eq!(s.total_bytes, 579);
        assert_eq!(s.total_estimated_tokens, 123 / 4 + 456 / 4);
        assert_eq!(s.error_count, 1);
        let g = stats.get("get_document").expect("get_document recorded");
        assert_eq!(g.count, 1);
        assert_eq!(g.total_estimated_tokens, 10 / 4);

        // Drain any queued writes to env_path before TempDir drops.
        flush();
    }

    #[tokio::test]
    async fn record_call_enqueues_nonblockingly_off_caller_thread_and_get_stats_flushes() {
        let dir = tempfile::tempdir().expect("tempdir");

        // 1. Deterministic non-blocking proof on an isolated gated writer:
        // hold the writer gate across enqueue calls so disk I/O cannot race the check,
        // proving caller threads return before any file creation/write occurs.
        let gate = Arc::new(Mutex::new(()));
        let gated_tx = spawn_writer("mem-telemetry-gated-test", Some(Arc::clone(&gate)));
        let gated_path = dir.path().join("gated-telemetry.jsonl");

        let gate_guard = gate.lock().unwrap_or_else(|e| e.into_inner());
        record_call_with_sender(&gated_tx, &gated_path, "search", 100, 5, false);
        record_call_with_sender(&gated_tx, &gated_path, "hydrate", 200, 8, false);
        std::thread::yield_now();
        assert!(
            !gated_path.exists(),
            "enqueue wrote synchronously before background writer could proceed"
        );
        for i in 0..20 {
            record_call_with_sender(&gated_tx, &gated_path, "get_task", 50 + i, 2, false);
        }
        assert!(!gated_path.exists());
        drop(gate_guard);

        let gated_stats = get_stats_from_path_with_sender(&gated_tx, &gated_path);
        assert_eq!(gated_stats.get("search").map(|s| s.count), Some(1));
        assert_eq!(gated_stats.get("hydrate").map(|s| s.count), Some(1));
        assert_eq!(gated_stats.get("get_task").map(|s| s.count), Some(20));

        // 2. Roundtrip on the global writer via an isolated path (never collides with
        // parallel tool-call tests invoking record_call()).
        let global_path = dir.path().join("global-telemetry.jsonl");
        record_call_to_path(&global_path, "search", 100, 5, false);
        record_call_to_path(&global_path, "hydrate", 200, 8, false);
        for i in 0..20 {
            record_call_to_path(&global_path, "get_task", 50 + i, 2, false);
        }

        let stats = get_stats_from_path(&global_path);
        assert_eq!(stats.get("search").map(|s| s.count), Some(1));
        assert_eq!(stats.get("hydrate").map(|s| s.count), Some(1));
        assert_eq!(stats.get("get_task").map(|s| s.count), Some(20));
    }

    #[tokio::test]
    async fn concurrent_record_call_traffic_does_not_pollute_isolated_telemetry_roundtrip() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let noise_path = dir.path().join("noise-telemetry.jsonl");
        let env_guard = EnvVarGuard::set("MEM_TELEMETRY_PATH", &noise_path);

        let stop = Arc::new(AtomicBool::new(false));
        let started = Arc::new(Barrier::new(3));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let stop_bg = Arc::clone(&stop);
            let started_bg = Arc::clone(&started);
            handles.push(std::thread::spawn(move || {
                started_bg.wait();
                while !stop_bg.load(Ordering::Relaxed) {
                    record_call("search", 1, 1, false);
                    std::thread::yield_now();
                }
            }));
        }

        started.wait();
        std::thread::sleep(std::time::Duration::from_millis(5));

        let isolated_path = dir.path().join("isolated-telemetry.jsonl");
        record_call_to_path(&isolated_path, "search", 100, 5, false);
        record_call_to_path(&isolated_path, "hydrate", 200, 8, false);
        for i in 0..20 {
            record_call_to_path(&isolated_path, "get_task", 50 + i, 2, false);
        }

        let stats = get_stats_from_path(&isolated_path);
        stop.store(true, Ordering::Relaxed);
        for handle in handles {
            let _ = handle.join();
        }
        drop(env_guard);
        flush();

        assert_eq!(stats.get("search").map(|s| s.count), Some(1));
        assert_eq!(stats.get("hydrate").map(|s| s.count), Some(1));
        assert_eq!(stats.get("get_task").map(|s| s.count), Some(20));
    }

    #[test]
    fn direct_record_call_and_get_stats_roundtrip_under_env_lock() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().expect("tempdir");
        let direct_path = dir.path().join("direct-telemetry.jsonl");
        let env_guard = EnvVarGuard::set("MEM_TELEMETRY_PATH", &direct_path);

        const SYNTHETIC_TOOL: &str = "__telemetry_direct_get_stats_test__";
        record_call(SYNTHETIC_TOOL, 128, 12, false);
        record_call(SYNTHETIC_TOOL, 256, 8, true);

        let stats = get_stats();
        drop(env_guard);
        flush();

        let entry = stats
            .get(SYNTHETIC_TOOL)
            .expect("direct get_stats must return synthetic tool recorded via record_call");
        assert_eq!(entry.count, 2);
        assert_eq!(entry.total_bytes, 384);
        assert_eq!(entry.total_latency_ms, 20);
        assert_eq!(entry.error_count, 1);
        assert_eq!(entry.total_estimated_tokens, 128 / 4 + 256 / 4);
    }
}
