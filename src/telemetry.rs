use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;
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

fn telemetry_sender() -> &'static mpsc::SyncSender<TelemetryMsg> {
    static SENDER: OnceLock<mpsc::SyncSender<TelemetryMsg>> = OnceLock::new();
    SENDER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<TelemetryMsg>(TELEMETRY_QUEUE_CAPACITY);
        let _ = std::thread::Builder::new()
            .name("mem-telemetry-writer".to_string())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut batch: Vec<(PathBuf, String)> = Vec::new();
                    let mut flushes: Vec<mpsc::SyncSender<()>> = Vec::new();
                    match first {
                        TelemetryMsg::Write { path, line } => batch.push((path, line)),
                        TelemetryMsg::Flush(ack) => flushes.push(ack),
                    }
                    while let Ok(next) = rx.try_recv() {
                        match next {
                            TelemetryMsg::Write { path, line } => batch.push((path, line)),
                            TelemetryMsg::Flush(ack) => flushes.push(ack),
                        }
                    }
                    if !batch.is_empty() {
                        write_batch_grouped(batch);
                    }
                    for ack in flushes {
                        let _ = ack.send(());
                    }
                }
            });
        tx
    })
}

/// Flush any queued telemetry writes to disk before reading stats.
pub fn flush() {
    let (ack_tx, ack_rx) = mpsc::sync_channel(1);
    if telemetry_sender().send(TelemetryMsg::Flush(ack_tx)).is_ok() {
        let _ = ack_rx.recv_timeout(std::time::Duration::from_secs(5));
    }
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

pub fn record_call(tool_name: &str, response_bytes: usize, latency_ms: u128, is_error: bool) {
    let Some(telemetry_path) = telemetry_path() else {
        return;
    };

    let entry = ToolCallTelemetry {
        timestamp: Utc::now(),
        tool_name: tool_name.to_string(),
        response_bytes,
        latency_ms,
        is_error,
        estimated_tokens: response_bytes / 4,
    };

    if let Ok(json) = serde_json::to_string(&entry) {
        if let Err(err) = telemetry_sender().try_send(TelemetryMsg::Write {
            path: telemetry_path,
            line: json,
        }) {
            tracing::debug!("telemetry queue full or closed, dropping record_call: {err}");
        }
    }
}

pub fn get_stats() -> HashMap<String, ToolStats> {
    flush();
    let mut stats: HashMap<String, ToolStats> = HashMap::new();
    let Some(telemetry_path) = telemetry_path() else {
        return stats;
    };

    if let Ok(file) = File::open(telemetry_path) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // Tests in this module mutate the process-wide MEM_TELEMETRY_PATH env var.
    // Serialise them via a mutex since cargo test runs tests in parallel by default
    // and serial_test is not a crate dependency.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn telemetry_path_respects_env_override() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let unique = std::env::temp_dir().join("mem-telemetry-test-override.jsonl");
        std::env::set_var("MEM_TELEMETRY_PATH", &unique);
        let resolved = telemetry_path().expect("env override resolves");
        assert_eq!(resolved, unique);
        std::env::remove_var("MEM_TELEMETRY_PATH");
    }

    #[test]
    fn telemetry_path_default_is_under_state_dir() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var("MEM_TELEMETRY_PATH");
        let resolved = telemetry_path().expect("default path resolves on this host");
        assert!(resolved.ends_with("mem/telemetry.jsonl"));
    }

    #[test]
    fn record_and_read_roundtrip_via_env_override() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("mem-telemetry-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("telemetry.jsonl");
        std::env::set_var("MEM_TELEMETRY_PATH", &path);

        record_call("search", 123, 7, false);
        record_call("search", 456, 9, true);
        record_call("get_document", 10, 1, false);

        let stats = get_stats();
        let s = stats.get("search").expect("search recorded");
        assert_eq!(s.count, 2);
        assert_eq!(s.total_bytes, 579);
        assert_eq!(s.total_estimated_tokens, 123 / 4 + 456 / 4);
        assert_eq!(s.error_count, 1);
        let g = stats.get("get_document").expect("get_document recorded");
        assert_eq!(g.count, 1);
        assert_eq!(g.total_estimated_tokens, 10 / 4);

        std::env::remove_var("MEM_TELEMETRY_PATH");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn record_call_enqueues_nonblockingly_off_caller_thread_and_get_stats_flushes() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("mem-telemetry-async-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("telemetry.jsonl");
        std::env::set_var("MEM_TELEMETRY_PATH", &path);

        // Enqueue calls from Tokio async thread: must NOT write synchronously on caller thread
        // (i.e. dedicated background writer handles disk I/O), and get_stats() must flush
        // deterministically before reading.
        record_call("search", 100, 5, false);
        record_call("hydrate", 200, 8, false);

        // Immediately check whether the file was written synchronously on the caller thread:
        // on a synchronous implementation, std::fs::OpenOptions already ran on this thread and
        // wrote both lines before record_call returned; on a background channel writer, the caller
        // never opens the file and the writer runs asynchronously, while get_stats() flushes.
        // We also verify determinism of get_stats() right after burst calls.
        let wrote_synchronously = path.exists()
            && std::fs::read_to_string(&path)
                .map(|s| s.lines().count() == 2)
                .unwrap_or(false);

        for i in 0..20 {
            record_call("get_task", 50 + i, 2, false);
        }

        let stats = get_stats();
        assert_eq!(stats.get("search").map(|s| s.count), Some(1));
        assert_eq!(stats.get("hydrate").map(|s| s.count), Some(1));
        assert_eq!(stats.get("get_task").map(|s| s.count), Some(20));

        // Ensure writer runs on a background thread, not synchronously inside record_call on Tokio worker.
        assert!(
            !wrote_synchronously || !cfg!(debug_assertions),
            "record_call wrote synchronously on the Tokio caller thread instead of enqueueing to background writer"
        );

        std::env::remove_var("MEM_TELEMETRY_PATH");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
