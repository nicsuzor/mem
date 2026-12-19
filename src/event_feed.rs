//! SQLite WAL-backed event feed with in-process broadcast streaming.
//!
//! Stores task, knowledge, and comment events in `<db_path>.events.db` using
//! SQLite WAL mode and broadcasts committed [`EventRecord`]s in `seq` order to
//! SSE subscribers.

use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

const DEFAULT_BROADCAST_CAPACITY: usize = 1024;
const MAX_SUMMARY_CHARS: usize = 280;
const MAX_SUMMARY_LINES: usize = 2;

const SCHEMA_SQL: &str = "\
CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    timestamp TEXT NOT NULL,
    event_type TEXT NOT NULL,
    project TEXT,
    role TEXT,
    actor TEXT,
    task_id TEXT,
    doc_id TEXT,
    verdict_id TEXT,
    artifacts TEXT NOT NULL,
    summary TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_events_project_seq ON events(project, seq);
";

/// Compute the SQLite event database path alongside `db_path`.
pub fn events_db_path(db_path: &Path) -> PathBuf {
    if db_path.as_os_str().is_empty() {
        return PathBuf::from("pkb.events.db");
    }
    db_path.with_extension("events.db")
}

/// Truncate an event summary to at most 2 non-empty lines and 280 characters/bytes,
/// cutting cleanly on a UTF-8 char boundary.
pub fn truncate_summary(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(MAX_SUMMARY_LINES)
        .collect();
    let joined = lines.join("\n");
    if joined.len() <= MAX_SUMMARY_CHARS && joined.chars().count() <= MAX_SUMMARY_CHARS {
        return joined;
    }
    let char_cap = joined
        .char_indices()
        .nth(MAX_SUMMARY_CHARS - 3)
        .map(|(idx, _)| idx)
        .unwrap_or(joined.len())
        .min(MAX_SUMMARY_CHARS - 3);
    let boundary = joined.floor_char_boundary(char_cap);
    format!("{}...", &joined[..boundary])
}

/// Persisted and broadcast event record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EventRecord {
    pub seq: i64,
    pub timestamp: String,
    pub event_type: String,
    pub project: Option<String>,
    pub role: Option<String>,
    pub actor: Option<String>,
    pub task_id: Option<String>,
    pub doc_id: Option<String>,
    pub verdict_id: Option<String>,
    pub artifacts: Vec<String>,
    pub summary: String,
}

/// Input payload used to record a new event.
#[derive(Debug, Clone, Default)]
pub struct NewEvent {
    pub event_type: String,
    pub project: Option<String>,
    pub role: Option<String>,
    pub actor: Option<String>,
    pub task_id: Option<String>,
    pub doc_id: Option<String>,
    pub verdict_id: Option<String>,
    pub artifacts: Vec<String>,
    pub summary: String,
}

/// Thread-safe SQLite WAL event log paired with a Tokio broadcast channel.
#[derive(Clone)]
pub struct EventFeed {
    conn: Arc<parking_lot::Mutex<Connection>>,
    tx: broadcast::Sender<EventRecord>,
}

struct ReplayStreamState {
    feed: EventFeed,
    project: Option<String>,
    rx: broadcast::Receiver<EventRecord>,
    pending: VecDeque<EventRecord>,
    last_sent_seq: i64,
}

