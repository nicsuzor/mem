//! MCP server for PKB semantic search + task graph.
//!
//! Implements rmcp 0.1.5 ServerHandler trait manually with tool dispatch.
//! Provides 20 tools for search, resolution, hydration, documents, tasks, and knowledge graph.

pub mod handlers_batch;
pub mod handlers_document;
pub mod handlers_hydrate;
pub mod handlers_literal;
pub mod handlers_resolve;
pub mod handlers_search;
pub mod handlers_task;
pub mod handlers_task_lifecycle;
pub mod helpers;
pub mod schemas;

pub(crate) mod instructions_generated {
    include!(concat!(env!("OUT_DIR"), "/instructions_generated.rs"));
}

#[cfg(test)]
mod claim_task_tests;
#[cfg(test)]
mod cross_process_recovery_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tier_rebuild_tests;

use crate::embeddings::Embedder;
use crate::graph_store::GraphStore;
use crate::vectordb::VectorStore;
use parking_lot::{Mutex, RwLock};
use rayon::prelude::*;
use rmcp::model::*;
use rmcp::{ErrorData as McpError, ServerHandler};
use serde_json::Value as JsonValue;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub(crate) const GOAL_TYPE_ENUM: &[&str] = &["committed", "aspirational", "learning"];

/// Canonical MCP read bounds and batch caps shared across schemas and handlers.
pub(crate) const SEARCH_MAX_LIMIT: usize = 50;
pub(crate) const LIST_DEFAULT_LIMIT: usize = 50;
pub(crate) const LIST_MAX_LIMIT: usize = 100;
pub(crate) const FEED_DEFAULT_LIMIT: usize = 50;
pub(crate) const FEED_MAX_LIMIT: usize = 100;
pub(crate) const GET_BATCH_MAX_IDS: usize = 10;
pub(crate) const RESOLVE_MAX_IDS: usize = 25;
pub(crate) const DEFAULT_READ_MAX_BYTES: usize = 32_768;
pub(crate) const MAX_READ_MAX_BYTES: usize = 32_768;

/// Validate and extract required `slug` parameter from create action arguments.
/// Must be present, non-empty, and at most 30 characters.
pub(crate) fn parse_and_validate_slug(args: &JsonValue) -> Result<String, McpError> {
    match args.get("slug") {
        Some(v) if v.is_null() => Err(McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from("Missing required parameter: slug (limit is 30 characters)"),
            data: None,
        }),
        Some(v) => {
            let s = v.as_str().ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Parameter 'slug' must be a string (limit is 30 characters)"),
                data: None,
            })?;
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Missing required parameter: slug (limit is 30 characters)"),
                    data: None,
                });
            }
            let len = trimmed.chars().count();
            if len > crate::document_crud::MAX_SLUG_LEN {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Parameter 'slug' is too long ({} characters). Limit is {} characters.",
                        len,
                        crate::document_crud::MAX_SLUG_LEN
                    )),
                    data: None,
                });
            }
            Ok(trimmed.to_string())
        }
        None => Err(McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from("Missing required parameter: slug (limit is 30 characters)"),
            data: None,
        }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineEmbedOutcome {
    Applied,
    DuplicateIdRejected,
    FallbackNeeded,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReindexStatus {
    pub timestamp: String,
    pub outcome: String,
}

#[derive(Clone)]
pub struct InstrumentedGraphStore {
    inner: Arc<RwLock<GraphStore>>,
}

impl InstrumentedGraphStore {
    pub fn new(inner: Arc<RwLock<GraphStore>>) -> Self {
        Self { inner }
    }

    pub fn read(&self) -> parking_lot::RwLockReadGuard<'_, GraphStore> {
        let start = std::time::Instant::now();
        let guard = self.inner.read();
        let wait = start.elapsed();
        crate::otel::call_metrics::CallMetrics::record_graph_read_wait(wait);
        guard
    }

    pub fn write(&self) -> parking_lot::RwLockWriteGuard<'_, GraphStore> {
        self.inner.write()
    }

    pub fn inner(&self) -> &Arc<RwLock<GraphStore>> {
        &self.inner
    }
}

#[derive(Debug, Clone)]
enum InternalPatchRecord {
    Upserted { file_hash: String },
    Removed,
}

const WATCHER_HEALTHY_FALLBACK_INTERVAL_MS: u64 = 30_000;
const WATCHER_DEGRADED_FALLBACK_INTERVAL_MS: u64 = 1_000;

/// Event-driven graph freshness tracker combining an O(1) atomic generation counter,
/// a recursive `notify` filesystem watcher, internal-write synchronization, and a
/// debounced/error fallback to `scan_generation`.
pub(crate) struct GraphFreshnessTracker {
    pkb_root: PathBuf,
    canonical_pkb_root: Option<PathBuf>,
    started_at: std::time::Instant,
    disk_generation: std::sync::atomic::AtomicU64,
    synced_generation: std::sync::atomic::AtomicU64,
    watcher_degraded: std::sync::atomic::AtomicBool,
    last_fallback_scan_ms: std::sync::atomic::AtomicU64,
    internal_patches: Mutex<HashMap<PathBuf, InternalPatchRecord>>,
    _watcher: Option<Mutex<notify::RecommendedWatcher>>,
    event_rx: Option<Mutex<std::sync::mpsc::Receiver<notify::Result<notify::Event>>>>,
}

impl GraphFreshnessTracker {
    fn new(pkb_root: PathBuf) -> Self {
        use notify::Watcher;

        let canonical_pkb_root = std::fs::canonicalize(&pkb_root).ok();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut degraded = false;
        let watcher = match notify::recommended_watcher(move |res| {
            let _ = tx.send(res);
        }) {
            Ok(mut w) => {
                if let Err(e) = w.watch(&pkb_root, notify::RecursiveMode::Recursive) {
                    tracing::warn!(
                        "Failed to watch {} recursively ({e}); falling back to debounced scan_generation",
                        pkb_root.display()
                    );
                    degraded = true;
                    None
                } else {
                    Some(Mutex::new(w))
                }
            }
            Err(e) => {
                tracing::warn!(
                    "Failed to initialize filesystem watcher ({e}); falling back to debounced scan_generation"
                );
                degraded = true;
                None
            }
        };

        Self {
            pkb_root,
            canonical_pkb_root,
            started_at: std::time::Instant::now(),
            disk_generation: std::sync::atomic::AtomicU64::new(0),
            synced_generation: std::sync::atomic::AtomicU64::new(0),
            watcher_degraded: std::sync::atomic::AtomicBool::new(degraded),
            last_fallback_scan_ms: std::sync::atomic::AtomicU64::new(0),
            internal_patches: Mutex::new(HashMap::new()),
            _watcher: watcher,
            event_rx: if degraded { None } else { Some(Mutex::new(rx)) },
        }
    }

    fn normalize_rel_path(&self, path: &Path) -> Option<PathBuf> {
        let rel = if path.is_absolute() {
            if let Ok(r) = path.strip_prefix(&self.pkb_root) {
                r.to_path_buf()
            } else {
                let canon_root = self.canonical_pkb_root.as_ref()?;
                path.strip_prefix(canon_root).ok()?.to_path_buf()
            }
        } else {
            path.to_path_buf()
        };

        let mut clean = PathBuf::new();
        for comp in rel.components() {
            let s = comp.as_os_str().to_string_lossy();
            if s.starts_with('.') || matches!(s.as_ref(), "node_modules" | "__pycache__" | "target")
            {
                return None;
            }
            clean.push(comp);
        }
        Some(clean)
    }

    fn is_markdown_rel(rel: &Path) -> bool {
        rel.extension().and_then(|e| e.to_str()) == Some("md")
            && !crate::pkb::is_excluded_root_file(rel)
    }

    fn abs_for_rel(&self, rel: &Path) -> PathBuf {
        self.pkb_root.join(rel)
    }

    fn bump_disk_generation(&self) {
        self.disk_generation.fetch_add(1, Ordering::SeqCst);
    }

    fn disk_generation(&self) -> u64 {
        self.disk_generation.load(Ordering::SeqCst)
    }

    fn synced_generation(&self) -> u64 {
        self.synced_generation.load(Ordering::SeqCst)
    }

    fn mark_synced(&self, target_gen: u64) {
        self.synced_generation.store(target_gen, Ordering::SeqCst);
        self.touch_fallback_timestamp();
    }

    fn touch_fallback_timestamp(&self) {
        let now_ms = self.started_at.elapsed().as_millis() as u64;
        self.last_fallback_scan_ms.store(now_ms, Ordering::Relaxed);
    }

    fn should_run_debounced_fallback(&self) -> bool {
        let interval_ms = if self.watcher_degraded.load(Ordering::Relaxed) {
            WATCHER_DEGRADED_FALLBACK_INTERVAL_MS
        } else {
            WATCHER_HEALTHY_FALLBACK_INTERVAL_MS
        };
        let now_ms = self.started_at.elapsed().as_millis() as u64;
        let last_ms = self.last_fallback_scan_ms.load(Ordering::Relaxed);
        now_ms.saturating_sub(last_ms) >= interval_ms
    }

    fn record_internal_upsert(&self, path: &Path, file_hash: &str) {
        if let Some(rel) = self.normalize_rel_path(path) {
            if Self::is_markdown_rel(&rel) {
                self.internal_patches.lock().insert(
                    rel,
                    InternalPatchRecord::Upserted {
                        file_hash: file_hash.to_string(),
                    },
                );
            }
        }
    }

    fn record_internal_removal(&self, path: &Path) {
        if let Some(rel) = self.normalize_rel_path(path) {
            if Self::is_markdown_rel(&rel) {
                self.internal_patches
                    .lock()
                    .insert(rel, InternalPatchRecord::Removed);
            }
        }
    }

    fn clear_internal_patches(&self) {
        self.internal_patches.lock().clear();
    }

    fn event_matches_internal_patch(&self, rel: &Path) -> bool {
        let record = {
            let patches = self.internal_patches.lock();
            patches.get(rel).cloned()
        };
        let Some(record) = record else {
            return false;
        };
        let abs = self.abs_for_rel(rel);
        match record {
            InternalPatchRecord::Upserted { file_hash } => {
                if let Ok(bytes) = std::fs::read(&abs) {
                    let actual_hash = blake3::hash(&bytes).to_hex().to_string();
                    if actual_hash == file_hash {
                        return true;
                    }
                }
                self.internal_patches.lock().remove(rel);
                false
            }
            InternalPatchRecord::Removed => {
                if !abs.exists() {
                    return true;
                }
                self.internal_patches.lock().remove(rel);
                false
            }
        }
    }

