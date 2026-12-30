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
    summary TEXT NOT NULL,
    client_name TEXT,
    user_agent TEXT,
    session_id TEXT,
    trace_id TEXT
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
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default)]
    pub user_agent: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub trace_id: Option<String>,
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
    pub client_name: Option<String>,
    pub user_agent: Option<String>,
    pub session_id: Option<String>,
    pub trace_id: Option<String>,
}

/// Result of a feed query along with the current head sequence number across the event log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedPage {
    pub events: Vec<EventRecord>,
    pub latest_seq: i64,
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
        Self::migrate_schema(&conn)?;
        let (tx, _) = broadcast::channel(DEFAULT_BROADCAST_CAPACITY);
        Ok(Self {
            conn: Arc::new(parking_lot::Mutex::new(conn)),
            tx,
        })
    }

    fn migrate_schema(conn: &Connection) -> Result<()> {
        let mut stmt = conn
            .prepare("PRAGMA table_info(events)")
            .context("failed to inspect events table schema")?;
        let existing: std::collections::HashSet<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<_>>()
            .context("failed to read events table columns")?;
        for col in ["client_name", "user_agent", "session_id", "trace_id"] {
            if !existing.contains(col) {
                conn.execute(&format!("ALTER TABLE events ADD COLUMN {col} TEXT"), [])
                    .with_context(|| format!("failed to add events.{col} column"))?;
            }
        }
        Ok(())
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
        let client_name = Self::clean_opt(event.client_name);
        let user_agent = Self::clean_opt(event.user_agent);
        let session_id = Self::clean_opt(event.session_id);
        let trace_id = Self::clean_opt(event.trace_id);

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
            "INSERT INTO events (timestamp, event_type, project, role, actor, task_id, doc_id, verdict_id, artifacts, summary, client_name, user_agent, session_id, trace_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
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
                client_name,
                user_agent,
                session_id,
                trace_id,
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
            client_name,
            user_agent,
            session_id,
            trace_id,
        };
        // Broadcast while holding the SQLite write mutex so subscriber order matches seq order.
        let _ = self.tx.send(record.clone());
        Ok(record)
    }

    /// Return the current head sequence number across the event log (0 when empty).
    pub fn latest_seq(&self) -> Result<i64> {
        let conn = self.conn.lock();
        Self::latest_seq_conn(&conn)
    }

    fn latest_seq_conn(conn: &Connection) -> Result<i64> {
        conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |row| {
            row.get(0)
        })
        .context("failed to query latest event seq")
    }

    /// Query a page of events along with the current head sequence number from a single snapshot.
    ///
    /// When `since_seq` is `Some(n)`, returns up to `limit` matching events with `seq > n` in
    /// ascending order. When `since_seq` is `None`, returns the newest `limit` matching events
    /// in chronological (ascending `seq`) order.
    pub fn query_page(
        &self,
        project: Option<&str>,
        since_seq: Option<i64>,
        limit: usize,
    ) -> Result<FeedPage> {
        self.query_page_filtered(project, None, None, None, since_seq, limit)
    }

    /// Like [`Self::query_page`] but also filters on exact `task_id`, `doc_id` and `role`.
    pub fn query_page_filtered(
        &self,
        project: Option<&str>,
        task_id: Option<&str>,
        doc_id: Option<&str>,
        role: Option<&str>,
        since_seq: Option<i64>,
        limit: usize,
    ) -> Result<FeedPage> {
        let conn = self.conn.lock();
        let latest_seq = Self::latest_seq_conn(&conn)?;
        if limit == 0 {
            return Ok(FeedPage {
                events: Vec::new(),
                latest_seq,
            });
        }
        let events = Self::query_conn(
            &conn,
            &[
                ("project", project),
                ("task_id", task_id),
                ("doc_id", doc_id),
                ("role", role),
            ],
            since_seq,
            Some(limit),
        )?;
        Ok(FeedPage { events, latest_seq })
    }

    /// Query events optionally filtered by `project`, up to `limit`.
    ///
    /// When `since_seq` is `Some(n)`, returns events strictly after `n` in ascending order.
    /// When `since_seq` is `None`, returns the newest `limit` matching events in chronological
    /// (ascending `seq`) order.
    pub fn query(
        &self,
        project: Option<&str>,
        since_seq: Option<i64>,
        limit: usize,
    ) -> Result<Vec<EventRecord>> {
        self.query_page(project, since_seq, limit)
            .map(|page| page.events)
    }

    fn query_all_since(&self, project: Option<&str>, since_seq: i64) -> Result<Vec<EventRecord>> {
        let conn = self.conn.lock();
        Self::query_conn(&conn, &[("project", project)], Some(since_seq), None)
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
            client_name: row.get(11)?,
            user_agent: row.get(12)?,
            session_id: row.get(13)?,
            trace_id: row.get(14)?,
        })
    }

    fn query_conn(
        conn: &Connection,
        filters: &[(&str, Option<&str>)],
        since_seq: Option<i64>,
        limit: Option<usize>,
    ) -> Result<Vec<EventRecord>> {
        let mut clauses: Vec<String> = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(since) = since_seq {
            values.push(since.into());
            clauses.push(format!("seq > ?{}", values.len()));
        }
        for (col, val) in filters {
            if let Some(v) = val.map(str::trim).filter(|s| !s.is_empty()) {
                values.push(v.to_string().into());
                // `col` is always a fixed literal from this module, never user input.
                clauses.push(format!("{col} = ?{}", values.len()));
            }
        }
        let mut sql = String::from(
            "SELECT seq, timestamp, event_type, project, role, actor, task_id, doc_id, verdict_id, artifacts, summary, client_name, user_agent, session_id, trace_id FROM events",
        );
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        // Without since_seq and with a limit, take the newest rows then restore order.
        let reverse = since_seq.is_none() && limit.is_some();
        sql.push_str(if reverse {
            " ORDER BY seq DESC"
        } else {
            " ORDER BY seq ASC"
        });
        if let Some(lim) = limit {
            values.push((lim as i64).into());
            sql.push_str(&format!(" LIMIT ?{}", values.len()));
        }

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), Self::map_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        if reverse {
            out.reverse();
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
        let replayed = feed2.query(Some("alpha"), Some(0), 10).unwrap();
        assert_eq!(replayed.len(), 1);
        assert_eq!(replayed[0].seq, seq1);
        assert_eq!(feed2.latest_seq().unwrap(), seq1);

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
        assert_eq!(feed2.latest_seq().unwrap(), seq2);
    }

    #[test]
    fn test_query_page_filtered_by_task_id_doc_id_role() {
        let feed = EventFeed::open_in_memory().unwrap();
        for (i, t) in ["t-a", "t-b", "t-a", "t-c"].iter().enumerate() {
            feed.emit(NewEvent {
                event_type: "comment.posted".into(),
                project: Some("p".into()),
                task_id: Some((*t).into()),
                doc_id: (i == 2).then(|| "d-1".to_string()),
                role: (i == 0).then(|| "r-1".to_string()),
                summary: format!("e{i}"),
                ..Default::default()
            })
            .unwrap();
        }
        let seqs = |p: FeedPage| p.events.iter().map(|e| e.seq).collect::<Vec<_>>();
        let a = feed
            .query_page_filtered(None, Some("t-a"), None, None, None, 10)
            .unwrap();
        assert_eq!(a.latest_seq, 4);
        assert_eq!(seqs(a), vec![1, 3]);
        let a1 = feed
            .query_page_filtered(None, Some("t-a"), None, None, None, 1)
            .unwrap();
        assert_eq!(seqs(a1), vec![3]);
        let a_since = feed
            .query_page_filtered(None, Some("t-a"), None, None, Some(1), 10)
            .unwrap();
        assert_eq!(seqs(a_since), vec![3]);
        let d = feed
            .query_page_filtered(None, None, Some("d-1"), None, None, 10)
            .unwrap();
        assert_eq!(seqs(d), vec![3]);
        let r = feed
            .query_page_filtered(Some("p"), None, None, Some("r-1"), None, 10)
            .unwrap();
        assert_eq!(seqs(r), vec![1]);
    }

    #[test]
    fn test_query_page_omitted_since_seq_newest_chronological_and_latest_seq() {
        let feed = EventFeed::open_in_memory().unwrap();

        let empty = feed.query_page(None, None, 10).unwrap();
        assert!(empty.events.is_empty());
        assert_eq!(empty.latest_seq, 0);

        let mut seqs = Vec::new();
        for i in 0..6 {
            let proj = if i % 2 == 0 { "alpha" } else { "beta" };
            let ev = feed
                .emit(NewEvent {
                    event_type: "comment.posted".into(),
                    project: Some(proj.into()),
                    summary: format!("{proj} {i}"),
                    ..Default::default()
                })
                .unwrap();
            seqs.push(ev.seq);
        }
        assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6]);

        // Omitted since_seq returns newest `limit` matching events in ascending seq order.
        let latest_3 = feed.query_page(None, None, 3).unwrap();
        assert_eq!(latest_3.latest_seq, 6);
        assert_eq!(
            latest_3.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![4, 5, 6]
        );

        let alpha_latest_2 = feed.query_page(Some("alpha"), None, 2).unwrap();
        assert_eq!(alpha_latest_2.latest_seq, 6);
        assert_eq!(
            alpha_latest_2
                .events
                .iter()
                .map(|e| e.seq)
                .collect::<Vec<_>>(),
            vec![3, 5]
        );

        // Filtered empty query still reports global latest_seq head.
        let missing_proj = feed.query_page(Some("nonexistent"), None, 10).unwrap();
        assert!(missing_proj.events.is_empty());
        assert_eq!(missing_proj.latest_seq, 6);

        // Explicit since_seq preserves ascending catch-up.
        let from_zero = feed.query_page(None, Some(0), 2).unwrap();
        assert_eq!(from_zero.latest_seq, 6);
        assert_eq!(
            from_zero.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![1, 2]
        );

        let alpha_from_2 = feed.query_page(Some("alpha"), Some(2), 10).unwrap();
        assert_eq!(alpha_from_2.latest_seq, 6);
        assert_eq!(
            alpha_from_2
                .events
                .iter()
                .map(|e| e.seq)
                .collect::<Vec<_>>(),
            vec![3, 5]
        );

        // Explicit since_seq at/past head returns empty page with latest_seq.
        let at_head = feed.query_page(None, Some(6), 10).unwrap();
        assert!(at_head.events.is_empty());
        assert_eq!(at_head.latest_seq, 6);

        let past_head = feed.query_page(None, Some(100), 10).unwrap();
        assert!(past_head.events.is_empty());
        assert_eq!(past_head.latest_seq, 6);

        // limit == 0 returns empty events while still reporting latest_seq.
        let zero_limit = feed.query_page(None, None, 0).unwrap();
        assert!(zero_limit.events.is_empty());
        assert_eq!(zero_limit.latest_seq, 6);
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

    #[test]
    fn test_legacy_schema_migration_preserves_rows_and_seqs() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = events_db_path(&dir.path().join("legacy.bin"));

        // Seed a legacy 11-column SQLite database without the 4 attribution columns.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE events (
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
                INSERT INTO events (seq, timestamp, event_type, project, role, actor, task_id, doc_id, verdict_id, artifacts, summary)
                VALUES (7, '2026-01-01T00:00:00Z', 'task.created', 'alpha', 'builder', 'legacy-actor', 't-7', NULL, NULL, '[]', 'Legacy task 7');
                INSERT INTO events (seq, timestamp, event_type, project, role, actor, task_id, doc_id, verdict_id, artifacts, summary)
                VALUES (12, '2026-01-02T00:00:00Z', 'knowledge.updated', 'alpha', NULL, NULL, NULL, 'd-12', NULL, '[]', 'Legacy doc 12');",
            )
            .unwrap();
        }

        // Opening EventFeed migrates in place without disturbing rows or sequence numbers.
        let feed = EventFeed::open(&db_path).unwrap();
        let before = feed.query(Some("alpha"), Some(0), 10).unwrap();
        assert_eq!(before.len(), 2);
        assert_eq!(before[0].seq, 7);
        assert_eq!(before[0].actor.as_deref(), Some("legacy-actor"));
        assert_eq!(before[0].client_name, None);
        assert_eq!(before[0].user_agent, None);
        assert_eq!(before[0].session_id, None);
        assert_eq!(before[0].trace_id, None);
        assert_eq!(before[1].seq, 12);
        assert_eq!(before[1].doc_id.as_deref(), Some("d-12"));
        assert_eq!(before[1].client_name, None);
        assert_eq!(feed.latest_seq().unwrap(), 12);

        // Emitting a new event advances seq monotonically past 12 and persists attribution.
        let emitted = feed
            .emit(NewEvent {
                event_type: "comment.posted".into(),
                project: Some("alpha".into()),
                actor: Some("claude-code".into()),
                summary: "Post-migration event".into(),
                client_name: Some("claude-code".into()),
                user_agent: Some("ClaudeCode/2.1.0".into()),
                session_id: Some("sess-13".into()),
                trace_id: Some("4bf92f3577b34da6a3ce929d0e0e4736".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(emitted.seq > 12);
        assert_eq!(emitted.client_name.as_deref(), Some("claude-code"));
        assert_eq!(emitted.user_agent.as_deref(), Some("ClaudeCode/2.1.0"));
        assert_eq!(emitted.session_id.as_deref(), Some("sess-13"));
        assert_eq!(
            emitted.trace_id.as_deref(),
            Some("4bf92f3577b34da6a3ce929d0e0e4736")
        );

        // Re-opening is idempotent and preserves all rows and attribution fields.
        drop(feed);
        let reopened = EventFeed::open(&db_path).unwrap();
        let all = reopened.query(Some("alpha"), Some(0), 10).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].seq, 7);
        assert_eq!(all[1].seq, 12);
        assert_eq!(all[2], emitted);
    }
}