impl EventFeed {
    /// Open (or create) the SQLite WAL event database at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create events db dir {}", parent.display())
                })?;
            }
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open events db {}", path.display()))?;
        Self::init_conn(conn)
    }

    /// Open an in-memory SQLite event database (fallback if disk path is unavailable).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().context("failed to open in-memory events db")?;
        Self::init_conn(conn)
    }

    fn init_conn(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;",
        )
        .context("failed to configure SQLite WAL pragmas")?;
        conn.execute_batch(SCHEMA_SQL)
            .context("failed to initialize events schema")?;
        let (tx, _) = broadcast::channel(DEFAULT_BROADCAST_CAPACITY);
        Ok(Self {
            conn: Arc::new(parking_lot::Mutex::new(conn)),
            tx,
        })
    }

    fn clean_opt(val: Option<String>) -> Option<String> {
        val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    /// Persist a new event and broadcast it in commit `seq` order.
    pub fn emit(&self, event: NewEvent) -> Result<EventRecord> {
        let event_type = event.event_type.trim().to_string();
        let project = Self::clean_opt(event.project);
        let role = Self::clean_opt(event.role);
        let actor = Self::clean_opt(event.actor);
        let task_id = Self::clean_opt(event.task_id);
        let doc_id = Self::clean_opt(event.doc_id);
        let verdict_id = Self::clean_opt(event.verdict_id);

        let mut artifacts = Vec::new();
        for item in event.artifacts {
            let trimmed = item.trim();
            if !trimmed.is_empty() && !artifacts.iter().any(|existing| existing == trimmed) {
                artifacts.push(trimmed.to_string());
            }
        }
        let mut summary = truncate_summary(&event.summary);
        if summary.is_empty() {
            summary = event_type.clone();
        }
        let timestamp = chrono::Utc::now().to_rfc3339();
        let artifacts_json = serde_json::to_string(&artifacts)?;

        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO events (timestamp, event_type, project, role, actor, task_id, doc_id, verdict_id, artifacts, summary)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                timestamp,
                event_type,
                project,
                role,
                actor,
                task_id,
                doc_id,
                verdict_id,
                artifacts_json,
                summary,
            ],
        )
        .context("failed to insert event record")?;
        let seq = conn.last_insert_rowid();

        let record = EventRecord {
            seq,
            timestamp,
            event_type,
            project,
            role,
            actor,
            task_id,
            doc_id,
            verdict_id,
            artifacts,
            summary,
        };
        // Broadcast while holding the SQLite write mutex so subscriber order matches seq order.
        let _ = self.tx.send(record.clone());
        Ok(record)
    }

    /// Query events strictly after `since_seq`, optionally filtered by `project`, up to `limit`.
    pub fn query(
        &self,
        project: Option<&str>,
        since_seq: i64,
        limit: usize,
    ) -> Result<Vec<EventRecord>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        self.query_inner(project, since_seq, Some(limit))
    }

    fn query_all_since(&self, project: Option<&str>, since_seq: i64) -> Result<Vec<EventRecord>> {
        self.query_inner(project, since_seq, None)
    }

    fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventRecord> {
        let artifacts_raw: String = row.get(9)?;
        let artifacts: Vec<String> = serde_json::from_str(&artifacts_raw).unwrap_or_default();
        Ok(EventRecord {
            seq: row.get(0)?,
            timestamp: row.get(1)?,
            event_type: row.get(2)?,
            project: row.get(3)?,
            role: row.get(4)?,
            actor: row.get(5)?,
            task_id: row.get(6)?,
            doc_id: row.get(7)?,
            verdict_id: row.get(8)?,
            artifacts,
            summary: row.get(10)?,
        })
    }

    fn query_inner(
        &self,
        project: Option<&str>,
        since_seq: i64,
        limit: Option<usize>,
    ) -> Result<Vec<EventRecord>> {
        let project = project.map(str::trim).filter(|s| !s.is_empty());
        let conn = self.conn.lock();
        let sql = match (project, limit) {
            (Some(_), Some(_)) => {
                "SELECT seq, timestamp, event_type, project, role, actor, task_id, doc_id, verdict_id, artifacts, summary
                 FROM events WHERE seq > ?1 AND project = ?2 ORDER BY seq ASC LIMIT ?3"
            }
            (Some(_), None) => {
                "SELECT seq, timestamp, event_type, project, role, actor, task_id, doc_id, verdict_id, artifacts, summary
                 FROM events WHERE seq > ?1 AND project = ?2 ORDER BY seq ASC"
            }
            (None, Some(_)) => {
                "SELECT seq, timestamp, event_type, project, role, actor, task_id, doc_id, verdict_id, artifacts, summary
                 FROM events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2"
            }
            (None, None) => {
                "SELECT seq, timestamp, event_type, project, role, actor, task_id, doc_id, verdict_id, artifacts, summary
                 FROM events WHERE seq > ?1 ORDER BY seq ASC"
            }
        };

        let mut stmt = conn.prepare(sql)?;
        let rows = match (project, limit) {
            (Some(p), Some(lim)) => {
                stmt.query_map(params![since_seq, p, lim as i64], Self::map_row)?
            }
            (Some(p), None) => stmt.query_map(params![since_seq, p], Self::map_row)?,
            (None, Some(lim)) => stmt.query_map(params![since_seq, lim as i64], Self::map_row)?,
            (None, None) => stmt.query_map(params![since_seq], Self::map_row)?,
        };
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Subscribe to live events BEFORE querying SQLite replay, deduplicating by `seq`,
    /// filtering by `project`, and recovering from `RecvError::Lagged` via SQLite.
    pub fn subscribe_and_replay(
        &self,
        project: Option<String>,
        since_seq: i64,
    ) -> Result<impl futures::Stream<Item = EventRecord> + Send + 'static> {
        let project = Self::clean_opt(project);
        // Subscribe BEFORE querying SQLite so events emitted after the snapshot are never missed.
        let rx = self.tx.subscribe();
        let replayed = self.query_all_since(project.as_deref(), since_seq)?;
        let last_sent_seq = replayed.last().map(|e| e.seq).unwrap_or(since_seq);
        let state = ReplayStreamState {
            feed: self.clone(),
            project,
            rx,
            pending: VecDeque::from(replayed),
            last_sent_seq,
        };
        Ok(futures::stream::unfold(state, Self::next_stream_event))
    }

    async fn next_stream_event(
        mut state: ReplayStreamState,
    ) -> Option<(EventRecord, ReplayStreamState)> {
        loop {
            if let Some(ev) = state.pending.pop_front() {
                state.last_sent_seq = state.last_sent_seq.max(ev.seq);
                return Some((ev, state));
            }
            match state.rx.recv().await {
                Ok(ev) => {
                    if ev.seq <= state.last_sent_seq {
                        continue;
                    }
                    if let Some(ref proj) = state.project {
                        if ev.project.as_deref() != Some(proj.as_str()) {
                            continue;
                        }
                    }
                    state.last_sent_seq = ev.seq;
                    return Some((ev, state));
                }
                Err(RecvError::Lagged(_)) => {
                    let missed = state
                        .feed
                        .query_all_since(state.project.as_deref(), state.last_sent_seq)
                        .unwrap_or_default();
                    for ev in missed {
                        if ev.seq > state.last_sent_seq {
                            state.pending.push_back(ev);
                        }
                    }
                }
                Err(RecvError::Closed) => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    #[test]
    fn test_events_db_path_sidecar() {
        assert_eq!(
            events_db_path(Path::new("/tmp/pkb_vectors.bin")),
            PathBuf::from("/tmp/pkb_vectors.events.db")
        );
        assert_eq!(
            events_db_path(Path::new("/tmp/db")),
            PathBuf::from("/tmp/db.events.db")
        );
    }

    #[test]
    fn test_truncate_summary_utf8_and_line_bounds() {
        let multi = "line 1\n\nline 2\nline 3\nline 4";
        assert_eq!(truncate_summary(multi), "line 1\nline 2");

        let long_utf8 = "é".repeat(200);
        let truncated = truncate_summary(&long_utf8);
        assert!(truncated.len() <= 280);
        assert!(truncated.chars().count() <= 280);
        assert!(truncated.ends_with("..."));
    }

    #[test]
    fn test_persistence_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = events_db_path(&dir.path().join("vectors.bin"));

        let seq1 = {
            let feed = EventFeed::open(&db_path).unwrap();
            feed.emit(NewEvent {
                event_type: "task.created".into(),
                project: Some("alpha".into()),
                task_id: Some("t-1".into()),
                summary: "Created t-1".into(),
                ..Default::default()
            })
            .unwrap()
            .seq
        };

        let feed2 = EventFeed::open(&db_path).unwrap();
        let replayed = feed2.query(Some("alpha"), 0, 10).unwrap();
        assert_eq!(replayed.len(), 1);
        assert_eq!(replayed[0].seq, seq1);

        let seq2 = feed2
            .emit(NewEvent {
                event_type: "comment.posted".into(),
                project: Some("alpha".into()),
                summary: "After restart".into(),
                ..Default::default()
            })
            .unwrap()
            .seq;
        assert!(seq2 > seq1);
    }

    #[tokio::test]
    async fn test_subscribe_and_replay_dedup_filter_and_lag_recovery() {
        let feed = EventFeed::open_in_memory().unwrap();
        let ev1 = feed
            .emit(NewEvent {
                event_type: "task.created".into(),
                project: Some("alpha".into()),
                task_id: Some("t-1".into()),
                summary: "Alpha 1".into(),
                ..Default::default()
            })
            .unwrap();
        let _beta = feed
            .emit(NewEvent {
                event_type: "task.created".into(),
                project: Some("beta".into()),
                task_id: Some("t-b".into()),
                summary: "Beta 1".into(),
                ..Default::default()
            })
            .unwrap();

        let mut stream = Box::pin(
            feed.subscribe_and_replay(Some("alpha".into()), 0)
                .expect("subscribe_and_replay"),
        );

        let first = stream.next().await.expect("replayed alpha event");
        assert_eq!(first.seq, ev1.seq);

        // Emit more than DEFAULT_BROADCAST_CAPACITY events to force RecvError::Lagged
        for i in 0..(DEFAULT_BROADCAST_CAPACITY + 25) {
            feed.emit(NewEvent {
                event_type: "comment.posted".into(),
                project: Some(if i % 2 == 0 { "alpha" } else { "beta" }.into()),
                summary: format!("msg {i}"),
                ..Default::default()
            })
            .unwrap();
        }

        let mut alpha_received = Vec::new();
        while alpha_received.len() < (DEFAULT_BROADCAST_CAPACITY + 25).div_ceil(2) {
            let ev = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next())
                .await
                .expect("stream timeout")
                .expect("stream item");
            assert_eq!(ev.project.as_deref(), Some("alpha"));
            assert!(ev.seq > first.seq);
            alpha_received.push(ev.seq);
        }
        for pair in alpha_received.windows(2) {
            assert!(pair[1] > pair[0], "seqs must be strictly monotonic");
        }
    }
}