    /// Drain all pending watcher events without blocking.
    fn drain_watcher_events(&self) {
        let Some(ref rx_mutex) = self.event_rx else {
            return;
        };
        let rx = rx_mutex.lock();
        loop {
            match rx.try_recv() {
                Ok(Ok(event)) => {
                    if event.need_rescan() {
                        self.bump_disk_generation();
                        continue;
                    }
                    // Pure access/open events never mutate markdown contents.
                    if matches!(event.kind, notify::EventKind::Access(_)) {
                        continue;
                    }
                    let is_dir_structural = matches!(
                        event.kind,
                        notify::EventKind::Remove(notify::event::RemoveKind::Folder)
                            | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
                    );
                    for p in &event.paths {
                        let Some(rel) = self.normalize_rel_path(p) else {
                            continue;
                        };
                        if Self::is_markdown_rel(&rel) {
                            if !self.event_matches_internal_patch(&rel) {
                                self.bump_disk_generation();
                            }
                        } else if is_dir_structural && rel.extension().is_none() {
                            self.bump_disk_generation();
                        }
                    }
                }
                Ok(Err(err)) => {
                    tracing::warn!("Filesystem watcher event error ({err}); marking degraded");
                    self.watcher_degraded.store(true, Ordering::Relaxed);
                    self.bump_disk_generation();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    tracing::warn!("Filesystem watcher channel disconnected; marking degraded");
                    self.watcher_degraded.store(true, Ordering::Relaxed);
                    self.bump_disk_generation();
                    break;
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct PkbSearchServer {
    pub(crate) store: Arc<RwLock<VectorStore>>,
    pub(crate) embedder: Arc<Embedder>,
    pub(crate) reranker: Arc<crate::rerank::CrossEncoderReranker>,
    pub(crate) pkb_root: PathBuf,
    pub(crate) db_path: PathBuf,
    pub(crate) graph: InstrumentedGraphStore,
    pub(crate) salience_store: Arc<RwLock<crate::salience::SalienceStore>>,
    pub(crate) stale_count: usize,
    /// True when a background vector-store save is already scheduled. Used
    /// to coalesce burst writes: a subsequent `save_store` call while a save
    /// is in flight is skipped (the in-flight save will capture the latest
    /// state when it runs).
    pub(crate) save_pending: Arc<std::sync::atomic::AtomicBool>,
    /// Set of absolute paths whose in-memory upsert was skipped because the
    /// cross-process index lock was held (typically by `pkb reindex` running
    /// in another process). Drained the next time we observe the lock as
    /// released. Membership covers both upsert-deferred and remove-deferred
    /// paths — the drain step inspects whether the file exists on disk to
    /// pick the right action, so a single set is sufficient and idempotent.
    pub(crate) deferred_paths: Arc<Mutex<std::collections::HashSet<PathBuf>>>,
    /// Becomes `true` the first time we observe `index_lock_available()`
    /// returning false. The drain step swaps it back to `false` when it
    /// reloads from disk to adopt the reindex's authoritative state.
    pub(crate) lock_was_held: Arc<std::sync::atomic::AtomicBool>,
    /// Single-drainer lock: ensures only one thread executes the reload +
    /// replay sequence at a time. `try_lock` makes the path effectively a
    /// no-op for concurrent callers — they'll see the drained state on
    /// their next handler invocation if the drain hasn't completed yet.
    pub(crate) drain_in_progress: Arc<Mutex<()>>,
    /// True when our own background save thread holds (or is about to
    /// acquire) the cross-process index file lock. Used by
    /// `try_upsert_document` and `maybe_drain_deferred` to distinguish
    /// "lock held by an external `pkb reindex` process" (we should defer
    /// our in-memory upsert and reload from disk when they're done) from
    /// "lock held by our own save thread" (the in-memory state is the
    /// source of truth — we should NOT defer or reload). Without this
    /// distinction, every iteration that overlaps a self-save triggered a
    /// 1–2s full store reload on the *next* iteration.
    pub(crate) save_in_flight: Arc<std::sync::atomic::AtomicBool>,
    /// True when a background graph rebuild (Tier 2) worker has been
    /// spawned and is either running or in its post-iteration check. Used
    /// only to gate spawning; consumers polling for "is a rebuild
    /// outstanding?" should look at `graph_rebuild_dirty`.
    pub(crate) graph_rebuild_pending: Arc<std::sync::atomic::AtomicBool>,
    /// True when at least one write has landed since the last Tier-2
    /// rebuild started. The worker drains this flag inside its loop: if
    /// dirty, run another iteration; if clean, exit. This guarantees at
    /// most one Tier-2 in flight + at most one queued (the "rerun"
    /// embodied by the dirty flag), eliminating CPU/lock contention from
    /// multiple concurrent Tier-2s seen with the prior clear-at-start
    /// pattern.
    pub(crate) graph_rebuild_dirty: Arc<std::sync::atomic::AtomicBool>,
    /// Node IDs that received a Tier-1 patch since the most recent Tier-2
    /// rebuild started reading state. Re-applied on Tier-2 swap so concurrent
    /// patches aren't reverted by the swap. Cleared at the start of each
    /// Tier-2 rebuild (before the read-state phase).
    pub(crate) patched_during_rebuild: Arc<Mutex<std::collections::HashSet<String>>>,
    /// Monotonic counter bumped every time a *full* graph swap lands —
    /// either the disk-scanning `rebuild_graph()` (explicit `refresh_graph`,
    /// `ensure_graph_fresh` auto-heal, batch finalize) or a Tier-2 background
    /// rebuild's own swap. In-place Tier-1 patches (`upsert_node_in_place`,
    /// `remove_node_in_place`) do NOT bump this — only whole-graph replacement
    /// does.
    ///
    /// Tier-2 reads this at the start of its (slow) rebuild and compares
    /// again just before its swap. A mismatch means a full rebuild already
    /// landed while Tier-2 was computing from an older `nodes_cloned()`
    /// snapshot; swapping anyway would silently revert whatever that fresher
    /// rebuild picked up from disk (e.g. a tag removed from frontmatter and
    /// then `refresh_graph`-ed away). On a
    /// mismatch, Tier-2 discards its stale result and re-marks itself dirty
    /// so the next iteration re-snapshots from the now-current graph instead
    /// of clobbering it.
    pub(crate) full_rebuild_epoch: Arc<std::sync::atomic::AtomicU64>,
    /// Test-only: optional sleep injected into Tier-2 between read and swap,
    /// used by the lost-patch race test to widen the window deterministically.
    #[cfg(test)]
    pub(crate) tier2_sleep_ms: Arc<std::sync::atomic::AtomicU64>,
    /// Test-only: optional sleep injected into Tier-1 (`rebuild_graph`) and
    /// the Tier-2 swap, positioned immediately before the `full_rebuild_epoch`
    /// bump. On correct (lock-atomic) code this delay runs *inside* the write
    /// lock, so a concurrent rebuild attempting to acquire the lock simply
    /// blocks until the delay elapses and the bump has landed. Used by the
    /// TOCTOU regression test to make the bump-vs-swap-atomicity window
    /// deterministically observable instead of relying on a nanosecond-scale
    /// race.
    #[cfg(test)]
    pub(crate) pre_epoch_bump_delay_ms: Arc<std::sync::atomic::AtomicU64>,
    /// Counter incremented each time a Tier-2 rebuild actually executes
    /// (not coalesced). Used by the bench harness and tests to verify
    /// coalescing is working.
    pub(crate) tier2_executions: Arc<std::sync::atomic::AtomicU64>,
    /// Coalesced re-embed queue: path_key → latest `PkbDocument` whose body
    /// changed and needs re-chunking + ONNX encoding. Drained by a single
    /// background worker so the write handler never blocks on embed cost.
    /// Bursts of writes to the same document collapse to a single embed
    /// (latest doc wins).
    pub(crate) embed_pending: Arc<Mutex<HashMap<String, crate::pkb::PkbDocument>>>,
    /// Single-worker gate for the embed queue (mirrors `graph_rebuild_pending`).
    pub(crate) embed_worker_running: Arc<std::sync::atomic::AtomicBool>,
    /// Relative paths whose most recent embed attempt failed (cleared on success or deletion).
    pub(crate) embed_failures: Arc<Mutex<std::collections::HashSet<PathBuf>>>,
    /// Single-flight gate for background vector-store reconciliation.
    pub(crate) reconcile_in_flight: Arc<std::sync::atomic::AtomicBool>,
    /// Bounded cache of recently evicted vector orphans so `resolve` keeps
    /// reporting `state: "deleted"` even after background orphan cleanup.
    pub(crate) recently_evicted_orphans:
        Arc<Mutex<HashMap<String, crate::vectordb::OrphanedIndexEntry>>>,
    /// Last reindex timestamp and outcome.
    pub(crate) last_reindex: Arc<RwLock<ReindexStatus>>,
    /// Stats from the last disk scan and graph rebuild.
    pub(crate) last_rebuild_stats: Arc<RwLock<RebuildStats>>,
    /// Mutex ensuring single-flight graph rebuilds under concurrent callers.
    pub(crate) rebuild_mutex: Arc<Mutex<()>>,
    /// Total count of full graph rebuilds performed.
    pub(crate) rebuild_count: Arc<std::sync::atomic::AtomicUsize>,
    /// Diagnostic counter of fallback `scan_generation` walks run by `ensure_graph_fresh`.
    pub(crate) fallback_scan_count: Arc<std::sync::atomic::AtomicU64>,
    /// Event-driven O(1) graph freshness tracker (atomic generation + `notify` watcher).
    pub(crate) freshness: Arc<GraphFreshnessTracker>,
    /// True when this server process owns the exclusive `.lock` guard acquired at `pkb mcp` startup.
    pub(crate) owns_index_lock: Arc<std::sync::atomic::AtomicBool>,
    /// SQLite WAL-backed chronological event feed + broadcast channel for SSE subscribers.
    pub(crate) event_feed: Arc<crate::event_feed::EventFeed>,
    /// Optional default domain folder for new tasks when no parent domain is available.
    pub(crate) default_domain: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
#[allow(dead_code)]
pub(crate) struct RebuildStats {
    pub scanned_files: usize,
    pub parsed_documents: usize,
    pub loaded_nodes: usize,
}

impl PkbSearchServer {
    pub fn new(
        store: Arc<RwLock<VectorStore>>,
        embedder: Arc<Embedder>,
        pkb_root: PathBuf,
        db_path: PathBuf,
        graph: Arc<RwLock<GraphStore>>,
    ) -> Self {
        let reranker = if embedder.is_dummy() {
            Arc::new(crate::rerank::CrossEncoderReranker::new(
                crate::rerank::RerankerConfig {
                    model_path: None,
                    tokenizer_path: None,
                    top_n_candidates: crate::rerank::DEFAULT_RERANK_TOP_N,
                    query_token_cap: crate::rerank::DEFAULT_QUERY_TOKEN_CAP,
                    chunk_token_cap: crate::rerank::DEFAULT_CHUNK_TOKEN_CAP,
                    enabled: false,
                    tau_h: crate::rerank::DEFAULT_TAU_H,
                    tau_cos: crate::rerank::DEFAULT_TAU_COS,
                    tau_s: crate::rerank::DEFAULT_TAU_S,
                },
            ))
        } else {
            Arc::new(crate::rerank::CrossEncoderReranker::new(
                crate::rerank::RerankerConfig::default(),
            ))
        };
        let initial_scanned = crate::pkb::scan_directory(&pkb_root).len();
        let initial_loaded = graph.read().node_count();
        let initial_file_backed = graph
            .read()
            .nodes_map()
            .values()
            .filter(|n| !n.path.as_os_str().is_empty())
            .count();
        let (initial_vector_count, initial_empty_embeddings) = {
            let s = store.read();
            (s.len(), s.count_docs_missing_embeddings())
        };
        let initial_outcome = Self::compute_reindex_outcome(
            initial_scanned,
            initial_file_backed,
            initial_file_backed,
            initial_vector_count,
            initial_empty_embeddings,
            0,
        );
        {
            let g = graph.read();
            store.read().sync_aliases_from_graph(&g);
        }
        let freshness = Arc::new(GraphFreshnessTracker::new(pkb_root.clone()));
        let events_path = crate::event_feed::events_db_path(&db_path);
        let event_feed = match crate::event_feed::EventFeed::open(&events_path) {
            Ok(feed) => Arc::new(feed),
            Err(e) => {
                tracing::error!(
                    path = %events_path.display(),
                    error = %e,
                    "Failed to open SQLite event feed DB; falling back to in-memory feed"
                );
                Arc::new(
                    crate::event_feed::EventFeed::open_in_memory()
                        .expect("in-memory SQLite event feed must open"),
                )
            }
        };
        Self {
            store,
            embedder,
            reranker,
            pkb_root,
            db_path,
            graph: InstrumentedGraphStore::new(graph),
            salience_store: Arc::new(RwLock::new(crate::salience::SalienceStore::new(
                crate::salience::SalienceConfig::default(),
            ))),
            stale_count: 0,
            save_pending: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            save_in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            deferred_paths: Arc::new(Mutex::new(std::collections::HashSet::new())),
            lock_was_held: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            drain_in_progress: Arc::new(Mutex::new(())),
            graph_rebuild_pending: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            graph_rebuild_dirty: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            patched_during_rebuild: Arc::new(Mutex::new(std::collections::HashSet::new())),
            full_rebuild_epoch: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            #[cfg(test)]
            tier2_sleep_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            #[cfg(test)]
            pre_epoch_bump_delay_ms: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            tier2_executions: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            embed_pending: Arc::new(Mutex::new(HashMap::new())),
            embed_worker_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            embed_failures: Arc::new(Mutex::new(std::collections::HashSet::new())),
            reconcile_in_flight: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            recently_evicted_orphans: Arc::new(Mutex::new(HashMap::new())),
            last_reindex: Arc::new(RwLock::new(ReindexStatus {
                timestamp: chrono::Utc::now().to_rfc3339(),
                outcome: initial_outcome,
            })),
            last_rebuild_stats: Arc::new(RwLock::new(RebuildStats {
                scanned_files: initial_scanned,
                parsed_documents: initial_file_backed,
                loaded_nodes: initial_loaded,
            })),
            rebuild_mutex: Arc::new(Mutex::new(())),
            rebuild_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            fallback_scan_count: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            freshness,
            owns_index_lock: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            event_feed,
            default_domain: crate::document_crud::default_domain_from_env(),
        }
    }

    /// Configure the default domain folder for new tasks when no parent domain is available.
    pub fn with_default_domain(mut self, default_domain: Option<String>) -> Self {
        self.default_domain = match default_domain {
            Some(raw) if !raw.trim().is_empty() => {
                match crate::document_crud::normalize_domain_name(&raw) {
                    Ok(dom) => Some(dom),
                    Err(e) => {
                        tracing::warn!(
                            value = %raw,
                            error = %e,
                            "Ignoring invalid default domain configuration"
                        );
                        None
                    }
                }
            }
            _ => None,
        };
        self
    }

    /// Resolve the relative directory for a new or converted task using the parent chain,
    /// an optional fallback relative path, the configured default domain, and finally an
    /// existing `<project>/tasks/` folder (never creating `<project>/`).
    pub(crate) fn resolve_task_dir_for_mcp(
        &self,
        task_type: Option<&str>,
        parent_id: Option<&str>,
        fallback_rel_path: Option<&Path>,
        project: Option<&str>,
    ) -> String {
        let parent_domain = parent_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|pid| {
                let graph = self.graph.read();
                graph.resolve_domain_for_node(pid, &self.pkb_root)
            })
            .or_else(|| fallback_rel_path.and_then(crate::document_crud::domain_from_rel_path));
        crate::document_crud::resolve_task_subdir(
            &self.pkb_root,
            task_type,
            parent_domain.as_deref(),
            self.default_domain.as_deref(),
            project,
        )
    }

    /// Record whether this `PkbSearchServer` process owns the exclusive index file lock.
    pub fn set_owns_index_lock(&self, owns: bool) {
        self.owns_index_lock.store(owns, Ordering::SeqCst);
    }

    /// Derive an honest `last_reindex.outcome` from scan, parse, vector, and embed-failure counts.
    fn compute_reindex_outcome(
        scanned: usize,
        parsed: usize,
        file_backed: usize,
        vector_count: usize,
        empty_embeddings: usize,
        embed_failures: usize,
    ) -> String {
        if scanned > 0 && parsed == 0 {
            return format!("error: all {scanned} file(s) unparseable");
        }
        if file_backed > 0 && vector_count == 0 {
            return if embed_failures > 0 {
                format!(
                    "error: 0 of {file_backed} document(s) indexed ({embed_failures} embed failure(s))"
                )
            } else {
                format!("error: 0 of {file_backed} document(s) indexed")
            };
        }
        if vector_count > 0 && empty_embeddings >= vector_count {
            return if embed_failures > 0 {
                format!(
                    "error: all {vector_count} indexed document(s) missing embeddings ({embed_failures} embed failure(s))"
                )
            } else {
                format!("error: all {vector_count} indexed document(s) missing embeddings")
            };
        }

        let mut issues = Vec::new();
        if parsed < scanned {
            issues.push(format!("{} unparseable file(s)", scanned - parsed));
        }
        if embed_failures > 0 {
            issues.push(format!("{embed_failures} embed failure(s)"));
        }
        if empty_embeddings > 0 {
            issues.push(format!("{empty_embeddings} missing embedding(s)"));
        }
        let unindexed = file_backed.saturating_sub(vector_count);
        if unindexed > 0 {
            issues.push(format!("{unindexed} unindexed document(s)"));
        }

        if issues.is_empty() {
            "ok".to_string()
        } else {
            format!("partial: {}", issues.join(", "))
        }
    }

    fn refresh_reindex_outcome_from_parts(
        graph: &InstrumentedGraphStore,
        store: &Arc<RwLock<VectorStore>>,
        last_rebuild_stats: &Arc<RwLock<RebuildStats>>,
        embed_failures: &Arc<Mutex<std::collections::HashSet<PathBuf>>>,
        last_reindex: &Arc<RwLock<ReindexStatus>>,
    ) {
        let file_backed = graph
            .read()
            .nodes_map()
            .values()
            .filter(|n| !n.path.as_os_str().is_empty())
            .count();
        let unparseable = {
            let stats = last_rebuild_stats.read();
            stats.scanned_files.saturating_sub(stats.parsed_documents)
        };
        let (vector_count, empty_embeddings) = {
            let s = store.read();
            (s.len(), s.count_docs_missing_embeddings())
        };
        let embed_failure_count = embed_failures.lock().len();
        let outcome = Self::compute_reindex_outcome(
            file_backed + unparseable,
            file_backed,
            file_backed,
            vector_count,
            empty_embeddings,
            embed_failure_count,
        );
        *last_reindex.write() = ReindexStatus {
            timestamp: chrono::Utc::now().to_rfc3339(),
            outcome,
        };
    }

    fn refresh_reindex_outcome(&self) {
        Self::refresh_reindex_outcome_from_parts(
            &self.graph,
            &self.store,
            &self.last_rebuild_stats,
            &self.embed_failures,
            &self.last_reindex,
        );
    }

    /// Aggregate ONNX session liveness telemetry across embedder and reranker.
    pub(crate) fn onnx_liveness_telemetry(&self) -> (usize, Option<u64>, u64) {
        let active_waiters = self.embedder.active_waiters() + self.reranker.active_waiters();
        let last_successful_embed_age_ms = self.embedder.last_successful_embed_age_ms();
        let max_mutex_hold_ms = self
            .embedder
            .max_mutex_hold_ms()
            .max(self.reranker.max_mutex_hold_ms());
        (
            active_waiters,
            last_successful_embed_age_ms,
            max_mutex_hold_ms,
        )
    }

    /// Compute server health and readiness status for `GET /health`.
    pub fn health_status(&self) -> (axum::http::StatusCode, serde_json::Value) {
        let graph_doc_count = self
            .graph
            .read()
            .nodes_map()
            .values()
            .filter(|n| !n.path.as_os_str().is_empty())
            .count();
        let (vector_count, empty_embeddings) = {
            let store = self.store.read();
            (store.len(), store.count_docs_missing_embeddings())
        };
        let embed_pending = self.embed_pending.lock().len();
        let embedder_loaded = self.embedder.is_available();
        let reranker_loaded = self.reranker.is_model_loaded();
        let reranker_ready = !self.reranker.is_enabled() || reranker_loaded;
        let last_reindex = self.last_reindex.read().clone();
        let index_empty = graph_doc_count > 0 && vector_count == 0;
        let ready = !index_empty && embedder_loaded && reranker_ready;
        let (active_waiters, last_successful_embed_age_ms, max_mutex_hold_ms) =
            self.onnx_liveness_telemetry();
        let status_code = if ready {
            axum::http::StatusCode::OK
        } else {
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        };
        let stale_count = self.stale_count;
        let payload = serde_json::json!({
            "status": if ready { "ok" } else { "unhealthy" },
            "ready": ready,
            "index_empty": index_empty,
            "graph_doc_count": graph_doc_count,
            "vector_count": vector_count,
            "empty_embeddings": empty_embeddings,
            "embed_pending": embed_pending,
            "stale_count": stale_count,
            "embedder_loaded": embedder_loaded,
            "reranker_loaded": reranker_loaded,
            "active_waiters": active_waiters,
            "last_successful_embed_age_ms": last_successful_embed_age_ms,
            "max_mutex_hold_ms": max_mutex_hold_ms,
            "last_reindex": last_reindex,
        });
        (status_code, payload)
    }

    /// Set the clock for time-dependent salience decay and recency calculations.
    pub fn set_clock(&self, clock: Arc<dyn crate::salience::Clock>) {
        self.salience_store.write().set_clock(clock);
    }

    /// Set a custom reranker on the server (useful for tests or custom configurations).
    pub fn with_reranker(mut self, reranker: Arc<crate::rerank::CrossEncoderReranker>) -> Self {
        self.reranker = reranker;
        self
    }

    /// Total count of full graph rebuilds that have executed.
    pub fn rebuild_count(&self) -> usize {
        self.rebuild_count
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Count of `scan_generation` fallback walks executed by `ensure_graph_fresh`.
    pub fn fallback_scan_count(&self) -> u64 {
        self.fallback_scan_count
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Number of Tier-2 background rebuilds that have actually executed.
    /// Used by bench/tests to measure coalescing effectiveness.
    #[doc(hidden)]
    pub fn tier2_execution_count(&self) -> u64 {
        self.tier2_executions
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Has a Tier-2 rebuild been queued (or is one running)?
    /// Bench harness polls this to know when the graph is fully consistent.
    #[doc(hidden)]
    pub fn graph_rebuild_pending(&self) -> bool {
        self.graph_rebuild_pending
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    #[doc(hidden)]
    pub fn set_tier2_sleep_ms(&self, ms: u64) {
        self.tier2_sleep_ms
            .store(ms, std::sync::atomic::Ordering::Relaxed);
    }

    /// Test-only: inject a delay immediately before the `full_rebuild_epoch`
    /// bump in both `rebuild_graph` (Tier-1) and the Tier-2 swap. See the
    /// field doc comment on `pre_epoch_bump_delay_ms` for why this makes the
    /// bump/swap atomicity property deterministically testable.
    #[cfg(test)]
    #[doc(hidden)]
    pub fn set_pre_epoch_bump_delay_ms(&self, ms: u64) {
        self.pre_epoch_bump_delay_ms
            .store(ms, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn with_stale_count(mut self, count: usize) -> Self {
        self.stale_count = count;
        self
    }

    /// Public sync entries to MCP handlers for benchmarking. Not part of
    /// the MCP API.
    #[doc(hidden)]
    pub fn bench_update_task(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.handle_update_task(args)
    }
    #[doc(hidden)]
    pub fn bench_append_to_document(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.handle_append_to_document(args)
    }
    #[doc(hidden)]
    pub fn bench_release_task(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.handle_release_task(args)
    }
    #[doc(hidden)]
    pub fn bench_create_task(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.handle_create_task(args)
    }
    #[doc(hidden)]
    pub fn bench_decompose_task(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.handle_decompose_task(args)
    }
    #[doc(hidden)]
    pub fn bench_list_tasks(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.handle_list_tasks(args)
    }
    #[doc(hidden)]
    pub fn bench_get_task(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.handle_get_task(args)
    }
    #[doc(hidden)]
    pub fn bench_get_document(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.handle_get_document(args)
    }
    #[doc(hidden)]
    pub fn bench_search(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.handle_pkb_search(args)
    }
    #[doc(hidden)]
    pub fn bench_status(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.handle_status(args)
    }

    #[doc(hidden)]
    pub fn store_for_test(&self) -> Arc<parking_lot::RwLock<VectorStore>> {
        self.store.clone()
    }

    pub(crate) fn acquire_store_read(&self) -> parking_lot::RwLockReadGuard<'_, VectorStore> {
        let tracer = opentelemetry::global::tracer("mem");
        use opentelemetry::trace::Tracer;
        let mut span = tracer.start("store_lock_acquisition");
        let guard = self.store.read();
        use opentelemetry::trace::Span;
        span.end();
        guard
    }

    pub(crate) fn acquire_store_write(&self) -> parking_lot::RwLockWriteGuard<'_, VectorStore> {
        let tracer = opentelemetry::global::tracer("mem");
        use opentelemetry::trace::Tracer;
        let mut span = tracer.start("store_lock_acquisition");
        let guard = self.store.write();
        use opentelemetry::trace::Span;
        span.end();
        guard
    }

    /// Ensure the in-memory graph index is up-to-date with on-disk state.
    ///
    /// Drains non-blocking `notify` filesystem watcher events, checks the O(1)
    /// atomic generation counter, and only runs `scan_generation` on debounced
    /// or watcher-degraded fallback intervals.
    pub(crate) fn ensure_graph_fresh(&self) {
        let tracer = opentelemetry::global::tracer("mem");
        use opentelemetry::trace::Tracer;
        let span = tracer.start("ensure_graph_fresh");
        let _guard = opentelemetry::trace::mark_span_as_active(span);

        self.freshness.drain_watcher_events();

        let disk_gen = self.freshness.disk_generation();
        let synced_gen = self.freshness.synced_generation();
        let needs_rebuild = if disk_gen != synced_gen {
            true
        } else if self.freshness.should_run_debounced_fallback() {
            self.fallback_scan_count.fetch_add(1, Ordering::Relaxed);
            self.freshness.touch_fallback_timestamp();
            let current_gen = crate::pkb::scan_generation(&self.pkb_root);
            let cached_gen = self.graph.read().generation();
            current_gen != cached_gen
        } else {
            false
        };

        if needs_rebuild {
            let _lock = self.rebuild_mutex.lock();
            self.freshness.drain_watcher_events();
            let disk_gen_locked = self.freshness.disk_generation();
            let synced_gen_locked = self.freshness.synced_generation();
            let still_needs = if disk_gen_locked != synced_gen_locked {
                true
            } else if disk_gen != synced_gen {
                false
            } else {
                // Triggered by debounced fallback; re-check GenerationStamp under lock
                // against the freshly swapped graph so concurrent callers rebuild once.
                let cached_gen = self.graph.read().generation();
                crate::pkb::scan_generation(&self.pkb_root) != cached_gen
            };
            if still_needs {
                tracing::info!(
                    target: "pkb::invalidation",
                    disk_gen = disk_gen_locked,
                    synced_gen = synced_gen_locked,
                    "In-memory graph index out of date with disk; invalidating and rebuilding"
                );
                self.rebuild_graph();
                crate::otel::call_metrics::CallMetrics::record_rebuild(true);
                self.schedule_vector_reconcile();
            }
        }
    }

    /// Markdown files on disk vs. file-backed nodes in the in-memory index,
    /// as `(disk_file_count, indexed_file_count)`. Diagnostic only: reported
    /// by `status`, never appended to list/search responses.
    pub(crate) fn index_disk_counts(&self) -> (usize, usize) {
        let disk_count = crate::pkb::scan_directory(&self.pkb_root).len();
        let index_count = self
            .graph
            .read()
            .nodes_map()
            .values()
            .filter(|n| !n.path.as_os_str().is_empty())
            .count();
        (disk_count, index_count)
    }

    /// Reconstruct an absolute path from a (possibly relative) graph node path.
    /// Full rebuild of the graph store from disk (for batch operations).
    ///
    /// Returns (scanned_files_count, parsed_documents_count, loaded_nodes_count).
    ///
    /// Concurrency: takes the store read lock just long enough to snapshot
    /// the per-document averaged embeddings, then drops it. The (slow)
    /// scan + parse + similarity-edge build runs against the snapshot with
    /// no store lock held — concurrent writers can proceed during the
    /// rebuild instead of blocking behind it.
    pub fn rebuild_graph(&self) -> (usize, usize, usize) {
        let tracer = opentelemetry::global::tracer("mem");
        use opentelemetry::trace::Tracer;
        let span = tracer.start("rebuild_graph");
        let _guard = opentelemetry::trace::mark_span_as_active(span);

        // Drain events and snapshot disk_generation before scanning disk so any
        // external disk mutation landing mid-scan increments disk_generation past
        // target_gen and stays visible to the next ensure_graph_fresh check.
        self.freshness.drain_watcher_events();
        let target_gen = self.freshness.disk_generation();
        self.freshness.clear_internal_patches();

        let _t_snap = std::time::Instant::now();
        let snapshot = self.acquire_store_read().averaged_embeddings();
        tracing::debug!(
            target: "perf::graph_rebuild",
            phase = "embedding_snapshot",
            n = snapshot.len(),
            elapsed_ms = _t_snap.elapsed().as_secs_f64() * 1000.0
        );

        // Clear patched tracker at start so any concurrent writes landing during
        // scan and build are tracked and re-applied at swap time.
        self.patched_during_rebuild.lock().clear();

        let files = crate::pkb::scan_directory(&self.pkb_root);
        let scanned = files.len();
        let docs: Vec<crate::pkb::PkbDocument> = files
            .par_iter()
            .filter_map(|p| crate::pkb::parse_file_relative(p, &self.pkb_root))
            .collect();
        let parsed = docs.len();

        let mut new_graph = GraphStore::build_with_embeddings(&docs, &self.pkb_root, &snapshot);
        let loaded = {
            let mut g = self.graph.write();
            let patched_ids: HashSet<String> =
                std::mem::take(&mut *self.patched_during_rebuild.lock());
            for id in &patched_ids {
                if let Some(live_node) = g.nodes_map().get(id).cloned() {
                    new_graph.replace_node(live_node);
                } else {
                    new_graph.remove_node(id);
                }
            }
            if !patched_ids.is_empty() {
                new_graph.reclassify();
            }
            let count = new_graph.node_count();
            *g = new_graph;
            #[cfg(test)]
            {
                let ms = self
                    .pre_epoch_bump_delay_ms
                    .load(std::sync::atomic::Ordering::Relaxed);
                if ms > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
            }
            // Bump the full-rebuild epoch atomically with the swap, still
            // under the write lock, so any Tier-2 rebuild currently in
            // flight (computed from a `nodes_cloned()` snapshot predating
            // this disk-scanning rebuild) is guaranteed to observe the new
            // epoch at its own swap-time check and discard its stale
            // result instead of reverting what this rebuild just picked up
            // from disk. Bumping after the lock is released leaves a
            // window where a Tier-2 worker can pass its epoch check before
            // the bump lands and then clobber this fresher graph.
            self.full_rebuild_epoch
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.rebuild_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            count
        };
        let embed_failure_count = {
            let mut failures = self.embed_failures.lock();
            failures.retain(|p| self.pkb_root.join(p).exists());
            failures.len()
        };
        let (vector_count, empty_embeddings) = {
            let s = self.acquire_store_read();
            (s.len(), s.count_docs_missing_embeddings())
        };
        let outcome = Self::compute_reindex_outcome(
            scanned,
            parsed,
            parsed,
            vector_count,
            empty_embeddings,
            embed_failure_count,
        );
        *self.last_reindex.write() = ReindexStatus {
            timestamp: chrono::Utc::now().to_rfc3339(),
            outcome,
        };
        *self.last_rebuild_stats.write() = RebuildStats {
            scanned_files: scanned,
            parsed_documents: parsed,
            loaded_nodes: loaded,
        };
        {
            let g = self.graph.read();
            self.acquire_store_read().sync_aliases_from_graph(&g);
        }
        self.freshness.mark_synced(target_gen);
        (scanned, parsed, loaded)
    }

    /// Synchronous fast path after a single file changed.
    ///
    /// Patches the node in place under the graph write lock (microseconds),
    /// runs cheap classification so `list_tasks(status="ready")` membership
    /// reflects the new status, and schedules a coalesced background
    /// rebuild that refreshes derived metrics (flow figures, centrality,
    /// target_ancestors, similarity edges).
    ///
    /// Consistency: after this returns, `resolve(id)` finds the node, its
    /// `status`/`parent`/`priority` are fresh, and ready/blocked membership
    /// is fresh. Derived metric *values* (flow figures, centrality) lag by
    /// 1–3s until the background rebuild lands; structural inverses and
    /// centrality are carried over from the existing node so they don't
    /// reset to defaults.
    ///
    /// Concurrency: the graph write lock serialises concurrent writers
    /// safely (each patch is a HashMap insert; no clone-and-swap race).
    pub(crate) fn rebuild_graph_for_pkb_document(&self, doc: &crate::pkb::PkbDocument) {
        let _ = self.rebuild_graph_for_pkb_document_diff(doc);
    }

    /// Upsert `doc` in place, reclassify, and return sorted node IDs that
    /// newly transitioned into the `ready` set during this graph update.
    pub(crate) fn rebuild_graph_for_pkb_document_diff(
        &self,
        doc: &crate::pkb::PkbDocument,
    ) -> Vec<String> {
        self.freshness
            .record_internal_upsert(&doc.path, &doc.file_hash);
        let node = crate::graph::GraphNode::from_pkb_document(doc);
        let patched_id = node.id.clone();

        let _t = std::time::Instant::now();
        let newly_ready = {
            let mut g = self.graph.write();
            let pre_ready: HashSet<String> =
                g.ready_tasks().into_iter().map(|n| n.id.clone()).collect();
            let affected = g.upsert_node_in_place(node, &self.pkb_root);
            g.reclassify();
            // Insert inside the write lock so the ID is visible to any
            // concurrent Tier-2 phase-2 swap before the write lock is released.
            // If inserted after the lock, a Tier-2 that already holds the
            // write lock for its swap will miss this ID and drop the node.
            let mut patched = self.patched_during_rebuild.lock();
            patched.insert(patched_id);
            for a in affected {
                patched.insert(a);
            }
            let mut newly_ready: Vec<String> = g
                .ready_tasks()
                .into_iter()
                .filter(|n| !pre_ready.contains(&n.id))
                .map(|n| n.id.clone())
                .collect();
            newly_ready.sort();
            newly_ready
        };
        tracing::debug!(target: "perf::graph_rebuild", phase = "inplace_patch", elapsed_ms = _t.elapsed().as_secs_f64() * 1000.0);

        // Schedule the coalesced background full rebuild (edges, downstream
        // metrics, target ancestors, similarity edges).
        self.schedule_graph_rebuild();
        newly_ready
    }

    /// Batch in-place patch for multiple documents. Holds the graph write
    /// lock once, upserts all nodes, runs reclassify once, schedules a single
    /// coalesced background rebuild, and returns sorted node IDs that newly
    /// transitioned into `ready`.
    pub(crate) fn batch_upsert_and_rebuild_diff(
        &self,
        docs: Vec<crate::pkb::PkbDocument>,
    ) -> Vec<String> {
        for doc in &docs {
            self.freshness
                .record_internal_upsert(&doc.path, &doc.file_hash);
        }
        let _t = std::time::Instant::now();
        let newly_ready = {
            let mut g = self.graph.write();
            let pre_ready: HashSet<String> =
                g.ready_tasks().into_iter().map(|n| n.id.clone()).collect();
            let mut patched = self.patched_during_rebuild.lock();
            for doc in &docs {
                let node = crate::graph::GraphNode::from_pkb_document(doc);
                let patched_id = node.id.clone();
                let affected = g.upsert_node_in_place(node, &self.pkb_root);
                patched.insert(patched_id);
                for a in affected {
                    patched.insert(a);
                }
            }
            g.reclassify();
            let mut newly_ready: Vec<String> = g
                .ready_tasks()
                .into_iter()
                .filter(|n| !pre_ready.contains(&n.id))
                .map(|n| n.id.clone())
                .collect();
            newly_ready.sort();
            newly_ready
        };
        tracing::debug!(
            target: "perf::graph_rebuild",
            phase = "inplace_batch_patch",
            n = docs.len(),
            elapsed_ms = _t.elapsed().as_secs_f64() * 1000.0
        );
        self.schedule_graph_rebuild();
        newly_ready
    }

    /// Snapshot currently ready node IDs from the in-memory graph.
    pub(crate) fn snapshot_ready_ids(&self) -> HashSet<String> {
        self.graph
            .read()
            .ready_tasks()
            .into_iter()
            .map(|n| n.id.clone())
            .collect()
    }

    /// Return sorted ready node IDs not present in `pre_ready`.
    pub(crate) fn newly_ready_since(&self, pre_ready: &HashSet<String>) -> Vec<String> {
        let g = self.graph.read();
        let mut ids: Vec<String> = g
            .ready_tasks()
            .into_iter()
            .filter(|n| !pre_ready.contains(&n.id))
            .map(|n| n.id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Synchronous fast path for node removal. Evicts the node from `nodes`,
    /// `resolution_map`, `edges`, and neighbor inverses, then schedules a
    /// coalesced background rebuild. See [`rebuild_graph_for_pkb_document`] for
    /// the consistency model.
    pub(crate) fn rebuild_graph_remove(&self, id: &str) {
        let _t = std::time::Instant::now();
        {
            let mut g = self.graph.write();
            if let Some(node) = g.nodes_map().get(id) {
                if !node.path.as_os_str().is_empty() {
                    self.freshness.record_internal_removal(&node.path);
                }
            }
            let affected = g.remove_node_in_place(id, &self.pkb_root);
            g.reclassify();
            // Same as rebuild_graph_for_pkb_document: insert inside the write
            // lock so the removal (and parent/dep inverse updates) is visible
            // to any concurrent Tier-2 swap.
            let mut patched = self.patched_during_rebuild.lock();
            patched.insert(id.to_string());
            for a in affected {
                patched.insert(a);
            }
        }
        tracing::debug!(target: "perf::graph_rebuild", phase = "inplace_remove", elapsed_ms = _t.elapsed().as_secs_f64() * 1000.0);

        self.schedule_graph_rebuild();
    }

    /// Batch in-place removal for multiple documents. Holds the graph write
    /// lock once, evicts all nodes, updates the generation stamp and
    /// classification once, then schedules a single coalesced background
    /// rebuild.
    pub(crate) fn batch_remove_and_rebuild(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let _t = std::time::Instant::now();
        {
            let mut g = self.graph.write();
            for id in ids {
                if let Some(node) = g.nodes_map().get(id) {
                    if !node.path.as_os_str().is_empty() {
                        self.freshness.record_internal_removal(&node.path);
                    }
                }
            }
            let affected = g.remove_nodes_in_place(ids, &self.pkb_root);
            g.reclassify();
            let mut patched = self.patched_during_rebuild.lock();
            for id in ids {
                patched.insert(id.clone());
            }
            for a in affected {
                patched.insert(a);
            }
        }
        tracing::debug!(
            target: "perf::graph_rebuild",
            phase = "inplace_batch_remove",
            n = ids.len(),
            elapsed_ms = _t.elapsed().as_secs_f64() * 1000.0
        );
        self.schedule_graph_rebuild();
    }

    /// Schedule a background (Tier-2) graph rebuild that recomputes
    /// similarity edges. Coalesces burst writes so a flurry of
    /// `update_task` calls produces at most ONE in-flight rebuild plus
    /// at most ONE queued follow-up.
    ///
    /// Concurrency model (single-worker / dirty-flag):
    ///   - Every call sets `graph_rebuild_dirty=true`. The worker reads
    ///     and clears this flag at the *start* of each iteration; if it
    ///     was set, it runs another rebuild; if clear, the worker exits.
    ///     This means writes that arrive during a rebuild are coalesced
    ///     into a single follow-up iteration, regardless of count.
    ///   - `graph_rebuild_pending` gates worker *spawning*: only the
    ///     caller that flips it false→true spawns the closure. All other
    ///     callers just mark dirty. The worker clears pending only after
    ///     it has observed dirty=false, with a re-check to avoid the
    ///     classic check-then-store race.
    ///   - `patched_during_rebuild` is drained at the start of each
    ///     iteration (after consuming `dirty`), so it captures only IDs
    ///     landing during this iteration's read-to-swap window.
    ///   - Patch-merge runs in two phases: most of the work (replace_node
    ///     for IDs known at read-end + reclassify) happens *without* the
    ///     graph write lock; only the swap (and a fold of any late
    ///     patches that landed during phase 1) holds the write lock.
    pub(crate) fn schedule_graph_rebuild(&self) {
        use std::sync::atomic::Ordering;

        // Mark there's work to do. If a worker is already running, it
        // will pick this up on its next loop iteration.
        self.graph_rebuild_dirty.store(true, Ordering::SeqCst);

        // Try to claim the worker slot. Only the caller that flips
        // pending false→true is responsible for spawning.
        if self.graph_rebuild_pending.swap(true, Ordering::SeqCst) {
            return;
        }

        let graph = self.graph.clone();
        let store = self.store.clone();
        let pkb_root = self.pkb_root.clone();
        let pending = self.graph_rebuild_pending.clone();
        let dirty = self.graph_rebuild_dirty.clone();
        let patched = self.patched_during_rebuild.clone();
        let executions = self.tier2_executions.clone();
        let last_reindex = self.last_reindex.clone();
        let last_rebuild_stats = self.last_rebuild_stats.clone();
        let embed_failures = self.embed_failures.clone();
        let full_rebuild_epoch = self.full_rebuild_epoch.clone();
        // `dirty` itself is still needed by the `worker` loop below (to
        // decide whether to run another iteration); clone a handle for the
        // stale-epoch abort path inside `do_rebuild_once` instead of moving
        // the original in.
        let dirty_for_abort = dirty.clone();
        #[cfg(test)]
        let sleep_ms = self.tier2_sleep_ms.clone();
        #[cfg(test)]
        let pre_bump_delay_ms = self.pre_epoch_bump_delay_ms.clone();

        let do_rebuild_once = move || {
            let tracer = opentelemetry::global::tracer("mem");
            use opentelemetry::trace::Tracer;
            let span = tracer.start("tier2_graph_rebuild");
            let _span_guard = opentelemetry::trace::mark_span_as_active(span);
            let _t_total = std::time::Instant::now();

            // Drain the patch tracker. Patches arriving after this point
            // are recorded for the *next* iteration (the dirty flag will
            // be set by their schedule_graph_rebuild call).
            patched.lock().clear();

            // Snapshot the full-rebuild epoch alongside the node state we're
            // about to compute from. If a disk-scanning `rebuild_graph()`
            // (explicit `refresh_graph`, `ensure_graph_fresh` auto-heal, ...)
            // swaps in a fresher graph while this (slower) Tier-2 rebuild is
            // still computing, `nodes` below is a stale snapshot relative to
            // it — checked again at swap time.
            let start_epoch = full_rebuild_epoch.load(Ordering::SeqCst);

            let snapshot = store.read().averaged_embeddings();
            let nodes = graph.read().nodes_cloned();

            let new_graph =
                GraphStore::rebuild_from_nodes_fast_with_embeddings(nodes, &pkb_root, &snapshot);

            #[cfg(test)]
            {
                let ms = sleep_ms.load(Ordering::Relaxed);
                if ms > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
            }

            // Patch-merge in two phases to minimise the write-lock window.
            //
            // Phase 1 (no graph write lock): drain the patches that landed
            // between our read and now, snapshot the live state of those IDs
            // under a brief read lock (distinguishing upserts from deletions),
            // fold both updates and removals into `merged`, and reclassify.
            //
            // Phase 2 (write lock): drain ALL patches that landed during
            // Phase 1 (including further mutations or deletions of IDs already
            // seen in Phase 1), apply their final live state to `merged`,
            // then swap. Leaving deleted IDs in `merged` would resurrect them
            // into `*g` and permanently cement them because the next Tier-2
            // iteration clones `g.nodes_cloned()` from memory and `merged`
            // inherits the post-delete `GenerationStamp`.
            let mut merged = new_graph;
            let initial_patched: HashSet<String> = std::mem::take(&mut *patched.lock());
            let (live_initial_updates, live_initial_removals): (
                Vec<crate::graph::GraphNode>,
                Vec<String>,
            ) = {
                let g = graph.read();
                let mut updates = Vec::new();
                let mut removals = Vec::new();
                for id in &initial_patched {
                    if let Some(live_node) = g.nodes_map().get(id).cloned() {
                        updates.push(live_node);
                    } else {
                        removals.push(id.clone());
                    }
                }
                (updates, removals)
            };
            for live_node in live_initial_updates {
                merged.replace_node(live_node);
            }
            for removed_id in &live_initial_removals {
                merged.remove_node(removed_id);
            }
            let mut reclassified = false;
            if !initial_patched.is_empty() {
                merged.reclassify();
                reclassified = true;
            }

            let mut g = graph.write();

            // A full rebuild (explicit `refresh_graph`, `ensure_graph_fresh`
            // auto-heal, batch finalize, ...) landed while we were computing
            // from the now-stale `nodes` snapshot above. Swapping `merged`
            // in now would silently revert whatever that fresher rebuild
            // picked up from disk. Discard this
            // iteration's result and re-mark dirty so the worker loop runs
            // another iteration off the now-current graph instead.
            if full_rebuild_epoch.load(Ordering::SeqCst) != start_epoch {
                drop(g);
                dirty_for_abort.store(true, Ordering::SeqCst);
                tracing::debug!(
                    target: "perf::graph_rebuild",
                    phase = "tier2_aborted_stale_epoch",
                    elapsed_ms = _t_total.elapsed().as_secs_f64() * 1000.0
                );
                return;
            }

            let late: HashSet<String> = std::mem::take(&mut *patched.lock());
            for id in &late {
                if let Some(live_node) = g.nodes_map().get(id).cloned() {
                    merged.replace_node(live_node);
                } else {
                    merged.remove_node(id);
                }
            }
            if !late.is_empty() {
                merged.reclassify();
                reclassified = true;
            }
            // Preserve the live generation stamp (which may have been updated
            // by in-place node removals or concurrent mutations during rebuild)
            // so the swap does not clobber it with the older scan from build start.
            let file_backed = merged
                .nodes_map()
                .values()
                .filter(|n| !n.path.as_os_str().is_empty())
                .count();
            merged.set_generation(g.generation());
            *g = merged;
            #[cfg(test)]
            {
                let ms = pre_bump_delay_ms.load(Ordering::Relaxed);
                if ms > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
            }
            // Bump atomically with the swap, still under the write lock —
            // see the matching comment in `rebuild_graph` for why bumping
            // after `drop(g)` reopens the TOCTOU window this epoch exists
            // to close.
            full_rebuild_epoch.fetch_add(1, Ordering::SeqCst);
            drop(g);
            let n_merged = initial_patched.len() + late.len();
            let _ = reclassified;

            let unparseable = {
                let stats = last_rebuild_stats.read();
                stats.scanned_files.saturating_sub(stats.parsed_documents)
            };
            let (vector_count, empty_embeddings) = {
                let s = store.read();
                (s.len(), s.count_docs_missing_embeddings())
            };
            let embed_failure_count = embed_failures.lock().len();
            let outcome = Self::compute_reindex_outcome(
                file_backed + unparseable,
                file_backed,
                file_backed,
                vector_count,
                empty_embeddings,
                embed_failure_count,
            );
            *last_reindex.write() = ReindexStatus {
                timestamp: chrono::Utc::now().to_rfc3339(),
                outcome,
            };

            executions.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(
                target: "perf::graph_rebuild",
                phase = "tier2_TOTAL",
                n_patched_merged = n_merged,
                n_late = late.len(),
                elapsed_ms = _t_total.elapsed().as_secs_f64() * 1000.0
            );
        };

        // Worker loop: run rebuilds while dirty stays set. The order
        // (consume dirty → run → re-check) is the key invariant: a write
        // arriving after we consume `dirty` and before we finish always
        // re-sets `dirty`, so the next loop iteration picks it up. After
        // observing dirty=clean we release `pending`; a subsequent write
        // will then spawn a fresh worker.
        let worker = move || {
            loop {
                // Consume the dirty flag for this iteration.
                if !dirty.swap(false, Ordering::SeqCst) {
                    // Nothing to do. Release the worker slot so the next
                    // schedule call can spawn a worker.
                    pending.store(false, Ordering::SeqCst);
                    // Re-check: a write may have set dirty after we
                    // consumed it but before we cleared pending. If so,
                    // try to reclaim the slot and continue. If another
                    // caller already grabbed it, we're done.
                    if dirty.load(Ordering::SeqCst)
                        && pending
                            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                            .is_ok()
                    {
                        continue;
                    }
                    return;
                }
                do_rebuild_once();
            }
        };

        match tokio::runtime::Handle::try_current() {
            Ok(_) => {
                Self::spawn_blocking_with_trace(worker);
            }
            Err(_) => {
                // No tokio runtime (CLI / test path) — run inline.
                worker();
            }
        }
    }

    /// Check whether the index file lock is available (no external reindex in progress).
    pub(crate) fn index_lock_available(&self) -> bool {
        if self.owns_index_lock.load(Ordering::SeqCst) {
            return true;
        }
        match VectorStore::acquire_lock(&self.db_path) {
            Ok(mut lock) => match lock.try_write() {
                Ok(_guard) => true,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => false,
                Err(_) => false,
            },
            Err(_) => false,
        }
    }

    /// True when an *external* process (e.g. `pkb reindex`) holds the
    /// cross-process index file lock. False when this server owns the lock,
    /// when the lock is available, OR when our own background save thread holds it.
    pub(crate) fn external_lock_held(&self) -> bool {
        if self.owns_index_lock.load(Ordering::SeqCst) {
            return false;
        }
        if self
            .save_in_flight
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return false;
        }
        !self.index_lock_available()
    }

    /// Persist `store` to `db_path`, skipping redundant lock acquisition when this
    /// process already owns the exclusive index lock (prevents self-deadlock).
    fn save_store_to_disk(store: &RwLock<VectorStore>, db_path: &Path, owns_lock: bool) {
        let t_bg = std::time::Instant::now();
        if owns_lock {
            let t_save = std::time::Instant::now();
            if let Err(e) = store.read().save(db_path) {
                tracing::error!("Failed to save vector store: {e}");
            }
            let elapsed_save = t_save.elapsed();
            tracing::debug!(
                target: "perf::vector",
                phase = "bg_save_success",
                owns_lock = true,
                save_ms = elapsed_save.as_secs_f64() * 1000.0,
                elapsed_ms = t_bg.elapsed().as_secs_f64() * 1000.0
            );
            return;
        }

        let t_lock = std::time::Instant::now();
        match VectorStore::acquire_lock(db_path) {
            Ok(mut lock) => {
                let elapsed_lock_acquire = t_lock.elapsed();
                let t_write_lock = std::time::Instant::now();
                match lock.try_write() {
                    Ok(_guard) => {
                        let elapsed_write_lock = t_write_lock.elapsed();
                        let t_save = std::time::Instant::now();
                        if let Err(e) = store.read().save(db_path) {
                            tracing::error!("Failed to save vector store: {e}");
                        }
                        let elapsed_save = t_save.elapsed();
                        tracing::debug!(
                            target: "perf::vector",
                            phase = "bg_save_success",
                            lock_acquire_ms = elapsed_lock_acquire.as_secs_f64() * 1000.0,
                            write_lock_ms = elapsed_write_lock.as_secs_f64() * 1000.0,
                            save_ms = elapsed_save.as_secs_f64() * 1000.0,
                            elapsed_ms = t_bg.elapsed().as_secs_f64() * 1000.0
                        );
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        tracing::debug!(
                            "Vector store lock held by another process — disk save deferred"
                        );
                        tracing::debug!(
                            target: "perf::vector",
                            phase = "bg_save_deferred",
                            lock_acquire_ms = elapsed_lock_acquire.as_secs_f64() * 1000.0,
                            elapsed_ms = t_bg.elapsed().as_secs_f64() * 1000.0
                        );
                    }
                    Err(e) => {
                        tracing::error!("Failed to acquire write lock for save: {e}");
                    }
                }
            }
            Err(e) => {
                tracing::error!("Failed to open lock file for save: {e}");
            }
        }
    }

    /// Return path to the Write-Ahead Log (.wal) file for vector persistence.
    pub(crate) fn wal_path(&self) -> PathBuf {
        crate::vectordb::wal_path(&self.db_path)
    }

    /// Save the vector store snapshot to disk asynchronously when compaction is needed.
    ///
    /// Single writes append to the incremental WAL (`pkb_vectors.wal`) in microseconds.
    /// `save_store` checks if WAL compaction is needed (e.g. WAL size exceeds threshold)
    /// and if so, compacts by writing a full snapshot and removing the WAL file.
    pub(crate) fn save_store(&self) {
        let wal_p = self.wal_path();
        let wal_compacting_p = crate::vectordb::wal_compacting_path(&self.db_path);
        let should_compact = match std::fs::metadata(&wal_p) {
            Ok(meta) => meta.len() >= 16 * 1024 * 1024,
            Err(_) => false,
        } || wal_compacting_p.exists();
        if !should_compact {
            return;
        }

        // Coalesce: if a background save is already scheduled, skip — it will
        // read the latest in-memory state when it runs.
        if self.save_pending.swap(true, Ordering::SeqCst) {
            return;
        }

        let store = self.store.clone();
        let db_path = self.db_path.clone();
        let pending = self.save_pending.clone();
        let in_flight = self.save_in_flight.clone();
        let owns_lock = self.owns_index_lock.clone();

        let do_save = move || {
            in_flight.store(true, Ordering::SeqCst);
            pending.store(false, Ordering::SeqCst);
            Self::save_store_to_disk(&store, &db_path, owns_lock.load(Ordering::SeqCst));
            in_flight.store(false, Ordering::SeqCst);
        };

        // Offload serialize + file I/O to a blocking pool thread so the MCP
        // handler returns without waiting for disk.
        match tokio::runtime::Handle::try_current() {
            Ok(_) => {
                Self::spawn_blocking_with_trace(do_save);
            }
            Err(_) => {
                // No runtime (e.g. CLI test path) — save inline.
                do_save();
            }
        }
    }

    /// Resolve an absolute PKB path back to the relative key used in the
    /// vector store. Falls back to the input path if it isn't under
    /// `pkb_root` (defensive).
    #[allow(dead_code)]
    pub(crate) fn rel_key_for(&self, abs: &Path) -> String {
        abs.strip_prefix(&self.pkb_root)
            .unwrap_or(abs)
            .to_string_lossy()
            .to_string()
    }

    /// Self-heal the in-memory store after the cross-process index lock is
    /// released by another process (typically `pkb reindex`).
    ///
    /// Behaviour:
    /// - If the lock is currently held: mark `lock_was_held=true` and return.
    /// - If the lock is now available AND we previously observed it held:
    ///   reload the store from disk (the reindex is the authoritative
    ///   producer) and replay any deferred upserts/removes that arrived
    ///   while we were locked out. Re-checks each deferred path's existence
    ///   to decide upsert vs. remove.
    /// - If the lock is currently available and there are deferred entries
    ///   (e.g. transient lock contention without reload), still drain them.
    ///
    /// Concurrency: a single-thread `drain_in_progress` mutex prevents
    /// concurrent drains from racing on `store.write()`. If another thread
    /// is already draining, we return immediately — the in-flight drain
    /// will pick up newly-deferred entries when it iterates.
    pub(crate) fn maybe_drain_deferred(&self) {
        // Fast path: lock is available, nothing was deferred, nothing to do.
        // We treat a lock held by our own save thread as "available" — only
        // an *external* holder should drive `lock_was_held=true` (which in
        // turn triggers a full disk reload below).
        let externally_locked = self.external_lock_held();
        if externally_locked {
            self.lock_was_held.store(true, Ordering::Relaxed);
            return;
        }
        let was_held = self.lock_was_held.load(Ordering::Relaxed);
        let queue_empty = self.deferred_paths.lock().is_empty();
        if !was_held && queue_empty {
            return;
        }

        // Only one drainer at a time. If another thread is already inside
        // the slow path, drop the work — they'll handle our deferred items.
        let _drain = match self.drain_in_progress.try_lock() {
            Some(g) => g,
            None => return,
        };

        // Re-check now that we hold the drain lock.
        if self.external_lock_held() {
            self.lock_was_held.store(true, Ordering::Relaxed);
            return;
        }

        let was_held = self.lock_was_held.swap(false, Ordering::Relaxed);

        if was_held {
            // Adopt the reindex's authoritative on-disk state.
            let dim = self.acquire_store_read().dimension_or_default();
            match VectorStore::load_or_create(&self.db_path, dim) {
                Ok(fresh) => {
                    tracing::info!(
                        "Cross-process index lock released — reloaded vector store from disk ({} docs)",
                        fresh.len()
                    );
                    *self.acquire_store_write() = fresh;
                }
                Err(e) => {
                    tracing::warn!(
                        "Cross-process lock released but reload failed: {e} — keeping in-memory state"
                    );
                }
            }
        }

        // Replay deferred paths against the (possibly refreshed) store.
        let to_replay: std::collections::HashSet<PathBuf> = {
            let mut q = self.deferred_paths.lock();
            std::mem::take(&mut *q)
        };
        if to_replay.is_empty() {
            // Reload alone is reason enough to refresh the graph view —
            // the reindex may have touched files we didn't observe.
            if was_held {
                self.rebuild_graph();
                self.save_store();
            }
            return;
        }

        tracing::info!(
            "Replaying {} deferred path(s) after cross-process lock release",
            to_replay.len()
        );

        let mut applied_upserts = 0usize;
        let mut applied_removes = 0usize;
        for abs_path in &to_replay {
            if abs_path.exists() {
                if let Some(doc) = crate::pkb::parse_file_relative(abs_path, &self.pkb_root) {
                    self.try_upsert_document(&doc);
                    applied_upserts += 1;
                }
            } else {
                let rel = abs_path.strip_prefix(&self.pkb_root).unwrap_or(abs_path);
                let node_id = self
                    .graph
                    .read()
                    .nodes()
                    .find(|n| n.path == rel)
                    .map(|n| n.id.clone());
                let id = node_id.unwrap_or_else(|| crate::pkb::fallback_id(rel));
                if let Err(e) = crate::vectordb::VectorStore::append_wal_record(
                    &self.wal_path(),
                    &crate::vectordb::WalRecord::Remove(id.clone()),
                ) {
                    tracing::error!("maybe_drain_deferred: Failed to append remove to WAL: {e}");
                }
                if self.acquire_store_write().remove(&id) {
                    applied_removes += 1;
                }
            }
        }

        tracing::info!(
            "Deferred drain complete: {applied_upserts} upserts, {applied_removes} removes"
        );

        // Refresh graph + persist exactly once for the whole drain.
        self.rebuild_graph();
        self.save_store();
    }

    /// Constants for inline embedding of small writes.
    pub const INLINE_EMBED_MAX_BYTES: usize = 4096;
    pub const INLINE_EMBED_ACQUIRE_TIMEOUT_MS: u64 = 50;

    /// Check whether creating a document with an explicit `id` at `rel_path` conflicts
    /// with an existing document in either the vector store or knowledge graph.
    pub(crate) fn check_create_duplicate_id(
        &self,
        explicit_id: Option<&str>,
        abs_target_path: &Path,
    ) -> Result<(), McpError> {
        let Some(raw_id) = explicit_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let sanitized_id = crate::document_crud::sanitize_explicit_id(raw_id);
        let rel_path = abs_target_path
            .strip_prefix(&self.pkb_root)
            .unwrap_or(abs_target_path);

        self.store
            .read()
            .check_duplicate_id(&sanitized_id, rel_path)
            .map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e.to_string()),
                data: None,
            })?;

        let norm_rel = rel_path.to_string_lossy().replace('\\', "/");
        if let Some(existing) = self.graph.read().get_node(&sanitized_id) {
            if !existing.path.as_os_str().is_empty() {
                let existing_norm = existing.path.to_string_lossy().replace('\\', "/");
                if existing_norm != norm_rel {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Duplicate document ID conflict: ID '{}' is declared by both '{}' and '{}'",
                            sanitized_id,
                            existing.path.display(),
                            rel_path.display()
                        )),
                        data: None,
                    });
                }
            }
        }
        Ok(())
    }

    /// Reconcile the vector store against disk state without holding locks
    /// across filesystem scans or embedding work.
    ///
    /// - Evicts orphaned `VectorStore` entries whose backing files were deleted
    ///   (or excluded) from disk, caching them briefly in `recently_evicted_orphans`
    ///   so `resolve` continues to report `state: "deleted"`.
    /// - Enqueues newly added files, hash-mismatched files, and skeleton entries
    ///   missing `chunk_embeddings` onto the coalesced background embed queue.
    ///
    /// Returns `(queued_for_embed, evicted_orphans)`.
    pub fn reconcile_vector_store(&self) -> (usize, usize) {
        if self.external_lock_held() {
            return (0, 0);
        }
        if self.reconcile_in_flight.swap(true, Ordering::SeqCst) {
            return (0, 0);
        }
        struct ReconcileGuard(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for ReconcileGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _guard = ReconcileGuard(self.reconcile_in_flight.clone());

        // 1. Brief read lock (graph before store per lock ordering): snapshot lightweight
        // store entries, graph node types, and stamps without disk I/O.
        let (snapshot, cached_stamps, graph_types) = {
            let graph = self.graph.read();
            let store = self.store.read();
            let entries: Vec<(
                String,
                String,
                Option<String>,
                PathBuf,
                Option<String>,
                bool,
            )> = store
                .documents()
                .map(|(_, entry)| {
                    (
                        entry.id.clone(),
                        entry.title.clone(),
                        entry.doc_type.clone(),
                        entry.path.clone(),
                        entry.file_hash.clone(),
                        entry.chunk_embeddings.is_empty(),
                    )
                })
                .collect();
            let types: HashMap<String, Option<String>> = entries
                .iter()
                .map(|(id, _, _, _, _, _)| {
                    let gtype = graph
                        .get_node(id)
                        .or_else(|| graph.resolve(id))
                        .map(|n| n.node_type.clone());
                    (id.clone(), gtype.flatten())
                })
                .collect();
            let stamps = store.stamps_cloned();
            (entries, stamps, types)
        };

        // Identify known docs and orphaned entries outside all locks.
        let canon_root = std::fs::canonicalize(&self.pkb_root).ok();
        let mut known_docs: HashMap<PathBuf, (String, Option<String>, Option<String>, bool)> =
            HashMap::with_capacity(snapshot.len());
        let mut orphans = Vec::new();
        for (id, title, doc_type, path, file_hash, is_empty_embeddings) in snapshot {
            if crate::vectordb::VectorStore::is_orphaned_path(
                &path,
                &self.pkb_root,
                canon_root.as_deref(),
            ) {
                orphans.push(crate::vectordb::OrphanedIndexEntry {
                    id: id.clone(),
                    title,
                    doc_type: doc_type.clone(),
                    path: path.to_string_lossy().into_owned(),
                });
            }
            known_docs.insert(path, (id, doc_type, file_hash, is_empty_embeddings));
        }

        // 2. Evict orphans under a brief write lock.
        let evicted_count = self.evict_orphans_if_unchanged(orphans);

        // 3. Scan disk outside locks and enqueue new/changed/empty-embedding docs.
        let files = crate::pkb::scan_directory(&self.pkb_root);
        let failed_paths: std::collections::HashSet<PathBuf> = self.embed_failures.lock().clone();
        let mut queued_count = 0usize;
        let mut failures_changed = false;
        let mut new_stamps: HashMap<PathBuf, crate::vectordb::FileStamp> = HashMap::new();

        for file_path in &files {
            if self.external_lock_held() {
                break;
            }
            let Ok(rel_path) = file_path.strip_prefix(&self.pkb_root) else {
                continue;
            };
            let rel_path_buf = rel_path.to_path_buf();
            let Ok(meta) = file_path.metadata() else {
                continue;
            };
            let Some(current_stamp) = crate::vectordb::FileStamp::from_metadata(&meta) else {
                continue;
            };

            if let Some((id, stored_doc_type, _stored_hash, is_empty_embeddings)) =
                known_docs.get(&rel_path_buf)
            {
                let type_matches_graph = graph_types.get(id).is_none_or(|gt| gt == stored_doc_type);
                if !*is_empty_embeddings
                    && type_matches_graph
                    && !failed_paths.contains(&rel_path_buf)
                    && cached_stamps.get(&rel_path_buf) == Some(&current_stamp)
                {
                    continue;
                }
            }

            let Some(doc) = crate::pkb::parse_file_relative(file_path, &self.pkb_root) else {
                continue;
            };
            let (needs_reindex, duplicate_id_err) = {
                let store = self.store.read();
                (
                    crate::document_needs_reindex(&store, &doc),
                    store.check_duplicate_id(&doc.id(), &doc.path).err(),
                )
            };
            if let Some(e) = duplicate_id_err {
                tracing::error!("reconcile_vector_store: duplicate ID check failed: {e}");
                failures_changed |= self.embed_failures.lock().insert(rel_path_buf);
            } else if needs_reindex {
                self.recently_evicted_orphans.lock().remove(&doc.id());
                let path_key = doc.path.to_string_lossy().to_string();
                if self.embed_pending.lock().contains_key(&path_key) {
                    continue;
                }
                self.schedule_embed(doc);
                queued_count += 1;
            } else {
                failures_changed |= self.embed_failures.lock().remove(&rel_path_buf);
                new_stamps.insert(rel_path_buf, current_stamp);
            }
        }

        let failures_pruned = {
            let mut failures = self.embed_failures.lock();
            let before = failures.len();
            failures.retain(|p| self.pkb_root.join(p).exists());
            failures.len() < before
        };

        if !new_stamps.is_empty() {
            let stamps_snapshot = {
                let store = self.store.read();
                store.set_stamps(new_stamps);
                store.stamps_cloned()
            };
            crate::vectordb::VectorStore::save_stamps_to_path(&self.db_path, &stamps_snapshot);
        }

        if queued_count == 0 && (evicted_count > 0 || failures_pruned || failures_changed) {
            self.refresh_reindex_outcome();
        }

        if queued_count > 0 || evicted_count > 0 {
            tracing::info!(
                queued = queued_count,
                evicted = evicted_count,
                "reconcile_vector_store: queued {} document(s) for embedding, evicted {} orphan(s)",
                queued_count,
                evicted_count
            );
        }
        (queued_count, evicted_count)
    }

    /// Evict vector-store entries found orphaned by a lock-free snapshot.
    ///
    /// The orphan check runs outside locks, so each entry is re-confirmed
    /// under the store write lock to still point at the orphaned path: a
    /// document moved or recreated under the same id in the meantime is
    /// kept. Only confirmed removals are written to the WAL and remembered
    /// for `resolve`'s `deleted` state. Returns the number evicted.
    pub fn evict_orphans_if_unchanged(
        &self,
        orphans: Vec<crate::vectordb::OrphanedIndexEntry>,
    ) -> usize {
        if orphans.is_empty() {
            return 0;
        }
        let removed: Vec<crate::vectordb::OrphanedIndexEntry> = {
            let mut store = self.store.write();
            orphans
                .into_iter()
                .filter(|o| {
                    let still_orphaned = store
                        .get_entry(&o.id)
                        .is_some_and(|e| e.path == Path::new(&o.path));
                    still_orphaned && store.remove(&o.id)
                })
                .collect()
        };
        if removed.is_empty() {
            return 0;
        }
        let wal_p = self.wal_path();
        for o in &removed {
            if let Err(e) = crate::vectordb::VectorStore::append_wal_record(
                &wal_p,
                &crate::vectordb::WalRecord::Remove(o.id.clone()),
            ) {
                tracing::error!(
                    "reconcile_vector_store: failed to append remove to WAL for {}: {e}",
                    o.id
                );
            }
        }
        {
            let mut recent = self.recently_evicted_orphans.lock();
            for o in &removed {
                if recent.len() >= 512 && !recent.contains_key(&o.id) {
                    if let Some(evict_key) = recent.keys().next().cloned() {
                        recent.remove(&evict_key);
                    }
                }
                recent.insert(o.id.clone(), o.clone());
            }
        }
        let removed_failures = {
            let mut failures = self.embed_failures.lock();
            let before = failures.len();
            for o in &removed {
                failures.remove(Path::new(&o.path));
            }
            failures.len() < before
        };
        if removed_failures {
            self.refresh_reindex_outcome();
        }
        self.save_store();
        removed.len()
    }

    /// Reconcile vector store entries (including empty embeddings, additions, edits, and orphans).
    /// Returns the number of documents queued for embedding.
    pub fn reconcile_empty_embeddings(&self) -> usize {
        self.reconcile_vector_store().0
    }

    /// Returns true if the vector store contains at least one document entry.
    pub fn has_indexed_vectors(&self) -> bool {
        !self.store.read().is_empty()
    }

    /// Trigger a non-blocking background vector-store reconciliation.
    ///
    /// No-op on an empty vector store: an unindexed server stays fail-closed
    /// (`index_empty`) until an explicit reindex, so automatic triggers such
    /// as `ensure_graph_fresh` must never start a full background embed.
    pub fn schedule_vector_reconcile(&self) {
        if self.reconcile_in_flight.load(Ordering::Relaxed)
            || self.external_lock_held()
            || !self.has_indexed_vectors()
        {
            return;
        }
        let srv = self.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(_) => {
                Self::spawn_blocking_with_trace(move || {
                    srv.reconcile_vector_store();
                });
            }
            Err(_) => {
                let _ = std::thread::Builder::new()
                    .name("pkb-reconcile".into())
                    .spawn(move || {
                        srv.reconcile_vector_store();
                    });
            }
        }
    }

    /// Index a document into the vector store if the index is not locked by a
    /// reindex. When a reindex is in progress the markdown file is already
    /// written and the graph already updated — the reindex will pick up the
    /// new/changed file, so we defer the in-memory upsert to be replayed
    /// when the lock is released (see `maybe_drain_deferred`).
    ///
    /// Fast path: for documents that already have an entry, apply the
    /// metadata patch synchronously (microseconds) and queue the body
    /// re-embed for the background worker. The write handler returns
    /// without waiting for ONNX. For new documents (no existing entry),
    /// take the inline ONNX hit so the entry is immediately searchable —
    /// this is rare relative to update/append/release_task on existing docs.
    pub(crate) fn try_upsert_document(&self, doc: &crate::pkb::PkbDocument) {
        // Self-heal first: if the lock just became available, adopt the
        // reindex's state and drain anything queued.
        self.maybe_drain_deferred();

        // Only defer when an *external* process holds the file lock. When
        // our own background save thread is the holder, the in-memory
        // state is the source of truth — we should proceed with the
        // upsert, not defer (and not flag `lock_was_held=true`, which
        // would trigger a needless disk reload on the next call).
        if self.external_lock_held() {
            let abs = if doc.path.is_absolute() {
                doc.path.clone()
            } else {
                self.pkb_root.join(&doc.path)
            };
            self.deferred_paths.lock().insert(abs);
            self.lock_was_held
                .store(true, std::sync::atomic::Ordering::Relaxed);
            tracing::debug!(
                "Index locked by another process — deferring in-memory upsert for {}",
                doc.path.display()
            );
            return;
        }

        let doc_id = doc.id();
        let aliases = doc.extract_aliases();
        let _t_upsert = std::time::Instant::now();

        // Check body-match under a brief read lock — extract only the two
        // boolean facts we need; avoid cloning the full entry (which carries
        // large chunk_embeddings: Vec<Vec<f32>>).
        let (entry_exists, body_unchanged) = {
            let store_read = self.store.read();
            match store_read.get_entry(&doc_id) {
                Some(e) => (
                    true,
                    crate::vectordb::VectorStore::body_matches(doc, Some(e)),
                ),
                None => (false, false),
            }
        };

        match (entry_exists, body_unchanged) {
            (true, true) => {
                let dup_check = self.store.read().check_duplicate_id(&doc_id, &doc.path);
                if let Err(e) = dup_check {
                    tracing::error!(
                        "try_upsert_document duplicate ID check failed: {e}; skipping vector store update"
                    );
                    self.embed_failures.lock().insert(doc.path.clone());
                    self.refresh_reindex_outcome();
                    return;
                }
                // Body unchanged: just patch metadata fields (cheap).
                let patch = crate::vectordb::VectorStore::prepare_metadata_patch(doc);
                if let Err(e) = crate::vectordb::VectorStore::append_wal_record(
                    &self.wal_path(),
                    &crate::vectordb::WalRecord::MetadataOnly(patch.clone()),
                ) {
                    tracing::error!("Failed to append to WAL: {e}");
                }
                {
                    let mut store_write = self.store.write();
                    store_write.set_doc_aliases_map_only(&doc_id, aliases);
                    store_write
                        .apply_prepared(crate::vectordb::PreparedUpsert::MetadataOnly(patch));
                }
                let cleared_failure = self.embed_failures.lock().remove(&doc.path);
                if cleared_failure {
                    self.refresh_reindex_outcome();
                }
                tracing::debug!(
                    target: "perf::vector",
                    phase = "store_upsert_inmem",
                    body_changed = false,
                    elapsed_ms = _t_upsert.elapsed().as_secs_f64() * 1000.0
                );
            }
            (true, false) => {
                // Body changed: for small writes (<= 4 KB), try inline embedding under tight timeout with async fallback.
                let existing_entry = self.store.read().get_entry(&doc_id).cloned();
                match self.try_inline_embed_and_apply(doc, existing_entry, _t_upsert) {
                    InlineEmbedOutcome::Applied => {
                        self.save_store();
                        return;
                    }
                    InlineEmbedOutcome::DuplicateIdRejected => return,
                    InlineEmbedOutcome::FallbackNeeded => {}
                }

                // Fallback: patch metadata now, queue re-embed for later.
                let dup_check = self.store.read().check_duplicate_id(&doc_id, &doc.path);
                if let Err(e) = dup_check {
                    tracing::error!(
                        "try_upsert_document duplicate ID check failed: {e}; skipping metadata patch and embed queue"
                    );
                    self.embed_failures.lock().insert(doc.path.clone());
                    self.refresh_reindex_outcome();
                    return;
                }
                let patch = crate::vectordb::VectorStore::prepare_metadata_patch(doc);
                let apply_res = self.store.write().apply_prepared_with_aliases_checked(
                    crate::vectordb::PreparedUpsert::MetadataOnly(patch.clone()),
                    &doc_id,
                    aliases,
                );
                if let Err(e) = apply_res {
                    tracing::error!(
                        "Duplicate ID check failed on metadata patch: {e}; skipping embed queue"
                    );
                    self.embed_failures.lock().insert(doc.path.clone());
                    self.refresh_reindex_outcome();
                    return;
                }
                if let Err(e) = crate::vectordb::VectorStore::append_wal_record(
                    &self.wal_path(),
                    &crate::vectordb::WalRecord::MetadataOnly(patch),
                ) {
                    tracing::error!("Failed to append to WAL: {e}");
                }
                self.schedule_embed(doc.clone());
                tracing::debug!(
                    target: "perf::vector",
                    phase = "store_upsert_inmem",
                    body_changed = true,
                    deferred_embed = true,
                    elapsed_ms = _t_upsert.elapsed().as_secs_f64() * 1000.0
                );
            }
            _ => {
                // New document: for small writes (<= 4 KB), try inline embedding under tight timeout with async fallback.
                match self.try_inline_embed_and_apply(doc, None, _t_upsert) {
                    InlineEmbedOutcome::Applied => {
                        self.save_store();
                        return;
                    }
                    InlineEmbedOutcome::DuplicateIdRejected => return,
                    InlineEmbedOutcome::FallbackNeeded => {}
                }

                // New document skeleton fallback: create a skeleton/placeholder entry instantly with empty vectors
                let fm = doc.frontmatter.as_ref();
                let id = fm
                    .and_then(|f| f.get("id").and_then(|v| v.as_str()).map(String::from))
                    .unwrap_or_else(|| crate::pkb::fallback_id(&doc.path));
                let confidence = fm.and_then(|f| f.get("confidence").and_then(|v| v.as_f64()));
                let date =
                    fm.and_then(|f| f.get("date").and_then(|v| v.as_str()).map(String::from));
                let entry = crate::vectordb::DocumentEntry {
                    path: doc.path.clone(),
                    title: doc.title.clone(),
                    doc_type: doc.doc_type.clone(),
                    status: doc.status.clone(),
                    tags: doc.tags.clone(),
                    id,
                    date,
                    modified: doc.modified.clone(),
                    confidence,
                    content_hash: None, // Keep None so background worker knows it needs to embed it!
                    file_hash: Some(doc.file_hash.clone()),
                    body_hash: None, // Keep None so background worker knows it needs to embed it!
                    chunk_embeddings: Vec::new(),
                    chunk_texts: Vec::new(),
                    body_chunks: Vec::new(),
                    consolidated: doc.consolidated,
                    consolidated_at: doc.consolidated_at.clone(),
                };
                let wal_record = crate::vectordb::WalRecord::Upsert(Box::new(entry.clone()));
                let apply_res = self.store.write().apply_prepared_with_aliases_checked(
                    crate::vectordb::PreparedUpsert::Full(Box::new(entry)),
                    &doc_id,
                    aliases,
                );
                if let Err(e) = apply_res {
                    tracing::error!(
                        "Duplicate ID check failed on skeleton insert: {e}; skipping embed queue"
                    );
                    self.embed_failures.lock().insert(doc.path.clone());
                    self.refresh_reindex_outcome();
                    return;
                }
                if let Err(e) =
                    crate::vectordb::VectorStore::append_wal_record(&self.wal_path(), &wal_record)
                {
                    tracing::error!("Failed to append to WAL: {e}");
                }
                self.schedule_embed(doc.clone());
                tracing::debug!(
                    target: "perf::vector",
                    phase = "store_upsert_inmem",
                    body_changed = true,
                    deferred_embed = true,
                    new_doc = true,
                    elapsed_ms = _t_upsert.elapsed().as_secs_f64() * 1000.0
                );
            }
        }

        let _t_save = std::time::Instant::now();
        self.save_store();
        tracing::debug!(target: "perf::vector", phase = "save_store_dispatch", elapsed_ms = _t_save.elapsed().as_secs_f64() * 1000.0);
    }

    fn try_inline_embed_and_apply(
        &self,
        doc: &crate::pkb::PkbDocument,
        existing_entry: Option<crate::vectordb::DocumentEntry>,
        started_at: std::time::Instant,
    ) -> InlineEmbedOutcome {
        if doc.body.len() > Self::INLINE_EMBED_MAX_BYTES {
            return InlineEmbedOutcome::FallbackNeeded;
        }
        let is_new = existing_entry.is_none();
        let acquire_timeout =
            std::time::Duration::from_millis(Self::INLINE_EMBED_ACQUIRE_TIMEOUT_MS);

        match crate::vectordb::VectorStore::try_prepare_upsert_inline(
            doc,
            &self.embedder,
            existing_entry.as_ref(),
            acquire_timeout,
        ) {
            Ok(Some(prepared)) => {
                let wal_record = match &prepared {
                    crate::vectordb::PreparedUpsert::MetadataOnly(patch) => {
                        crate::vectordb::WalRecord::MetadataOnly(patch.clone())
                    }
                    crate::vectordb::PreparedUpsert::Full(entry) => {
                        crate::vectordb::WalRecord::Upsert(entry.clone())
                    }
                };
                // Bind apply_res so the RwLockWriteGuard drops immediately before error handling.
                let doc_id = doc.id();
                let aliases = doc.extract_aliases();
                let apply_res = self
                    .store
                    .write()
                    .apply_prepared_with_aliases_checked(prepared, &doc_id, aliases);
                if let Err(e) = apply_res {
                    tracing::error!(
                        "try_upsert_document duplicate ID check failed: {e}; skipping vector store update and embed queue"
                    );
                    self.embed_failures.lock().insert(doc.path.clone());
                    self.refresh_reindex_outcome();
                    return InlineEmbedOutcome::DuplicateIdRejected;
                }
                if let Err(e) =
                    crate::vectordb::VectorStore::append_wal_record(&self.wal_path(), &wal_record)
                {
                    tracing::error!("Failed to append to WAL: {e}");
                }
                let cleared_failure = self.embed_failures.lock().remove(&doc.path);
                let outcome_not_ok = self.last_reindex.read().outcome != "ok";
                if cleared_failure || outcome_not_ok {
                    self.refresh_reindex_outcome();
                }
                tracing::debug!(
                    target: "perf::vector",
                    phase = if is_new { "store_upsert_inmem_inline_new" } else { "store_upsert_inmem_inline" },
                    body_changed = true,
                    new_doc = is_new,
                    inline_embedded = true,
                    elapsed_ms = started_at.elapsed().as_secs_f64() * 1000.0
                );
                InlineEmbedOutcome::Applied
            }
            Ok(None) => {
                tracing::debug!(
                    "Inline embed background lane contended after {}ms; falling back to async schedule_embed",
                    Self::INLINE_EMBED_ACQUIRE_TIMEOUT_MS
                );
                InlineEmbedOutcome::FallbackNeeded
            }
            Err(e) => {
                tracing::warn!("Inline embed prepare_upsert failed ({e}); falling back to async schedule_embed");
                InlineEmbedOutcome::FallbackNeeded
            }
        }
    }

    /// Queue a document for background re-embedding. Coalesces by path
    /// (latest doc wins). Spawns a single worker (via spawn_blocking) if
    /// one isn't already running.
    pub(crate) fn schedule_embed(&self, doc: crate::pkb::PkbDocument) {
        let path_key = doc.path.to_string_lossy().to_string();
        self.embed_pending.lock().insert(path_key, doc);

        // Single-worker gate: only the caller that flips false→true spawns.
        if self.embed_worker_running.swap(true, Ordering::SeqCst) {
            return;
        }

        let pending = self.embed_pending.clone();
        let running = self.embed_worker_running.clone();
        let store = self.store.clone();
        let embedder = self.embedder.clone();
        let graph = self.graph.clone();
        let last_rebuild_stats = self.last_rebuild_stats.clone();
        let last_reindex = self.last_reindex.clone();
        let embed_failures = self.embed_failures.clone();
        let save_pending = self.save_pending.clone();
        let save_in_flight = self.save_in_flight.clone();
        let db_path = self.db_path.clone();
        let owns_lock = self.owns_index_lock.clone();

        let worker = move || {
            loop {
                // Pop one doc at a time — drain().next() silently drops all
                // other queued docs when the Drain iterator is dropped.
                let next_doc = {
                    let mut lock = pending.lock();
                    let key = lock.keys().next().cloned();
                    key.and_then(|k| lock.remove(&k))
                };

                if let Some(doc) = next_doc {
                    let doc_id = doc.id();
                    let _t = std::time::Instant::now();

                    // Snapshot existing under a brief read lock.
                    let existing = store.read().get_entry(&doc_id).cloned();
                    let prepared = match crate::vectordb::VectorStore::prepare_upsert(
                        &doc,
                        &embedder,
                        existing.as_ref(),
                    ) {
                        Ok(p) => p,
                        Err(e) => {
                            tracing::error!(
                                "background embed: prepare_upsert failed for {}: {e}",
                                doc.path.display()
                            );
                            embed_failures.lock().insert(doc.path.clone());
                            continue;
                        }
                    };
                    let wal_p = crate::vectordb::wal_path(&db_path);
                    let wal_res = match &prepared {
                        crate::vectordb::PreparedUpsert::MetadataOnly(patch) => {
                            crate::vectordb::VectorStore::append_wal_record(
                                &wal_p,
                                &crate::vectordb::WalRecord::MetadataOnly(patch.clone()),
                            )
                        }
                        crate::vectordb::PreparedUpsert::Full(entry) => {
                            crate::vectordb::VectorStore::append_wal_record(
                                &wal_p,
                                &crate::vectordb::WalRecord::Upsert(entry.clone()),
                            )
                        }
                    };
                    if let Err(e) = wal_res {
                        tracing::error!("background embed: Failed to append to WAL: {e}");
                    }
                    let aliases = doc.extract_aliases();
                    // Bind apply_res so the RwLockWriteGuard drops immediately before locking embed_failures.
                    let apply_res = store
                        .write()
                        .apply_prepared_with_aliases_checked(prepared, &doc_id, aliases);
                    if let Err(e) = apply_res {
                        tracing::error!("background embed: duplicate ID check failed: {e}");
                        embed_failures.lock().insert(doc.path.clone());
                    } else {
                        embed_failures.lock().remove(&doc.path);
                    }
                    tracing::debug!(
                        target: "perf::vector",
                        phase = "bg_embed",
                        elapsed_ms = _t.elapsed().as_secs_f64() * 1000.0
                    );
                } else {
                    // Queue empty. Clear the running flag, then re-check in
                    // case a write landed between the last pop and flag-clear.
                    running.store(false, Ordering::SeqCst);
                    if pending.lock().is_empty() {
                        break;
                    }
                    // Items arrived; try to re-claim the worker slot and loop.
                    if running.swap(true, Ordering::SeqCst) {
                        break; // Another worker claimed it; let them handle it.
                    }
                    // We re-claimed; continue the loop to drain new items.
                }
            }

            Self::refresh_reindex_outcome_from_parts(
                &graph,
                &store,
                &last_rebuild_stats,
                &embed_failures,
                &last_reindex,
            );

            // Schedule a save so the embedded entries hit disk. Coalesces
            // with the foreground save trigger.
            if !save_pending.swap(true, Ordering::SeqCst) {
                let store = store.clone();
                let pending = save_pending.clone();
                let in_flight = save_in_flight.clone();
                let db_path = db_path.clone();
                let owns_lock = owns_lock.clone();
                let do_save = move || {
                    in_flight.store(true, Ordering::SeqCst);
                    pending.store(false, Ordering::SeqCst);
                    Self::save_store_to_disk(&store, &db_path, owns_lock.load(Ordering::SeqCst));
                    in_flight.store(false, Ordering::SeqCst);
                };
                match tokio::runtime::Handle::try_current() {
                    Ok(_) => {
                        Self::spawn_blocking_with_trace(do_save);
                    }
                    Err(_) => do_save(),
                }
            }
        };

        match tokio::runtime::Handle::try_current() {
            Ok(_) => {
                Self::spawn_blocking_with_trace(worker);
            }
            Err(_) => {
                // No runtime (e.g. CLI test path) — run inline.
                worker();
            }
        }
    }

    /// Remove a document from the vector store if the index is not locked.
    pub(crate) fn try_remove_document(&self, id: &str, abs_path: Option<&Path>) {
        self.maybe_drain_deferred();

        if !self.index_lock_available() {
            // Defer the remove. Resolve to absolute so the drain step's
            // existence check works correctly (the file will be absent on
            // disk, so the drain will pick the remove path).
            let abs = if let Some(p) = abs_path {
                p.to_path_buf()
            } else {
                let rel_path = {
                    let graph = self.graph.read();
                    graph
                        .resolve(id)
                        .map(|n| n.path.clone())
                        .unwrap_or_else(|| PathBuf::from(id))
                };
                self.pkb_root.join(rel_path)
            };
            self.deferred_paths.lock().insert(abs);
            self.lock_was_held
                .store(true, std::sync::atomic::Ordering::Relaxed);
            tracing::debug!(
                "Index locked by another process — deferring in-memory remove for {id}"
            );
            return;
        }
        if let Err(e) = crate::vectordb::VectorStore::append_wal_record(
            &self.wal_path(),
            &crate::vectordb::WalRecord::Remove(id.to_string()),
        ) {
            tracing::error!("try_remove_document: Failed to append remove to WAL: {e}");
        }
        let rel_path = abs_path
            .and_then(|p| p.strip_prefix(&self.pkb_root).ok())
            .map(Path::to_path_buf)
            .or_else(|| self.graph.read().resolve(id).map(|n| n.path.clone()));
        self.acquire_store_write().remove(id);
        if let Some(rel) = rel_path {
            if self.embed_failures.lock().remove(&rel) {
                self.refresh_reindex_outcome();
            }
        }
        self.save_store();
    }

    pub fn list_tools_result(&self) -> rmcp::model::ListToolsResult {
        rmcp::model::ListToolsResult::with_all_items(Self::get_published_tools())
            .with_ttl_ms(300_000)
            .with_cache_scope(rmcp::model::CacheScope::Public)
    }

    // =========================================================================
    // SEARCH & DOCUMENT TOOLS
    // =========================================================================

    pub fn dispatch_tool_sync(
        &self,
        name: &str,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let already_entered = DISPATCH_CALLER_CONTEXT.with(|c| c.borrow().is_some());
        let (_guard, clean_owned);
        let dispatch_args = if already_entered {
            args
        } else {
            let current_otel_cx = opentelemetry::Context::current();
            let fallback_trace_id =
                Self::extract_valid_trace_id(&current_otel_cx, &current_otel_cx, None);
            let fallback_cx = DispatchCallerContext {
                session_id: extract_fallback_session_from_args(args),
                trace_id: fallback_trace_id,
                ..Default::default()
            };
            _guard = Some(CallerContextGuard::enter(fallback_cx));
            let (stripped, _) = strip_envelope_and_legacy_keys(args);
            clean_owned = stripped;
            &clean_owned
        };
        validate_known_published_params(name, dispatch_args)?;
        let args = dispatch_args;

        let mut res = match name {
            "search" => self.handle_pkb_search(args),
            "resolve" => self.handle_resolve(args),
            "hydrate" => self.handle_hydrate(args),
            "get_document" => self.handle_get_document(args),
            "list_documents" => self.handle_list_documents(args),
            "create_task" => self.handle_create_task(args),
            "claim_task" => self.handle_claim_task(args),
            "create" => self.handle_create_document(args),
            "append" => self.handle_append_to_document(args),
            "locate" => self.handle_locate(args),
            "upsert_section" => self.handle_upsert_section(args),
            "update_body" => self.handle_update_body(args),
            "edit_body" => self.handle_edit_body(args),
            "delete" => self.handle_delete_document(args),
            "convert_document" => self.handle_convert_document(args),
            "release_task" => self.handle_release_task(args),
            "list_tasks" => self.handle_list_tasks(args),
            "get_task" => self.handle_get_task(args),
            "get_task_status" => self.handle_get_task_status(args),
            "update_task" => self.handle_update_task(args),
            "decompose_task" => self.handle_decompose_task(args),
            "export_graph" => self.handle_export_graph(args),
            "status" => self.handle_status(args),
            "feed" => self.handle_feed(args),
            _ => Err(McpError {
                code: ErrorCode::METHOD_NOT_FOUND,
                message: Cow::from(format!("Unknown tool: {name}")),
                data: None,
            }),
        };

        if let Ok(ref mut result) = res {
            if result.structured_content.is_none() {
                let text = result
                    .content
                    .iter()
                    .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
                    .collect::<String>();
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                    result.structured_content = Some(val);
                } else {
                    result.structured_content = Some(serde_json::json!({
                        "ok": true,
                        "text": text,
                    }));
                }
            }
        }

        res
    }

    pub(crate) fn spawn_blocking_with_trace<F, R>(f: F) -> tokio::task::JoinHandle<R>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        let otel_cx = opentelemetry::Context::current();
        let tracing_span = tracing::Span::current();
        let dispatch = tracing::dispatcher::get_default(|d| d.clone());
        tokio::task::spawn_blocking(move || {
            tracing::dispatcher::with_default(&dispatch, || {
                use opentelemetry::trace::TraceContextExt;
                let _tracing_guard = tracing_span.entered();
                let _otel_guard = if otel_cx.span().span_context().is_valid() {
                    Some(otel_cx.attach())
                } else {
                    None
                };
                f()
            })
        })
    }

    pub(crate) fn merge_request_meta(
        request_meta: Option<rmcp::model::RequestMetaObject>,
        context_meta: rmcp::model::RequestMetaObject,
    ) -> Option<rmcp::model::RequestMetaObject> {
        let mut merged = request_meta.unwrap_or_default();
        merged.extend(context_meta);
        if merged.0.is_empty() {
            None
        } else {
            Some(merged)
        }
    }

    fn push_client_context_attrs(
        attrs: &mut Vec<opentelemetry::KeyValue>,
        client_context: &crate::otel::client_context::ClientContext,
        parent_cx: &opentelemetry::Context,
    ) {
        use opentelemetry::trace::TraceContextExt;

        attrs.push(opentelemetry::KeyValue::new(
            "aops.session.source",
            client_context.session_source.as_str(),
        ));
        if parent_cx.span().span_context().is_valid() {
            attrs.push(opentelemetry::KeyValue::new(
                "trace.parent_sampled",
                parent_cx.span().span_context().is_sampled(),
            ));
        }
        if let Some(ref sid) = client_context.session_id {
            attrs.push(opentelemetry::KeyValue::new("session.id", sid.clone()));
            attrs.push(opentelemetry::KeyValue::new(
                "gen_ai.conversation.id",
                sid.clone(),
            ));
        }
        if let Some(ref aid) = client_context.agent_id {
            attrs.push(opentelemetry::KeyValue::new("agent.id", aid.clone()));
        }
        if let Some(ref pid) = client_context.prompt_id {
            attrs.push(opentelemetry::KeyValue::new("prompt.id", pid.clone()));
        }
        if let Some(ref caller) = client_context.caller {
            attrs.push(opentelemetry::KeyValue::new("caller", caller.clone()));
        }
        if let Some(ref proto_ver) = client_context.mcp_protocol_version {
            attrs.push(opentelemetry::KeyValue::new(
                "mcp.protocol.version",
                proto_ver.clone(),
            ));
        }
        if let Some(ref cname) = client_context.client_name {
            attrs.push(opentelemetry::KeyValue::new("client.name", cname.clone()));
            attrs.push(opentelemetry::KeyValue::new(
                "mcp.client.name",
                cname.clone(),
            ));
        }
        if let Some(ref cver) = client_context.client_version {
            attrs.push(opentelemetry::KeyValue::new("client.version", cver.clone()));
            attrs.push(opentelemetry::KeyValue::new(
                "mcp.client.version",
                cver.clone(),
            ));
        }
        if let Some(ref fua) = client_context.forwarded_user_agent {
            attrs.push(opentelemetry::KeyValue::new(
                "user_agent.original",
                fua.clone(),
            ));
        }
        if let Some(ref ts) = client_context.tracestate {
            attrs.push(opentelemetry::KeyValue::new("trace.tracestate", ts.clone()));
        }
        if let Some(ref root_conv) = client_context.antigravity_root_conversation_id {
            attrs.push(opentelemetry::KeyValue::new(
                "antigravity.google/root_conversation_id",
                root_conv.clone(),
            ));
        }
        if let Some(ref conv) = client_context.antigravity_conversation_id {
            attrs.push(opentelemetry::KeyValue::new(
                "antigravity.google/conversation_id",
                conv.clone(),
            ));
        }
        for (bk, bv) in &client_context.baggage_entries {
            attrs.push(opentelemetry::KeyValue::new(
                format!("baggage.{bk}"),
                bv.clone(),
            ));
        }
        if client_context.session_id.is_none() {
            attrs.push(opentelemetry::KeyValue::new("aops.session.missing", true));
        }
        if let Some(ref tid) = client_context.task_id {
            attrs.push(opentelemetry::KeyValue::new(
                "tag.tags",
                format!("[\"task:{}\"]", tid),
            ));
        }
    }

    /// Compute the outer `budget_ms` timeout for `hydrate`, clamped to
    /// `HYDRATE_MAX_BUDGET_MS` (5000 ms, default 2500 ms per `specs/search.md`).
    ///
    /// Returns `None` when validation/precondition checks should run inside
    /// `handle_hydrate` so callers receive the exact `INVALID_PARAMS` or
    /// `reranker_unavailable` error instead of a synthetic timeout abstention.
    pub(crate) fn hydrate_outer_budget_ms(&self, args: &JsonValue) -> Option<u64> {
        let (clean, _) = strip_envelope_and_legacy_keys(args);
        if validate_known_published_params("hydrate", &clean).is_err() {
            return None;
        }
        clean.get("prompt").and_then(|v| v.as_str())?;
        if let Some(v) = clean.get("max_items").filter(|v| !v.is_null()) {
            if v.as_u64().is_none_or(|n| n < 1) {
                return None;
            }
        }
        if let Some(v) = clean.get("max_chars").filter(|v| !v.is_null()) {
            if v.as_u64().is_none_or(|n| n < 1) {
                return None;
            }
        }
        if self.hydrate_reranker_unavailable() {
            return None;
        }
        match clean.get("budget_ms") {
            None | Some(JsonValue::Null) => Some(handlers_hydrate::HYDRATE_DEFAULT_BUDGET_MS),
            Some(v) => v
                .as_u64()
                .map(|b| b.min(handlers_hydrate::HYDRATE_MAX_BUDGET_MS)),
        }
    }

    /// True when `handle_hydrate` fails fast with `reranker_unavailable`: the
    /// embedder is available but an enabled reranker is not loaded. The outer
    /// timeout and the handler share this one predicate so the timeout is
    /// skipped only when the handler is certain to return at once.
    pub(crate) fn hydrate_reranker_unavailable(&self) -> bool {
        self.embedder.is_available()
            && self.reranker.is_enabled()
            && !self.reranker.is_model_loaded()
    }

    fn build_hydrate_overloaded_result(&self, args: &JsonValue) -> CallToolResult {
        let (clean, _) = strip_envelope_and_legacy_keys(args);
        let raw_prompt = clean.get("prompt").and_then(|v| v.as_str()).unwrap_or("");
        let query_truncated = raw_prompt.len() > handlers_hydrate::HYDRATE_QUERY_MAX_BYTES;
        let prompt_kind = clean
            .get("prompt_kind")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let reranker_loaded = self.reranker.is_model_loaded();
        let mut payload = serde_json::json!({
            "abstained": true,
            "reason": "overloaded",
            "brief": "",
            "count": 0,
            "items": [],
            "ranking": "none",
            "reranker_loaded": reranker_loaded,
            "degraded": true,
            "query_truncated": query_truncated,
        });
        if let Some(pk) = prompt_kind {
            payload["prompt_kind"] = serde_json::json!(pk);
        }
        self.attach_reranker_reason(&mut payload, reranker_loaded);
        let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
        Self::structured_result(text, payload)
    }

    pub async fn execute_tool_call(
        &self,
        tool_name: &str,
        args: &JsonValue,
        parts: Option<&http::request::Parts>,
        meta: Option<&rmcp::model::RequestMetaObject>,
    ) -> Result<CallToolResult, McpError> {
        let start = std::time::Instant::now();
        let tool_name = tool_name.to_string();
        let args = args.clone();

        let client_context =
            crate::otel::client_context::ClientContext::extract(parts, meta, &args);

        let canonical_name = Self::canonical_tool_name(&tool_name).to_string();

        let hydrate_timeout_ms = if canonical_name == "hydrate" {
            self.hydrate_outer_budget_ms(&args)
        } else {
            None
        };
        let hydrate_timeout_args = hydrate_timeout_ms.map(|_| args.clone());

        let log_session_id = client_context.session_id.clone();

        let (tx, rx) = tokio::sync::oneshot::channel();
        let this_task = self.clone();
        let canonical_name_task = canonical_name.clone();
        let caller_otel_cx = opentelemetry::Context::current();
        let caller_tracing_span = tracing::Span::current();
        let caller_dispatch = tracing::dispatcher::get_default(|d| d.clone());

        tokio::task::spawn_blocking(move || {
            tracing::dispatcher::with_default(&caller_dispatch, || {
                use opentelemetry::trace::{TraceContextExt, Tracer};
                crate::otel::call_metrics::CallMetrics::start_recording();

                let _caller_tracing_guard = caller_tracing_span.entered();
                let _caller_otel_guard = if caller_otel_cx.span().span_context().is_valid() {
                    Some(caller_otel_cx.attach())
                } else {
                    None
                };

                let parent_cx = client_context
                    .parent_context
                    .clone()
                    .unwrap_or_else(opentelemetry::Context::current);

                let tracer = opentelemetry::global::tracer("mem");

                let mut builder = tracer
                    .span_builder(format!("mcp.{}", canonical_name_task))
                    .with_kind(opentelemetry::trace::SpanKind::Server);

                let project_name = crate::otel::config::OtelConfig::resolve_project_name();
                let mut attrs = vec![
                    opentelemetry::KeyValue::new("openinference.span.kind", "TOOL"),
                    opentelemetry::KeyValue::new(
                        "openinference.project.name",
                        project_name.clone(),
                    ),
                    opentelemetry::KeyValue::new("project.name", project_name),
                    opentelemetry::KeyValue::new("tool.name", canonical_name_task.clone()),
                    opentelemetry::KeyValue::new("gen_ai.operation.name", "execute_tool"),
                    opentelemetry::KeyValue::new("gen_ai.tool.name", canonical_name_task.clone()),
                    opentelemetry::KeyValue::new("mcp.method.name", "tools/call"),
                    opentelemetry::KeyValue::new("mcp.tool.name", canonical_name_task.clone()),
                ];
                Self::push_client_context_attrs(&mut attrs, &client_context, &parent_cx);

                let used_legacy_session_arg = args
                    .as_object()
                    .is_some_and(|m| m.contains_key("session_id"));
                if used_legacy_session_arg {
                    attrs.push(opentelemetry::KeyValue::new(
                        "mcp.deprecated.session_id",
                        true,
                    ));
                    opentelemetry::global::meter("mem-mcp")
                        .u64_counter("mcp.deprecated.session_id")
                        .build()
                        .add(
                            1,
                            &[opentelemetry::KeyValue::new(
                                "mcp.tool.name",
                                canonical_name_task.clone(),
                            )],
                        );
                }

                let input_str = serde_json::to_string(&args).unwrap_or_default();
                let (truncated_input, input_truncated) =
                    Self::truncate_span_value_with_flag(input_str);
                attrs.push(opentelemetry::KeyValue::new("input.value", truncated_input));
                attrs.push(opentelemetry::KeyValue::new(
                    "input.mime_type",
                    "application/json",
                ));
                attrs.push(opentelemetry::KeyValue::new(
                    "mcp.input.truncated",
                    input_truncated,
                ));

                builder = builder.with_attributes(attrs);

                let span = tracer.build_with_context(builder, &parent_cx);
                let cx = parent_cx.with_span(span);
                let _guard = cx.clone().attach();

                let (clean_args, _) = strip_envelope_and_legacy_keys(&args);
                let trace_id = Self::extract_valid_trace_id(
                    &cx,
                    &parent_cx,
                    client_context.parent_context.as_ref(),
                );
                let dispatch_cx = DispatchCallerContext {
                    session_id: client_context.session_id.clone(),
                    client_name: client_context.client_name.clone(),
                    user_agent: client_context.forwarded_user_agent.clone(),
                    trace_id,
                    verified_actor: client_context.verified_actor.clone(),
                };
                let _caller_guard = CallerContextGuard::enter(dispatch_cx);
                let res = match this_task.dispatch_tool_sync(&canonical_name_task, &clean_args) {
                    Ok(ok) => Ok(ok),
                    Err(e) if e.code == ErrorCode::INVALID_PARAMS => {
                        let mut err_res =
                            CallToolResult::error(vec![ContentBlock::text(e.message)]);
                        if let Some(data) = e.data {
                            err_res.structured_content = Some(data);
                        }
                        Ok(err_res)
                    }
                    Err(e) => Err(e),
                };

                let metrics =
                    crate::otel::call_metrics::CallMetrics::finish_recording().unwrap_or_default();

                // Add output attributes (single-counted structured_content when present)
                let is_error = res.as_ref().map_or(true, |r| r.is_error == Some(true));
                let output_str = match &res {
                    Ok(r) => match &r.structured_content {
                        Some(sc) => serde_json::to_string(sc).unwrap_or_default(),
                        None => serde_json::to_string(r).unwrap_or_default(),
                    },
                    Err(e) => serde_json::to_string(e).unwrap_or_default(),
                };
                let response_bytes = output_str.len();
                let (truncated_output, output_truncated) =
                    Self::truncate_span_value_with_flag(output_str);

                let current_span = cx.span();

                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "output.value",
                    truncated_output,
                ));
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "output.mime_type",
                    "application/json",
                ));
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "mcp.output.truncated",
                    output_truncated,
                ));

                // Required per-call attributes
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "result_bytes",
                    response_bytes as i64,
                ));
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "result-bytes",
                    response_bytes as i64,
                ));
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "mcp.response_bytes",
                    response_bytes as i64,
                ));
                let estimated_tokens = (response_bytes / 4) as i64;
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "mcp.estimated_prompt_tokens",
                    estimated_tokens,
                ));
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "estimated_prompt_tokens",
                    estimated_tokens,
                ));

                if let Some(detail) = args.get("detail").and_then(|v| v.as_str()) {
                    current_span.set_attribute(opentelemetry::KeyValue::new(
                        "mcp.detail_level",
                        detail.to_string(),
                    ));
                }

                let has_fields = args.get("fields").is_some_and(|f| {
                    f.as_array().is_some_and(|a| !a.is_empty())
                        || f.as_str().is_some_and(|s| !s.trim().is_empty())
                }) || metrics.fields_projected;
                if has_fields {
                    current_span.set_attribute(opentelemetry::KeyValue::new("mcp.projected", true));
                }

                let graph_read_wait_ms = (metrics.graph_read_wait_us as f64) / 1000.0;
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "graph.read_wait_ms",
                    graph_read_wait_ms,
                ));
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "graph_read_wait_ms",
                    graph_read_wait_ms,
                ));
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "graph.read.wait_ms",
                    graph_read_wait_ms,
                ));
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "graph.read_count",
                    metrics.graph_read_count as i64,
                ));

                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "rebuild_flag",
                    metrics.rebuilt,
                ));
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "ensure_graph_fresh.rebuilt",
                    metrics.rebuilt,
                ));

                let embed_time_ms = (metrics.embed_time_us as f64) / 1000.0;
                current_span
                    .set_attribute(opentelemetry::KeyValue::new("embed_time_ms", embed_time_ms));
                current_span
                    .set_attribute(opentelemetry::KeyValue::new("embed.time_ms", embed_time_ms));

                let hybrid_search_time_ms = (metrics.hybrid_search_time_us as f64) / 1000.0;
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "hybrid_search_time_ms",
                    hybrid_search_time_ms,
                ));
                current_span.set_attribute(opentelemetry::KeyValue::new(
                    "hybrid_search.time_ms",
                    hybrid_search_time_ms,
                ));

                if let Some(ref st) = metrics.search_telemetry {
                    let result_ids_json =
                        serde_json::to_string(&st.result_ids).unwrap_or_else(|_| "[]".to_string());
                    // Untruncated complete ordered JSON array of returned hit IDs.
                    current_span.set_attribute(opentelemetry::KeyValue::new(
                        "search.result_ids",
                        result_ids_json,
                    ));
                    current_span.set_attribute(opentelemetry::KeyValue::new(
                        "search.result_count",
                        st.result_count as i64,
                    ));
                    current_span.set_attribute(opentelemetry::KeyValue::new(
                        "search.abstained",
                        st.abstained,
                    ));
                    current_span.set_attribute(opentelemetry::KeyValue::new(
                        "search.reranker_loaded",
                        st.reranker_loaded,
                    ));
                    current_span.set_attribute(opentelemetry::KeyValue::new(
                        "search.degraded",
                        st.degraded,
                    ));
                    if let Some(embed_ms) = st.stage_embed_ms {
                        current_span.set_attribute(opentelemetry::KeyValue::new(
                            "search.stage.embed_ms",
                            embed_ms,
                        ));
                    }
                    if let Some(retrieve_ms) = st.stage_retrieve_ms {
                        current_span.set_attribute(opentelemetry::KeyValue::new(
                            "search.stage.retrieve_ms",
                            retrieve_ms,
                        ));
                    }
                    if let Some(total_ms) = st.stage_total_ms {
                        current_span.set_attribute(opentelemetry::KeyValue::new(
                            "search.stage.total_ms",
                            total_ms,
                        ));
                    }
                    if let Some(ref caller) = st.caller {
                        current_span
                            .set_attribute(opentelemetry::KeyValue::new("caller", caller.clone()));
                    }
                    if let Some(ref surface) = st.surface {
                        current_span.set_attribute(opentelemetry::KeyValue::new(
                            "surface",
                            surface.clone(),
                        ));
                    }
                    if let Some(ref pk) = st.prompt_kind {
                        current_span
                            .set_attribute(opentelemetry::KeyValue::new("prompt_kind", pk.clone()));
                    }
                }

                if is_error {
                    current_span.set_status(opentelemetry::trace::Status::Error {
                        description: std::borrow::Cow::Borrowed("Tool error"),
                    });
                } else {
                    current_span.set_status(opentelemetry::trace::Status::Ok);
                }
                current_span.end();

                drop(_guard);

                let _ = tx.send((res, response_bytes, is_error));
            });
        });

        let (result, response_bytes, is_error) = match hydrate_timeout_ms {
            Some(budget_ms) => {
                match tokio::time::timeout(std::time::Duration::from_millis(budget_ms), rx).await {
                    Ok(recv_res) => recv_res.map_err(|_| McpError {
                        code: ErrorCode::INTERNAL_ERROR,
                        message: Cow::from("Internal error in tool execution task"),
                        data: None,
                    })?,
                    Err(_elapsed) => {
                        tracing::warn!(
                            target: "pkb::tool_call",
                            tool = %tool_name,
                            budget_ms,
                            "hydrate exceeded outer budget_ms timeout; returning overloaded abstention"
                        );
                        let overloaded = self.build_hydrate_overloaded_result(
                            hydrate_timeout_args.as_ref().unwrap_or(&JsonValue::Null),
                        );
                        let bytes = overloaded
                            .structured_content
                            .as_ref()
                            .map(|sc| serde_json::to_string(sc).unwrap_or_default().len())
                            .unwrap_or(0);
                        (Ok(overloaded), bytes, false)
                    }
                }
            }
            None => rx.await.map_err(|_| McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from("Internal error in tool execution task"),
                data: None,
            })?,
        };

        let latency = start.elapsed().as_millis();
        crate::telemetry::record_call(&tool_name, response_bytes, latency, is_error);
        let estimated_tokens = (response_bytes / 4) as u64;

        match &log_session_id {
            None => {
                tracing::info!(
                    target: "pkb::tool_call",
                    tool = %tool_name,
                    status = %if is_error { "error" } else { "ok" },
                    latency_ms = latency as u64,
                    response_bytes,
                    estimated_tokens,
                    "tool call"
                );
            }
            Some(sid) => {
                tracing::info!(
                    target: "pkb::tool_call",
                    tool = %tool_name,
                    status = %if is_error { "error" } else { "ok" },
                    latency_ms = latency as u64,
                    response_bytes,
                    estimated_tokens,
                    session = %sid,
                    "tool call"
                );
            }
        }

        result
    }

    /// Normalize a project slug (trim + ASCII lowercase).
    pub(crate) fn canonicalize_project_opt(&self, raw: Option<&str>) -> Option<String> {
        let trimmed = raw?.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(trimmed.to_ascii_lowercase())
    }

    /// Resolve a node's effective project slug in `g`, walking `parent` links if needed.
    pub(crate) fn resolve_node_project_in_graph(&self, g: &GraphStore, id: &str) -> Option<String> {
        let mut cur = Some(id);
        let mut depth = 0;
        while let Some(nid) = cur {
            depth += 1;
            if depth > 100 {
                break;
            }
            let node = g.get_node(nid)?;
            if let Some(ref proj) = node.project {
                return self
                    .canonicalize_project_opt(Some(proj.as_str()))
                    .or_else(|| Some(proj.clone()));
            }
            cur = node.parent.as_deref();
        }
        None
    }

    fn extract_valid_trace_id(
        cx: &opentelemetry::Context,
        parent_cx: &opentelemetry::Context,
        client_parent: Option<&opentelemetry::Context>,
    ) -> Option<String> {
        use opentelemetry::trace::TraceContextExt;
        for candidate in [Some(cx), client_parent, Some(parent_cx)]
            .into_iter()
            .flatten()
        {
            let span = candidate.span();
            let sc = span.span_context();
            if sc.is_valid() {
                return Some(sc.trace_id().to_string());
            }
        }
        None
    }

    /// Return the verified caller identity from the active dispatch context, if any.
    pub(crate) fn current_actor_opt(&self) -> Option<String> {
        DISPATCH_CALLER_CONTEXT.with(|cell| {
            cell.borrow()
                .as_ref()
                .and_then(|cx| cx.verified_actor.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        })
    }

    /// Populate request-level caller attribution and active trace ID on an outgoing event.
    pub(crate) fn enrich_feed_event(&self, event: &mut crate::event_feed::NewEvent) {
        DISPATCH_CALLER_CONTEXT.with(|cell| {
            if let Some(cx) = cell.borrow().as_ref() {
                if event.client_name.is_none() {
                    event.client_name = cx.client_name.clone();
                }
                if event.user_agent.is_none() {
                    event.user_agent = cx.user_agent.clone();
                }
                if event.session_id.is_none() {
                    event.session_id = cx.session_id.clone();
                }
                if event.trace_id.is_none() {
                    event.trace_id = cx.trace_id.clone();
                }
            }
        });
    }

    /// Append an event to the WAL-backed feed, logging on I/O failure.
    pub(crate) fn emit_feed_event(&self, mut event: crate::event_feed::NewEvent) {
        self.enrich_feed_event(&mut event);
        if let Err(e) = self.event_feed.emit(event) {
            tracing::warn!(error = %e, "Failed to record event feed entry");
        }
    }

    /// Emit `task.ready` events for each unique task ID that is currently ready.
    pub(crate) fn emit_task_ready_events(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let mut seen = HashSet::new();
        let events: Vec<crate::event_feed::NewEvent> = {
            let g = self.graph.read();
            ids.iter()
                .filter(|id| seen.insert((*id).clone()))
                .filter(|id| g.is_ready(id))
                .filter_map(|id| {
                    let node = g.get_node(id)?;
                    let project = self.resolve_node_project_in_graph(&g, id);
                    let role = node
                        .role
                        .as_deref()
                        .map(str::trim)
                        .filter(|r| !r.is_empty())
                        .map(String::from);
                    Some(crate::event_feed::NewEvent {
                        event_type: "task.ready".to_string(),
                        project,
                        role,
                        actor: None,
                        task_id: Some(node.id.clone()),
                        doc_id: None,
                        verdict_id: None,
                        artifacts: Vec::new(),
                        summary: format!("Task {} ready: {}", node.id, node.label),
                        ..Default::default()
                    })
                })
                .collect()
        };
        for ev in events {
            self.emit_feed_event(ev);
        }
    }

    /// Emit a `knowledge.updated` event for a created, edited, converted, or deleted document.
    pub(crate) fn emit_knowledge_updated(
        &self,
        doc_id: &str,
        project_hint: Option<&str>,
        summary: String,
    ) {
        let project = self.canonicalize_project_opt(project_hint).or_else(|| {
            let g = self.graph.read();
            self.resolve_node_project_in_graph(&g, doc_id)
        });
        self.emit_feed_event(crate::event_feed::NewEvent {
            event_type: "knowledge.updated".to_string(),
            project,
            role: None,
            actor: self.current_actor_opt(),
            task_id: None,
            doc_id: Some(doc_id.to_string()),
            verdict_id: None,
            artifacts: Vec::new(),
            summary,
            ..Default::default()
        });
    }

    /// MCP `feed` tool handler: query chronological WAL events and/or post a comment.
    pub fn handle_feed(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        let invalid = |msg: &str| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(msg.to_string()),
            data: None,
        };
        let opt_string = |key: &str| -> Result<Option<String>, McpError> {
            match args.get(key) {
                None | Some(JsonValue::Null) => Ok(None),
                Some(v) => v
                    .as_str()
                    .map(|s| {
                        let t = s.trim();
                        if t.is_empty() {
                            None
                        } else {
                            Some(t.to_string())
                        }
                    })
                    .ok_or_else(|| McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!("Parameter '{key}' must be a string.")),
                        data: None,
                    }),
            }
        };

        let raw_project = opt_string("project")?;
        let project = self.canonicalize_project_opt(raw_project.as_deref());
        let task_id = opt_string("task_id")?;
        let doc_id = opt_string("doc_id")?;
        let role = opt_string("role")?;

        let since_seq =
            match args.get("since_seq") {
                None | Some(JsonValue::Null) => None,
                Some(v) => Some(v.as_i64().filter(|&n| n >= 0).ok_or_else(|| {
                    invalid("Parameter 'since_seq' must be a non-negative integer.")
                })?),
            };
        let limit = match args.get("limit") {
            None | Some(JsonValue::Null) => FEED_DEFAULT_LIMIT,
            Some(v) => v
                .as_i64()
                .filter(|&n| n >= 1)
                .map(|n| (n as usize).min(FEED_MAX_LIMIT))
                .ok_or_else(|| invalid("Parameter 'limit' must be a positive integer."))?,
        };

        let mut posted = false;
        let mut posted_seq: Option<i64> = None;
        if let Some(comment_val) = args.get("post_comment").filter(|v| !v.is_null()) {
            let comment_str = comment_val
                .as_str()
                .ok_or_else(|| invalid("Parameter 'post_comment' must be a string."))?;
            let trimmed = comment_str.trim();
            if trimmed.is_empty() {
                return Err(invalid(
                    "Parameter 'post_comment' must not be empty or whitespace-only.",
                ));
            }
            let comment_project = project.clone().or_else(|| {
                let g = self.graph.read();
                task_id
                    .as_deref()
                    .and_then(|id| self.resolve_node_project_in_graph(&g, id))
                    .or_else(|| {
                        doc_id
                            .as_deref()
                            .and_then(|id| self.resolve_node_project_in_graph(&g, id))
                    })
            });
            let mut comment_event = crate::event_feed::NewEvent {
                event_type: "comment.posted".to_string(),
                project: comment_project,
                role: role.clone(),
                actor: self.current_actor_opt(),
                task_id: task_id.clone(),
                doc_id: doc_id.clone(),
                verdict_id: None,
                artifacts: Vec::new(),
                summary: crate::event_feed::truncate_summary(trimmed),
                ..Default::default()
            };
            self.enrich_feed_event(&mut comment_event);
            let record = self.event_feed.emit(comment_event).map_err(|e| McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(format!("Failed to post feed comment: {e}")),
                data: None,
            })?;
            posted = true;
            posted_seq = Some(record.seq);
        }

        let page = self
            .event_feed
            .query_page_filtered(
                project.as_deref(),
                task_id.as_deref(),
                doc_id.as_deref(),
                role.as_deref(),
                since_seq,
                limit,
            )
            .map_err(|e| McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(format!("Failed to query event feed: {e}")),
                data: None,
            })?;
        let events = page.events;
        let latest_seq = page.latest_seq;
        let next_seq = events
            .last()
            .map(|e| e.seq)
            .or(posted_seq)
            .unwrap_or_else(|| since_seq.unwrap_or(latest_seq));

        let payload = serde_json::json!({
            "ok": true,
            "events": events,
            "count": events.len(),
            "next_seq": next_seq,
            "latest_seq": latest_seq,
            "posted": posted,
            "seq": posted_seq
        });
        Ok(Self::structured_result(payload.to_string(), payload))
    }
}

#[derive(serde::Deserialize)]
struct EventsStreamQuery {
    project: Option<String>,
    since_seq: Option<i64>,
}

#[derive(serde::Deserialize)]
struct PostEventRequest {
    event_type: Option<String>,
    summary: Option<String>,
    project: Option<String>,
    role: Option<String>,
    actor: Option<String>,
    task_id: Option<String>,
    doc_id: Option<String>,
    verdict_id: Option<String>,
    #[serde(default)]
    artifacts: Option<Vec<String>>,
    client_name: Option<String>,
    user_agent: Option<String>,
    session_id: Option<String>,
    trace_id: Option<String>,
}

fn post_event_clean_opt(val: Option<String>) -> Option<String> {
    val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

async fn handle_post_events(
    srv: PkbSearchServer,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use opentelemetry::trace::TraceContextExt;

    let payload: PostEventRequest = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!({
                    "error": format!("Invalid JSON payload: {e}")
                })),
            )
                .into_response();
        }
    };

    let Some(event_type) = post_event_clean_opt(payload.event_type) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({
                "error": "Field 'event_type' must be a non-empty string."
            })),
        )
            .into_response();
    };
    if event_type.chars().any(|c| c.is_control()) {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({
                "error": "Field 'event_type' must not contain control characters or newlines."
            })),
        )
            .into_response();
    }

    let Some(raw_summary) = post_event_clean_opt(payload.summary) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({
                "error": "Field 'summary' must be a non-empty string."
            })),
        )
            .into_response();
    };
    let summary = crate::event_feed::truncate_summary(&raw_summary);
    if summary.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({
                "error": "Field 'summary' must be a non-empty string."
            })),
        )
            .into_response();
    }

    let header_cx = crate::otel::client_context::ClientContext::extract_headers(&headers);
    let header_trace_id = header_cx.parent_context.as_ref().and_then(|ctx| {
        let span = ctx.span();
        let sc = span.span_context();
        sc.is_valid().then(|| sc.trace_id().to_string())
    });

    let new_event = crate::event_feed::NewEvent {
        event_type,
        project: srv.canonicalize_project_opt(payload.project.as_deref()),
        role: post_event_clean_opt(payload.role),
        actor: post_event_clean_opt(payload.actor),
        task_id: post_event_clean_opt(payload.task_id),
        doc_id: post_event_clean_opt(payload.doc_id),
        verdict_id: post_event_clean_opt(payload.verdict_id),
        artifacts: payload.artifacts.unwrap_or_default(),
        summary,
        client_name: post_event_clean_opt(payload.client_name).or(header_cx.client_name),
        user_agent: post_event_clean_opt(payload.user_agent).or(header_cx.forwarded_user_agent),
        session_id: post_event_clean_opt(payload.session_id).or(header_cx.session_id),
        trace_id: post_event_clean_opt(payload.trace_id).or(header_trace_id),
    };

    match srv.event_feed.emit(new_event) {
        Ok(record) => (StatusCode::CREATED, axum::Json(record)).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "Failed to persist event via POST /events");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({
                    "error": format!("Failed to persist event: {e}")
                })),
            )
                .into_response()
        }
    }
}

async fn buffer_prefix_or_passthrough(
    body: axum::body::Body,
    limit: usize,
) -> Result<axum::body::Bytes, axum::body::Body> {
    use futures::StreamExt;

    let mut stream = body.into_data_stream();
    let mut buf = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(chunk) => {
                if buf.len().saturating_add(chunk.len()) > limit {
                    let rest = if buf.is_empty() {
                        futures::stream::iter(vec![Ok(chunk)]).chain(stream)
                    } else {
                        let prefix = axum::body::Bytes::from(buf);
                        futures::stream::iter(vec![Ok(prefix), Ok(chunk)]).chain(stream)
                    };
                    return Err(axum::body::Body::from_stream(rest));
                }
                buf.extend_from_slice(&chunk);
            }
            Err(err) => {
                let rest = if buf.is_empty() {
                    futures::stream::iter(vec![Err(err)]).chain(stream)
                } else {
                    let prefix = axum::body::Bytes::from(buf);
                    futures::stream::iter(vec![Ok(prefix), Err(err)]).chain(stream)
                };
                return Err(axum::body::Body::from_stream(rest));
            }
        }
    }
    Ok(axum::body::Bytes::from(buf))
}

async fn mcp_protocol_middleware(
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::{header, HeaderName, HeaderValue, Method, StatusCode};
    use axum::response::Response;

    const MAX_PROTO_INSPECT_BYTES: usize = 1024 * 1024;

    // Ensure Host header is present for HTTP/2 requests where the :authority pseudo-header
    // is populated on uri.authority(), satisfying downstream rmcp DNS rebinding validation.
    if !req.headers().contains_key(header::HOST) {
        if let Some(auth) = req.uri().authority() {
            if let Ok(val) = HeaderValue::from_str(auth.as_str()) {
                req.headers_mut().insert(header::HOST, val);
            }
        }
    }
    // Normalize Accept header to include both application/json and text/event-stream
    // so clients sending only one (or */*) satisfy rmcp's accept validation.
    let mut accept_str = req
        .headers()
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut additions = Vec::new();
    if !accept_str.contains("application/json") {
        additions.push("application/json");
    }
    if !accept_str.contains("text/event-stream") {
        additions.push("text/event-stream");
    }
    if !additions.is_empty() {
        if accept_str.is_empty() {
            accept_str = additions.join(", ");
        } else {
            accept_str = format!("{accept_str}, {}", additions.join(", "));
        }
        if let Ok(val) = HeaderValue::from_str(&accept_str) {
            req.headers_mut().insert(header::ACCEPT, val);
        }
    }
    let req_proto = req.headers().get("mcp-protocol-version").cloned();
    let mut should_inspect_response_proto = false;
    let req = if req_proto.is_none() && req.method() == Method::POST && req.uri().path() == "/mcp" {
        let (parts, body) = req.into_parts();
        match axum::body::to_bytes(body, 4 * 1024 * 1024).await {
            Ok(bytes) => {
                if let Ok(json_val) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    let method = json_val.get("method").and_then(|v| v.as_str());
                    should_inspect_response_proto =
                        matches!(method, Some("initialize") | Some("server/discover"));
                    let has_id = json_val.get("id").is_some_and(|v| !v.is_null());
                    let has_meta_proto = json_val
                        .get("params")
                        .and_then(|p| p.get("_meta"))
                        .and_then(|m| m.get("io.modelcontextprotocol/protocolVersion"))
                        .and_then(|v| v.as_str())
                        .is_some();
                    if has_id
                        && !has_meta_proto
                        && method.is_some_and(|m| m != "initialize" && m != "server/discover")
                    {
                        let err_body = serde_json::json!({
                            "jsonrpc": "2.0",
                            "id": json_val
                                .get("id")
                                .cloned()
                                .unwrap_or(serde_json::Value::Null),
                            "error": {
                                "code": -32602,
                                "message": "Invalid params: request without MCP-Protocol-Version header requires io.modelcontextprotocol/protocolVersion in params._meta"
                            }
                        });
                        return Response::builder()
                            .status(StatusCode::BAD_REQUEST)
                            .header(header::CONTENT_TYPE, "application/json")
                            .body(axum::body::Body::from(
                                serde_json::to_vec(&err_body).unwrap_or_default(),
                            ))
                            .unwrap_or_else(|_| Response::new(axum::body::Body::empty()));
                    }
                }
                axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes))
            }
            Err(_) => {
                return Response::builder()
                    .status(StatusCode::PAYLOAD_TOO_LARGE)
                    .body(axum::body::Body::from("Payload Too Large"))
                    .unwrap_or_else(|_| Response::new(axum::body::Body::empty()));
            }
        }
    } else {
        req
    };
    let mut resp = next.run(req).await;
    let proto_header = HeaderName::from_static("mcp-protocol-version");
    let content_len_too_large = resp
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
        .is_some_and(|len| len > MAX_PROTO_INSPECT_BYTES);
    if let Some(proto) = req_proto {
        resp.headers_mut().entry(proto_header).or_insert(proto);
        resp
    } else if should_inspect_response_proto
        && !content_len_too_large
        && resp.headers().get(&proto_header).is_none()
        && resp.status().is_success()
        && resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("application/json"))
    {
        let (mut parts, body) = resp.into_parts();
        match buffer_prefix_or_passthrough(body, MAX_PROTO_INSPECT_BYTES).await {
            Ok(bytes) => {
                if let Ok(json_val) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if let Some(ver) = json_val
                        .pointer("/result/protocolVersion")
                        .and_then(|v| v.as_str())
                        .or_else(|| {
                            json_val
                                .pointer("/result/supportedVersions")
                                .map(|_| "2026-07-28")
                        })
                    {
                        if let Ok(hv) = HeaderValue::from_str(ver) {
                            parts.headers.insert(proto_header, hv);
                        }
                    }
                }
                Response::from_parts(parts, axum::body::Body::from(bytes))
            }
            Err(passthrough) => Response::from_parts(parts, passthrough),
        }
    } else {
        resp
    }
}

/// Build the HTTP/SSE Axum router for `/mcp`, `/health`, and `/events`.
pub fn build_http_router(
    server: PkbSearchServer,
    ct: tokio_util::sync::CancellationToken,
    allowed_hosts: Vec<String>,
) -> axum::Router {
    use axum::extract::Query;
    use axum::http::{HeaderMap, StatusCode};
    use axum::middleware;
    use axum::response::sse::{Event, KeepAlive};
    use axum::response::{IntoResponse, Sse};
    use axum::routing::{any_service, get};
    use futures::StreamExt;
    use rmcp::transport::streamable_http_server::{
        session::never::NeverSessionManager, StreamableHttpServerConfig, StreamableHttpService,
    };

    let mut config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_stateless_protocol_metadata_required(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_cancellation_token(ct.clone());
    if !allowed_hosts.is_empty() {
        config = config.with_allowed_hosts(allowed_hosts);
    }
    tracing::info!(allowed_hosts = ?config.allowed_hosts, "Configured MCP HTTP allowed hosts");

    let session_manager = Arc::new(NeverSessionManager::default());
    let server_http = server.clone();
    let mcp_service =
        StreamableHttpService::new(move || Ok(server_http.clone()), session_manager, config);
    let server_health = server.clone();
    let server_events_get = server.clone();
    let server_events_post = server;
    let events_ct = ct;

    axum::Router::new()
        .route("/mcp", any_service(mcp_service))
        .route(
            "/health",
            get(move || {
                let srv = server_health.clone();
                async move {
                    let (status, payload) = srv.health_status();
                    (status, axum::Json(payload))
                }
            }),
        )
        .route(
            "/events",
            get(
                move |Query(query): Query<EventsStreamQuery>, headers: HeaderMap| {
                    let srv = server_events_get.clone();
                    let stream_ct = events_ct.clone();
                    async move {
                        let header_since = headers
                            .get("last-event-id")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.trim().parse::<i64>().ok());
                        let since_seq = query.since_seq.or(header_since).unwrap_or(0).max(0);
                        let project = srv.canonicalize_project_opt(query.project.as_deref());
                        match srv.event_feed.subscribe_and_replay(project, since_seq) {
                            Ok(stream) => {
                                let sse_stream = stream
                                    .map(|ev| {
                                        let data = serde_json::to_string(&ev).unwrap_or_default();
                                        let safe_event_type = ev.event_type.replace(['\r', '\n'], " ");
                                        Ok::<Event, std::convert::Infallible>(
                                            Event::default()
                                                .id(ev.seq.to_string())
                                                .event(safe_event_type)
                                                .data(data),
                                        )
                                    })
                                    .take_until(stream_ct.cancelled_owned());
                                Sse::new(sse_stream)
                                    .keep_alive(KeepAlive::default())
                                    .into_response()
                            }
                            Err(e) => {
                                tracing::error!(error = %e, "Failed to subscribe to SSE event feed");
                                (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response()
                            }
                        }
                    }
                },
            )
            .post(
                move |headers: HeaderMap, body: axum::body::Bytes| {
                    let srv = server_events_post.clone();
                    async move { handle_post_events(srv, headers, body).await }
                },
            ),
        )
        .layer(middleware::from_fn(mcp_protocol_middleware))
}

/// The served instruction resource or guide named by `pkb://...` or `guides/x`.
pub(crate) fn served_resource(
    id: &str,
) -> Option<&'static instructions_generated::InstructionResource> {
    let id = id.trim();
    let bare = id.strip_prefix("pkb://").unwrap_or(id);
    if !(bare.starts_with("guides/") || id.starts_with("pkb://")) {
        return None;
    }
    instructions_generated::INSTRUCTION_RESOURCES
        .iter()
        .find(|r| r.uri.strip_prefix("pkb://") == Some(bare))
}

impl PkbSearchServer {
    pub(crate) fn handle_list_resources(&self) -> Result<ListResourcesResult, McpError> {
        let resources = instructions_generated::INSTRUCTION_RESOURCES
            .iter()
            .map(|res| {
                let mut resource = Resource::new(res.uri, res.name)
                    .with_mime_type("text/markdown")
                    .with_size(res.content.len() as u64);
                if !res.description.is_empty() {
                    resource = resource.with_description(res.description);
                }
                resource
            })
            .collect();

        Ok(ListResourcesResult::with_all_items(resources)
            .with_ttl_ms(300_000)
            .with_cache_scope(CacheScope::Public))
    }

    pub(crate) fn handle_read_resource(&self, uri: &str) -> Result<ReadResourceResult, McpError> {
        let Some(res) = instructions_generated::INSTRUCTION_RESOURCES
            .iter()
            .find(|r| r.uri == uri)
        else {
            return Err(McpError::resource_not_found(
                format!("Resource not found: {uri}"),
                None,
            ));
        };

        Ok(ReadResourceResult::new(vec![
            ResourceContents::text(res.content, res.uri).with_mime_type("text/markdown")
        ])
        .with_ttl_ms(300_000)
        .with_cache_scope(CacheScope::Public))
    }

    pub(crate) fn execute_read_resource(
        &self,
        uri: &str,
        parts: Option<&http::request::Parts>,
        meta: Option<&rmcp::model::RequestMetaObject>,
    ) -> Result<ReadResourceResult, McpError> {
        use opentelemetry::trace::{Span, Tracer};

        let client_context = crate::otel::client_context::ClientContext::extract(
            parts,
            meta,
            &serde_json::Value::Null,
        );
        let parent_cx = client_context
            .parent_context
            .clone()
            .unwrap_or_else(opentelemetry::Context::current);
        let tracer = opentelemetry::global::tracer("mem");
        let project_name = crate::otel::config::OtelConfig::resolve_project_name();
        let mut attrs = vec![
            opentelemetry::KeyValue::new("openinference.project.name", project_name.clone()),
            opentelemetry::KeyValue::new("project.name", project_name),
            opentelemetry::KeyValue::new("mcp.method.name", "resources/read"),
            opentelemetry::KeyValue::new("mcp.resource.uri", uri.to_string()),
        ];
        Self::push_client_context_attrs(&mut attrs, &client_context, &parent_cx);
        let builder = tracer
            .span_builder("mcp.read_resource")
            .with_kind(opentelemetry::trace::SpanKind::Server)
            .with_attributes(attrs);
        let mut span = tracer.build_with_context(builder, &parent_cx);

        let res = self.handle_read_resource(uri);
        match &res {
            Ok(ok) => {
                let bytes: usize = ok
                    .contents
                    .iter()
                    .map(|c| match c {
                        ResourceContents::TextResourceContents { text, .. } => text.len(),
                        ResourceContents::BlobResourceContents { blob, .. } => blob.len(),
                        _ => 0,
                    })
                    .sum();
                span.set_attribute(opentelemetry::KeyValue::new(
                    "mcp.response_bytes",
                    bytes as i64,
                ));
                span.set_status(opentelemetry::trace::Status::Ok);
            }
            Err(e) => {
                let desc = if e.code == ErrorCode::RESOURCE_NOT_FOUND {
                    "Resource not found"
                } else {
                    "Resource error"
                };
                span.set_status(opentelemetry::trace::Status::Error {
                    description: Cow::Borrowed(desc),
                });
            }
        }
        span.end();
        res
    }
}

impl ServerHandler for PkbSearchServer {
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&[
            ProtocolVersion::V_2026_07_28,
            ProtocolVersion::V_2025_11_25,
            ProtocolVersion::V_2025_06_18,
            ProtocolVersion::V_2025_03_26,
            ProtocolVersion::V_2024_11_05,
        ])
    }

    fn discover(
        &self,
        _context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> impl std::future::Future<Output = Result<rmcp::model::DiscoverResult, McpError>> + Send + '_
    {
        std::future::ready(Ok(rmcp::model::DiscoverResult::from_server_info(
            self.supported_protocol_versions().into_owned(),
            self.get_info(),
        )
        .with_ttl_ms(300_000)
        .with_cache_scope(rmcp::model::CacheScope::Public)))
    }

    fn get_tool(&self, name: &str) -> Option<rmcp::model::Tool> {
        Self::lookup_tool(name)
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> impl std::future::Future<Output = Result<rmcp::model::CallToolResponse, McpError>> + Send + '_
    {
        let args = Self::args_to_value(request.arguments);
        let name = request.name.clone();
        let parts = context.extensions.get::<http::request::Parts>().cloned();
        let meta = Self::merge_request_meta(request.meta.clone(), context.meta.clone());
        let ct = context.ct.clone();
        let this = self.clone();

        async move {
            tokio::select! {
                res = this.execute_tool_call(&name, &args, parts.as_ref(), meta.as_ref()) => {
                    res.map(rmcp::model::CallToolResponse::from)
                }
                _ = ct.cancelled() => {
                    tracing::warn!("Request cancelled while tool '{}' was in flight", name);
                    Err(McpError {
                        code: ErrorCode::INTERNAL_ERROR,
                        message: Cow::from("Request cancelled"),
                        data: None,
                    })
                }
            }
        }
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListToolsResult, McpError>> + Send + '_ {
        std::future::ready(Ok(self.list_tools_result()))
    }

    fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> impl std::future::Future<Output = Result<ListResourcesResult, McpError>> + Send + '_ {
        std::future::ready(self.handle_list_resources())
    }

    fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: rmcp::service::RequestContext<rmcp::service::RoleServer>,
    ) -> impl std::future::Future<Output = Result<rmcp::model::ReadResourceResponse, McpError>> + Send + '_
    {
        let parts = context.extensions.get::<http::request::Parts>().cloned();
        let meta = Self::merge_request_meta(request.meta.clone(), context.meta.clone());
        let res = self
            .execute_read_resource(&request.uri, parts.as_ref(), meta.as_ref())
            .map(rmcp::model::ReadResourceResponse::from);
        std::future::ready(res)
    }

    fn get_info(&self) -> rmcp::model::ServerConfig {
        rmcp::model::ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_protocol_version(ProtocolVersion::V_2026_07_28)
        .with_server_info(Implementation::new("pkb", env!("CARGO_PKG_VERSION")))
        .with_instructions(instructions_generated::INSTRUCTIONS_MD)
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct DispatchCallerContext {
    pub session_id: Option<String>,
    pub client_name: Option<String>,
    pub user_agent: Option<String>,
    pub trace_id: Option<String>,
    pub verified_actor: Option<String>,
}

thread_local! {
    static DISPATCH_CALLER_CONTEXT: std::cell::RefCell<Option<DispatchCallerContext>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) struct CallerContextGuard {
    previous: Option<DispatchCallerContext>,
}

impl CallerContextGuard {
    pub(crate) fn enter(cx: DispatchCallerContext) -> Self {
        let previous = DISPATCH_CALLER_CONTEXT.with(|cell| cell.borrow_mut().replace(cx));
        Self { previous }
    }
}

impl Drop for CallerContextGuard {
    fn drop(&mut self) {
        let prev = self.previous.take();
        DISPATCH_CALLER_CONTEXT.with(|cell| {
            *cell.borrow_mut() = prev;
        });
    }
}

pub(crate) const ENVELOPE_AND_LEGACY_KEYS: &[&str] = &[
    "_session",
    "_meta",
    "_client",
    "_baggage_session_id",
    "session_id",
];

pub(crate) fn strip_envelope_and_legacy_keys(args: &JsonValue) -> (JsonValue, bool) {
    let mut cloned = args.clone();
    let mut had_legacy = false;
    if let Some(obj) = cloned.as_object_mut() {
        for key in ENVELOPE_AND_LEGACY_KEYS {
            if obj.remove(*key).is_some() && *key == "session_id" {
                had_legacy = true;
            }
        }
    }
    (cloned, had_legacy)
}

pub(crate) fn extract_fallback_session_from_args(args: &JsonValue) -> Option<String> {
    args.get("_baggage_session_id")
        .or_else(|| args.get("_session").and_then(|s| s.get("session_id")))
        .or_else(|| args.get("session_id"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(crate) fn effective_session_id(args: &JsonValue) -> Option<String> {
    let from_guard =
        DISPATCH_CALLER_CONTEXT.with(|cell| cell.borrow().as_ref().map(|cx| cx.session_id.clone()));
    match from_guard {
        Some(sid) => sid,
        None => extract_fallback_session_from_args(args),
    }
}

fn json_type_name(val: &JsonValue) -> &'static str {
    match val {
        JsonValue::Null => "null",
        JsonValue::Bool(_) => "boolean",
        JsonValue::Number(n) => {
            if n.is_i64() || n.is_u64() {
                "integer"
            } else {
                "number"
            }
        }
        JsonValue::String(_) => "string",
        JsonValue::Array(_) => "array",
        JsonValue::Object(_) => "object",
    }
}

fn value_matches_json_type(val: &JsonValue, expected: &str) -> bool {
    match expected {
        "null" => val.is_null(),
        "boolean" => val.is_boolean(),
        "string" => val.is_string(),
        "array" => val.is_array(),
        "object" => val.is_object(),
        "integer" => {
            val.is_i64()
                || val.is_u64()
                || val
                    .as_f64()
                    .is_some_and(|f| f.is_finite() && f.fract() == 0.0)
        }
        "number" => val.as_f64().is_some_and(|f| f.is_finite()),
        _ => true,
    }
}

fn validate_value_against_schema(
    tool_name: &str,
    path: &str,
    val: &JsonValue,
    schema: &JsonValue,
) -> Result<(), McpError> {
    if let Some(type_spec) = schema.get("type") {
        let matches = match type_spec {
            JsonValue::String(s) => value_matches_json_type(val, s),
            JsonValue::Array(arr) => arr
                .iter()
                .filter_map(|t| t.as_str())
                .any(|t| value_matches_json_type(val, t)),
            _ => true,
        };
        if !matches {
            let expected = match type_spec {
                JsonValue::String(s) => s.clone(),
                JsonValue::Array(arr) => arr
                    .iter()
                    .filter_map(|t| t.as_str())
                    .collect::<Vec<_>>()
                    .join("|"),
                other => other.to_string(),
            };
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Invalid parameter '{path}' for tool '{tool_name}': expected {expected}, got {} ({val}).",
                    json_type_name(val)
                )),
                data: None,
            });
        }
    }

    if let Some(allowed) = schema.get("enum").and_then(|v| v.as_array()) {
        if !allowed.iter().any(|cand| cand == val) {
            let options = allowed
                .iter()
                .map(|v| match v {
                    JsonValue::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let msg = if tool_name == "create_task" && path == "type" {
                format!(
                    "Invalid task type: {val} for parameter '{path}' on tool '{tool_name}'. Allowed values: {options}."
                )
            } else if tool_name == "search" && path == "detail" && val.as_str() == Some("full") {
                format!(
                    "detail='full' has been removed from search to keep responses bounded. Use get_document or get_task by ID to read full document bodies. Allowed values: {options}."
                )
            } else {
                format!(
                    "Invalid value {val} for parameter '{path}' on tool '{tool_name}'. Allowed values: {options}."
                )
            };
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(msg),
                data: None,
            });
        }
    }

    if let Some(num) = val.as_f64() {
        if let Some(min) = schema.get("minimum").and_then(|v| v.as_f64()) {
            if num < min {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Invalid value {val} for parameter '{path}' on tool '{tool_name}': must be >= {min}."
                    )),
                    data: None,
                });
            }
        }
        if let Some(max) = schema.get("maximum").and_then(|v| v.as_f64()) {
            if num > max {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Invalid value {val} for parameter '{path}' on tool '{tool_name}': must be <= {max}."
                    )),
                    data: None,
                });
            }
        }
    }

    if let Some(arr) = val.as_array() {
        if let Some(item_schema) = schema.get("items").filter(|v| v.is_object()) {
            for (idx, item) in arr.iter().enumerate() {
                let item_path = format!("{path}[{idx}]");
                validate_value_against_schema(tool_name, &item_path, item, item_schema)?;
            }
        }
    }

    if let Some(obj) = val.as_object() {
        if let Some(props) = schema.get("properties").and_then(|v| v.as_object()) {
            let required: std::collections::HashSet<&str> = schema
                .get("required")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();
            for (sub_key, sub_val) in obj {
                if sub_val.is_null() && !required.contains(sub_key.as_str()) {
                    continue;
                }
                if let Some(sub_schema) = props.get(sub_key) {
                    let sub_path = format!("{path}.{sub_key}");
                    validate_value_against_schema(tool_name, &sub_path, sub_val, sub_schema)?;
                }
            }
        }
    }

    Ok(())
}

pub(crate) fn validate_known_published_params(
    tool_name: &str,
    args: &JsonValue,
) -> Result<(), McpError> {
    let canonical = PkbSearchServer::canonical_tool_name(tool_name);
    let Some(input_schema) = schemas::published_tool_input_schema(canonical) else {
        return Ok(());
    };
    if args.is_null() {
        return Ok(());
    }
    let Some(obj) = args.as_object() else {
        return Err(McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from("Tool arguments must be a JSON object."),
            data: None,
        });
    };
    let Some(props) = input_schema.get("properties").and_then(|v| v.as_object()) else {
        return Ok(());
    };
    let mut unknown: Vec<&str> = obj
        .keys()
        .map(|k| k.as_str())
        .filter(|k| !props.contains_key(*k))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!(
                "Unknown parameter(s) for tool '{}': {}.",
                canonical,
                unknown.join(", ")
            )),
            data: None,
        });
    }
    let required: std::collections::HashSet<&str> = input_schema
        .get("required")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    for (key, val) in obj {
        if val.is_null() && !required.contains(key.as_str()) {
            continue;
        }
        if let Some(prop_schema) = props.get(key) {
            validate_value_against_schema(canonical, key, val, prop_schema)?;
        }
    }
    Ok(())
}

/// Validate optional `format` parameter against an explicit allowlist of formats.
pub(crate) fn validate_format_param<'a>(
    args: &'a JsonValue,
    allowed: &[&str],
    default: &'a str,
) -> Result<&'a str, McpError> {
    match args.get("format").filter(|v| !v.is_null()) {
        None => Ok(default),
        Some(val) => {
            let Some(fmt) = val.as_str() else {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Invalid format. Valid values: {}",
                        allowed.join(", ")
                    )),
                    data: None,
                });
            };
            if allowed.iter().any(|a| fmt.eq_ignore_ascii_case(a)) {
                Ok(fmt)
            } else {
                Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Invalid format '{fmt}'. Valid values: {}",
                        allowed.join(", ")
                    )),
                    data: None,
                })
            }
        }
    }
}

/// Parse and validate an optional `fields` parameter against an explicit allowlist.
pub(crate) fn parse_and_validate_fields_param(
    args: &JsonValue,
    tool_name: &str,
    allowed: &[&str],
) -> Result<Option<std::collections::HashSet<String>>, McpError> {
    let Some(raw) = args.get("fields").filter(|v| !v.is_null()) else {
        return Ok(None);
    };

    let mut parsed = std::collections::HashSet::new();
    match raw {
        JsonValue::Array(arr) => {
            for item in arr {
                let Some(field) = item.as_str() else {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Invalid 'fields' parameter for '{tool_name}': expected array of strings."
                        )),
                        data: None,
                    });
                };
                parsed.insert(field.to_string());
            }
        }
        JsonValue::String(s) => {
            for part in s.split(',') {
                let trimmed = part.trim();
                if !trimmed.is_empty() {
                    parsed.insert(trimmed.to_string());
                }
            }
        }
        _ => {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Invalid 'fields' parameter for '{tool_name}': expected string or array of strings."
                )),
                data: None,
            });
        }
    }

    let mut unknown: Vec<&str> = parsed
        .iter()
        .map(String::as_str)
        .filter(|field| !allowed.contains(field))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        unknown.dedup();
        return Err(McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!(
                "Unknown field(s) for '{tool_name}': {}. Valid fields: {}",
                unknown.join(", "),
                allowed.join(", ")
            )),
            data: None,
        });
    }

    Ok(Some(parsed))
}

/// Parse an optional `severity` argument for target documents (`0..=4`).
/// Rejects non-target documents, non-integers, and out-of-range integers loudly.
pub(crate) fn parse_target_severity_arg(
    args: &JsonValue,
    is_target: bool,
) -> Result<Option<i32>, McpError> {
    let Some(val) = args.get("severity") else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    if !is_target {
        return Err(McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(
                "'severity' is only valid on type: target documents (tasks contribute via edge weight to targets).",
            ),
            data: None,
        });
    }
    match val.as_i64() {
        Some(n) if (0..=4).contains(&n) => Ok(Some(n as i32)),
        Some(n) => Err(McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!(
                "Invalid severity: {n}. Must be an integer between 0 and 4 (SEV0–SEV4)."
            )),
            data: None,
        }),
        None => Err(McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!(
                "severity must be an integer between 0 and 4 (SEV0–SEV4); got {val}"
            )),
            data: None,
        }),
    }
}

/// Validate `links` or `_add_links` on document/task creation and strip dead `set_by`.
pub(crate) fn prepare_tool_links_create(args: &JsonValue) -> Result<Option<JsonValue>, McpError> {
    let has_links = args.get("links").is_some_and(|v| !v.is_null());
    let has_add_links = args.get("_add_links").is_some_and(|v| !v.is_null());
    if has_links && has_add_links {
        return Err(McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from("Cannot specify 'links' alongside '_add_links'."),
            data: None,
        });
    }
    let (field_name, raw_val) = if has_links {
        ("links", args.get("links").cloned())
    } else if has_add_links {
        ("_add_links", args.get("_add_links").cloned())
    } else {
        return Ok(None);
    };
    if let Some(mut links_val) = raw_val {
        if !links_val.is_array() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "{field_name} must be an array of objects; got {links_val}"
                )),
                data: None,
            });
        }
        crate::graph::validate_links_value_for(field_name, &links_val).map_err(|e| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(e),
            data: None,
        })?;
        if let Some(arr) = links_val.as_array_mut() {
            crate::document_crud::strip_dead_set_by_from_links(arr);
        }
        Ok(Some(links_val))
    } else {
        Ok(None)
    }
}

/// Validate `links`, `_add_links`, and `_remove_links` inside an update map and strip dead `set_by`.
pub(crate) fn prepare_tool_links_updates(
    updates: &mut serde_json::Map<String, JsonValue>,
) -> Result<(), McpError> {
    if updates.contains_key("links")
        && (updates.contains_key("_add_links") || updates.contains_key("_remove_links"))
    {
        return Err(McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from("Cannot specify 'links' alongside '_add_links' or '_remove_links'."),
            data: None,
        });
    }
    if let Some(links_val) = updates.get_mut("links") {
        crate::graph::validate_links_value_for("links", links_val).map_err(|e| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(e),
            data: None,
        })?;
        if let Some(arr) = links_val.as_array_mut() {
            crate::document_crud::strip_dead_set_by_from_links(arr);
        }
    }
    if let Some(add_links_val) = updates.get_mut("_add_links") {
        if !add_links_val.is_array() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "_add_links must be an array of objects; got {add_links_val}"
                )),
                data: None,
            });
        }
        crate::graph::validate_links_value_for("_add_links", add_links_val).map_err(|e| {
            McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            }
        })?;
        if let Some(arr) = add_links_val.as_array_mut() {
            crate::document_crud::strip_dead_set_by_from_links(arr);
        }
    }
    if let Some(remove_links_val) = updates.get("_remove_links") {
        crate::document_crud::validate_remove_links_value(remove_links_val).map_err(|e| {
            McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            }
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod index_integrity_and_health_tests {
    use super::*;

    fn make_server(root: &Path) -> PkbSearchServer {
        let graph = GraphStore::build_from_directory(root);
        PkbSearchServer::new(
            Arc::new(RwLock::new(VectorStore::new(3))),
            Arc::new(Embedder::new_dummy()),
            root.to_path_buf(),
            root.join("pkb_vectors.bin"),
            Arc::new(RwLock::new(graph)),
        )
    }

    #[test]
    fn health_status_reports_unhealthy_503_when_index_empty_and_200_when_populated_or_empty_vault()
    {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("notes")).unwrap();

        // Empty vault: graph=0, store=0 -> 200 OK (not index_empty)
        let server_empty = make_server(root);
        let (code, body) = server_empty.health_status();
        assert_eq!(code, axum::http::StatusCode::OK);
        assert_eq!(body["status"], "ok");
        assert_eq!(body["ready"], true);
        assert_eq!(body["index_empty"], false);
        assert_eq!(body["graph_doc_count"], 0);
        assert_eq!(body["vector_count"], 0);

        // Vault with markdown doc on disk and 0 vectors -> 503 Service Unavailable (index_empty)
        let note_path = root.join("notes/sample.md");
        std::fs::write(
            &note_path,
            "---\nid: note-health-1\ntitle: Health Sample\ntype: note\n---\nBody text.\n",
        )
        .unwrap();
        let server_unindexed = make_server(root);
        let (code_bad, body_bad) = server_unindexed.health_status();
        assert_eq!(code_bad, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body_bad["status"], "unhealthy");
        assert_eq!(body_bad["ready"], false);
        assert_eq!(body_bad["index_empty"], true);
        assert_eq!(body_bad["graph_doc_count"], 1);
        assert_eq!(body_bad["vector_count"], 0);

        // Search on index_empty returns explicit INTERNAL_ERROR starting with "index_empty:"
        let search_err = server_unindexed
            .handle_pkb_search(&serde_json::json!({"query": "Health Sample"}))
            .expect_err("search on index_empty must fail explicitly");
        assert_eq!(search_err.code, ErrorCode::INTERNAL_ERROR);
        assert!(
            search_err.message.starts_with("index_empty:"),
            "Expected index_empty error prefix, got: {}",
            search_err.message
        );

        // Once vector store has the document, health returns 200 OK
        let doc = crate::pkb::parse_file_relative(&note_path, root).unwrap();
        server_unindexed
            .store_for_test()
            .write()
            .insert_precomputed(&doc, vec![doc.body.clone()], vec![vec![0.1; 3]]);
        let (code_ok, body_ok) = server_unindexed.health_status();
        assert_eq!(code_ok, axum::http::StatusCode::OK);
        assert_eq!(body_ok["status"], "ok");
        assert_eq!(body_ok["ready"], true);
        assert_eq!(body_ok["index_empty"], false);
        assert_eq!(body_ok["vector_count"], 1);
        assert_eq!(body_ok["empty_embeddings"], 0);
        assert!(body_ok.get("embed_pending").is_some());
        assert!(body_ok.get("reranker_loaded").is_some());
        assert!(body_ok.get("last_reindex").is_some());
    }

    #[test]
    fn health_status_reflects_embedder_and_reranker_load_state_and_reindex_outcome() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(
            root.join("notes/sample.md"),
            "---\nid: note-h1\ntitle: Health\ntype: note\n---\nBody.\n",
        )
        .unwrap();

        // 1. All files unparseable at startup -> last_reindex.outcome reports error, not "ok"
        let tmp_bad = tempfile::tempdir().unwrap();
        let bad_root = tmp_bad.path();
        std::fs::create_dir_all(bad_root.join("notes")).unwrap();
        std::fs::write(bad_root.join("notes/broken.md"), [0xff, 0xfe, 0x00]).unwrap();
        let store_empty = Arc::new(RwLock::new(VectorStore::new(3)));
        let graph = Arc::new(RwLock::new(GraphStore::build_from_directory(bad_root)));
        let server_bad = PkbSearchServer::new(
            store_empty,
            Arc::new(Embedder::new_dummy()),
            bad_root.to_path_buf(),
            bad_root.join("db"),
            graph,
        );
        let (_, body_bad_parse) = server_bad.health_status();
        assert_ne!(body_bad_parse["last_reindex"]["outcome"], "ok");
        assert!(
            body_bad_parse["last_reindex"]["outcome"]
                .as_str()
                .unwrap()
                .starts_with("error:"),
            "expected error outcome when all files are unparseable, got: {}",
            body_bad_parse["last_reindex"]["outcome"]
        );

        // 2. Populated store + missing real embedder -> /health 503, ready=false, embedder_loaded=false
        let doc = crate::pkb::parse_file_relative(&root.join("notes/sample.md"), root).unwrap();
        let mut store_pop = VectorStore::new(3);
        store_pop.insert_precomputed(&doc, vec![doc.body.clone()], vec![vec![0.1; 3]]);
        let missing_embedder = Arc::new(Embedder::from_config(
            crate::embeddings::EmbeddingConfig::for_dir(
                &root.join("missing-embedder"),
                crate::embeddings::ModelVariant::Fp32,
            ),
        ));
        let server_no_emb = PkbSearchServer::new(
            Arc::new(RwLock::new(store_pop)),
            missing_embedder,
            root.to_path_buf(),
            root.join("db"),
            Arc::new(RwLock::new(GraphStore::build_from_directory(root))),
        );
        let (code_emb, body_emb) = server_no_emb.health_status();
        assert_eq!(code_emb, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body_emb["ready"], false);
        assert_eq!(body_emb["embedder_loaded"], false);

        // 3. Dummy embedder + enabled-but-unloaded reranker -> /health 503, ready=false, reranker_loaded=false
        let mut store_pop2 = VectorStore::new(3);
        store_pop2.insert_precomputed(&doc, vec![doc.body.clone()], vec![vec![0.1; 3]]);
        let reranker = Arc::new(crate::rerank::CrossEncoderReranker::new(
            crate::rerank::RerankerConfig {
                model_path: Some(PathBuf::from("/nonexistent/model.onnx")),
                tokenizer_path: Some(PathBuf::from("/nonexistent/tokenizer.json")),
                top_n_candidates: 10,
                query_token_cap: crate::rerank::DEFAULT_QUERY_TOKEN_CAP,
                chunk_token_cap: crate::rerank::DEFAULT_CHUNK_TOKEN_CAP,
                enabled: true,
                tau_h: crate::rerank::DEFAULT_TAU_H,
                tau_cos: crate::rerank::DEFAULT_TAU_COS,
                tau_s: crate::rerank::DEFAULT_TAU_S,
            },
        ));
        let server_no_rerank = PkbSearchServer::new(
            Arc::new(RwLock::new(store_pop2)),
            Arc::new(Embedder::new_dummy()),
            root.to_path_buf(),
            root.join("db"),
            Arc::new(RwLock::new(GraphStore::build_from_directory(root))),
        )
        .with_reranker(reranker);
        let (code_rr, body_rr) = server_no_rerank.health_status();
        assert_eq!(code_rr, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body_rr["ready"], false);
        assert_eq!(body_rr["embedder_loaded"], true);
        assert_eq!(body_rr["reranker_loaded"], false);

        // 4. Unparseable file on disk -> rebuild_graph sets partial outcome
        std::fs::write(root.join("notes/broken.md"), [0xff, 0xfe, 0x00]).unwrap();
        server_no_rerank.rebuild_graph();
        let (_, body_partial) = server_no_rerank.health_status();
        let outcome = body_partial["last_reindex"]["outcome"].as_str().unwrap();
        assert!(
            outcome.starts_with("partial:"),
            "expected partial outcome on unparseable file, got: {outcome}"
        );
    }

    #[test]
    fn compute_reindex_outcome_reports_all_failure_classes() {
        assert_eq!(
            PkbSearchServer::compute_reindex_outcome(0, 0, 0, 0, 0, 0),
            "ok"
        );
        assert_eq!(
            PkbSearchServer::compute_reindex_outcome(3, 3, 3, 3, 0, 0),
            "ok"
        );

        let all_unparseable = PkbSearchServer::compute_reindex_outcome(2, 0, 0, 0, 0, 0);
        assert_eq!(all_unparseable, "error: all 2 file(s) unparseable");

        let empty_vectors = PkbSearchServer::compute_reindex_outcome(3, 3, 3, 0, 0, 0);
        assert_eq!(empty_vectors, "error: 0 of 3 document(s) indexed");

        let empty_vectors_fail = PkbSearchServer::compute_reindex_outcome(3, 3, 3, 0, 0, 2);
        assert_eq!(
            empty_vectors_fail,
            "error: 0 of 3 document(s) indexed (2 embed failure(s))"
        );

        let all_missing_emb = PkbSearchServer::compute_reindex_outcome(2, 2, 2, 2, 2, 0);
        assert_eq!(
            all_missing_emb,
            "error: all 2 indexed document(s) missing embeddings"
        );

        let all_missing_emb_fail = PkbSearchServer::compute_reindex_outcome(2, 2, 2, 2, 2, 1);
        assert_eq!(
            all_missing_emb_fail,
            "error: all 2 indexed document(s) missing embeddings (1 embed failure(s))"
        );

        let partial_all = PkbSearchServer::compute_reindex_outcome(5, 4, 4, 3, 1, 2);
        assert_eq!(
            partial_all,
            "partial: 1 unparseable file(s), 2 embed failure(s), 1 missing embedding(s), 1 unindexed document(s)"
        );
    }

    #[test]
    fn background_embed_failure_surfaces_in_last_reindex_outcome_and_recovers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("notes")).unwrap();

        let seed_path = root.join("notes/seed.md");
        std::fs::write(
            &seed_path,
            "---\nid: seed\ntitle: Seed\ntype: knowledge\n---\nInitial seed body.\n",
        )
        .unwrap();
        let seed_doc = crate::pkb::parse_file_relative(&seed_path, root).unwrap();

        let mut store = VectorStore::new(3);
        store.insert_precomputed(&seed_doc, vec![seed_doc.body.clone()], vec![vec![0.1; 3]]);
        let store = Arc::new(RwLock::new(store));

        let missing_embedder = Arc::new(Embedder::from_config(
            crate::embeddings::EmbeddingConfig::for_dir(
                &root.join("missing-models"),
                crate::embeddings::ModelVariant::Fp32,
            ),
        ));
        let server = PkbSearchServer::new(
            Arc::clone(&store),
            missing_embedder,
            root.to_path_buf(),
            root.join("db.bin"),
            Arc::new(RwLock::new(GraphStore::build_from_directory(root))),
        );
        assert_eq!(server.last_reindex.read().outcome, "ok");

        // Case 1: New doc fails background embed (vector_count < file_backed)
        let new_path = root.join("notes/added.md");
        std::fs::write(
            &new_path,
            "---\nid: added\ntitle: Added\ntype: knowledge\n---\nAdded body.\n",
        )
        .unwrap();
        let added_doc = crate::pkb::parse_file_relative(&new_path, root).unwrap();
        server.rebuild_graph();
        let unindexed_outcome = server.last_reindex.read().outcome.clone();
        assert_eq!(unindexed_outcome, "partial: 1 unindexed document(s)");

        server.schedule_embed(added_doc.clone());
        let outcome_new_fail = server.last_reindex.read().outcome.clone();
        assert!(
            outcome_new_fail.starts_with("partial:")
                && outcome_new_fail.contains("1 embed failure(s)")
                && outcome_new_fail.contains("1 unindexed document(s)"),
            "expected partial outcome naming embed failure and unindexed doc, got: {outcome_new_fail}"
        );
        // Must persist across rebuild_graph
        server.rebuild_graph();
        assert_eq!(server.last_reindex.read().outcome, outcome_new_fail);

        // Removing the failed doc clears its failure and recovers to "ok"
        std::fs::remove_file(&new_path).unwrap();
        server.rebuild_graph();
        assert_eq!(server.last_reindex.read().outcome, "ok");

        // Case 2: Modified existing doc fails background embed (vector_count == file_backed)
        std::fs::write(
            &seed_path,
            "---\nid: seed\ntitle: Seed\ntype: knowledge\n---\nChanged seed body.\n",
        )
        .unwrap();
        let changed_seed = crate::pkb::parse_file_relative(&seed_path, root).unwrap();
        server.schedule_embed(changed_seed.clone());
        assert_eq!(
            server.last_reindex.read().outcome,
            "partial: 1 embed failure(s)"
        );
        // Must persist across rebuild_graph even though vector_count == file_backed
        server.rebuild_graph();
        assert_eq!(
            server.last_reindex.read().outcome,
            "partial: 1 embed failure(s)"
        );

        // Case 3: Skeleton entry with empty embeddings + failed embed
        let skel_path = root.join("notes/skel.md");
        std::fs::write(
            &skel_path,
            "---\nid: skel\ntitle: Skel\ntype: knowledge\n---\nSkeleton body.\n",
        )
        .unwrap();
        let skel_doc = crate::pkb::parse_file_relative(&skel_path, root).unwrap();
        let skel_entry = crate::vectordb::DocumentEntry {
            path: skel_doc.path.clone(),
            title: skel_doc.title.clone(),
            doc_type: skel_doc.doc_type.clone(),
            status: skel_doc.status.clone(),
            tags: skel_doc.tags.clone(),
            id: skel_doc.id(),
            date: None,
            modified: skel_doc.modified.clone(),
            confidence: None,
            content_hash: None,
            file_hash: Some(skel_doc.file_hash.clone()),
            body_hash: None,
            chunk_embeddings: Vec::new(),
            chunk_texts: Vec::new(),
            body_chunks: Vec::new(),
            consolidated: None,
            consolidated_at: None,
        };
        store
            .write()
            .apply_prepared(crate::vectordb::PreparedUpsert::Full(Box::new(skel_entry)));
        server.rebuild_graph();
        server.schedule_embed(skel_doc.clone());
        let skel_outcome = server.last_reindex.read().outcome.clone();
        assert!(
            skel_outcome.starts_with("partial:")
                && skel_outcome.contains("2 embed failure(s)")
                && skel_outcome.contains("1 missing embedding(s)"),
            "expected partial outcome naming missing embeddings and embed failures, got: {skel_outcome}"
        );

        // Recovery with working embedder clears failures and returns to "ok"
        let healthy_server = PkbSearchServer::new(
            Arc::clone(&store),
            Arc::new(Embedder::new_dummy()),
            root.to_path_buf(),
            root.join("db.bin"),
            Arc::new(RwLock::new(GraphStore::build_from_directory(root))),
        );
        healthy_server
            .embed_failures
            .lock()
            .insert(changed_seed.path.clone());
        healthy_server
            .embed_failures
            .lock()
            .insert(skel_doc.path.clone());
        healthy_server.schedule_embed(changed_seed);
        healthy_server.schedule_embed(skel_doc);
        assert_eq!(healthy_server.last_reindex.read().outcome, "ok");
    }

    #[test]
    fn try_upsert_document_duplicate_id_records_and_clears_embed_failures_across_branches() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("notes")).unwrap();

        let orig_path = root.join("notes/orig.md");
        std::fs::write(
            &orig_path,
            "---\nid: shared-id\ntitle: Original Note\ntype: knowledge\n---\nInitial body.\n",
        )
        .unwrap();
        let orig_doc = crate::pkb::parse_file_relative(&orig_path, root).unwrap();

        let store = Arc::new(RwLock::new(VectorStore::new(3)));
        let server = PkbSearchServer::new(
            Arc::clone(&store),
            Arc::new(Embedder::new_dummy()),
            root.to_path_buf(),
            root.join("db.bin"),
            Arc::new(RwLock::new(GraphStore::build_from_directory(root))),
        );
        server.try_upsert_document(&orig_doc);
        server.rebuild_graph();
        assert_eq!(server.last_reindex.read().outcome, "ok");

        // Subcase A: (true, false) fallback via body > INLINE_EMBED_MAX_BYTES
        let large_body = "x".repeat(PkbSearchServer::INLINE_EMBED_MAX_BYTES + 128);
        let dup_fallback_path = root.join("notes/dup-fallback.md");
        std::fs::write(
            &dup_fallback_path,
            format!(
                "---\nid: shared-id\ntitle: Dup Fallback\ntype: knowledge\n---\n{large_body}\n"
            ),
        )
        .unwrap();
        let dup_fallback = crate::pkb::parse_file_relative(&dup_fallback_path, root).unwrap();
        server.try_upsert_document(&dup_fallback);
        assert!(
            server.embed_pending.lock().is_empty(),
            "rejected duplicate ID must not queue async schedule_embed"
        );
        assert!(
            server
                .embed_failures
                .lock()
                .contains(&PathBuf::from("notes/dup-fallback.md")),
            "fallback duplicate ID failure must be recorded in embed_failures"
        );
        let fallback_outcome = server.last_reindex.read().outcome.clone();
        assert!(
            fallback_outcome.starts_with("partial:")
                && fallback_outcome.contains("1 embed failure(s)"),
            "expected partial outcome naming 1 embed failure, got: {fallback_outcome}"
        );

        // Resolve Subcase A by giving the file a unique ID
        std::fs::write(
            &dup_fallback_path,
            format!(
                "---\nid: unique-fallback\ntitle: Resolved Fallback\ntype: knowledge\n---\n{large_body}\n"
            ),
        )
        .unwrap();
        let resolved_fallback = crate::pkb::parse_file_relative(&dup_fallback_path, root).unwrap();
        server.rebuild_graph();
        server.try_upsert_document(&resolved_fallback);
        assert!(server.embed_failures.lock().is_empty());
        assert_eq!(server.last_reindex.read().outcome, "ok");

        // Subcase B: (true, false) fallback via broken inline embedder on <= 4 KB doc
        let missing_embedder = Arc::new(Embedder::from_config(
            crate::embeddings::EmbeddingConfig::for_dir(
                &root.join("missing-models"),
                crate::embeddings::ModelVariant::Fp32,
            ),
        ));
        let broken_server = PkbSearchServer::new(
            Arc::clone(&store),
            missing_embedder,
            root.to_path_buf(),
            root.join("db.bin"),
            Arc::new(RwLock::new(GraphStore::build_from_directory(root))),
        );
        let dup_broken_inline = crate::pkb::PkbDocument {
            path: PathBuf::from("notes/dup-broken-inline.md"),
            title: "Dup Broken Inline".to_string(),
            doc_type: Some("knowledge".to_string()),
            status: None,
            tags: Vec::new(),
            modified: None,
            consolidated: None,
            consolidated_at: None,
            body: "Small colliding body.".to_string(),
            content_hash: "broken-inline-body-hash".to_string(),
            file_hash: "broken-inline-file-hash".to_string(),
            frontmatter: Some(serde_json::json!({ "id": "shared-id" })),
        };
        broken_server.try_upsert_document(&dup_broken_inline);
        assert!(
            broken_server.embed_pending.lock().is_empty(),
            "rejected duplicate ID must not queue async schedule_embed"
        );
        assert!(
            broken_server
                .embed_failures
                .lock()
                .contains(&PathBuf::from("notes/dup-broken-inline.md")),
            "broken inline fallback duplicate ID failure must be recorded in embed_failures"
        );
        let broken_outcome = broken_server.last_reindex.read().outcome.clone();
        assert!(
            broken_outcome.starts_with("partial:") && broken_outcome.contains("1 embed failure(s)"),
            "expected partial outcome naming 1 embed failure, got: {broken_outcome}"
        );

        // Subcase C: (true, true) metadata-only branch — record on collision and clear on resolution
        let dup_meta_path = root.join("notes/dup-meta.md");
        std::fs::write(
            &dup_meta_path,
            "---\nid: shared-id\ntitle: Duplicate Meta\ntype: knowledge\n---\nInitial body.\n",
        )
        .unwrap();
        let dup_meta = crate::pkb::parse_file_relative(&dup_meta_path, root).unwrap();
        server.try_upsert_document(&dup_meta);
        assert!(
            server
                .embed_failures
                .lock()
                .contains(&PathBuf::from("notes/dup-meta.md")),
            "metadata-only duplicate ID failure must be recorded in embed_failures"
        );
        let meta_outcome = server.last_reindex.read().outcome.clone();
        assert!(
            meta_outcome.starts_with("partial:") && meta_outcome.contains("1 embed failure(s)"),
            "expected partial outcome naming 1 embed failure, got: {meta_outcome}"
        );

        // Resolve dup-meta by assigning a unique ID
        std::fs::write(
            &dup_meta_path,
            "---\nid: unique-meta\ntitle: Resolved Meta\ntype: knowledge\n---\nInitial body.\n",
        )
        .unwrap();
        let resolved_meta = crate::pkb::parse_file_relative(&dup_meta_path, root).unwrap();
        server.rebuild_graph();
        server.try_upsert_document(&resolved_meta);
        assert!(server.embed_failures.lock().is_empty());
        assert_eq!(server.last_reindex.read().outcome, "ok");

        // Directly verify (true, true) clears a previously recorded failure when metadata patch succeeds
        server
            .embed_failures
            .lock()
            .insert(PathBuf::from("notes/orig.md"));
        server.refresh_reindex_outcome();
        assert_eq!(
            server.last_reindex.read().outcome,
            "partial: 1 embed failure(s)"
        );
        std::fs::write(
            &orig_path,
            "---\nid: shared-id\ntitle: Original Note Updated\ntype: knowledge\n---\nInitial body.\n",
        )
        .unwrap();
        let updated_orig_meta = crate::pkb::parse_file_relative(&orig_path, root).unwrap();
        server.try_upsert_document(&updated_orig_meta);
        assert!(
            !server
                .embed_failures
                .lock()
                .contains(&PathBuf::from("notes/orig.md")),
            "successful metadata-only upsert must clear prior failure"
        );
        assert_eq!(server.last_reindex.read().outcome, "ok");
    }

    #[test]
    fn reconcile_vector_store_refreshes_outcome_when_failed_file_reverted_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("notes")).unwrap();

        let seed_contents =
            "---\nid: seed\ntitle: Seed\ntype: knowledge\n---\nInitial seed body.\n";
        let seed_path = root.join("notes/seed.md");
        std::fs::write(&seed_path, seed_contents).unwrap();
        let seed_doc = crate::pkb::parse_file_relative(&seed_path, root).unwrap();
        let seed_stamp = crate::vectordb::FileStamp::from_path(&seed_path).unwrap();

        let mut store = VectorStore::new(3);
        store.insert_precomputed(&seed_doc, vec![seed_doc.body.clone()], vec![vec![0.1; 3]]);
        let mut stamps = HashMap::new();
        stamps.insert(PathBuf::from("notes/seed.md"), seed_stamp);
        store.set_stamps(stamps);
        let store = Arc::new(RwLock::new(store));

        let missing_embedder = Arc::new(Embedder::from_config(
            crate::embeddings::EmbeddingConfig::for_dir(
                &root.join("missing-models"),
                crate::embeddings::ModelVariant::Fp32,
            ),
        ));
        let server = PkbSearchServer::new(
            Arc::clone(&store),
            missing_embedder,
            root.to_path_buf(),
            root.join("db.bin"),
            Arc::new(RwLock::new(GraphStore::build_from_directory(root))),
        );
        assert_eq!(server.last_reindex.read().outcome, "ok");

        // Modify seed on disk and fail background embedding
        std::fs::write(
            &seed_path,
            "---\nid: seed\ntitle: Seed\ntype: knowledge\n---\nChanged seed body.\n",
        )
        .unwrap();
        let changed_seed = crate::pkb::parse_file_relative(&seed_path, root).unwrap();
        server.schedule_embed(changed_seed);
        assert!(server
            .embed_failures
            .lock()
            .contains(&PathBuf::from("notes/seed.md")));
        assert_eq!(
            server.last_reindex.read().outcome,
            "partial: 1 embed failure(s)"
        );

        // Revert seed on disk back to its indexed contents and reconcile
        std::fs::write(&seed_path, seed_contents).unwrap();
        let (queued, evicted) = server.reconcile_vector_store();
        assert_eq!(queued, 0);
        assert_eq!(evicted, 0);
        assert!(server.embed_failures.lock().is_empty());
        assert_eq!(server.last_reindex.read().outcome, "ok");
    }

    #[test]
    fn reconcile_vector_store_preserves_exact_copy_duplicate_id_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("notes")).unwrap();

        let contents =
            "---\nid: shared-id\ntitle: Original Note\ntype: knowledge\n---\nExact copy body.\n";
        let orig_path = root.join("notes/orig.md");
        std::fs::write(&orig_path, contents).unwrap();
        let orig_doc = crate::pkb::parse_file_relative(&orig_path, root).unwrap();

        let store = Arc::new(RwLock::new(VectorStore::new(3)));
        let server = PkbSearchServer::new(
            Arc::clone(&store),
            Arc::new(Embedder::new_dummy()),
            root.to_path_buf(),
            root.join("db.bin"),
            Arc::new(RwLock::new(GraphStore::build_from_directory(root))),
        );
        server.try_upsert_document(&orig_doc);
        server.rebuild_graph();
        assert_eq!(server.last_reindex.read().outcome, "ok");

        // Write a byte-identical copy declaring the same explicit ID
        let dup_path = root.join("notes/dup.md");
        std::fs::write(&dup_path, contents).unwrap();
        let dup_doc = crate::pkb::parse_file_relative(&dup_path, root).unwrap();
        server.try_upsert_document(&dup_doc);
        assert!(server
            .embed_failures
            .lock()
            .contains(&PathBuf::from("notes/dup.md")));
        assert_eq!(
            server.last_reindex.read().outcome,
            "partial: 1 embed failure(s)"
        );

        // Reconcile must keep the recorded failure and must not stamp the duplicate copy
        let (queued, evicted) = server.reconcile_vector_store();
        assert_eq!((queued, evicted), (0, 0));
        assert!(server
            .embed_failures
            .lock()
            .contains(&PathBuf::from("notes/dup.md")));
        assert!(!store
            .read()
            .stamps_cloned()
            .contains_key(&PathBuf::from("notes/dup.md")));
        assert_eq!(
            server.last_reindex.read().outcome,
            "partial: 1 embed failure(s)"
        );

        // Reconcile must also detect and record an exact-copy duplicate on disk even if not yet tracked
        server.embed_failures.lock().clear();
        server.refresh_reindex_outcome();
        assert_eq!(server.last_reindex.read().outcome, "ok");
        let (queued, evicted) = server.reconcile_vector_store();
        assert_eq!((queued, evicted), (0, 0));
        assert!(server
            .embed_failures
            .lock()
            .contains(&PathBuf::from("notes/dup.md")));
        assert!(!store
            .read()
            .stamps_cloned()
            .contains_key(&PathBuf::from("notes/dup.md")));
        assert_eq!(
            server.last_reindex.read().outcome,
            "partial: 1 embed failure(s)"
        );

        // Removing the duplicate copy clears the failure and restores "ok"
        std::fs::remove_file(&dup_path).unwrap();
        let (queued, evicted) = server.reconcile_vector_store();
        assert_eq!((queued, evicted), (0, 0));
        assert!(server.embed_failures.lock().is_empty());
        assert_eq!(server.last_reindex.read().outcome, "ok");
    }

    #[test]
    fn duplicate_explicit_id_rejected_on_create_naming_both_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let server = make_server(root);

        server
            .handle_create_document(&serde_json::json!({
                "title": "First Note",
                "type": "knowledge",
                "slug": "first-note",
                "id": "dup-explicit-1",
                "body": "First body."
            }))
            .expect("first create should succeed");

        let err = server
            .handle_create_document(&serde_json::json!({
                "title": "Second Note",
                "type": "knowledge",
                "slug": "second-note",
                "id": "dup-explicit-1",
                "body": "Second body."
            }))
            .expect_err("duplicate explicit id across distinct paths must fail");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        assert!(
            err.message.contains("notes/dup-explicit-1_first_note.md")
                && err.message.contains("notes/dup-explicit-1_second_note.md"),
            "Error must name both paths, got: {}",
            err.message
        );
        assert!(
            !root.join("notes/dup-explicit-1_second_note.md").exists(),
            "Rejected duplicate create must not write file to disk"
        );

        let err_task = server
            .handle_create_task(&serde_json::json!({
                "title": "Dup Task",
                "slug": "dup-task",
                "id": "dup-explicit-1",
                "body": "Task body."
            }))
            .expect_err("duplicate explicit id in create_task must fail");
        assert_eq!(err_task.code, ErrorCode::INVALID_PARAMS);
        assert!(
            err_task
                .message
                .contains("notes/dup-explicit-1_first_note.md")
                && err_task
                    .message
                    .contains("tasks/dup-explicit-1_dup_task.md"),
            "Error must name both paths, got: {}",
            err_task.message
        );
        assert!(!root.join("tasks/dup-explicit-1_dup_task.md").exists());
    }

    #[test]
    fn owns_index_lock_prevents_self_deadlock_and_reconcile_embeds_relative_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("notes")).unwrap();
        let note_path = root.join("notes/skel.md");
        std::fs::write(
            &note_path,
            "---\nid: skel-1\ntitle: Skeleton Note\ntype: note\n---\nReconcile body content.\n",
        )
        .unwrap();

        let server = make_server(root);
        let mut lock = VectorStore::acquire_lock(&server.db_path).unwrap();
        let _guard = lock.try_write().unwrap();

        // Without owns_index_lock, external_lock_held is true while lock is held.
        assert!(server.external_lock_held());
        assert!(!server.index_lock_available());

        // With owns_index_lock=true (same-process mcp startup owner), no self-deadlock.
        server.set_owns_index_lock(true);
        assert!(!server.external_lock_held());
        assert!(server.index_lock_available());

        // Insert a skeleton entry (empty chunk_embeddings) and reconcile it.
        let skeleton = crate::vectordb::DocumentEntry {
            path: PathBuf::from("notes/skel.md"),
            title: "Skeleton Note".to_string(),
            doc_type: Some("note".to_string()),
            status: None,
            tags: vec![],
            id: "skel-1".to_string(),
            date: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            confidence: None,
            content_hash: None,
            file_hash: None,
            body_hash: None,
            chunk_embeddings: Vec::new(),
            chunk_texts: Vec::new(),
            body_chunks: Vec::new(),
        };
        server
            .store_for_test()
            .write()
            .apply_prepared(crate::vectordb::PreparedUpsert::Full(Box::new(skeleton)));
        assert_eq!(
            server
                .store_for_test()
                .read()
                .count_docs_missing_embeddings(),
            1
        );

        let queued = server.reconcile_empty_embeddings();
        assert_eq!(queued, 1);
        // Without a tokio runtime, schedule_embed executes inline; verify relative path & populated embeddings.
        let store_arc = server.store_for_test();
        let store_read = store_arc.read();
        let entry = store_read.get_entry("skel-1").unwrap();
        assert_eq!(entry.path, PathBuf::from("notes/skel.md"));
        assert!(!entry.chunk_embeddings.is_empty());
    }

    #[test]
    fn try_upsert_document_duplicate_id_inline_does_not_deadlock_or_queue_embed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let server = make_server(root);

        let original = crate::pkb::PkbDocument {
            path: PathBuf::from("notes/original.md"),
            title: "Original Title".to_string(),
            tags: vec![],
            doc_type: Some("note".to_string()),
            status: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: "Small original body.".to_string(),
            content_hash: "orig-body-hash".to_string(),
            file_hash: "orig-file-hash".to_string(),
            frontmatter: Some(serde_json::json!({ "id": "shared-inline-id" })),
        };
        server.try_upsert_document(&original);

        // Colliding <= 4 KB document at a different path with changed body exercises
        // try_inline_embed_and_apply's apply_prepared_checked Err branch on the same thread.
        let colliding = crate::pkb::PkbDocument {
            path: PathBuf::from("notes/duplicate.md"),
            title: "Colliding Title".to_string(),
            tags: vec![],
            doc_type: Some("note".to_string()),
            status: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: "Small colliding body.".to_string(),
            content_hash: "dup-body-hash".to_string(),
            file_hash: "dup-file-hash".to_string(),
            frontmatter: Some(serde_json::json!({ "id": "shared-inline-id" })),
        };
        server.try_upsert_document(&colliding);

        assert!(
            server.embed_pending.lock().is_empty(),
            "rejected duplicate ID must not queue async schedule_embed"
        );
        let store_arc = server.store_for_test();
        let store_read = store_arc.read();
        let stored = store_read.get_entry("shared-inline-id").unwrap();
        assert_eq!(stored.path, PathBuf::from("notes/original.md"));
        assert_eq!(stored.title, "Original Title");
    }

    #[test]
    fn ghost_only_graph_does_not_trigger_false_index_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut graph = GraphStore::build(&[], root);
        graph.upsert_node_in_place(
            crate::graph::GraphNode {
                id: "ghost-only".to_string(),
                label: "Ghost Only".to_string(),
                ..Default::default()
            },
            root,
        );
        assert_eq!(graph.node_count(), 1);
        let server = PkbSearchServer::new(
            Arc::new(RwLock::new(VectorStore::new(3))),
            Arc::new(Embedder::new_dummy()),
            root.to_path_buf(),
            root.join("pkb_vectors.bin"),
            Arc::new(RwLock::new(graph)),
        );

        let (code, body) = server.health_status();
        assert_eq!(code, axum::http::StatusCode::OK);
        assert_eq!(body["index_empty"], false);
        assert_eq!(body["graph_doc_count"], 0);

        let search_res = server
            .handle_pkb_search(&serde_json::json!({"query": "ghost"}))
            .expect("ghost-only graph must not fail with index_empty");
        assert_eq!(search_res.structured_content.unwrap()["total"], 0);
    }
}

#[cfg(test)]
mod part_b_concurrency_and_freshness_tests {
    use super::*;

    fn seed_doc_with_vec(server: &PkbSearchServer, rel: &str, id: &str, title: &str, body: &str) {
        let p = server.pkb_root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            format!(
                "---\nid: {id}\ntitle: \"{title}\"\ntype: note\nstatus: active\n---\n\n{body}\n"
            ),
        )
        .unwrap();
        let doc = crate::pkb::parse_file_relative(&p, &server.pkb_root).unwrap();
        let emb = server.embedder.encode_query(body).unwrap();
        server
            .store
            .write()
            .insert_precomputed(&doc, vec![doc.body.clone()], vec![emb]);
        server
            .graph
            .write()
            .replace_node(crate::graph::GraphNode::from_pkb_document(&doc));
    }

    #[test]
    fn item_4a_try_inline_embed_propagates_call_metrics_without_detached_thread() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut embedder = Embedder::new_dummy().with_overrides(2, 1, 32);
        embedder.set_dummy_delay(std::time::Duration::from_millis(30));
        let embedder = Arc::new(embedder);
        let graph = GraphStore::build_from_directory(root);
        let server = PkbSearchServer::new(
            Arc::new(RwLock::new(VectorStore::new(
                crate::embeddings::EMBEDDING_DIM,
            ))),
            Arc::clone(&embedder),
            root.to_path_buf(),
            root.join("pkb_vectors.bin"),
            Arc::new(RwLock::new(graph)),
        );

        let doc = crate::pkb::PkbDocument {
            path: PathBuf::from("notes/inline-metrics.md"),
            title: "Inline Metrics".to_string(),
            tags: vec![],
            doc_type: Some("note".to_string()),
            status: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: "Short inline body for metrics propagation.".to_string(),
            content_hash: "c1".to_string(),
            file_hash: "f1".to_string(),
            frontmatter: Some(serde_json::json!({ "id": "inline-metrics-1" })),
        };

        crate::otel::call_metrics::CallMetrics::start_recording();
        server.try_upsert_document(&doc);
        let metrics = crate::otel::call_metrics::CallMetrics::finish_recording().unwrap();

        assert!(
            metrics.embed_time_us >= 25_000,
            "inline embed must propagate CURRENT_CALL_METRICS embed_time_us >= 25_000us, got {}us",
            metrics.embed_time_us
        );
        assert!(
            server.embed_pending.lock().is_empty(),
            "successful inline embed must not queue duplicate background job"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn item_4a_try_inline_embed_contended_falls_back_once_without_runaway_thread() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut embedder = Embedder::new_dummy().with_overrides(2, 1, 1);
        // 1700ms > old 1500ms timeout so pre-fix detached thread times out and leaks
        embedder.set_dummy_delay(std::time::Duration::from_millis(1700));
        let embedder = Arc::new(embedder);
        let graph = GraphStore::build_from_directory(root);
        let server = Arc::new(PkbSearchServer::new(
            Arc::new(RwLock::new(VectorStore::new(
                crate::embeddings::EMBEDDING_DIM,
            ))),
            Arc::clone(&embedder),
            root.to_path_buf(),
            root.join("pkb_vectors.bin"),
            Arc::new(RwLock::new(graph)),
        ));

        // Contend background lane
        let emb_bg = Arc::clone(&embedder);
        let bg_handle = std::thread::spawn(move || {
            let _ = emb_bg.encode_batch(&["bg-hold"]);
        });
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;

        let doc = crate::pkb::PkbDocument {
            path: PathBuf::from("notes/contended-inline.md"),
            title: "Contended Inline".to_string(),
            tags: vec![],
            doc_type: Some("note".to_string()),
            status: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: "Short contended body.".to_string(),
            content_hash: "c2".to_string(),
            file_hash: "f2".to_string(),
            frontmatter: Some(serde_json::json!({ "id": "contended-inline-1" })),
        };

        let t0 = std::time::Instant::now();
        server.try_upsert_document(&doc);
        let elapsed = t0.elapsed();

        assert!(
            elapsed < std::time::Duration::from_millis(400),
            "contended inline embed must fall back promptly without waiting 1500ms, took {elapsed:?}"
        );
        // Skeleton entry inserted + background job queued once
        assert!(
            server
                .store
                .read()
                .get_entry("contended-inline-1")
                .is_some(),
            "fallback skeleton entry must exist"
        );

        bg_handle.join().unwrap();
        // Wait for background worker to finish
        for _ in 0..100 {
            if !server.embed_worker_running.load(Ordering::SeqCst) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        // Only server + local embedder + Arc clones should remain; zero runaway detached threads
        assert_eq!(
            Arc::strong_count(&embedder),
            2,
            "no detached runaway thread may hold Arc<Embedder>"
        );
    }

    #[test]
    fn item_4c_search_and_hydrate_fail_closed_when_reranker_contended() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let reranker = Arc::new(
            crate::rerank::CrossEncoderReranker::new_dummy_loaded()
                .with_wait_timeout(std::time::Duration::from_millis(120)),
        );
        let server = PkbSearchServer::new(
            Arc::new(RwLock::new(VectorStore::new(
                crate::embeddings::EMBEDDING_DIM,
            ))),
            Arc::new(Embedder::new_dummy()),
            root.to_path_buf(),
            root.join("pkb_vectors.bin"),
            Arc::new(RwLock::new(GraphStore::build_from_directory(root))),
        )
        .with_reranker(Arc::clone(&reranker));

        seed_doc_with_vec(
            &server,
            "notes/rerank-degrade.md",
            "rerank-degrade-1",
            "Reranker Degradation Signal",
            "reranker degradation signal lattice",
        );

        // Hold reranker session lock on another thread for 600ms (> 120ms wait timeout)
        let lock = reranker.dummy_session_lock().expect("dummy lock");
        let (tx_locked, rx_locked) = std::sync::mpsc::channel();
        let hold_thread = std::thread::spawn(move || {
            let _g = lock.lock();
            let _ = tx_locked.send(());
            std::thread::sleep(std::time::Duration::from_millis(600));
        });
        rx_locked.recv().unwrap();

        // Non-exact search must withhold un-reranked fused hits rather than leaking them
        let search_res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "reranker degradation signal",
                "format": "json",
            }))
            .expect("contended reranker on search must fail closed without erroring");
        let search_sc = search_res.structured_content.unwrap();
        assert_eq!(search_sc["reranker_loaded"], true);
        assert_eq!(search_sc["reranker_degraded"], true);
        assert_eq!(search_sc["ranking"], "none");
        assert_eq!(search_sc["total"], 0);
        assert_eq!(search_sc["results"], serde_json::json!([]));

        // Exact-ID search still returns its pinned 1.000 hit under contention
        let exact_res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "rerank-degrade-1",
                "format": "json",
            }))
            .expect("exact-ID search must still return pinned hit under contention");
        let exact_sc = exact_res.structured_content.unwrap();
        assert_eq!(exact_sc["reranker_loaded"], true);
        assert_eq!(exact_sc["reranker_degraded"], true);
        assert_eq!(exact_sc["ranking"], "none");
        assert_eq!(exact_sc["total"], 1);
        assert_eq!(exact_sc["results"][0]["id"], "rerank-degrade-1");

        // Hydrate must abstain overloaded rather than injecting un-reranked fused hits
        let hydrate_res = server
            .handle_hydrate(&serde_json::json!({
                "prompt": "reranker degradation signal",
            }))
            .expect("contended reranker on hydrate must abstain overloaded, not fail");
        let hydrate_sc = hydrate_res.structured_content.unwrap();
        assert_eq!(hydrate_sc["reranker_loaded"], true);
        assert_eq!(hydrate_sc["degraded"], true);
        assert_eq!(hydrate_sc["ranking"], "none");
        assert_eq!(hydrate_sc["abstained"], true);
        assert_eq!(hydrate_sc["reason"], "overloaded");

        hold_thread.join().unwrap();
    }

    #[test]
    fn item_5a_ensure_graph_fresh_o1_internal_skip_and_notify_external_rebuild() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("tasks")).unwrap();
        std::fs::write(
            root.join("tasks/init.md"),
            "---\nid: init-task\ntitle: Init\ntype: task\nstatus: ready\nproject: proj-test\n---\nBody\n",
        )
        .unwrap();

        let graph = GraphStore::build_from_directory(root);
        let server = PkbSearchServer::new(
            Arc::new(RwLock::new(VectorStore::new(3))),
            Arc::new(Embedder::new_dummy()),
            root.to_path_buf(),
            root.join("db.bin"),
            Arc::new(RwLock::new(graph)),
        );

        let scans_before = server.fallback_scan_count();
        for _ in 0..20 {
            server.ensure_graph_fresh();
        }
        assert_eq!(
            server.fallback_scan_count(),
            scans_before,
            "steady-state ensure_graph_fresh must be O(1) without per-read scan_generation walks"
        );

        // Internal single-doc patch via MCP create_task + wait for notify delivery
        let rebuilds_before = server.rebuild_count();
        server
            .handle_create_task(&serde_json::json!({
                "title": "Internal Patch Task",
                "slug": "internal-patch-task",
                "project": "proj-test",
                "parent": "proj-test",
                "allow_missing_parent": true,
            }))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        server.ensure_graph_fresh();
        assert_eq!(
            server.rebuild_count(),
            rebuilds_before,
            "internal single-doc patch must not force a full rebuild on ensure_graph_fresh"
        );
        assert_eq!(
            server.fallback_scan_count(),
            scans_before,
            "internal single-doc patch must not trigger fallback scan_generation"
        );

        // External disk edit triggers rebuild via notify watcher
        std::fs::write(
            root.join("tasks/external-edit.md"),
            "---\nid: ext-edit-1\ntitle: External Edit\ntype: task\nstatus: ready\nproject: proj-test\n---\nExternal body\n",
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        server.ensure_graph_fresh();
        assert_eq!(
            server.rebuild_count(),
            rebuilds_before + 1,
            "external disk edit must trigger full graph rebuild"
        );
        assert!(server.graph.read().resolve("ext-edit-1").is_some());
        assert_eq!(
            server.fallback_scan_count(),
            scans_before,
            "notify-driven rebuild must not require fallback scan_generation"
        );
    }

    #[test]
    fn release_task_recursive_cascade_records_internal_upserts_without_bumping_dirty_gen() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("tasks")).unwrap();
        std::fs::write(
            root.join("tasks/parent.md"),
            "---\nid: parent-task\ntitle: Parent Task\ntype: task\nstatus: in_progress\nproject: proj-test\n---\nParent body\n",
        )
        .unwrap();
        std::fs::write(
            root.join("tasks/child.md"),
            "---\nid: child-task\ntitle: Child Task\ntype: task\nstatus: ready\nparent: parent-task\nproject: proj-test\n---\nChild body\n",
        )
        .unwrap();
        std::fs::write(
            root.join("tasks/grandchild.md"),
            "---\nid: grandchild-task\ntitle: Grandchild Task\ntype: task\nstatus: in_progress\nparent: child-task\nproject: proj-test\n---\nGrandchild body\n",
        )
        .unwrap();

        let graph = GraphStore::build_from_directory(root);
        let server = PkbSearchServer::new(
            Arc::new(RwLock::new(VectorStore::new(3))),
            Arc::new(Embedder::new_dummy()),
            root.to_path_buf(),
            root.join("db.bin"),
            Arc::new(RwLock::new(graph)),
        );

        let gen_before = server.freshness.disk_generation();
        let scans_before = server.fallback_scan_count();

        server
            .handle_release_task(&serde_json::json!({
                "id": "parent-task",
                "status": "done",
                "summary": "Cascade close test",
                "recursive": true,
            }))
            .expect("recursive release_task must succeed");

        std::thread::sleep(std::time::Duration::from_millis(50));
        server.freshness.drain_watcher_events();
        server.ensure_graph_fresh();

        assert_eq!(
            server.freshness.disk_generation(),
            gen_before,
            "recursive release_task must register internal upserts on cascaded descendants so watcher drain does not bump dirty generation"
        );
        assert_eq!(server.fallback_scan_count(), scans_before);
        let g = server.graph.read();
        assert_eq!(
            g.get_node("parent-task").and_then(|n| n.status.as_deref()),
            Some("done")
        );
        assert_eq!(
            g.get_node("child-task").and_then(|n| n.status.as_deref()),
            Some("done")
        );
        assert_eq!(
            g.get_node("grandchild-task")
                .and_then(|n| n.status.as_deref()),
            Some("done")
        );
    }

    #[test]
    fn freshness_tracker_ignores_root_repo_docs_and_tracks_nested_readme() {
        assert!(!GraphFreshnessTracker::is_markdown_rel(Path::new(
            "AGENTS.md"
        )));
        assert!(!GraphFreshnessTracker::is_markdown_rel(Path::new(
            "GEMINI.md"
        )));
        assert!(!GraphFreshnessTracker::is_markdown_rel(Path::new(
            "README.md"
        )));
        assert!(GraphFreshnessTracker::is_markdown_rel(Path::new("note.md")));
        assert!(GraphFreshnessTracker::is_markdown_rel(Path::new(
            "subdir/README.md"
        )));
        assert!(GraphFreshnessTracker::is_markdown_rel(Path::new(
            "subdir/AGENTS.md"
        )));
        assert!(GraphFreshnessTracker::is_markdown_rel(Path::new(
            "subdir/GEMINI.md"
        )));

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("subdir")).unwrap();
        let tracker = GraphFreshnessTracker::new(root.to_path_buf());
        std::thread::sleep(std::time::Duration::from_millis(20));
        tracker.drain_watcher_events();
        let gen_before = tracker.disk_generation();

        std::fs::write(root.join("AGENTS.md"), "# Agents\n").unwrap();
        std::fs::write(root.join("GEMINI.md"), "# Gemini\n").unwrap();
        std::fs::write(root.join("README.md"), "# Readme\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        tracker.drain_watcher_events();
        assert_eq!(
            tracker.disk_generation(),
            gen_before,
            "watcher must ignore external writes to root AGENTS.md/GEMINI.md/README.md"
        );

        std::fs::write(
            root.join("subdir/README.md"),
            "---\nid: sub-readme\n---\nBody\n",
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        tracker.drain_watcher_events();
        assert!(
            tracker.disk_generation() > gen_before,
            "watcher must still detect external writes to subdir/README.md"
        );
    }

    #[test]
    fn test_hydrate_outer_budget_ms_clamping_and_validation_bypass() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let server = PkbSearchServer::new(
            Arc::new(RwLock::new(VectorStore::new(3))),
            Arc::new(Embedder::new_dummy()),
            root.to_path_buf(),
            root.join("db.bin"),
            Arc::new(RwLock::new(GraphStore::build(&[], root))),
        );
        assert_eq!(
            server.hydrate_outer_budget_ms(&serde_json::json!({"prompt": "hi"})),
            Some(2500)
        );
        assert_eq!(
            server
                .hydrate_outer_budget_ms(&serde_json::json!({"prompt": "hi", "budget_ms": 99_999})),
            Some(5000)
        );
        assert_eq!(
            server.hydrate_outer_budget_ms(&serde_json::json!({"prompt": "hi", "budget_ms": 75})),
            Some(75)
        );
        assert_eq!(
            server.hydrate_outer_budget_ms(&serde_json::json!({"budget_ms": 50})),
            None
        );
        assert_eq!(
            server
                .hydrate_outer_budget_ms(&serde_json::json!({"prompt": "hi", "budget_ms": "bad"})),
            None
        );
    }

    #[test]
    fn test_hydrate_outer_budget_applies_when_embedder_unavailable_and_reranker_unloaded() {
        // The handler fails fast with `reranker_unavailable` only when the
        // embedder is available. With no embedder it runs on, so the outer
        // timeout must still apply.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let missing_embedder = Embedder::from_config(crate::embeddings::EmbeddingConfig::for_dir(
            &root.join("missing-embedder"),
            crate::embeddings::ModelVariant::Fp32,
        ));
        let missing_reranker = Arc::new(crate::rerank::CrossEncoderReranker::new(
            crate::rerank::RerankerConfig {
                model_path: Some(std::path::PathBuf::from("/nonexistent/model.onnx")),
                tokenizer_path: Some(std::path::PathBuf::from("/nonexistent/tokenizer.json")),
                top_n_candidates: 10,
                query_token_cap: crate::rerank::DEFAULT_QUERY_TOKEN_CAP,
                chunk_token_cap: crate::rerank::DEFAULT_CHUNK_TOKEN_CAP,
                enabled: true,
                tau_h: crate::rerank::DEFAULT_TAU_H,
                tau_cos: crate::rerank::DEFAULT_TAU_COS,
                tau_s: crate::rerank::DEFAULT_TAU_S,
            },
        ));
        let server = PkbSearchServer::new(
            Arc::new(RwLock::new(VectorStore::new(3))),
            Arc::new(missing_embedder),
            root.to_path_buf(),
            root.join("db.bin"),
            Arc::new(RwLock::new(GraphStore::build(&[], root))),
        )
        .with_reranker(missing_reranker.clone());
        assert!(!server.hydrate_reranker_unavailable());
        assert_eq!(
            server.hydrate_outer_budget_ms(&serde_json::json!({"prompt": "hi"})),
            Some(2500)
        );

        // With an available embedder the handler fails fast, so no outer timeout.
        let fast_fail = PkbSearchServer::new(
            Arc::new(RwLock::new(VectorStore::new(3))),
            Arc::new(Embedder::new_dummy()),
            root.to_path_buf(),
            root.join("db2.bin"),
            Arc::new(RwLock::new(GraphStore::build(&[], root))),
        )
        .with_reranker(missing_reranker);
        assert!(fast_fail.hydrate_reranker_unavailable());
        assert_eq!(
            fast_fail.hydrate_outer_budget_ms(&serde_json::json!({"prompt": "hi"})),
            None
        );
    }
}

#[cfg(test)]
mod mcp_protocol_middleware_tests {
    use super::mcp_protocol_middleware;
    use axum::http::{header, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::{middleware, Router};

    #[tokio::test]
    async fn large_json_response_without_protocol_header_is_not_dropped() {
        let big_payload = format!(
            r#"{{"jsonrpc":"2.0","id":1,"result":{{"blob":"{}"}}}}"#,
            "x".repeat(1_200_000)
        );
        let expected_len = big_payload.len();
        let payload_clone = big_payload.clone();
        let chunked_payload = big_payload.clone();

        let app = Router::new()
            .route(
                "/mcp",
                post(move |body: String| {
                    let payload_clone = payload_clone.clone();
                    let chunked_payload = chunked_payload.clone();
                    async move {
                        if body.contains("\"initialize\"") && body.contains("chunked") {
                            let half = chunked_payload.len() / 2;
                            let p1 = axum::body::Bytes::from(chunked_payload[..half].to_owned());
                            let p2 = axum::body::Bytes::from(chunked_payload[half..].to_owned());
                            let stream = futures::stream::iter([
                                Ok::<_, std::convert::Infallible>(p1),
                                Ok::<_, std::convert::Infallible>(p2),
                            ]);
                            return Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_TYPE, "application/json")
                                .body(axum::body::Body::from_stream(stream))
                                .unwrap();
                        }
                        if body.contains("\"initialize\"") {
                            return (
                                StatusCode::OK,
                                [(header::CONTENT_TYPE, "application/json")],
                                r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2026-07-28"}}"#.to_string(),
                            )
                                .into_response();
                        }
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            payload_clone,
                        )
                            .into_response()
                    }
                }),
            )
            .layer(middleware::from_fn(mcp_protocol_middleware));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let url = format!("http://{addr}/mcp");

        // 1. tools/call >1 MiB without MCP-Protocol-Version header (using _meta.protocolVersion)
        let resp = client
            .post(&url)
            .header("content-type", "application/json")
            .body(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search","_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let got = resp.text().await.unwrap();
        assert_eq!(
            got.len(),
            expected_len,
            "tools/call >1 MiB response must not be truncated to empty body"
        );

        // 2. initialize >1 MiB unknown-length chunked stream without MCP-Protocol-Version header
        let resp = client
            .post(&url)
            .header("content-type", "application/json")
            .body(r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"clientInfo":{"name":"chunked"}}}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let got = resp.text().await.unwrap();
        assert_eq!(
            got.len(),
            expected_len,
            "chunked initialize >1 MiB response must not be truncated to empty body"
        );

        // 3. Normal initialize response still sets mcp-protocol-version response header
        let resp = client
            .post(&url)
            .header("content-type", "application/json")
            .body(r#"{"jsonrpc":"2.0","id":3,"method":"initialize","params":{}}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get("mcp-protocol-version")
                .and_then(|v| v.to_str().ok()),
            Some("2026-07-28")
        );

        srv.abort();
    }
}
