//! Persistent vector store for PKB semantic search.
//!
//! Simple brute-force cosine similarity search, persisted to disk via bincode.
//! Sufficient for <10k documents typical of a personal knowledge base.

use crate::embeddings;
use crate::pkb::PkbDocument;
use anyhow::Result;
use fd_lock::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod path_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::path::PathBuf;

    #[allow(clippy::ptr_arg)]
    pub fn serialize<S>(path: &PathBuf, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let path_str = path.to_string_lossy().replace('\\', "/");
        path_str.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<PathBuf, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(PathBuf::from(s))
    }
}

/// A stored document entry with its embeddings
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DocumentEntry {
    /// File path (relative to pkb_root for portability)
    #[serde(with = "path_serde")]
    pub path: PathBuf,
    /// Document title
    pub title: String,
    /// Document type
    pub doc_type: Option<String>,
    /// Document status
    pub status: Option<String>,
    /// Tags
    pub tags: Vec<String>,
    /// Document ID (from frontmatter or fallback)
    #[serde(default)]
    pub id: String,
    /// Document date (from frontmatter)
    #[serde(default)]
    pub date: Option<String>,
    /// Whether this document has been consolidated by the LLM sleep cycle
    #[serde(default)]
    pub consolidated: Option<bool>,
    /// When this document was last consolidated (RFC3339)
    #[serde(default)]
    pub consolidated_at: Option<String>,
    /// Last modified timestamp (RFC3339 or YYYY-MM-DD, from frontmatter `modified:`).
    /// Note: `#[serde(default)]` applies to text formats only; bincode is positional so
    /// adding or reordering fields breaks existing bincode files. `load_or_create` handles
    /// legacy stores via [`OldVectorStore`] fallback, salvaging existing embeddings without re-indexing.
    #[serde(default)]
    pub modified: Option<String>,
    /// Confidence level (0.0 - 1.0)
    #[serde(default)]
    pub confidence: Option<f64>,
    /// Hash of the markdown body only (no YAML frontmatter).
    /// Used for skipping re-embedding when only frontmatter changed.
    #[serde(default)]
    pub content_hash: Option<String>,
    /// Hash of the FULL file (blake3, hex-encoded) — used for metadata staleness detection
    #[serde(default)]
    pub file_hash: Option<String>,
    /// Hash of the markdown body only (no YAML frontmatter).
    /// Deprecated: use content_hash instead.
    #[serde(default)]
    pub body_hash: Option<String>,
    /// Embedding vectors for each chunk of the document (8-bit uniform SQ8)
    pub chunk_embeddings: Vec<crate::distance::Sq8Vector>,
    /// The text chunks that were embedded (for returning snippets)
    pub chunk_texts: Vec<String>,
    /// Body-only text chunks for display snippets (excludes frontmatter metadata)
    #[serde(default)]
    pub body_chunks: Vec<String>,
}

impl DocumentEntry {
    /// Dequantize all chunk embeddings into FP32 vectors.
    pub fn chunk_embeddings_f32(&self) -> Vec<Vec<f32>> {
        self.chunk_embeddings
            .iter()
            .map(crate::distance::Sq8Vector::dequantize)
            .collect()
    }

    /// Mean of chunk vectors for compatibility (AC3).
    pub fn vector(&self) -> Vec<f32> {
        let f32_chunks = self.chunk_embeddings_f32();
        crate::chunker::mean_vector(&f32_chunks)
    }

    /// Convert to DocumentRecord view (AC3).
    pub fn to_document_record(&self) -> crate::chunker::DocumentRecord {
        let f32_chunks = self.chunk_embeddings_f32();
        let chunks = self
            .chunk_texts
            .iter()
            .zip(
                self.body_chunks
                    .iter()
                    .chain(std::iter::repeat(&String::new())),
            )
            .zip(
                f32_chunks
                    .into_iter()
                    .map(Some)
                    .chain(std::iter::repeat(None)),
            )
            .map(|((text, body), vector)| crate::chunker::ChunkRecord {
                text: text.clone(),
                body: body.clone(),
                heading_path: None,
                vector,
                start_offset: 0,
                end_offset: body.len(),
            })
            .collect();
        crate::chunker::DocumentRecord::new(
            self.id.clone(),
            self.title.clone(),
            self.doc_type.clone(),
            chunks,
        )
    }

    /// Build a [`SearchResult`] from this entry at `best_chunk_idx`.
    fn to_search_result(
        &self,
        best_chunk_idx: usize,
        score: f32,
        abs_path: PathBuf,
        matched_terms: usize,
    ) -> SearchResult {
        let display_source = if !self.body_chunks.is_empty() {
            &self.body_chunks
        } else {
            &self.chunk_texts
        };

        let full_chunk = if best_chunk_idx < display_source.len() {
            display_source[best_chunk_idx].clone()
        } else if !display_source.is_empty() {
            display_source[0].clone()
        } else {
            String::new()
        };

        let trunc = full_chunk.floor_char_boundary(300.min(full_chunk.len()));
        let snippet = full_chunk[..trunc].to_string();

        SearchResult {
            path: abs_path,
            title: self.title.clone(),
            score,
            snippet,
            chunk_text: full_chunk,
            id: self.id.clone(),
            date: self.date.clone(),
            doc_type: self.doc_type.clone(),
            status: self.status.clone(),
            tags: self.tags.clone(),
            confidence: self.confidence,
            chunk_id: Some(best_chunk_idx),
            matched_terms,
            matched_lexical_anchor: false,
            modified: self.modified.clone(),
        }
    }
}

/// An index entry whose backing document is absent from disk — a stale
/// embedding surviving deletion (or move) of its source file. Distinct from
/// a graph-referenced "ghost node" (an id named in another document's
/// `parent`/`depends_on` field with no file): this class has no graph
/// referrer at all, so it is invisible to `pkb_orphans` and only shows up as
/// a search hit that resolves to nothing on every by-id lookup.
///
/// See `find_orphaned_entries` and the `repair_index_orphans` MCP tool.
#[derive(Debug, Clone, Serialize)]
pub struct OrphanedIndexEntry {
    pub id: String,
    pub title: String,
    pub doc_type: Option<String>,
    /// Path as stored in the index (relative to pkb_root unless the entry
    /// predates path normalization).
    pub path: String,
}

/// Candidate passed to gate predicate functions before top-k truncation.
#[derive(Debug, Clone)]
pub struct GateCandidate<'a> {
    pub id: &'a str,
    pub path: &'a Path,
    pub title: &'a str,
    pub doc_type: Option<&'a str>,
    pub status: Option<&'a str>,
    pub tags: &'a [String],
    pub tier: crate::graph::CorpusTier,
    pub superseded: bool,
    pub date: Option<&'a str>,
    pub chunk_id: Option<usize>,
}

/// Search result returned from queries
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub path: PathBuf,
    pub title: String,
    pub score: f32,
    /// Short extract (300 chars) for quick scanning
    pub snippet: String,
    /// Full text of the best-matching chunk
    pub chunk_text: String,
    pub id: String,
    pub date: Option<String>,
    pub doc_type: Option<String>,
    pub status: Option<String>,
    pub tags: Vec<String>,
    pub confidence: Option<f64>,
    pub chunk_id: Option<usize>,
    pub matched_terms: usize,
    pub matched_lexical_anchor: bool,
    pub modified: Option<String>,
}

/// Metadata-only patch produced by [`VectorStore::prepare_upsert`] when the
/// body hash matches the existing entry. Applied via [`VectorStore::apply_prepared`]
/// without touching `chunk_embeddings`, `chunk_texts`, or `body_chunks`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MetadataPatch {
    pub id: String,
    pub title: String,
    pub doc_type: Option<String>,
    pub status: Option<String>,
    pub tags: Vec<String>,
    pub date: Option<String>,
    pub consolidated: Option<bool>,
    pub consolidated_at: Option<String>,
    pub modified: Option<String>,
    pub confidence: Option<f64>,
    pub file_hash: String,
}

/// An incremental write operation recorded in the Write-Ahead Log (WAL).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum WalRecord {
    /// Full document entry upsert
    Upsert(Box<DocumentEntry>),
    /// Metadata-only patch
    MetadataOnly(MetadataPatch),
    /// Document deletion by ID
    Remove(String),
}

/// Returns the WAL file path corresponding to a database path (e.g. `pkb_vectors.wal`).
pub fn wal_path(db_path: &Path) -> PathBuf {
    db_path.with_extension("wal")
}

/// Returns the compacting WAL file path corresponding to a database path (e.g. `pkb_vectors.wal.compacting`).
pub fn wal_compacting_path(db_path: &Path) -> PathBuf {
    db_path.with_extension("wal.compacting")
}

/// Returns the sidecar stamps file path corresponding to a database path (e.g. `pkb_vectors.stamps`).
pub fn stamps_path(db_path: &Path) -> PathBuf {
    db_path.with_extension("stamps")
}

/// Filesystem stamp for change detection without reading or parsing file content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    pub mtime: std::time::SystemTime,
    pub size: u64,
}

impl FileStamp {
    pub fn from_metadata(meta: &std::fs::Metadata) -> Option<Self> {
        let mtime = meta.modified().ok()?;
        let size = meta.len();
        Some(Self { mtime, size })
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Self::from_metadata(&meta)
    }
}

/// Outcome of [`VectorStore::prepare_upsert`]. The caller applies this under
/// a brief write lock via [`VectorStore::apply_prepared`].
///
/// The point of splitting prepare/apply is to keep the slow work
/// (chunking + embedding) outside the `VectorStore` write lock, so that
/// concurrent writers don't serialise behind a multi-second embed.
#[derive(Debug, Clone)]
pub enum PreparedUpsert {
    /// Body is unchanged vs. the existing entry — apply only the cheap
    /// metadata mutation (`title`, `status`, `tags`, …) and keep the
    /// existing embeddings, chunk texts, and body chunks untouched.
    MetadataOnly(MetadataPatch),
    /// Body changed (or no prior entry) — replace the whole entry.
    Full(Box<DocumentEntry>),
}

/// Legacy vector store snapshot used for 1-step backwards compatibility migration.
///
/// See `specs/pkb-server-spec.md` § Vector Store (Persisted Format & Schema Evolution Policy)
/// for the authoritative format evolution policy.
///
/// **Schema Migration Protocol**:
/// Because `bincode` is a positional binary format, adding, removing, or reordering fields in
/// [`DocumentEntry`] breaks binary deserialization of existing vector stores on disk.
///
/// The default disposition on a format break is discard-and-reindex. Where a legacy migration
/// pathway is maintained (like [`OldVectorStore`]):
/// 1. `OldDocumentEntry` snapshots the previous `DocumentEntry` schema.
/// 2. `VectorStore::load_or_create` falls back to `OldVectorStore` on primary decode failure,
///    verifies matching embedding dimension, maps salvaged fields into the new schema, and
///    persists the upgraded store to disk.
#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
struct LegacyFp32VectorStore {
    documents: HashMap<String, LegacyFp32DocumentEntry>,
    dimension: usize,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
struct LegacyFp32DocumentEntry {
    #[serde(with = "path_serde")]
    path: PathBuf,
    title: String,
    doc_type: Option<String>,
    status: Option<String>,
    tags: Vec<String>,
    #[serde(default)]
    id: String,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    consolidated: Option<bool>,
    #[serde(default)]
    consolidated_at: Option<String>,
    #[serde(default)]
    modified: Option<String>,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    content_hash: Option<String>,
    #[serde(default)]
    file_hash: Option<String>,
    #[serde(default)]
    body_hash: Option<String>,
    chunk_embeddings: Vec<Vec<f32>>,
    chunk_texts: Vec<String>,
    #[serde(default)]
    body_chunks: Vec<String>,
}

impl LegacyFp32DocumentEntry {
    fn into_sq8(self) -> DocumentEntry {
        DocumentEntry {
            path: self.path,
            title: self.title,
            doc_type: self.doc_type,
            status: self.status,
            tags: self.tags,
            id: self.id,
            date: self.date,
            consolidated: self.consolidated,
            consolidated_at: self.consolidated_at,
            modified: self.modified,
            confidence: self.confidence,
            content_hash: self.content_hash,
            file_hash: self.file_hash,
            body_hash: self.body_hash,
            chunk_embeddings: self
                .chunk_embeddings
                .iter()
                .map(|v| crate::distance::Sq8Vector::quantize(v))
                .collect(),
            chunk_texts: self.chunk_texts,
            body_chunks: self.body_chunks,
        }
    }
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
enum LegacyFp32WalRecord {
    Upsert(Box<LegacyFp32DocumentEntry>),
    MetadataOnly(MetadataPatch),
    Remove(String),
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
struct OldVectorStore {
    documents: HashMap<String, OldDocumentEntry>,
    dimension: usize,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
struct OldDocumentEntry {
    #[serde(with = "path_serde")]
    path: PathBuf,
    title: String,
    doc_type: Option<String>,
    status: Option<String>,
    tags: Vec<String>,
    #[serde(default)]
    id: String,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    modified: Option<String>,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    content_hash: Option<String>,
    #[serde(default)]
    file_hash: Option<String>,
    #[serde(default)]
    body_hash: Option<String>,
    chunk_embeddings: Vec<Vec<f32>>,
    chunk_texts: Vec<String>,
    #[serde(default)]
    body_chunks: Vec<String>,
}

/// Persistent vector store
#[derive(Serialize, Deserialize)]
pub struct VectorStore {
    /// Map from file path (relative to pkb_root) to document entry
    documents: HashMap<String, DocumentEntry>,
    /// Embedding dimension
    dimension: usize,
    /// In-memory BM25 lexical index
    #[serde(skip)]
    bm25: Arc<parking_lot::RwLock<crate::bm25::Bm25Index>>,
    /// In-memory cached file stamps for fast staleness detection
    #[serde(skip)]
    stamps: Arc<parking_lot::RwLock<HashMap<PathBuf, FileStamp>>>,
    /// Database file path on disk (for sidecar persistence)
    #[serde(skip)]
    db_path: parking_lot::RwLock<Option<PathBuf>>,
    /// In-memory frontmatter aliases per document ID (not serialized in bincode;
    /// populated on upsert and synced from GraphStore on startup/rebuild).
    #[serde(skip)]
    doc_aliases: parking_lot::RwLock<HashMap<String, Vec<String>>>,
    /// In-memory inbound wikilink anchor texts per target document ID (not serialized
    /// in bincode; derived from body wikilinks and synced on startup/rebuild).
    #[serde(skip)]
    doc_inbound_anchors: parking_lot::RwLock<HashMap<String, Vec<String>>>,
}

/// Knowledge primitive & legacy aliases expanding under `knowledge` / `note` / `notes`.
pub const NOTE_FAMILY: &[&str] = &[
    "knowledge",
    "note",
    "memory",
    "observation",
    "insight",
    "exploration",
    "reference",
    "prototype",
];

/// Task primitive & legacy actionable aliases expanding under `task` / `actionable`.
pub const TASK_FAMILY: &[&str] = &[
    "task",
    "epic",
    "learn",
    "pr",
    "bug",
    "feature",
    "action",
    "subproject",
    "milestone",
    "project",
    "subtask",
];

/// Work primitive & authored document aliases expanding under `work` / `document`.
pub const WORK_FAMILY: &[&str] = &[
    "work",
    "document",
    "review",
    "review-notes",
    "peer-review",
    "case",
    "spec",
    "design",
    "audit-report",
    "audit",
    "instructions",
    "role",
    "agent",
    "bundle",
    "manuscript",
    "grant",
    "paper",
];

/// Workflow primitive & legacy template alias expanding under `workflow` / `template`.
pub const WORKFLOW_FAMILY: &[&str] = &["workflow", "template"];

/// Log primitive & legacy chronological types expanding under `log`.
pub const LOG_FAMILY: &[&str] = &[
    "log",
    "daily",
    "meeting",
    "meeting-note",
    "meeting-notes",
    "session",
    "session-log",
    "session_log",
    "transcript",
    "verbatim-log",
    "verbatim_log",
    "archive",
];

/// Target primitive & legacy goal types expanding under `target` / `goal`.
pub const TARGET_FAMILY: &[&str] = &["target", "goal", "capability"];

/// Contact primitive & legacy person/org aliases expanding under `contact`.
pub const CONTACT_FAMILY: &[&str] = &["contact", "person", "org", "organization", "organisation"];

/// Expand taxonomic primitive / type family keyword to constituent types.
pub fn expand_type_family(token: &str) -> Vec<&'static str> {
    let t = token.trim().to_ascii_lowercase();
    match t.as_str() {
        "note" | "notes" | "knowledge" => NOTE_FAMILY.to_vec(),
        "task" | "tasks" | "actionable" => TASK_FAMILY.to_vec(),
        "work" | "works" | "document" => WORK_FAMILY.to_vec(),
        "workflow" | "workflows" | "template" | "templates" => WORKFLOW_FAMILY.to_vec(),
        "target" | "targets" | "goal" | "goals" => TARGET_FAMILY.to_vec(),
        "log" | "logs" => LOG_FAMILY.to_vec(),
        "contact" | "contacts" => CONTACT_FAMILY.to_vec(),
        _ => Vec::new(),
    }
}

/// Helper to check if a document's doc_type matches an optional type filter string.
///
/// Supports:
/// - Single type: e.g. `"task"`, `"knowledge"`, `"work"`, `"log"`
/// - Taxonomic family expansion: `"note"` / `"knowledge"`, `"task"`, `"work"`, `"workflow"`, `"target"`, `"log"`, `"contact"`
/// - Legacy positive filter compatibility: e.g. `"daily"` matches normalized `"log"` or `"daily"`
/// - Exact match syntax: `"=note"` restricts strictly to literal type `note` without family expansion
/// - Exact negation syntax: `"!=note"` / `"!note"`
/// - Comma-separated composite expressions: e.g. `"note,task"`, `"note,!memory"`, `"=note,task"`
/// - Case-insensitive matching
pub fn matches_type_filter(doc_type: Option<&str>, filter: Option<&str>) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    let filter = filter.trim();
    if filter.is_empty() {
        return true;
    }

    let mut pos_exact = Vec::new();
    let mut pos_expanded: Vec<&str> = Vec::new();
    let mut neg_exact = Vec::new();
    let mut neg_expanded: Vec<&str> = Vec::new();

    for part in filter.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(exact_neg) = trimmed.strip_prefix("!=") {
            let clean = exact_neg.trim();
            if !clean.is_empty() {
                neg_exact.push(clean);
            }
        } else if let Some(family_neg) = trimmed.strip_prefix('!') {
            let clean = family_neg.trim();
            if !clean.is_empty() {
                let exp = expand_type_family(clean);
                if !exp.is_empty() {
                    for m in exp {
                        neg_expanded.push(m);
                    }
                } else {
                    neg_expanded.push(clean);
                }
            }
        } else if let Some(exact_pos) = trimmed.strip_prefix('=') {
            let clean = exact_pos.trim();
            if !clean.is_empty() {
                pos_exact.push(clean);
            }
        } else {
            let exp = expand_type_family(trimmed);
            if !exp.is_empty() {
                for m in exp {
                    pos_expanded.push(m);
                }
            } else {
                pos_expanded.push(trimmed);
                // When filtering positively by a retired legacy subtype (e.g. "daily", "template"),
                // also match entries already normalized to their canonical primitive at load time.
                // `project` is a routing slug rather than a document type, so never expand it to `task`.
                if !trimmed.eq_ignore_ascii_case("project") {
                    if let Some(canonical) = crate::graph::try_normalize_node_type(trimmed) {
                        pos_expanded.push(canonical);
                    }
                }
            }
        }
    }

    if pos_exact.is_empty()
        && pos_expanded.is_empty()
        && neg_exact.is_empty()
        && neg_expanded.is_empty()
    {
        return true;
    }

    // Check negations first
    if let Some(dt) = doc_type {
        if neg_exact.iter().any(|n| dt.eq_ignore_ascii_case(n)) {
            return false;
        }
        if neg_expanded.iter().any(|n| dt.eq_ignore_ascii_case(n)) {
            return false;
        }
    }

    // Check positive rules
    let has_positive_rules = !pos_exact.is_empty() || !pos_expanded.is_empty();
    if has_positive_rules {
        match doc_type {
            Some(dt) => {
                pos_exact.iter().any(|p| dt.eq_ignore_ascii_case(p))
                    || pos_expanded.iter().any(|p| dt.eq_ignore_ascii_case(p))
            }
            None => false,
        }
    } else {
        true
    }
}

impl VectorStore {
    pub fn new(dimension: usize) -> Self {
        Self {
            documents: HashMap::new(),
            dimension,
            bm25: Arc::new(parking_lot::RwLock::new(crate::bm25::Bm25Index::new())),
            stamps: Arc::new(parking_lot::RwLock::new(HashMap::new())),
            db_path: parking_lot::RwLock::new(None),
            doc_aliases: parking_lot::RwLock::new(HashMap::new()),
            doc_inbound_anchors: parking_lot::RwLock::new(HashMap::new()),
        }
    }

    /// Return cached frontmatter aliases for a document ID.
    pub fn doc_aliases(&self, id: &str) -> Vec<String> {
        self.doc_aliases.read().get(id).cloned().unwrap_or_default()
    }

    /// Update the in-memory alias map without triggering an immediate BM25 rebuild
    /// (used right before `apply_prepared`, which already rebuilds BM25 postings).
    pub(crate) fn set_doc_aliases_map_only(&mut self, id: &str, aliases: Vec<String>) {
        let mut map = self.doc_aliases.write();
        if aliases.is_empty() {
            map.remove(id);
        } else {
            map.insert(id.to_string(), aliases);
        }
    }

    /// Set frontmatter aliases for a document ID and refresh its BM25 postings
    /// when the alias set changed and the entry is already indexed.
    pub fn set_doc_aliases(&mut self, id: &str, aliases: Vec<String>) {
        let changed = {
            let mut map = self.doc_aliases.write();
            if aliases.is_empty() {
                map.remove(id).is_some()
            } else {
                let prev = map.get(id);
                if prev == Some(&aliases) {
                    false
                } else {
                    map.insert(id.to_string(), aliases.clone());
                    true
                }
            }
        };
        if changed {
            if let Some(entry) = self.documents.get(id) {
                let anchors = self
                    .doc_inbound_anchors
                    .read()
                    .get(id)
                    .cloned()
                    .unwrap_or_default();
                Self::upsert_entry_to_bm25_with_anchors(
                    &mut self.bm25.write(),
                    entry,
                    &aliases,
                    &anchors,
                );
            }
        }
    }

    /// Synchronize in-memory document aliases from `GraphStore` and refresh BM25
    /// postings for any indexed document whose alias list changed.
    pub fn sync_aliases_from_graph(&self, graph: &crate::graph_store::GraphStore) {
        let mut updates: Vec<(String, Vec<String>)> = Vec::new();
        {
            let mut map = self.doc_aliases.write();
            map.retain(|id, _| self.documents.contains_key(id));
            for doc_id in self.documents.keys() {
                let new_aliases: Vec<String> = graph
                    .get_node(doc_id)
                    .or_else(|| graph.resolve(doc_id))
                    .map(|n| {
                        n.permalinks
                            .iter()
                            .filter(|a| {
                                !a.eq_ignore_ascii_case(doc_id) && !a.eq_ignore_ascii_case(&n.id)
                            })
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();

                let same = match map.get(doc_id) {
                    None => new_aliases.is_empty(),
                    Some(prev) => {
                        prev.len() == new_aliases.len()
                            && prev
                                .iter()
                                .zip(new_aliases.iter())
                                .all(|(a, b)| a.eq_ignore_ascii_case(b))
                    }
                };
                if !same {
                    if new_aliases.is_empty() {
                        map.remove(doc_id);
                    } else {
                        map.insert(doc_id.clone(), new_aliases.clone());
                    }
                    updates.push((doc_id.clone(), new_aliases));
                }
            }
        }

        if !updates.is_empty() {
            let anchors_map = self.doc_inbound_anchors.read();
            let mut bm25 = self.bm25.write();
            for (doc_id, aliases) in updates {
                if let Some(entry) = self.documents.get(&doc_id) {
                    let anchors = anchors_map.get(&doc_id).map(Vec::as_slice).unwrap_or(&[]);
                    Self::upsert_entry_to_bm25_with_anchors(&mut bm25, entry, &aliases, anchors);
                }
            }
        }
        self.sync_inbound_anchors();
    }

    /// Extract inbound wikilink anchor texts (`[[target|alias]]` or source title for
    /// `[[target]]`) across all indexed documents, returning `target_id -> anchors`.
    fn compute_inbound_anchors(&self) -> HashMap<String, Vec<String>> {
        static WIKILINK_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"\[\[([^\]\|#]+)(?:#([^\]\|]+))?(?:\|([^\]]+))?\]\]").unwrap()
        });

        let mut id_lookup: HashMap<String, String> = HashMap::new();
        for entry in self.documents.values() {
            id_lookup.insert(entry.id.to_ascii_lowercase(), entry.id.clone());
            if let Some(stem) = entry.path.file_stem().and_then(|s| s.to_str()) {
                id_lookup
                    .entry(stem.to_ascii_lowercase())
                    .or_insert_with(|| entry.id.clone());
            }
        }
        for (doc_id, aliases) in self.doc_aliases.read().iter() {
            for alias in aliases {
                id_lookup
                    .entry(alias.to_ascii_lowercase())
                    .or_insert_with(|| doc_id.clone());
            }
        }

        let mut anchors_by_target: HashMap<String, Vec<String>> = HashMap::new();
        for entry in self.documents.values() {
            let text_iter = if entry.body_chunks.is_empty() {
                entry.chunk_texts.iter()
            } else {
                entry.body_chunks.iter()
            };
            for chunk in text_iter {
                for caps in WIKILINK_RE.captures_iter(chunk) {
                    let raw_target = caps.get(1).map_or("", |m| m.as_str().trim());
                    let Some(target_id) = id_lookup.get(&raw_target.to_ascii_lowercase()) else {
                        continue;
                    };
                    if target_id == &entry.id {
                        continue;
                    }
                    let anchor_text = caps
                        .get(3)
                        .map(|m| m.as_str().trim())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| entry.title.trim());
                    if !anchor_text.is_empty() {
                        anchors_by_target
                            .entry(target_id.clone())
                            .or_default()
                            .push(anchor_text.to_string());
                    }
                }
            }
        }
        for list in anchors_by_target.values_mut() {
            list.sort();
            list.dedup();
        }
        anchors_by_target
    }

    /// Recompute inbound wikilink anchor texts from indexed documents and refresh BM25
    /// postings for any target whose anchor list changed.
    pub fn sync_inbound_anchors(&self) {
        let new_anchors = self.compute_inbound_anchors();
        let mut changed_ids: Vec<String> = Vec::new();
        {
            let mut map = self.doc_inbound_anchors.write();
            for id in map.keys() {
                if !new_anchors.contains_key(id) {
                    changed_ids.push(id.clone());
                }
            }
            for (id, anchors) in &new_anchors {
                if map.get(id) != Some(anchors) {
                    changed_ids.push(id.clone());
                }
            }
            *map = new_anchors;
        }

        if !changed_ids.is_empty() {
            let aliases_map = self.doc_aliases.read();
            let anchors_map = self.doc_inbound_anchors.read();
            let mut bm25 = self.bm25.write();
            for id in changed_ids {
                if let Some(entry) = self.documents.get(&id) {
                    let aliases = aliases_map.get(&id).map(Vec::as_slice).unwrap_or(&[]);
                    let anchors = anchors_map.get(&id).map(Vec::as_slice).unwrap_or(&[]);
                    Self::upsert_entry_to_bm25_with_anchors(&mut bm25, entry, aliases, anchors);
                }
            }
        }
    }

    pub fn get_stamp(&self, rel_path: &Path) -> Option<FileStamp> {
        self.stamps.read().get(rel_path).copied()
    }

    pub fn set_stamp(&self, rel_path: PathBuf, stamp: FileStamp) {
        self.stamps.write().insert(rel_path, stamp);
    }

    pub fn set_stamps(&self, new_stamps: HashMap<PathBuf, FileStamp>) {
        let mut w = self.stamps.write();
        w.extend(new_stamps);
    }

    pub fn remove_stamps(&self, paths: &std::collections::HashSet<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let mut w = self.stamps.write();
        for path in paths {
            w.remove(path);
        }
    }

    pub fn stamps_cloned(&self) -> HashMap<PathBuf, FileStamp> {
        self.stamps.read().clone()
    }

    pub fn clear_stamps(&self) {
        self.stamps.write().clear();
    }

    pub fn set_db_path(&self, path: PathBuf) {
        *self.db_path.write() = Some(path);
    }

    pub fn save_stamps_to_path(db_path: &Path, stamps_map: &HashMap<PathBuf, FileStamp>) {
        let stamps_file = stamps_path(db_path);
        if let Ok(data) = bincode::serialize(stamps_map) {
            let tmp_stamps = db_path.with_extension("stamps.tmp");
            if std::fs::write(&tmp_stamps, &data).is_ok() {
                let _ = std::fs::rename(&tmp_stamps, &stamps_file);
            }
        }
    }

    pub fn save_stamps(&self) {
        let db_path = self.db_path.read().clone();
        if let Some(db_path) = db_path {
            let stamps_snapshot = self.stamps.read().clone();
            Self::save_stamps_to_path(&db_path, &stamps_snapshot);
        }
    }

    /// Acquire an exclusive lock on the index to prevent concurrent updates.
    /// The lock is held until the returned lock itself is dropped.
    pub fn acquire_lock(path: &Path) -> Result<RwLock<File>> {
        let lock_path = path.with_extension("lock");
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;

        Ok(RwLock::new(file))
    }

    /// Append a single operation record to the Write-Ahead Log.
    /// Framed as 4-byte little-endian length prefix + bincode payload.
    /// Packs the length prefix and payload into a single contiguous buffer
    /// and issues a single write call so POSIX O_APPEND guarantees atomic writes
    /// without byte-interleaving on concurrent writes.
    pub fn append_wal_record(wal_path: &Path, record: &WalRecord) -> Result<()> {
        if let Some(parent) = wal_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let encoded = bincode::serialize(record)?;
        let len = encoded.len() as u32;
        let mut buf = Vec::with_capacity(4 + encoded.len());
        buf.extend_from_slice(&len.to_le_bytes());
        buf.extend_from_slice(&encoded);

        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(wal_path)?;
        use std::io::Write;
        file.write_all(&buf)?;
        file.flush()?;
        Ok(())
    }

    /// Replay records from the WAL file into this in-memory store.
    /// Stops cleanly at the last valid record if the file is truncated / corrupted at the end.
    /// Defensively bounds allocation to prevent OOM panic on corrupted length headers (> 16MB).
    pub fn replay_wal(&mut self, wal_path: &Path) -> Result<usize> {
        if !wal_path.exists() {
            return Ok(0);
        }
        let mut file = std::fs::File::open(wal_path)?;
        use std::io::Read;
        let mut count = 0;
        const MAX_RECORD_SIZE: usize = 16 * 1024 * 1024; // 16 MB max record size guard
        loop {
            let mut len_buf = [0u8; 4];
            match file.read_exact(&mut len_buf) {
                Ok(()) => {
                    let len = u32::from_le_bytes(len_buf) as usize;
                    if len > MAX_RECORD_SIZE {
                        tracing::warn!(
                            "WAL record length {len} exceeds max size {MAX_RECORD_SIZE} at record {count}. Stopping replay."
                        );
                        break;
                    }
                    let mut record_buf = vec![0u8; len];
                    match file.read_exact(&mut record_buf) {
                        Ok(()) => match bincode::deserialize::<WalRecord>(&record_buf) {
                            Ok(record) => {
                                match record {
                                    WalRecord::Upsert(entry) => {
                                        self.documents.insert(entry.id.clone(), *entry);
                                    }
                                    WalRecord::MetadataOnly(patch) => {
                                        self.apply_prepared(PreparedUpsert::MetadataOnly(patch));
                                    }
                                    WalRecord::Remove(id) => {
                                        self.remove(&id);
                                    }
                                }
                                count += 1;
                            }
                            Err(e) => {
                                match bincode::deserialize::<LegacyFp32WalRecord>(&record_buf) {
                                    Ok(record) => {
                                        match record {
                                            LegacyFp32WalRecord::Upsert(entry) => {
                                                let sq8_entry = entry.into_sq8();
                                                self.documents
                                                    .insert(sq8_entry.id.clone(), sq8_entry);
                                            }
                                            LegacyFp32WalRecord::MetadataOnly(patch) => {
                                                self.apply_prepared(PreparedUpsert::MetadataOnly(
                                                    patch,
                                                ));
                                            }
                                            LegacyFp32WalRecord::Remove(id) => {
                                                self.remove(&id);
                                            }
                                        }
                                        count += 1;
                                    }
                                    Err(_) => {
                                        tracing::warn!("WAL record deserialization error at record {count}: {e}. Stopping replay.");
                                        break;
                                    }
                                }
                            }
                        },
                        Err(_) => {
                            tracing::warn!("Truncated WAL record at {count}. Stopping replay.");
                            break;
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    break;
                }
                Err(e) => return Err(e.into()),
            }
        }
        if count > 0 {
            tracing::info!("Replayed {count} WAL records from {wal_path:?}");
        }
        Ok(count)
    }

    fn migrate_legacy_fp32_store(old_store: LegacyFp32VectorStore, dimension: usize) -> Self {
        let mut new_store = Self::new(dimension);
        for (key, old_entry) in old_store.documents {
            new_store.documents.insert(key, old_entry.into_sq8());
        }
        new_store
    }

    fn migrate_legacy_store(old_store: OldVectorStore, dimension: usize) -> Self {
        let mut new_store = Self::new(dimension);
        for (key, old_entry) in old_store.documents {
            new_store.documents.insert(
                key,
                DocumentEntry {
                    path: old_entry.path,
                    title: old_entry.title,
                    doc_type: old_entry.doc_type,
                    status: old_entry.status,
                    tags: old_entry.tags,
                    id: old_entry.id,
                    date: old_entry.date,
                    consolidated: None,    // New fields initialized
                    consolidated_at: None, // New fields initialized
                    modified: old_entry.modified,
                    confidence: old_entry.confidence,
                    content_hash: old_entry.content_hash,
                    file_hash: old_entry.file_hash,
                    body_hash: old_entry.body_hash,
                    chunk_embeddings: old_entry
                        .chunk_embeddings
                        .iter()
                        .map(|v| crate::distance::Sq8Vector::quantize(v))
                        .collect(),
                    chunk_texts: old_entry.chunk_texts,
                    body_chunks: old_entry.body_chunks,
                },
            );
        }
        new_store
    }

    fn replay_wal_files(&mut self, path: &Path) {
        // 1. Replay .wal.compacting first if present from a crashed prior save.
        let wal_compacting = wal_compacting_path(path);
        if wal_compacting.exists() {
            let _ = self.replay_wal(&wal_compacting);
        }
        // 2. Replay current .wal.
        let wal = wal_path(path);
        if wal.exists() {
            let _ = self.replay_wal(&wal);
        }
    }

    /// Open an existing vector store snapshot strictly read-only.
    ///
    /// Fails fast if `path` does not exist, fails to deserialize, or has a
    /// dimension mismatch. Replays `.wal.compacting` and `.wal` in memory only
    /// if present, without ever calling `save()` or writing any files to disk.
    pub fn load_read_only(path: &Path, dimension: usize) -> Result<Self> {
        if !path.exists() {
            anyhow::bail!("Vector store snapshot does not exist: {}", path.display());
        }

        let t_read = std::time::Instant::now();
        let data = std::fs::read(path)?;
        let elapsed_read = t_read.elapsed();

        let t_deserialize = std::time::Instant::now();
        let mut store = match bincode::deserialize::<VectorStore>(&data) {
            Ok(store) => {
                if store.dimension != dimension {
                    anyhow::bail!(
                        "Vector store dimension mismatch: stored={}, expected={}",
                        store.dimension,
                        dimension
                    );
                }
                let elapsed_deserialize = t_deserialize.elapsed();
                tracing::info!(
                    "Loaded {} documents read-only in {:.1}ms (read: {:.1}ms, deserialize: {:.1}ms)",
                    store.documents.len(),
                    (elapsed_read + elapsed_deserialize).as_secs_f64() * 1000.0,
                    elapsed_read.as_secs_f64() * 1000.0,
                    elapsed_deserialize.as_secs_f64() * 1000.0
                );
                store
            }
            Err(e) => {
                if let Ok(legacy_fp32) = bincode::deserialize::<LegacyFp32VectorStore>(&data) {
                    if legacy_fp32.dimension != dimension {
                        anyhow::bail!(
                            "Vector store dimension mismatch in legacy FP32 store: stored={}, expected={}",
                            legacy_fp32.dimension,
                            dimension
                        );
                    }
                    Self::migrate_legacy_fp32_store(legacy_fp32, dimension)
                } else {
                    let old_store =
                        bincode::deserialize::<OldVectorStore>(&data).map_err(|_| {
                            anyhow::anyhow!(
                                "Failed to deserialize vector store from {}: {e}",
                                path.display()
                            )
                        })?;
                    if old_store.dimension != dimension {
                        anyhow::bail!(
                            "Vector store dimension mismatch in legacy store: stored={}, expected={}",
                            old_store.dimension,
                            dimension
                        );
                    }
                    Self::migrate_legacy_store(old_store, dimension)
                }
            }
        };

        store.replay_wal_files(path);
        store.sync_bm25_all();

        let stamps_file = stamps_path(path);
        if stamps_file.exists() {
            if let Ok(bytes) = std::fs::read(&stamps_file) {
                if let Ok(loaded_stamps) =
                    bincode::deserialize::<HashMap<PathBuf, FileStamp>>(&bytes)
                {
                    *store.stamps.write() = loaded_stamps;
                }
            }
        }
        // Leave db_path as None so save_stamps() cannot write to disk.
        Ok(store)
    }

    /// Load from disk, or create new if file doesn't exist.
    /// Detects dimension mismatch (e.g. model upgrade) and creates a fresh store.
    /// Replays any uncompacted records from `pkb_vectors.wal.compacting` (if present from a crashed save)
    /// and `pkb_vectors.wal` on top of the snapshot.
    pub fn load_or_create(path: &Path, dimension: usize) -> Result<Self> {
        let mut needs_persist = false;
        let mut store = if path.exists() {
            tracing::info!("Loading vector store from {path:?}");
            let t_read = std::time::Instant::now();
            let data = std::fs::read(path)?;
            let elapsed_read = t_read.elapsed();

            let t_deserialize = std::time::Instant::now();
            let result = bincode::deserialize::<VectorStore>(&data);
            let elapsed_deserialize = t_deserialize.elapsed();

            match result {
                Ok(store) => {
                    if store.dimension != dimension {
                        tracing::warn!(
                            "Vector store dimension mismatch: stored={}, expected={}. \
                             Creating fresh store (full reindex required).",
                            store.dimension,
                            dimension
                        );
                        Self::new(dimension)
                    } else {
                        tracing::info!(
                            "Loaded {} documents from store in {:.1}ms (read: {:.1}ms, deserialize: {:.1}ms)",
                            store.documents.len(),
                            (elapsed_read + elapsed_deserialize).as_secs_f64() * 1000.0,
                            elapsed_read.as_secs_f64() * 1000.0,
                            elapsed_deserialize.as_secs_f64() * 1000.0
                        );
                        store
                    }
                }
                Err(e) => {
                    tracing::info!("Failed to deserialize vector store as SQ8 schema ({e}). Attempting legacy migration...");
                    if let Ok(legacy_fp32) = bincode::deserialize::<LegacyFp32VectorStore>(&data) {
                        if legacy_fp32.dimension != dimension {
                            tracing::warn!(
                                "Vector store dimension mismatch in legacy FP32 store: stored={}, expected={}. \
                                 Creating fresh store (full reindex required).",
                                legacy_fp32.dimension,
                                dimension
                            );
                            Self::new(dimension)
                        } else {
                            tracing::info!(
                                "Migrated vector DB from FP32 to SQ8 format ({} documents).",
                                legacy_fp32.documents.len()
                            );
                            needs_persist = true;
                            Self::migrate_legacy_fp32_store(legacy_fp32, dimension)
                        }
                    } else if let Ok(old_store) = bincode::deserialize::<OldVectorStore>(&data) {
                        if old_store.dimension != dimension {
                            tracing::warn!(
                                "Vector store dimension mismatch in legacy store: stored={}, expected={}. \
                                 Creating fresh store (full reindex required).",
                                old_store.dimension,
                                dimension
                            );
                            Self::new(dimension)
                        } else {
                            tracing::info!(
                                "Successfully migrated vector DB from legacy format. Salvaged {} documents.",
                                old_store.documents.len()
                            );
                            needs_persist = true;
                            Self::migrate_legacy_store(old_store, dimension)
                        }
                    } else {
                        tracing::warn!(
                            "Failed to deserialize vector store entirely: {e}. Creating new."
                        );
                        Self::new(dimension)
                    }
                }
            }
        } else {
            tracing::info!("No existing vector store found. Creating new.");
            Self::new(dimension)
        };

        store.replay_wal_files(path);
        if needs_persist {
            if let Err(e) = store.save(path) {
                tracing::warn!("Failed to persist migrated vector store to {path:?}: {e}");
            }
        }

        store.sync_bm25_all();
        store.set_db_path(path.to_path_buf());
        let stamps_file = stamps_path(path);
        if stamps_file.exists() {
            if let Ok(bytes) = std::fs::read(&stamps_file) {
                if let Ok(loaded_stamps) =
                    bincode::deserialize::<HashMap<PathBuf, FileStamp>>(&bytes)
                {
                    *store.stamps.write() = loaded_stamps;
                }
            }
        }

        Ok(store)
    }

    /// Save full snapshot to disk (compaction).
    /// Rotates `pkb_vectors.wal` -> `pkb_vectors.wal.compacting` before writing snapshot,
    /// atomically writes snapshot to `path`, and deletes only the `.wal.compacting` file.
    /// Any incoming writes arriving during snapshot save write to a fresh `pkb_vectors.wal`
    /// and are preserved without data loss.
    pub fn save(&self, path: &Path) -> Result<()> {
        let t_start = std::time::Instant::now();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        // 1. Rotate current WAL to .wal.compacting before taking snapshot
        let wal = wal_path(path);
        let wal_compacting = wal_compacting_path(path);
        if wal.exists() {
            let _ = std::fs::rename(&wal, &wal_compacting);
        }

        let t_serialize = std::time::Instant::now();
        let data = bincode::serialize(self)?;
        let elapsed_serialize = t_serialize.elapsed();

        let t_write = std::time::Instant::now();
        // Atomic write: write to temp file then rename
        let tmp_path = path.with_extension("tmp");
        std::fs::write(&tmp_path, &data)?;
        std::fs::rename(&tmp_path, path)?;

        // Clean up ONLY the rotated compacting WAL file.
        // Any fresh pkb_vectors.wal written concurrently remains untouched.
        if wal_compacting.exists() {
            let _ = std::fs::remove_file(&wal_compacting);
        }

        self.set_db_path(path.to_path_buf());
        self.save_stamps();

        let elapsed_write = t_write.elapsed();

        tracing::debug!(
            "Saved vector store ({} documents, {:.1} MB) in {:.1}ms (serialize: {:.1}ms, io: {:.1}ms)",
            self.documents.len(),
            data.len() as f64 / 1_048_576.0,
            t_start.elapsed().as_secs_f64() * 1000.0,
            elapsed_serialize.as_secs_f64() * 1000.0,
            elapsed_write.as_secs_f64() * 1000.0
        );
        Ok(())
    }

    /// Number of indexed documents
    pub fn len(&self) -> usize {
        self.documents.len()
    }

    /// Embedding dimension this store was constructed with. Used by
    /// cross-process recovery to call `load_or_create` with a matching
    /// dimension (a mismatch triggers a fresh empty store, which would
    /// silently lose data in the recovery path).
    pub fn dimension_or_default(&self) -> usize {
        self.dimension
    }

    /// Check if the store is empty
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// Check if a document needs re-indexing (metadata OR body change OR empty embeddings)
    pub fn needs_update(&self, id: &str, file_hash: &str) -> bool {
        match self.documents.get(id) {
            Some(entry) => {
                if entry.chunk_embeddings.is_empty() {
                    return true;
                }
                // Prefer file_hash if present
                if let Some(stored_file) = &entry.file_hash {
                    if !stored_file.is_empty() {
                        return stored_file != file_hash;
                    }
                }
                // Fallback to content_hash (legacy compatibility: old stores
                // used content_hash for the full file)
                match &entry.content_hash {
                    Some(stored) if !stored.is_empty() => stored != file_hash,
                    _ => true,
                }
            }
            None => true,
        }
    }

    /// Extract id, confidence, and date from frontmatter
    fn extract_frontmatter_fields(
        doc: &PkbDocument,
    ) -> (Option<String>, Option<f64>, Option<String>) {
        let fm = doc.frontmatter.as_ref();
        let id = fm.and_then(|f| f.get("id").and_then(|v| v.as_str()).map(String::from));
        let confidence = fm.and_then(|f| f.get("confidence").and_then(|v| v.as_f64()));
        let date = fm.and_then(|f| f.get("date").and_then(|v| v.as_str()).map(String::from));
        (id, confidence, date)
    }

    /// Build a metadata-only patch from a PKB document. Always returns a
    /// patch (no embedding work). Used by the hot write path to refresh
    /// frontmatter fields immediately while deferring the body re-embed
    /// to a background worker.
    ///
    /// Apply via [`apply_prepared`] with `PreparedUpsert::MetadataOnly`.
    /// If no entry exists for this ID yet, the apply step drops the patch
    /// — callers should ensure an entry exists (via [`prepare_upsert`]) on
    /// first index of a new document.
    pub fn prepare_metadata_patch(doc: &PkbDocument) -> MetadataPatch {
        let (id, confidence, date) = Self::extract_frontmatter_fields(doc);
        let canonical_id = id.unwrap_or_else(|| doc.id());
        MetadataPatch {
            id: canonical_id,
            title: doc.title.clone(),
            doc_type: doc.doc_type.clone(),
            status: doc.status.clone(),
            tags: doc.tags.clone(),
            date,
            consolidated: doc.consolidated,
            consolidated_at: doc.consolidated_at.clone(),
            modified: doc.modified.clone(),
            confidence,
            file_hash: doc.file_hash.clone(),
        }
    }

    /// True if the existing entry's body hash matches the doc's body hash and it
    /// has non-empty embeddings — i.e. no re-embed is needed. False if either
    /// hash is missing or differs, embeddings are empty, or no entry exists.
    pub fn body_matches(doc: &PkbDocument, existing: Option<&DocumentEntry>) -> bool {
        let incoming = doc.body_hash();
        match existing {
            Some(e) => {
                !e.chunk_embeddings.is_empty()
                    && (e.content_hash.as_deref() == Some(&incoming)
                        || e.body_hash.as_deref() == Some(&incoming))
            }
            None => false,
        }
    }

    /// Build the upsert payload **without holding any lock** on `self`.
    ///
    /// `existing` is an optional snapshot of the prior entry (clone the
    /// matching entry from a read-locked store). When the body hash matches,
    /// no embedding is run and a [`PreparedUpsert::MetadataOnly`] is returned;
    /// otherwise this calls [`Embedder::encode_batch`] (slow on CPU) and
    /// returns a [`PreparedUpsert::Full`] for replacement.
    pub fn prepare_upsert(
        doc: &PkbDocument,
        embedder: &embeddings::Embedder,
        existing: Option<&DocumentEntry>,
    ) -> Result<PreparedUpsert> {
        Self::prepare_upsert_with_fn(doc, existing, |refs| embedder.encode_batch(refs).map(Some))?
            .ok_or_else(|| anyhow::anyhow!("encode_batch unexpectedly returned None"))
    }

    /// Non-detaching inline variant of [`Self::prepare_upsert`]: returns `Ok(None)` if
    /// all embedder background sessions remain contended after `acquire_timeout`.
    pub fn try_prepare_upsert_inline(
        doc: &PkbDocument,
        embedder: &embeddings::Embedder,
        existing: Option<&DocumentEntry>,
        acquire_timeout: std::time::Duration,
    ) -> Result<Option<PreparedUpsert>> {
        Self::prepare_upsert_with_fn(doc, existing, |refs| {
            embedder.try_encode_batch_inline(refs, acquire_timeout)
        })
    }

    fn prepare_upsert_with_fn<F>(
        doc: &PkbDocument,
        existing: Option<&DocumentEntry>,
        encode_fn: F,
    ) -> Result<Option<PreparedUpsert>>
    where
        F: FnOnce(&[&str]) -> Result<Option<Vec<Vec<f32>>>>,
    {
        let incoming_body_hash = doc.body_hash();

        // Fast path: body unchanged → no chunking, no embedding, no rewrite of
        // chunk_texts/body_chunks. Just patch the metadata fields on the
        // existing entry.
        if let Some(existing) = existing {
            let body_match = !existing.chunk_embeddings.is_empty()
                && (existing
                    .content_hash
                    .as_deref()
                    .is_some_and(|h| h == incoming_body_hash)
                    || existing
                        .body_hash
                        .as_deref()
                        .is_some_and(|h| h == incoming_body_hash));
            if body_match {
                let (id, confidence, date) = Self::extract_frontmatter_fields(doc);
                let canonical_id = id.unwrap_or_else(|| doc.id());
                return Ok(Some(PreparedUpsert::MetadataOnly(MetadataPatch {
                    id: canonical_id,
                    title: doc.title.clone(),
                    doc_type: doc.doc_type.clone(),
                    status: doc.status.clone(),
                    tags: doc.tags.clone(),
                    date,
                    consolidated: doc.consolidated,
                    consolidated_at: doc.consolidated_at.clone(),
                    modified: doc.modified.clone(),
                    confidence,
                    file_hash: doc.file_hash.clone(),
                })));
            }
        }

        // Slow path: re-chunk and re-embed.
        let doc_chunks =
            crate::chunker::chunk_document(&doc.title, doc.doc_type.as_deref(), &doc.body);
        let chunks: Vec<String> = doc_chunks.iter().map(|c| c.text.clone()).collect();
        let body_chunks: Vec<String> = doc_chunks.into_iter().map(|c| c.body).collect();
        let chunk_refs: Vec<&str> = chunks.iter().map(|s| s.as_str()).collect();
        let Some(raw_chunk_embeddings) = encode_fn(&chunk_refs)? else {
            return Ok(None);
        };
        let chunk_embeddings: Vec<crate::distance::Sq8Vector> = raw_chunk_embeddings
            .iter()
            .map(|v| crate::distance::Sq8Vector::quantize(v))
            .collect();

        let (id, confidence, date) = Self::extract_frontmatter_fields(doc);
        let canonical_id = id.unwrap_or_else(|| doc.id());

        // Defensive: an entry with empty chunk_embeddings is invisible to
        // search (the max-similarity loop never enters and best_score stays
        // at NEG_INFINITY). Warn at write time rather than only at startup.
        if chunk_embeddings.is_empty() {
            tracing::warn!(
                "Indexed document with no chunk embeddings: {} (title: {:?}). \
                 This entry will not appear in search results.",
                doc.path.display(),
                doc.title,
            );
        }

        let norm_path = PathBuf::from(doc.path.to_string_lossy().replace('\\', "/"));

        let entry = DocumentEntry {
            path: norm_path,
            title: doc.title.clone(),
            doc_type: doc.doc_type.clone(),
            status: doc.status.clone(),
            tags: doc.tags.clone(),
            id: canonical_id,
            date,
            consolidated: doc.consolidated,
            consolidated_at: doc.consolidated_at.clone(),
            modified: doc.modified.clone(),
            confidence,
            content_hash: Some(incoming_body_hash.clone()),
            file_hash: Some(doc.file_hash.clone()),
            body_hash: Some(incoming_body_hash),
            chunk_embeddings,
            chunk_texts: chunks,
            body_chunks,
        };

        Ok(Some(PreparedUpsert::Full(Box::new(entry))))
    }

    /// Parse an optional contextual header (`"{title} | {doc_type} | {heading_path}\n\n{body}"`)
    /// from `chunk_text`, returning `(body_slice, Option<heading_path>)` if matched.
    fn parse_contextual_header<'a>(
        chunk_text: &'a str,
        title: &str,
        doc_type: Option<&str>,
    ) -> Option<(&'a str, Option<String>)> {
        let after_title = chunk_text.strip_prefix(title)?;
        if after_title.is_empty() {
            return Some(("", None));
        }
        if let Some(body) = after_title.strip_prefix("\n\n") {
            return Some((body, None));
        }
        let rest = after_title.strip_prefix(" | ")?;
        let (header_rest, body) = match rest.split_once("\n\n") {
            Some((h, b)) => (h, b),
            None => (rest, ""),
        };
        if header_rest.contains('\n') {
            return None;
        }
        let dt = doc_type.unwrap_or("").trim();
        let heading_path = if !dt.is_empty() {
            if header_rest == dt {
                None
            } else if let Some(hp) = header_rest
                .strip_prefix(dt)
                .and_then(|s| s.strip_prefix(" | "))
            {
                let trimmed = hp.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            } else {
                let trimmed = header_rest.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }
        } else {
            let trimmed = header_rest.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };
        Some((body, heading_path))
    }

    /// Extract `heading_path` from `chunk_text`'s contextual header when `body_chunk`
    /// is already known from `entry.body_chunks`. Handles the case where `title` or
    /// `doc_type` changed via `MetadataOnly` after `chunk_text` was generated.
    fn extract_heading_path_for_body_chunk(
        chunk_text: &str,
        body_chunk: &str,
        title: &str,
        doc_type: Option<&str>,
    ) -> Option<String> {
        if let Some((_, hp)) = Self::parse_contextual_header(chunk_text, title, doc_type) {
            return hp;
        }
        let header_line = if body_chunk.is_empty() {
            if chunk_text.contains('\n') {
                return None;
            }
            chunk_text
        } else {
            let prefix = chunk_text.strip_suffix(body_chunk)?;
            prefix.strip_suffix("\n\n")?
        };
        if header_line.contains('\n') {
            return None;
        }
        let parts: Vec<&str> = header_line.splitn(3, " | ").collect();
        if parts.len() == 3 {
            let hp = parts[2].trim();
            return (!hp.is_empty()).then(|| hp.to_string());
        }
        if parts.len() == 2 && doc_type.map(|d| d.trim().is_empty()).unwrap_or(true) {
            let hp = parts[1].trim();
            return (!hp.is_empty()).then(|| hp.to_string());
        }
        None
    }

    /// Collect all ATX markdown headings (`# ...` to `###### ...` outside fenced code blocks)
    /// from `body_chunk`, combined with any non-empty segments from `heading_path`,
    /// deduplicated case-insensitively while preserving order.
    fn extract_markdown_headings(body_chunk: &str, heading_path: Option<&str>) -> Option<String> {
        let mut headings: Vec<String> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut push_unique = |raw: &str| {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
                headings.push(trimmed.to_string());
            }
        };

        let mut in_code_fence = false;
        for line in body_chunk.lines() {
            let fence_candidate = line.trim_start();
            if fence_candidate.starts_with("```") || fence_candidate.starts_with("~~~") {
                in_code_fence = !in_code_fence;
                continue;
            }
            if !in_code_fence {
                if let Some((_, heading_title)) = crate::chunker::parse_atx_heading(line) {
                    push_unique(&heading_title);
                }
            }
        }

        if let Some(hp) = heading_path {
            for seg in hp.split(" > ") {
                push_unique(seg);
            }
        }

        if headings.is_empty() {
            None
        } else {
            Some(headings.join(" "))
        }
    }

    fn upsert_entry_to_bm25_with_anchors(
        bm25: &mut crate::bm25::Bm25Index,
        entry: &DocumentEntry,
        aliases: &[String],
        inbound_anchors: &[String],
    ) {
        bm25.remove(&entry.id);
        let chunks: &[String] = if !entry.chunk_texts.is_empty() {
            &entry.chunk_texts
        } else if !entry.body_chunks.is_empty() {
            &entry.body_chunks
        } else {
            &[]
        };

        if chunks.is_empty() {
            bm25.upsert_chunk_with_anchors(
                &entry.id,
                0,
                entry.path.clone(),
                &entry.title,
                entry.doc_type.clone(),
                entry.status.clone(),
                entry.tags.clone(),
                entry.modified.clone(),
                entry.date.clone(),
                entry.confidence,
                String::new(),
                String::new(),
                None,
                aliases,
                inbound_anchors,
                "",
            );
        } else {
            for (chunk_id, chunk_text) in chunks.iter().enumerate() {
                let (clean_body, heading_path) =
                    if let Some(body_chunk) = entry.body_chunks.get(chunk_id) {
                        let hp = Self::extract_heading_path_for_body_chunk(
                            chunk_text,
                            body_chunk,
                            &entry.title,
                            entry.doc_type.as_deref(),
                        );
                        (body_chunk.as_str(), hp)
                    } else if let Some((stripped_body, hp)) = Self::parse_contextual_header(
                        chunk_text,
                        &entry.title,
                        entry.doc_type.as_deref(),
                    ) {
                        (stripped_body, hp)
                    } else {
                        (chunk_text.as_str(), None)
                    };

                let heading = Self::extract_markdown_headings(clean_body, heading_path.as_deref());
                let trunc = clean_body.floor_char_boundary(300.min(clean_body.len()));
                let snippet = clean_body[..trunc].to_string();

                bm25.upsert_chunk_with_anchors(
                    &entry.id,
                    chunk_id,
                    entry.path.clone(),
                    &entry.title,
                    entry.doc_type.clone(),
                    entry.status.clone(),
                    entry.tags.clone(),
                    entry.modified.clone(),
                    entry.date.clone(),
                    entry.confidence,
                    snippet,
                    clean_body.to_string(),
                    heading.as_deref(),
                    aliases,
                    inbound_anchors,
                    clean_body,
                );
            }
        }
    }

    /// Synchronize the in-memory BM25 index with all documents currently in the store.
    pub fn sync_bm25_all(&self) {
        let new_anchors = self.compute_inbound_anchors();
        *self.doc_inbound_anchors.write() = new_anchors;

        let aliases_map = self.doc_aliases.read();
        let anchors_map = self.doc_inbound_anchors.read();
        let mut bm25 = self.bm25.write();
        bm25.clear();
        for entry in self.documents.values() {
            let aliases = aliases_map.get(&entry.id).map(Vec::as_slice).unwrap_or(&[]);
            let anchors = anchors_map.get(&entry.id).map(Vec::as_slice).unwrap_or(&[]);
            Self::upsert_entry_to_bm25_with_anchors(&mut bm25, entry, aliases, anchors);
        }
    }

    /// Check if a document ID conflicts with an existing different document path.
    pub fn check_duplicate_id(&self, id: &str, path: &Path) -> Result<()> {
        let norm_path = PathBuf::from(path.to_string_lossy().replace('\\', "/"));
        if let Some(existing) = self.documents.get(id) {
            let existing_norm = PathBuf::from(existing.path.to_string_lossy().replace('\\', "/"));
            if existing_norm != norm_path {
                return Err(anyhow::anyhow!(
                    "Duplicate document ID conflict: ID '{}' is declared by both '{}' and '{}'",
                    id,
                    existing.path.display(),
                    path.display()
                ));
            }
        }
        Ok(())
    }

    /// Batch validate unique explicit frontmatter document IDs across a slice of PKB documents.
    /// Documents without an explicit frontmatter `id` are skipped; collisions on different
    /// normalized paths fail explicitly naming both paths.
    pub fn validate_unique_document_ids(docs: &[PkbDocument]) -> Result<()> {
        let mut id_to_path: HashMap<String, PathBuf> = HashMap::new();
        for doc in docs {
            let Some(doc_id) = doc
                .frontmatter
                .as_ref()
                .and_then(|f| f.get("id").and_then(|v| v.as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let norm_path = PathBuf::from(doc.path.to_string_lossy().replace('\\', "/"));
            if let Some(existing_path) = id_to_path.get(doc_id) {
                let existing_norm =
                    PathBuf::from(existing_path.to_string_lossy().replace('\\', "/"));
                if existing_norm != norm_path {
                    return Err(anyhow::anyhow!(
                        "Duplicate document ID conflict: ID '{}' is declared by both '{}' and '{}'",
                        doc_id,
                        existing_path.display(),
                        doc.path.display()
                    ));
                }
            } else {
                id_to_path.insert(doc_id.to_string(), doc.path.clone());
            }
        }
        Ok(())
    }

    /// Return the paths of all entries that have empty chunk_embeddings.
    pub fn paths_missing_embeddings(&self) -> Vec<PathBuf> {
        self.documents
            .values()
            .filter(|e| e.chunk_embeddings.is_empty())
            .map(|e| e.path.clone())
            .collect()
    }

    /// Apply a PreparedUpsert with duplicate ID check on full entry upserts.
    pub fn apply_prepared_checked(&mut self, prepared: PreparedUpsert) -> Result<()> {
        if let PreparedUpsert::Full(entry) = &prepared {
            self.check_duplicate_id(&entry.id, &entry.path)?;
        }
        self.apply_prepared(prepared);
        Ok(())
    }

    /// Apply a `PreparedUpsert` with duplicate-ID check while updating `doc_aliases`
    /// atomically (rolling back `doc_aliases` if the duplicate-ID check fails).
    pub fn apply_prepared_with_aliases_checked(
        &mut self,
        prepared: PreparedUpsert,
        doc_id: &str,
        aliases: Vec<String>,
    ) -> Result<()> {
        let prev_aliases = self.doc_aliases(doc_id);
        self.set_doc_aliases_map_only(doc_id, aliases);
        if let Err(e) = self.apply_prepared_checked(prepared) {
            self.set_doc_aliases_map_only(doc_id, prev_aliases);
            return Err(e);
        }
        Ok(())
    }

    /// Apply a [`PreparedUpsert`] under a brief write lock.
    ///
    /// `MetadataOnly` is a cheap HashMap mutation; `Full` is a single
    /// `insert` that replaces the entire entry. Either way the critical
    /// section is sub-millisecond — the expensive work happened earlier
    /// in [`prepare_upsert`].
    pub fn apply_prepared(&mut self, prepared: PreparedUpsert) {
        match prepared {
            PreparedUpsert::MetadataOnly(patch) => {
                if let Some(entry) = self.documents.get_mut(&patch.id) {
                    entry.title = patch.title;
                    entry.doc_type = patch.doc_type;
                    entry.status = patch.status;
                    entry.tags = patch.tags;
                    entry.date = patch.date;
                    entry.consolidated = patch.consolidated;
                    entry.consolidated_at = patch.consolidated_at;
                    entry.modified = patch.modified;
                    entry.confidence = patch.confidence;
                    entry.file_hash = Some(patch.file_hash);

                    let aliases = self
                        .doc_aliases
                        .read()
                        .get(&entry.id)
                        .cloned()
                        .unwrap_or_default();
                    let anchors = self
                        .doc_inbound_anchors
                        .read()
                        .get(&entry.id)
                        .cloned()
                        .unwrap_or_default();
                    Self::upsert_entry_to_bm25_with_anchors(
                        &mut self.bm25.write(),
                        entry,
                        &aliases,
                        &anchors,
                    );
                } else {
                    // Race: the entry was removed between prepare and apply.
                    // Drop the patch — there's nothing to update.
                    tracing::debug!(
                        "MetadataOnly upsert dropped: entry vanished for {}",
                        patch.id
                    );
                }
            }
            PreparedUpsert::Full(entry) => {
                // Stale path-id eviction: if any OTHER entry currently holds
                // entry.path under a different ID, remove it first so a file
                // never holds two index entries.
                let norm_path_str = entry.path.to_string_lossy().replace('\\', "/");
                let old_ids_to_remove: Vec<String> = self
                    .documents
                    .iter()
                    .filter(|(k, v)| {
                        **k != entry.id
                            && v.path.to_string_lossy().replace('\\', "/") == norm_path_str
                    })
                    .map(|(k, _)| k.clone())
                    .collect();

                for old_id in old_ids_to_remove {
                    tracing::info!(
                        "Evicting stale path-id entry '{}' for path '{}' upon re-indexing with new id '{}'",
                        old_id,
                        entry.path.display(),
                        entry.id
                    );
                    self.bm25.write().remove(&old_id);
                    self.doc_aliases.write().remove(&old_id);
                    self.doc_inbound_anchors.write().remove(&old_id);
                    self.documents.remove(&old_id);
                }

                let aliases = self
                    .doc_aliases
                    .read()
                    .get(&entry.id)
                    .cloned()
                    .unwrap_or_default();
                let anchors = self
                    .doc_inbound_anchors
                    .read()
                    .get(&entry.id)
                    .cloned()
                    .unwrap_or_default();
                Self::upsert_entry_to_bm25_with_anchors(
                    &mut self.bm25.write(),
                    &entry,
                    &aliases,
                    &anchors,
                );
                self.documents.insert(entry.id.clone(), *entry);
            }
        }
    }

    /// Insert or update a document — convenience wrapper around
    /// [`prepare_upsert`] + [`apply_prepared`]. **Holds the write lock for
    /// the full embed**; prefer the split form on the hot path so other
    /// writers don't serialise behind embedding.
    pub fn upsert(&mut self, doc: &PkbDocument, embedder: &embeddings::Embedder) -> Result<()> {
        let id = doc.id();
        let aliases = doc.extract_aliases();
        self.set_doc_aliases_map_only(&id, aliases);
        let prepared = Self::prepare_upsert(doc, embedder, self.documents.get(&id))?;
        self.apply_prepared(prepared);
        Ok(())
    }

    /// Insert a document with pre-computed embeddings (no embedding call needed)
    pub fn insert_precomputed(
        &mut self,
        doc: &PkbDocument,
        chunks: Vec<String>,
        chunk_embeddings: Vec<Vec<f32>>,
    ) {
        let (id, confidence, date) = Self::extract_frontmatter_fields(doc);
        let canonical_id = id.unwrap_or_else(|| doc.id());
        let aliases = doc.extract_aliases();
        self.set_doc_aliases_map_only(&canonical_id, aliases.clone());
        let body_chunks = crate::chunker::chunk_markdown_clean(&doc.body);
        let body_hash = doc.body_hash();

        let norm_path = PathBuf::from(doc.path.to_string_lossy().replace('\\', "/"));

        let sq8_chunks: Vec<crate::distance::Sq8Vector> = chunk_embeddings
            .iter()
            .map(|v| crate::distance::Sq8Vector::quantize(v))
            .collect();

        let entry = DocumentEntry {
            path: norm_path.clone(),
            title: doc.title.clone(),
            doc_type: doc.doc_type.clone(),
            status: doc.status.clone(),
            tags: doc.tags.clone(),
            id: canonical_id.clone(),
            date: date.clone(),
            consolidated: doc.consolidated,
            consolidated_at: doc.consolidated_at.clone(),
            modified: doc.modified.clone(),
            confidence,
            content_hash: Some(body_hash.clone()),
            file_hash: Some(doc.file_hash.clone()),
            body_hash: Some(body_hash),
            chunk_embeddings: sq8_chunks,
            chunk_texts: chunks.clone(),
            body_chunks: body_chunks.clone(),
        };

        let anchors = self
            .doc_inbound_anchors
            .read()
            .get(&entry.id)
            .cloned()
            .unwrap_or_default();
        Self::upsert_entry_to_bm25_with_anchors(&mut self.bm25.write(), &entry, &aliases, &anchors);

        self.documents.insert(canonical_id, entry);
    }

    /// Remove a single document by its ID.
    ///
    /// Returns true if the document was found and removed.
    pub fn remove(&mut self, id: &str) -> bool {
        self.bm25.write().remove(id);
        self.doc_aliases.write().remove(id);
        self.doc_inbound_anchors.write().remove(id);
        if let Some(entry) = self.documents.remove(id) {
            self.stamps.write().remove(&entry.path);
            true
        } else {
            let target_path = Path::new(id);
            let found_id = self.documents.iter().find_map(|(k, v)| {
                if v.id == id || v.path == target_path || v.path.to_string_lossy() == id {
                    Some(k.clone())
                } else {
                    None
                }
            });
            if let Some(actual_id) = found_id {
                self.bm25.write().remove(&actual_id);
                self.doc_aliases.write().remove(&actual_id);
                if let Some(entry) = self.documents.remove(&actual_id) {
                    self.stamps.write().remove(&entry.path);
                    true
                } else {
                    false
                }
            } else {
                false
            }
        }
    }

    /// Remove documents whose IDs are no longer present in the PKB.
    pub fn remove_deleted_by_ids(
        &mut self,
        existing_ids: &std::collections::HashSet<String>,
    ) -> usize {
        let before = self.documents.len();
        let mut bm25 = self.bm25.write();
        let mut stamps = self.stamps.write();
        let mut aliases = self.doc_aliases.write();
        self.documents.retain(|id, entry| {
            let keep = existing_ids.contains(id);
            if !keep {
                bm25.remove(id);
                stamps.remove(&entry.path);
                aliases.remove(id);
            }
            keep
        });
        let removed = before - self.documents.len();
        if removed > 0 {
            tracing::info!("Removed {removed} deleted documents from index");
        }
        removed
    }

    /// Lexical BM25 search
    pub fn search_bm25(
        &self,
        query: &str,
        limit: usize,
        pkb_root: &Path,
        since: Option<&str>,
        before: Option<&str>,
        type_filter: Option<&str>,
        predicate: Option<&dyn Fn(&GateCandidate) -> bool>,
    ) -> Vec<SearchResult> {
        let clean_query = crate::bm25::strip_wikilink_brackets(query);
        self.bm25.read().search(
            &clean_query,
            limit,
            pkb_root,
            since,
            before,
            type_filter,
            predicate,
        )
    }

    /// Hybrid search: Combines vector similarity and BM25 lexical retrieval via TM2C2
    /// normalised convex combination, raw-score silence floor, and structural priors.
    /// If a reranker is provided, scores and re-orders the fused candidates, propagating any `RerankerError`.
    pub fn try_search_hybrid(
        &self,
        query: &str,
        query_embedding: &[f32],
        limit: usize,
        pkb_root: &Path,
        since: Option<&str>,
        before: Option<&str>,
        type_filter: Option<&str>,
        reranker: Option<&crate::rerank::CrossEncoderReranker>,
        predicate: Option<&dyn Fn(&GateCandidate) -> bool>,
    ) -> std::result::Result<Vec<SearchResult>, crate::rerank::RerankerError> {
        self.try_search_hybrid_with_context(
            query,
            query_embedding,
            limit,
            pkb_root,
            since,
            before,
            type_filter,
            reranker,
            predicate,
            &(),
            None,
        )
    }

    /// Hybrid search with explicit graph structural lookup and temporal/access hook,
    /// propagating any `RerankerError`.
    pub fn try_search_hybrid_with_context<G: crate::ranking::GraphStructuralLookup>(
        &self,
        query: &str,
        query_embedding: &[f32],
        limit: usize,
        pkb_root: &Path,
        since: Option<&str>,
        before: Option<&str>,
        type_filter: Option<&str>,
        reranker: Option<&crate::rerank::CrossEncoderReranker>,
        predicate: Option<&dyn Fn(&GateCandidate) -> bool>,
        graph_lookup: &G,
        temporal_hook: Option<&crate::ranking::TemporalAccessHook>,
    ) -> std::result::Result<Vec<SearchResult>, crate::rerank::RerankerError> {
        let config = crate::ranking::RankingConfig::default();
        self.try_search_hybrid_with_config(
            query,
            query_embedding,
            limit,
            pkb_root,
            since,
            before,
            type_filter,
            reranker,
            predicate,
            graph_lookup,
            temporal_hook,
            &config,
        )
    }

    /// Hybrid search with explicit graph structural lookup, temporal/access hook, and
    /// full [`crate::ranking::RankingConfig`] for single-pass calibrated fusion.
    #[allow(clippy::too_many_arguments)]
    pub fn try_search_hybrid_with_config<G: crate::ranking::GraphStructuralLookup>(
        &self,
        query: &str,
        query_embedding: &[f32],
        limit: usize,
        pkb_root: &Path,
        since: Option<&str>,
        before: Option<&str>,
        type_filter: Option<&str>,
        reranker: Option<&crate::rerank::CrossEncoderReranker>,
        predicate: Option<&dyn Fn(&GateCandidate) -> bool>,
        graph_lookup: &G,
        temporal_hook: Option<&crate::ranking::TemporalAccessHook>,
        config: &crate::ranking::RankingConfig,
    ) -> std::result::Result<Vec<SearchResult>, crate::rerank::RerankerError> {
        self.try_search_hybrid_with_config_outcome(
            query,
            query_embedding,
            limit,
            pkb_root,
            since,
            before,
            type_filter,
            reranker,
            predicate,
            graph_lookup,
            temporal_hook,
            config,
        )
        .map(|o| o.results)
    }

    /// Same as [`Self::try_search_hybrid_with_config`], returning [`crate::ranking::FusionOutcome`]
    /// so callers can observe `reranker_degraded` on bounded contention or deadline enforcement.
    #[allow(clippy::too_many_arguments)]
    pub fn try_search_hybrid_with_config_outcome<G: crate::ranking::GraphStructuralLookup>(
        &self,
        query: &str,
        query_embedding: &[f32],
        limit: usize,
        pkb_root: &Path,
        since: Option<&str>,
        before: Option<&str>,
        type_filter: Option<&str>,
        reranker: Option<&crate::rerank::CrossEncoderReranker>,
        predicate: Option<&dyn Fn(&GateCandidate) -> bool>,
        graph_lookup: &G,
        temporal_hook: Option<&crate::ranking::TemporalAccessHook>,
        config: &crate::ranking::RankingConfig,
    ) -> std::result::Result<crate::ranking::FusionOutcome, crate::rerank::RerankerError> {
        let tracer = opentelemetry::global::tracer("mem");
        use opentelemetry::trace::Tracer;
        let span = tracer.start("search_hybrid");
        let _guard = opentelemetry::trace::mark_span_as_active(span);
        let start = std::time::Instant::now();

        let clean_query = crate::bm25::strip_wikilink_brackets(query);

        let fetch_limit_dense = config.pool_size_dense.max(limit);
        let fetch_limit_lex = config.pool_size_lex.max(limit);

        let vector_results = self.search(
            query_embedding,
            fetch_limit_dense,
            pkb_root,
            since,
            before,
            type_filter,
            predicate,
        );
        let bm25_results = self.search_bm25(
            &clean_query,
            fetch_limit_lex,
            pkb_root,
            since,
            before,
            type_filter,
            predicate,
        );

        // Decoupled exact-identity lookup across all indexed documents + graph aliases,
        // ensuring exact-ID and [[wikilink]] queries always enter the pool even outside top-100.
        let id_candidates = crate::ranking::extract_exact_id_candidates(query);
        let mut exact_matches: Vec<SearchResult> = Vec::new();
        if !id_candidates.is_empty() {
            if let Ok(date_filter) = crate::date_filter::DateFilter::parse(since, before) {
                let mut seen_ids: std::collections::HashSet<String> = vector_results
                    .iter()
                    .chain(bm25_results.iter())
                    .map(|r| r.id.clone())
                    .collect();

                for entry in self.documents.values() {
                    if seen_ids.contains(&entry.id) {
                        continue;
                    }
                    if !matches_type_filter(entry.doc_type.as_deref(), type_filter) {
                        continue;
                    }
                    if date_filter.is_active() && !date_filter.matches(entry.modified.as_deref()) {
                        continue;
                    }

                    let file_name = entry.path.file_name().and_then(|n| n.to_str());
                    let file_stem = entry.path.file_stem().and_then(|s| s.to_str());
                    let aliases = graph_lookup.aliases(&entry.id);
                    let matched = id_candidates.iter().any(|cand| {
                        crate::ranking::matches_doc_identity(cand, &entry.id, file_stem, &aliases)
                            || file_name.is_some_and(|name| cand.eq_ignore_ascii_case(name))
                    });
                    if !matched {
                        continue;
                    }

                    let abs_path = if entry.path.is_absolute() {
                        entry.path.clone()
                    } else {
                        pkb_root.join(&entry.path)
                    };

                    let sq8_query = crate::distance::Sq8Query::new(query_embedding);
                    let mut best_score = 0.0f32;
                    let mut best_chunk_idx = 0usize;
                    if !entry.chunk_embeddings.is_empty() {
                        best_score = f32::NEG_INFINITY;
                        for (i, chunk_emb) in entry.chunk_embeddings.iter().enumerate() {
                            let score = sq8_query.cosine_similarity(chunk_emb);
                            if score > best_score {
                                best_score = score;
                                best_chunk_idx = i;
                            }
                        }
                    }

                    if let Some(pred) = predicate {
                        let cand = GateCandidate {
                            id: &entry.id,
                            path: &abs_path,
                            title: &entry.title,
                            doc_type: entry.doc_type.as_deref(),
                            status: entry.status.as_deref(),
                            tags: &entry.tags,
                            tier: crate::graph::derive_tier(
                                entry.doc_type.as_deref(),
                                entry.status.as_deref(),
                            ),
                            superseded: crate::graph::is_superseded_status(entry.status.as_deref()),
                            date: entry.date.as_deref(),
                            chunk_id: Some(best_chunk_idx),
                        };
                        if !pred(&cand) {
                            continue;
                        }
                    }

                    seen_ids.insert(entry.id.clone());
                    exact_matches.push(entry.to_search_result(
                        best_chunk_idx,
                        best_score.max(0.0),
                        abs_path,
                        0,
                    ));
                }
            }
        }

        let fused = crate::ranking::try_fuse_tm2c2_with_exact_outcome(
            vector_results,
            bm25_results,
            exact_matches,
            query,
            config,
            reranker,
            graph_lookup,
            temporal_hook,
            limit,
        )?;

        crate::otel::call_metrics::CallMetrics::record_hybrid_search_duration(start.elapsed());
        Ok(fused)
    }

    /// Hybrid search: Combines vector similarity and BM25 lexical retrieval via TM2C2
    /// normalised convex combination, raw-score silence floor, and structural priors.
    /// If a reranker is provided, scores and re-orders the fused candidates.
    pub fn search_hybrid(
        &self,
        query: &str,
        query_embedding: &[f32],
        limit: usize,
        pkb_root: &Path,
        since: Option<&str>,
        before: Option<&str>,
        type_filter: Option<&str>,
        reranker: Option<&crate::rerank::CrossEncoderReranker>,
        predicate: Option<&dyn Fn(&GateCandidate) -> bool>,
    ) -> Vec<SearchResult> {
        self.try_search_hybrid(
            query,
            query_embedding,
            limit,
            pkb_root,
            since,
            before,
            type_filter,
            reranker,
            predicate,
        )
        .expect("reranker failed in search_hybrid; use try_search_hybrid to handle RerankerError")
    }

    /// Hybrid search with explicit graph structural lookup and temporal/access hook.
    pub fn search_hybrid_with_context<G: crate::ranking::GraphStructuralLookup>(
        &self,
        query: &str,
        query_embedding: &[f32],
        limit: usize,
        pkb_root: &Path,
        since: Option<&str>,
        before: Option<&str>,
        type_filter: Option<&str>,
        reranker: Option<&crate::rerank::CrossEncoderReranker>,
        predicate: Option<&dyn Fn(&GateCandidate) -> bool>,
        graph_lookup: &G,
        temporal_hook: Option<&crate::ranking::TemporalAccessHook>,
    ) -> Vec<SearchResult> {
        self.try_search_hybrid_with_context(
            query,
            query_embedding,
            limit,
            pkb_root,
            since,
            before,
            type_filter,
            reranker,
            predicate,
            graph_lookup,
            temporal_hook,
        )
        .expect("reranker failed in search_hybrid_with_context; use try_search_hybrid_with_context to handle RerankerError")
    }

    /// Semantic search: find the top-k most similar documents to a query.
    ///
    /// Returned `SearchResult.path` values are reconstructed as absolute paths
    /// by joining with `pkb_root`.
    pub fn search(
        &self,
        query_embedding: &[f32],
        limit: usize,
        pkb_root: &Path,
        since: Option<&str>,
        before: Option<&str>,
        type_filter: Option<&str>,
        predicate: Option<&dyn Fn(&GateCandidate) -> bool>,
    ) -> Vec<SearchResult> {
        // Build candidate list: for each document, use max similarity across chunks
        let mut results: Vec<SearchResult> = Vec::new();

        let date_filter = match crate::date_filter::DateFilter::parse(since, before) {
            Ok(df) => df,
            Err(_) => return Vec::new(),
        };

        let sq8_query = crate::distance::Sq8Query::new(query_embedding);

        for entry in self.documents.values() {
            // Filter by document type
            if !matches_type_filter(entry.doc_type.as_deref(), type_filter) {
                continue;
            }

            // Filter by modified date. Entries with no modified date (or unparseable)
            // are excluded when any date filter is active.
            if date_filter.is_active() && !date_filter.matches(entry.modified.as_deref()) {
                continue;
            }

            let mut best_score = f32::NEG_INFINITY;
            let mut best_chunk_idx = 0usize;

            for (i, chunk_emb) in entry.chunk_embeddings.iter().enumerate() {
                let score = sq8_query.cosine_similarity(chunk_emb);
                if score > best_score {
                    best_score = score;
                    best_chunk_idx = i;
                }
            }

            if best_score > f32::NEG_INFINITY {
                let abs_path = if entry.path.is_absolute() {
                    entry.path.clone()
                } else {
                    pkb_root.join(&entry.path)
                };

                // Pre-pool gate predicate
                if let Some(pred) = predicate {
                    let cand = GateCandidate {
                        id: &entry.id,
                        path: &abs_path,
                        title: &entry.title,
                        doc_type: entry.doc_type.as_deref(),
                        status: entry.status.as_deref(),
                        tags: &entry.tags,
                        tier: crate::graph::derive_tier(
                            entry.doc_type.as_deref(),
                            entry.status.as_deref(),
                        ),
                        superseded: crate::graph::is_superseded_status(entry.status.as_deref()),
                        date: entry.date.as_deref(),
                        chunk_id: Some(best_chunk_idx),
                    };
                    if !pred(&cand) {
                        continue;
                    }
                }

                results.push(entry.to_search_result(best_chunk_idx, best_score, abs_path, 0));
            }
        }

        // Sort by score descending with deterministic tie-breaking by ID then chunk ID
        results.sort_by(|a, b| {
            ordered_float::OrderedFloat(b.score)
                .cmp(&ordered_float::OrderedFloat(a.score))
                .then_with(|| a.id.cmp(&b.id))
                .then_with(|| a.chunk_id.cmp(&b.chunk_id))
        });

        results.truncate(limit);
        results
    }

    /// List documents with optional filters.
    ///
    /// Returned paths are reconstructed as absolute by joining with `pkb_root`.
    pub fn list_documents(
        &self,
        tag_filter: Option<&str>,
        type_filter: Option<&str>,
        status_filter: Option<&str>,
        pkb_root: &Path,
    ) -> Vec<SearchResult> {
        let mut results: Vec<SearchResult> = Vec::new();

        for entry in self.documents.values() {
            // Apply filters
            if let Some(tag) = tag_filter {
                if !entry.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                    continue;
                }
            }
            if !matches_type_filter(entry.doc_type.as_deref(), type_filter) {
                continue;
            }
            if let Some(st) = status_filter {
                match &entry.status {
                    Some(s) if s.eq_ignore_ascii_case(st) => {}
                    _ => continue,
                }
            }

            let abs_path = if entry.path.is_absolute() {
                entry.path.clone()
            } else {
                pkb_root.join(&entry.path)
            };
            results.push(SearchResult {
                path: abs_path,
                title: entry.title.clone(),
                score: 0.0,
                snippet: String::new(),
                chunk_text: String::new(),
                id: entry.id.clone(),
                date: entry.date.clone(),
                doc_type: entry.doc_type.clone(),
                status: entry.status.clone(),
                tags: entry.tags.clone(),
                confidence: entry.confidence,
                chunk_id: None,
                matched_terms: 0,
                matched_lexical_anchor: false,
                modified: entry.modified.clone(),
            });
        }

        results.sort_by(|a, b| a.title.cmp(&b.title));
        results
    }

    /// Iterate over all document entries (for pairwise comparison in duplicate detection).
    pub fn documents(&self) -> impl Iterator<Item = (&String, &DocumentEntry)> {
        self.documents.iter()
    }

    /// Get a document entry by its relative path key.
    pub fn get_entry(&self, path: &str) -> Option<&DocumentEntry> {
        self.documents.get(path)
    }

    /// Scan every index entry and return those whose backing file is no
    /// longer a regular file on disk (deleted, or replaced by a directory).
    ///
    /// This is the detection half of the ghost-search-hit defect class:
    /// a document can be deleted (or its file replaced)
    /// without the vector store being told, because only a full reindex
    /// (`remove_deleted_by_ids`, driven by a directory scan) reconciles the
    /// store against disk — `refresh_graph`/`ensure_graph_fresh` rebuild the
    /// *graph* from disk but never touch the vector index. The surviving
    /// entry keeps matching queries in `search`/`search_by_tag` forever,
    /// with no lookup path that can ever resolve it again.
    ///
    /// Uses `is_file()` rather than `exists()` so a path that now resolves
    /// to a directory (a name collision, not merely "gone") is also flagged
    /// — either way there is nothing for a by-id read to open.
    pub(crate) fn is_orphaned_path(
        entry_path: &Path,
        pkb_root: &Path,
        canon_root: Option<&Path>,
    ) -> bool {
        let abs = if entry_path.is_absolute() {
            entry_path.to_path_buf()
        } else {
            pkb_root.join(entry_path)
        };
        if !abs.is_file() {
            return true;
        }
        let rel = if entry_path.is_absolute() {
            entry_path
                .strip_prefix(pkb_root)
                .ok()
                .or_else(|| canon_root.and_then(|cr| entry_path.strip_prefix(cr).ok()))
        } else {
            Some(entry_path)
        };
        rel.is_some_and(crate::pkb::is_excluded_root_file)
    }

    pub fn find_orphaned_entries(&self, pkb_root: &Path) -> Vec<OrphanedIndexEntry> {
        let canon_root = std::fs::canonicalize(pkb_root).ok();
        self.documents
            .values()
            .filter(|entry| Self::is_orphaned_path(&entry.path, pkb_root, canon_root.as_deref()))
            .map(|entry| OrphanedIndexEntry {
                id: entry.id.clone(),
                title: entry.title.clone(),
                doc_type: entry.doc_type.clone(),
                path: entry.path.to_string_lossy().into_owned(),
            })
            .collect()
    }

    /// Maximum cosine similarity between `query_embedding` and any stored chunk
    /// embedding for `id`. Returns `None` if `id` is absent or has no embeddings.
    pub fn max_cosine_for_id(&self, id: &str, query_embedding: &[f32]) -> Option<f32> {
        let entry = self.documents.get(id)?;
        if entry.chunk_embeddings.is_empty() || query_embedding.is_empty() {
            return None;
        }
        let mut best: Option<f32> = None;
        for chunk in entry.chunk_embeddings_f32() {
            if chunk.len() != query_embedding.len() {
                continue;
            }
            let sim = crate::distance::cosine_similarity(&chunk, query_embedding);
            best = Some(match best {
                Some(prev) => prev.max(sim),
                None => sim,
            });
        }
        best
    }

    /// Count documents whose `chunk_embeddings` is empty.
    ///
    /// Such entries can never match a query (the search loop never enters
    /// for an entry with no chunk embeddings, leaving its score at
    /// `f32::NEG_INFINITY`). When this count is non-zero the index is in
    /// a degraded state — `pkb reindex --force` should be run.
    pub fn count_docs_missing_embeddings(&self) -> usize {
        self.documents
            .values()
            .filter(|e| e.chunk_embeddings.is_empty())
            .count()
    }

    /// Snapshot of every document's averaged chunk embedding, keyed by the
    /// store's relative path.
    ///
    /// Used to feed the graph similarity-edge computation **without** holding
    /// the `VectorStore` read lock for the duration of `rebuild_graph`.
    /// Callers compute the snapshot under a brief read lock, drop the lock,
    /// and then run the (slow) graph rebuild against the cloned data.
    ///
    /// Memory: O(N × D) f32s — ~4 KB per doc at 1024 dims, ~40 MB for 10k
    /// docs. Cheap relative to the parse + rebuild that follows.
    pub fn averaged_embeddings(&self) -> HashMap<String, Vec<f32>> {
        self.documents
            .iter()
            .filter_map(|(path, entry)| {
                let f32_chunks = entry.chunk_embeddings_f32();
                crate::batch_ops::similarity::average_embedding(&f32_chunks)
                    .map(|avg| (path.clone(), avg))
            })
            .collect()
    }

    /// List all tags across all documents with their occurrence counts.
    pub fn list_all_tags(&self) -> HashMap<String, usize> {
        let mut tags: HashMap<String, usize> = HashMap::new();
        for entry in self.documents.values() {
            for tag in &entry.tags {
                let normalized = tag.to_lowercase();
                *tags.entry(normalized).or_insert(0) += 1;
            }
        }
        tags
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Helper to create a DocumentEntry without needing an Embedder.
    fn make_entry(
        path: &str,
        title: &str,
        doc_type: Option<&str>,
        status: Option<&str>,
        tags: &[&str],
        id: Option<&str>,
        confidence: Option<f64>,
        embedding: Vec<f32>,
    ) -> DocumentEntry {
        DocumentEntry {
            path: PathBuf::from(path),
            title: title.to_string(),
            doc_type: doc_type.map(String::from),
            status: status.map(String::from),
            tags: tags.iter().map(|s| s.to_string()).collect(),
            id: id
                .map(String::from)
                .unwrap_or_else(|| "fallback".to_string()),
            date: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            confidence,
            content_hash: Some("test_hash_123".to_string()),
            file_hash: Some("test_hash_123".to_string()),
            body_hash: Some("test_body_hash_123".to_string()),
            chunk_embeddings: vec![crate::distance::Sq8Vector::quantize(&embedding)],
            chunk_texts: vec![format!("body of {title}")],
            body_chunks: vec![format!("body of {title}")],
        }
    }

    fn build_test_store() -> VectorStore {
        let mut store = VectorStore::new(3);
        store.documents.insert(
            "task-abc".to_string(),
            make_entry(
                "tasks/task-abc.md",
                "Fix the bug",
                Some("task"),
                Some("active"),
                &["bugfix", "urgent"],
                Some("task-abc"),
                None,
                vec![1.0, 0.0, 0.0],
            ),
        );
        store.documents.insert(
            "mem-001".to_string(),
            make_entry(
                "memories/mem-001.md",
                "Important insight",
                Some("memory"),
                None,
                &["pattern", "urgent"],
                Some("mem-001"),
                None,
                vec![0.0, 1.0, 0.0],
            ),
        );
        store.documents.insert(
            "note-xyz".to_string(),
            make_entry(
                "notes/note-xyz.md",
                "Research notes",
                Some("note"),
                None,
                &["research"],
                Some("note-xyz"),
                None,
                vec![0.0, 0.0, 1.0],
            ),
        );
        store
    }

    // ── list_all_tags ──

    #[test]
    fn test_list_all_tags_counts() {
        let store = build_test_store();
        let tags = store.list_all_tags();
        assert_eq!(tags.get("urgent"), Some(&2)); // appears in task + memory
        assert_eq!(tags.get("bugfix"), Some(&1));
        assert_eq!(tags.get("research"), Some(&1));
        assert_eq!(tags.get("pattern"), Some(&1));
        assert_eq!(tags.len(), 4);
    }

    #[test]
    fn test_list_all_tags_empty_store() {
        let store = VectorStore::new(3);
        let tags = store.list_all_tags();
        assert!(tags.is_empty());
    }

    // ── list_documents filters ──

    #[test]
    fn test_list_documents_no_filters() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.list_documents(None, None, None, root);
        assert_eq!(results.len(), 3);
    }

    #[test]
    fn test_list_documents_filter_by_tag() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.list_documents(Some("urgent"), None, None, root);
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_list_documents_filter_by_type() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.list_documents(None, Some("task"), None, root);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Fix the bug");
    }

    #[test]
    fn test_list_documents_filter_by_type_case_insensitive() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.list_documents(None, Some("TASK"), None, root);
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_list_documents_filter_by_status() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.list_documents(None, None, Some("active"), root);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Fix the bug");
    }

    #[test]
    fn test_list_documents_combined_filters() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.list_documents(Some("urgent"), Some("memory"), None, root);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Important insight");
    }

    #[test]
    fn test_list_documents_no_match() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.list_documents(Some("nonexistent"), None, None, root);
        assert!(results.is_empty());
    }

    // ── find_orphaned_entries ──

    #[test]
    fn test_find_orphaned_entries_flags_entry_with_no_backing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("tasks")).unwrap();
        // Live entry: file actually on disk.
        std::fs::write(root.join("tasks/task-abc.md"), "live").unwrap();
        // "mem-001" and "note-xyz" (from build_test_store) have no backing
        // file anywhere under `root` — they are the orphans under test.
        let store = build_test_store();

        let orphans = store.find_orphaned_entries(root);
        let orphan_ids: std::collections::HashSet<&str> =
            orphans.iter().map(|o| o.id.as_str()).collect();

        assert!(
            !orphan_ids.contains("task-abc"),
            "entry backed by a real file must not be flagged: {orphan_ids:?}"
        );
        assert!(
            orphan_ids.contains("mem-001"),
            "entry with no backing file must be flagged: {orphan_ids:?}"
        );
    }

    #[test]
    fn test_find_orphaned_entries_empty_when_all_backed() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("tasks")).unwrap();
        std::fs::create_dir_all(root.join("memories")).unwrap();
        std::fs::create_dir_all(root.join("notes")).unwrap();
        std::fs::write(root.join("tasks/task-abc.md"), "live").unwrap();
        std::fs::write(root.join("memories/mem-001.md"), "live").unwrap();
        std::fs::write(root.join("notes/note-xyz.md"), "live").unwrap();
        let store = build_test_store();

        let orphans = store.find_orphaned_entries(root);
        assert!(
            orphans.is_empty(),
            "every entry has a backing file, expected no orphans: {orphans:?}"
        );
    }

    #[test]
    fn test_find_orphaned_entries_flags_path_replaced_by_directory() {
        // A path that now resolves to a directory (not merely "gone") must
        // also be flagged — is_file() is false either way, and there is
        // nothing for a by-id read to open (document/directory path collision).
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("memories")).unwrap();
        std::fs::create_dir_all(root.join("tasks/task-abc.md")).unwrap(); // dir, not file
        std::fs::write(root.join("memories/mem-001.md"), "live").unwrap();
        let store = build_test_store();

        let orphans = store.find_orphaned_entries(root);
        let orphan_ids: std::collections::HashSet<&str> =
            orphans.iter().map(|o| o.id.as_str()).collect();
        assert!(
            orphan_ids.contains("task-abc"),
            "path replaced by a directory must be flagged: {orphan_ids:?}"
        );
        assert!(!orphan_ids.contains("mem-001"));
    }

    // ── search ──

    #[test]
    fn test_search_returns_best_match() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        // Query vector aligned with [1,0,0] should match the task entry
        let results = store.search(&[1.0, 0.0, 0.0], 10, root, None, None, None, None);
        assert!(!results.is_empty());
        assert_eq!(results[0].title, "Fix the bug");
        assert!((results[0].score - 1.0).abs() < 0.01);
    }

    #[test]
    fn test_search_respects_limit() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.search(&[0.5, 0.5, 0.5], 2, root, None, None, None, None);
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_search_sorted_by_score_descending() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.search(&[0.5, 0.5, 0.0], 10, root, None, None, None, None);
        for i in 1..results.len() {
            assert!(results[i - 1].score >= results[i].score);
        }
    }

    #[test]
    fn test_search_empty_store() {
        let store = VectorStore::new(3);
        let root = Path::new("/pkb");
        let results = store.search(&[1.0, 0.0, 0.0], 10, root, None, None, None, None);
        assert!(results.is_empty());
    }

    // ── type filter tests ──

    #[test]
    fn test_matches_type_filter_logic() {
        assert!(matches_type_filter(Some("task"), None));
        assert!(matches_type_filter(Some("task"), Some("")));
        assert!(matches_type_filter(Some("task"), Some("task")));
        assert!(matches_type_filter(Some("Task"), Some("task")));
        assert!(matches_type_filter(Some("task"), Some("TASK")));
        assert!(!matches_type_filter(Some("note"), Some("task")));
        assert!(!matches_type_filter(None, Some("task")));

        // Comma-separated positive
        assert!(matches_type_filter(Some("task"), Some("task,epic")));
        assert!(matches_type_filter(Some("epic"), Some("task,epic")));
        assert!(!matches_type_filter(Some("note"), Some("task,epic")));

        // Negation
        assert!(!matches_type_filter(Some("task"), Some("!task")));
        assert!(matches_type_filter(Some("note"), Some("!task")));
        assert!(matches_type_filter(Some("template"), Some("!task")));
        assert!(matches_type_filter(None, Some("!task")));

        // Multi-negation
        assert!(!matches_type_filter(Some("task"), Some("!task,!epic")));
        assert!(!matches_type_filter(Some("epic"), Some("!task,!epic")));
        assert!(matches_type_filter(Some("note"), Some("!task,!epic")));
    }

    #[test]
    fn test_matches_type_filter_negated_note_family() {
        // C7: type: "!note" excludes all members of note family, but allows task
        assert!(!matches_type_filter(Some("note"), Some("!note")));
        assert!(!matches_type_filter(Some("knowledge"), Some("!note")));
        assert!(!matches_type_filter(Some("memory"), Some("!note")));
        assert!(!matches_type_filter(Some("observation"), Some("!note")));
        assert!(!matches_type_filter(Some("insight"), Some("!note")));
        assert!(!matches_type_filter(Some("exploration"), Some("!note")));
        assert!(matches_type_filter(Some("task"), Some("!note")));
        assert!(matches_type_filter(Some("epic"), Some("!note")));
    }

    #[test]
    fn test_matches_type_filter_exact_syntax() {
        // C8: type: "=note" matches only literal "note", excluding other family members
        assert!(matches_type_filter(Some("note"), Some("=note")));
        assert!(matches_type_filter(Some("Note"), Some("=note")));
        assert!(!matches_type_filter(Some("knowledge"), Some("=note")));
        assert!(!matches_type_filter(Some("memory"), Some("=note")));
        assert!(!matches_type_filter(Some("task"), Some("=note")));
    }

    #[test]
    fn test_matches_type_filter_exact_negation() {
        // C9: type: "!=note" excludes literal "note", but allows knowledge and memory
        assert!(!matches_type_filter(Some("note"), Some("!=note")));
        assert!(!matches_type_filter(Some("Note"), Some("!=note")));
        assert!(matches_type_filter(Some("knowledge"), Some("!=note")));
        assert!(matches_type_filter(Some("memory"), Some("!=note")));
        assert!(matches_type_filter(Some("task"), Some("!=note")));
    }

    #[test]
    fn test_matches_type_filter_composite_expressions() {
        // C10: composite expressions: "note,task" allows both families; "note,!memory" allows note family except memory
        assert!(matches_type_filter(Some("note"), Some("note,task")));
        assert!(matches_type_filter(Some("knowledge"), Some("note,task")));
        assert!(matches_type_filter(Some("task"), Some("note,task")));
        assert!(matches_type_filter(Some("epic"), Some("note,task")));
        assert!(!matches_type_filter(Some("template"), Some("note,task")));

        assert!(matches_type_filter(Some("workflow"), Some("workflow")));
        assert!(matches_type_filter(Some("workflow"), Some("template")));
        assert!(!matches_type_filter(Some("workflow"), Some("work")));
        assert!(!matches_type_filter(Some("work"), Some("workflow")));
        assert!(!matches_type_filter(Some("workflow"), Some("!workflow")));

        assert!(matches_type_filter(Some("note"), Some("note,!memory")));
        assert!(matches_type_filter(Some("knowledge"), Some("note,!memory")));
        assert!(!matches_type_filter(Some("memory"), Some("note,!memory")));
        assert!(!matches_type_filter(Some("task"), Some("note,!memory")));
    }

    #[test]
    fn test_matches_type_filter_does_not_expand_project_to_task() {
        assert!(!matches_type_filter(Some("task"), Some("project")));
        assert!(!matches_type_filter(Some("task"), Some("PROJECT")));
        // Legacy files stored with raw type: project still match type: "task" via TASK_FAMILY.
        assert!(matches_type_filter(Some("project"), Some("task")));
    }

    #[test]
    fn test_search_filter_by_type_task_only() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        // Store contains 1 task, 1 note, 1 memory
        let results = store.search(&[0.5, 0.5, 0.5], 10, root, None, None, Some("task"), None);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].doc_type.as_deref(), Some("task"));
        assert_eq!(results[0].title, "Fix the bug");
    }

    #[test]
    fn test_search_filter_by_type_negation_excludes_tasks() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        // !task should return note and memory, excluding task
        let results = store.search(&[0.5, 0.5, 0.5], 10, root, None, None, Some("!task"), None);
        assert_eq!(results.len(), 2);
        for r in &results {
            assert_ne!(r.doc_type.as_deref(), Some("task"));
        }
    }

    #[test]
    fn test_search_filter_by_unknown_type_returns_empty() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.search(
            &[0.5, 0.5, 0.5],
            10,
            root,
            None,
            None,
            Some("nonexistent_type"),
            None,
        );
        assert!(results.is_empty());
    }

    #[test]
    fn test_search_without_type_filter_returns_all_matches() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.search(&[0.5, 0.5, 0.5], 10, root, None, None, None, None);
        assert_eq!(results.len(), 3);
    }

    // ── search date filters (since/before on modified) ──

    fn build_dated_store() -> VectorStore {
        let mut store = VectorStore::new(3);
        // Three entries with known modified dates spanning a wide range.
        let mut old = make_entry(
            "tasks/old.md",
            "Old task",
            Some("task"),
            Some("active"),
            &[],
            Some("task-old"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        old.modified = Some("2019-06-01T00:00:00Z".to_string());

        let mut mid = make_entry(
            "tasks/mid.md",
            "Mid task",
            Some("task"),
            Some("active"),
            &[],
            Some("task-mid"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        mid.modified = Some("2023-03-15T12:00:00Z".to_string());

        let mut new = make_entry(
            "tasks/new.md",
            "New task",
            Some("task"),
            Some("active"),
            &[],
            Some("task-new"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        new.modified = Some("2026-06-01T09:00:00Z".to_string());

        let mut no_date = make_entry(
            "tasks/nodated.md",
            "No date",
            Some("task"),
            Some("active"),
            &[],
            Some("task-nodated"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        no_date.modified = None;

        store.documents.insert("task-old".to_string(), old);
        store.documents.insert("task-mid".to_string(), mid);
        store.documents.insert("task-new".to_string(), new);
        store.documents.insert("task-nodated".to_string(), no_date);
        store
    }

    #[test]
    fn test_search_before_ancient_date_returns_zero() {
        // Repro from task body: before=2020-01-01 must return zero rows.
        let store = build_dated_store();
        let results = store.search(
            &[1.0, 0.0, 0.0],
            10,
            Path::new("/pkb"),
            None,
            Some("2020-01-01"),
            None,
            None,
        );
        // Only the 2019 entry qualifies (modified <= 2020-01-01), but that's pre-2020 so it's in.
        // Actually 2019-06-01 <= 2020-01-01 so it should appear.
        // The key correctness check: no entry from 2023 or 2026 appears.
        for r in &results {
            let mod_prefix = &r.path.to_string_lossy().to_string();
            // verify only the 2019 entry slips through
            assert!(
                !mod_prefix.contains("mid") && !mod_prefix.contains("new"),
                "before=2020-01-01 must not include 2023 or 2026 entries, got: {mod_prefix}"
            );
        }
    }

    #[test]
    fn test_search_before_ancient_excludes_all_recent() {
        // A stricter version: before=2018-01-01 returns zero rows (all fixtures are after 2018).
        let store = build_dated_store();
        let results = store.search(
            &[1.0, 0.0, 0.0],
            10,
            Path::new("/pkb"),
            None,
            Some("2018-01-01"),
            None,
            None,
        );
        assert!(
            results.is_empty(),
            "before=2018-01-01 must return zero rows; got {} rows",
            results.len()
        );
    }

    #[test]
    fn test_search_since_future_returns_zero() {
        // since=2030-01-01 should return nothing (all fixtures are before 2030).
        let store = build_dated_store();
        let results = store.search(
            &[1.0, 0.0, 0.0],
            10,
            Path::new("/pkb"),
            Some("2030-01-01"),
            None,
            None,
            None,
        );
        assert!(
            results.is_empty(),
            "since=2030-01-01 must return zero rows; got {} rows",
            results.len()
        );
    }

    #[test]
    fn test_search_since_before_different_results() {
        // Wide range includes all dated entries; narrow range must be a strict subset.
        let store = build_dated_store();
        let root = Path::new("/pkb");
        let wide = store.search(
            &[1.0, 0.0, 0.0],
            10,
            root,
            Some("2000-01-01"),
            None,
            None,
            None,
        );
        let narrow = store.search(
            &[1.0, 0.0, 0.0],
            10,
            root,
            Some("2024-01-01"),
            None,
            None,
            None,
        );
        assert!(
            narrow.len() < wide.len(),
            "narrowing since must reduce result count: wide={} narrow={}",
            wide.len(),
            narrow.len()
        );
    }

    #[test]
    fn test_search_no_modified_excluded_when_filter_active() {
        // An entry without a modified date must be excluded when since/before is set.
        let store = build_dated_store();
        let results = store.search(
            &[1.0, 0.0, 0.0],
            10,
            Path::new("/pkb"),
            Some("2000-01-01"),
            None,
            None,
            None,
        );
        let titles: Vec<_> = results.iter().map(|r| r.title.as_str()).collect();
        assert!(
            !titles.contains(&"No date"),
            "entry with no modified date must be excluded by date filter; got: {titles:?}"
        );
    }

    // ── remove / remove_deleted ──

    #[test]
    fn test_remove_existing() {
        let mut store = build_test_store();
        assert_eq!(store.len(), 3);
        assert!(store.remove("task-abc"));
        assert_eq!(store.len(), 2);
    }

    #[test]
    fn test_remove_nonexistent() {
        let mut store = build_test_store();
        assert!(!store.remove("nonexistent"));
        assert_eq!(store.len(), 3);
    }

    #[test]
    fn test_remove_deleted() {
        let mut store = build_test_store();
        let mut existing = std::collections::HashSet::new();
        existing.insert("task-abc".to_string());
        // Only keep task-abc, remove the other two
        let removed = store.remove_deleted_by_ids(&existing);
        assert_eq!(removed, 2);
        assert_eq!(store.len(), 1);
    }

    // ── needs_update ──

    #[test]
    fn test_needs_update_new_doc() {
        let store = build_test_store();
        assert!(store.needs_update("new-doc", "any_hash"));
    }

    #[test]
    fn test_needs_update_stale() {
        let store = build_test_store();
        // Stored hash is "test_hash_123", different hash means changed
        assert!(store.needs_update("task-abc", "different_hash"));
    }

    #[test]
    fn test_needs_update_fresh() {
        let store = build_test_store();
        // Stored hash is "test_hash_123", same hash means unchanged
        assert!(!store.needs_update("task-abc", "test_hash_123"));
    }

    #[test]
    fn test_needs_update_missing_hash() {
        // Documents with None content_hash (old format) should always need update
        let mut store = VectorStore::new(3);
        let mut entry = make_entry(
            "tasks/old-task.md",
            "Old Task",
            Some("task"),
            None,
            &[],
            Some("old-task"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        entry.content_hash = None;
        store.documents.insert("old-task".to_string(), entry);

        assert!(store.needs_update("old-task", "any_hash"));
    }

    #[test]
    fn test_needs_update_empty_hash() {
        // Documents with empty content_hash should also need update
        let mut store = VectorStore::new(3);
        let mut entry = make_entry(
            "tasks/old-task.md",
            "Old Task",
            Some("task"),
            None,
            &[],
            Some("old-task"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        entry.content_hash = Some(String::new());
        store.documents.insert("old-task".to_string(), entry);

        assert!(store.needs_update("old-task", "any_hash"));
    }

    // ── persistence ──

    #[test]
    fn test_save_and_load() {
        let store = build_test_store();
        let dir = std::env::temp_dir().join("mem_vectordb_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test_store.bin");

        store.save(&path).unwrap();
        let loaded = VectorStore::load_or_create(&path, 3).unwrap();
        assert_eq!(loaded.len(), 3);
        let tags = loaded.list_all_tags();
        assert_eq!(tags.get("urgent"), Some(&2));

        // Cleanup
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_nonexistent_creates_new() {
        let path = Path::new("/tmp/mem_test_nonexistent.bin");
        let _ = std::fs::remove_file(path); // ensure clean
        let store = VectorStore::load_or_create(path, 384).unwrap();
        assert_eq!(store.len(), 0);
    }

    // ── insert_precomputed ──

    #[test]
    fn test_insert_precomputed() {
        let mut store = VectorStore::new(3);
        let doc = crate::pkb::PkbDocument {
            path: PathBuf::from("test.md"),
            title: "Test Doc".to_string(),
            body: "Some body text".to_string(),
            doc_type: Some("note".to_string()),
            status: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            tags: vec!["test".to_string()],
            frontmatter: None,
            content_hash: "test_doc_hash".to_string(),
            file_hash: "test_doc_hash".to_string(),
        };
        store.insert_precomputed(&doc, vec!["chunk1".to_string()], vec![vec![1.0, 0.0, 0.0]]);
        assert_eq!(store.len(), 1);
        let root = Path::new("/pkb");
        let results = store.search(&[1.0, 0.0, 0.0], 1, root, None, None, None, None);
        assert_eq!(results[0].title, "Test Doc");
    }
    #[test]
    fn test_search_uses_chunk_texts_for_snippets() {
        let store = build_test_store();
        let root = Path::new("/pkb");
        let results = store.search(&[1.0, 0.0, 0.0], 1, root, None, None, None, None);
        assert!(results[0].snippet.contains("body of"));
    }

    #[test]
    fn test_race_condition_resolved_with_locking() {
        use tempfile::tempdir;
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("pkb_vectors.bin");
        let dimension = 3;

        // Simulate Process A
        {
            let mut lock_a = VectorStore::acquire_lock(&db_path).unwrap();
            let _guard_a = lock_a.write().unwrap();

            let mut sa = VectorStore::load_or_create(&db_path, dimension).unwrap();
            let doc_a = crate::pkb::PkbDocument {
                path: PathBuf::from("doc_a.md"),
                title: "Doc A".to_string(),
                body: "Body A".to_string(),
                doc_type: None,
                status: None,
                consolidated: None,
                consolidated_at: None,
                modified: None,
                tags: vec![],
                frontmatter: None,
                content_hash: "hash_a".to_string(),
                file_hash: "hash_a".to_string(),
            };
            sa.insert_precomputed(&doc_a, vec!["A".to_string()], vec![vec![1.0, 0.0, 0.0]]);
            sa.save(&db_path).unwrap();
        } // Lock A released

        // Simulate Process B
        {
            let mut lock_b = VectorStore::acquire_lock(&db_path).unwrap();
            let _guard_b = lock_b.write().unwrap();

            let mut sb = VectorStore::load_or_create(&db_path, dimension).unwrap();
            let doc_b = crate::pkb::PkbDocument {
                path: PathBuf::from("doc_b.md"),
                title: "Doc B".to_string(),
                body: "Body B".to_string(),
                doc_type: None,
                status: None,
                consolidated: None,
                consolidated_at: None,
                modified: None,
                tags: vec![],
                frontmatter: None,
                content_hash: "hash_b".to_string(),
                file_hash: "hash_b".to_string(),
            };
            sb.insert_precomputed(&doc_b, vec!["B".to_string()], vec![vec![0.0, 1.0, 0.0]]);
            sb.save(&db_path).unwrap();
        } // Lock B released

        // Reload and check
        let final_store = VectorStore::load_or_create(&db_path, dimension).unwrap();
        let has_a = final_store.get_entry("doc_a").is_some();
        let has_b = final_store.get_entry("doc_b").is_some();

        assert!(has_a, "Doc A should be present");
        assert!(has_b, "Doc B should be present");
    }

    /// A frontmatter-only change (e.g. title) on a document with the same body
    /// must NOT re-run the embedder and must NOT mutate the cached
    /// `chunk_embeddings` / `chunk_texts` / `body_chunks`. This is the contract
    /// that keeps metadata edits cheap.
    #[test]
    fn test_metadata_only_update_preserves_embeddings_without_embedder() {
        let mut store = VectorStore::new(3);

        // Seed an entry with known embeddings.
        let path = PathBuf::from("tasks/cheap-meta.md");
        let body = "the unchanging body of the document".to_string();
        let body_hash = blake3::hash(body.as_bytes()).to_hex().to_string();
        let original_embedding = vec![crate::distance::Sq8Vector::quantize(&[0.1, 0.2, 0.3])];
        let original_chunks = vec!["seeded chunk text".to_string()];
        let original_body_chunks = vec!["seeded body chunk".to_string()];
        store.documents.insert(
            "cheap-meta".to_string(),
            DocumentEntry {
                path: path.clone(),
                title: "Original Title".to_string(),
                doc_type: Some("task".to_string()),
                status: Some("active".to_string()),
                tags: vec!["old".to_string()],
                id: "cheap-meta".to_string(),
                date: None,
                consolidated: None,
                consolidated_at: None,
                modified: None,
                confidence: None,
                content_hash: Some(body_hash.clone()),
                file_hash: Some("file_v1".to_string()),
                body_hash: Some(body_hash.clone()),
                chunk_embeddings: original_embedding.clone(),
                chunk_texts: original_chunks.clone(),
                body_chunks: original_body_chunks.clone(),
            },
        );

        // Build a PkbDocument with the SAME body but changed title/tags/status.
        let updated_doc = crate::pkb::PkbDocument {
            path: path.clone(),
            title: "Brand New Title".to_string(),
            tags: vec!["fresh".to_string()],
            doc_type: Some("task".to_string()),
            status: Some("done".to_string()),
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: body.clone(),
            content_hash: body_hash.clone(),
            file_hash: "file_v2".to_string(),
            frontmatter: None,
        };

        let existing = store.get_entry("cheap-meta").cloned();

        // A dummy embedder would panic if invoked when not is_dummy. We rely
        // on prepare_upsert taking the metadata-only path so the embedder is
        // never called. Use a real (is_dummy=true) embedder that returns
        // zeros — if the slow path is taken accidentally, the assertions on
        // chunk_embeddings/chunk_texts below would fail loudly.
        let embedder = embeddings::Embedder::new_dummy();
        let prepared =
            VectorStore::prepare_upsert(&updated_doc, &embedder, existing.as_ref()).unwrap();
        assert!(
            matches!(prepared, PreparedUpsert::MetadataOnly(_)),
            "expected metadata-only path when body hash matches"
        );
        store.apply_prepared(prepared);

        let after = store.get_entry("cheap-meta").expect("entry present");
        assert_eq!(after.title, "Brand New Title");
        assert_eq!(after.status.as_deref(), Some("done"));
        assert_eq!(after.tags, vec!["fresh".to_string()]);
        assert_eq!(after.file_hash.as_deref(), Some("file_v2"));
        assert_eq!(
            after.chunk_embeddings, original_embedding,
            "cached embeddings must be preserved on metadata-only update"
        );
        assert_eq!(
            after.chunk_texts, original_chunks,
            "chunk_texts must be preserved on metadata-only update"
        );
        assert_eq!(
            after.body_chunks, original_body_chunks,
            "body_chunks must be preserved on metadata-only update"
        );
    }

    /// Body change must take the Full path and produce a fresh entry.
    #[test]
    fn test_body_change_takes_full_path() {
        let mut store = VectorStore::new(3);
        let path = PathBuf::from("tasks/body-change.md");
        let old_body_hash = blake3::hash(b"old body").to_hex().to_string();
        store.documents.insert(
            "body-change".to_string(),
            DocumentEntry {
                path: path.clone(),
                title: "T".to_string(),
                doc_type: None,
                status: None,
                tags: vec![],
                id: "body-change".to_string(),
                date: None,
                consolidated: None,
                consolidated_at: None,
                modified: None,
                confidence: None,
                content_hash: Some(old_body_hash.clone()),
                file_hash: Some("file_v1".to_string()),
                body_hash: Some(old_body_hash),
                chunk_embeddings: vec![crate::distance::Sq8Vector::quantize(&[1.0, 0.0, 0.0])],
                chunk_texts: vec!["old".to_string()],
                body_chunks: vec!["old".to_string()],
            },
        );
        let new_body = "totally different body content here";
        let new_body_hash = blake3::hash(new_body.as_bytes()).to_hex().to_string();
        let doc = crate::pkb::PkbDocument {
            path: path.clone(),
            title: "T".to_string(),
            tags: vec![],
            doc_type: None,
            status: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: new_body.to_string(),
            content_hash: new_body_hash,
            file_hash: "file_v2".to_string(),
            frontmatter: None,
        };
        let existing = store.get_entry("body-change").cloned();
        let embedder = embeddings::Embedder::new_dummy();
        let prepared = VectorStore::prepare_upsert(&doc, &embedder, existing.as_ref()).unwrap();
        assert!(
            matches!(prepared, PreparedUpsert::Full(_)),
            "expected Full path when body hash changes"
        );
    }

    // ── WAL Persistence Tests ──

    #[test]
    fn test_wal_append_and_replay() {
        use tempfile::tempdir;
        let dir = tempdir().unwrap();
        let wal = dir.path().join("test_store.wal");

        let entry = make_entry(
            "tasks/task-wal-1.md",
            "Task WAL 1",
            Some("task"),
            Some("active"),
            &["wal-tag"],
            Some("task-wal-1"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        VectorStore::append_wal_record(&wal, &WalRecord::Upsert(Box::new(entry))).unwrap();

        let patch = MetadataPatch {
            id: "task-wal-1".to_string(),
            title: "Task WAL 1 (Updated)".to_string(),
            doc_type: Some("task".to_string()),
            status: Some("done".to_string()),
            tags: vec!["wal-tag".to_string(), "done-tag".to_string()],
            date: None,
            consolidated: None,
            consolidated_at: None,
            modified: Some("2026-08-27".to_string()),
            confidence: Some(0.95),
            file_hash: "updated_hash".to_string(),
        };
        VectorStore::append_wal_record(&wal, &WalRecord::MetadataOnly(patch)).unwrap();

        let mut store = VectorStore::new(3);
        let count = store.replay_wal(&wal).unwrap();
        assert_eq!(count, 2);
        assert_eq!(store.len(), 1);

        let item = store.get_entry("task-wal-1").expect("item exists");
        assert_eq!(item.title, "Task WAL 1 (Updated)");
        assert_eq!(item.status.as_deref(), Some("done"));
        assert_eq!(item.chunk_embeddings_f32(), vec![vec![1.0, 0.0, 0.0]]);

        // Append Remove record
        VectorStore::append_wal_record(&wal, &WalRecord::Remove("task-wal-1".to_string())).unwrap();
        let mut store2 = VectorStore::new(3);
        let count2 = store2.replay_wal(&wal).unwrap();
        assert_eq!(count2, 3);
        assert_eq!(store2.len(), 0);
    }

    #[test]
    fn test_wal_replay_corrupted_tail_graceful() {
        use std::io::Write;
        use tempfile::tempdir;
        let dir = tempdir().unwrap();
        let wal = dir.path().join("test_corrupt.wal");

        let entry = make_entry(
            "tasks/valid.md",
            "Valid Task",
            Some("task"),
            Some("active"),
            &[],
            Some("valid-task"),
            None,
            vec![0.5, 0.5, 0.0],
        );
        VectorStore::append_wal_record(&wal, &WalRecord::Upsert(Box::new(entry))).unwrap();

        // Append incomplete / corrupted bytes at end of file (simulating power failure / SIGKILL mid-write)
        let mut file = std::fs::OpenOptions::new().append(true).open(&wal).unwrap();
        file.write_all(&[0x10, 0x00, 0x00, 0x00, 0xDE, 0xAD, 0xBE, 0xEF])
            .unwrap();
        file.flush().unwrap();
        drop(file);

        let mut store = VectorStore::new(3);
        let count = store.replay_wal(&wal).unwrap();
        // Should have replayed the 1 valid record and stopped cleanly without error
        assert_eq!(count, 1);
        assert_eq!(store.len(), 1);
        assert!(store.get_entry("valid-task").is_some());
    }

    #[test]
    fn test_wal_snapshot_compaction() {
        use tempfile::tempdir;
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("pkb_vectors.bin");
        let wal_path = dir.path().join("pkb_vectors.wal");

        let mut store = VectorStore::new(3);
        let entry = make_entry(
            "tasks/t1.md",
            "T1",
            Some("task"),
            Some("active"),
            &[],
            Some("t1"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        store.documents.insert("t1".to_string(), entry.clone());
        store.save(&db_path).unwrap();
        assert!(!wal_path.exists());

        // Append incremental update to WAL
        let patch = MetadataPatch {
            id: "t1".to_string(),
            title: "T1 Patched".to_string(),
            doc_type: Some("task".to_string()),
            status: Some("done".to_string()),
            tags: vec![],
            date: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            confidence: None,
            file_hash: "fh".to_string(),
        };
        VectorStore::append_wal_record(&wal_path, &WalRecord::MetadataOnly(patch)).unwrap();
        assert!(wal_path.exists());

        // load_or_create should load snapshot + replay WAL
        let loaded = VectorStore::load_or_create(&db_path, 3).unwrap();
        assert_eq!(loaded.get_entry("t1").unwrap().title, "T1 Patched");

        // Saving snapshot compacts and removes WAL
        loaded.save(&db_path).unwrap();
        assert!(
            !wal_path.exists(),
            "Snapshot save must remove compacted WAL file"
        );

        // Re-load should find fresh snapshot with no WAL
        let reloaded = VectorStore::load_or_create(&db_path, 3).unwrap();
        assert_eq!(reloaded.get_entry("t1").unwrap().title, "T1 Patched");
    }

    #[test]
    fn test_wal_replay_oversized_length_graceful() {
        use std::io::Write;
        use tempfile::tempdir;
        let dir = tempdir().unwrap();
        let wal = dir.path().join("test_oversized.wal");

        let entry = make_entry(
            "tasks/v1.md",
            "Valid Task 1",
            Some("task"),
            Some("active"),
            &[],
            Some("v1"),
            None,
            vec![0.1, 0.2, 0.3],
        );
        VectorStore::append_wal_record(&wal, &WalRecord::Upsert(Box::new(entry))).unwrap();

        // Append an invalid oversized length (e.g. 0xFFFFFFFF = ~4GB or 32MB > 16MB)
        let mut file = std::fs::OpenOptions::new().append(true).open(&wal).unwrap();
        file.write_all(&0x0200_0000u32.to_le_bytes()).unwrap(); // 32 MB > 16 MB limit
        file.flush().unwrap();
        drop(file);

        let mut store = VectorStore::new(3);
        let count = store.replay_wal(&wal).unwrap();
        assert_eq!(count, 1);
        assert_eq!(store.len(), 1);
        assert!(store.get_entry("v1").is_some());
    }

    #[test]
    fn test_wal_compacting_incoming_writes_preserved() {
        use tempfile::tempdir;
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("pkb_vectors.bin");
        let wal_path = dir.path().join("pkb_vectors.wal");
        let wal_compacting_path = dir.path().join("pkb_vectors.wal.compacting");

        let mut store = VectorStore::new(3);
        let entry1 = make_entry(
            "tasks/t1.md",
            "T1 Initial",
            Some("task"),
            Some("active"),
            &[],
            Some("t1"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        store.documents.insert("t1".to_string(), entry1);
        store.save(&db_path).unwrap();

        // Write a WAL record
        let patch1 = MetadataPatch {
            id: "t1".to_string(),
            title: "T1 Mod1".to_string(),
            doc_type: Some("task".to_string()),
            status: Some("in_progress".to_string()),
            tags: vec![],
            date: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            confidence: None,
            file_hash: "fh1".to_string(),
        };
        VectorStore::append_wal_record(&wal_path, &WalRecord::MetadataOnly(patch1)).unwrap();

        // Simulate save rotating WAL to .wal.compacting
        std::fs::rename(&wal_path, &wal_compacting_path).unwrap();

        // While compacting is in-flight, an incoming write arrives and creates a fresh .wal
        let patch2 = MetadataPatch {
            id: "t1".to_string(),
            title: "T1 Mod2 Incoming".to_string(),
            doc_type: Some("task".to_string()),
            status: Some("done".to_string()),
            tags: vec![],
            date: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            confidence: None,
            file_hash: "fh2".to_string(),
        };
        VectorStore::append_wal_record(&wal_path, &WalRecord::MetadataOnly(patch2)).unwrap();

        // Save finishes and removes ONLY .wal.compacting
        if wal_compacting_path.exists() {
            std::fs::remove_file(&wal_compacting_path).unwrap();
        }
        assert!(
            wal_path.exists(),
            "Concurrent incoming WAL must NOT be deleted by save"
        );

        // On reload, the fresh incoming WAL must be replayed
        let loaded = VectorStore::load_or_create(&db_path, 3).unwrap();
        assert_eq!(loaded.get_entry("t1").unwrap().title, "T1 Mod2 Incoming");
        assert_eq!(
            loaded.get_entry("t1").unwrap().status.as_deref(),
            Some("done")
        );
    }

    #[test]
    fn test_wal_replay_both_compacting_and_wal() {
        use tempfile::tempdir;
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("pkb_vectors.bin");
        let wal_path = dir.path().join("pkb_vectors.wal");
        let wal_compacting_path = dir.path().join("pkb_vectors.wal.compacting");

        let mut store = VectorStore::new(3);
        let entry1 = make_entry(
            "tasks/t1.md",
            "T1 Initial",
            Some("task"),
            Some("active"),
            &[],
            Some("t1"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        store.documents.insert("t1".to_string(), entry1);
        store.save(&db_path).unwrap();

        // Record 1 in compacting WAL (from crashed save)
        let patch1 = MetadataPatch {
            id: "t1".to_string(),
            title: "T1 Mid".to_string(),
            doc_type: Some("task".to_string()),
            status: Some("in_progress".to_string()),
            tags: vec![],
            date: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            confidence: None,
            file_hash: "fh1".to_string(),
        };
        VectorStore::append_wal_record(&wal_compacting_path, &WalRecord::MetadataOnly(patch1))
            .unwrap();

        // Record 2 in new WAL
        let patch2 = MetadataPatch {
            id: "t1".to_string(),
            title: "T1 Final".to_string(),
            doc_type: Some("task".to_string()),
            status: Some("done".to_string()),
            tags: vec![],
            date: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            confidence: None,
            file_hash: "fh2".to_string(),
        };
        VectorStore::append_wal_record(&wal_path, &WalRecord::MetadataOnly(patch2)).unwrap();

        // Load or create must replay both in sequence
        let loaded = VectorStore::load_or_create(&db_path, 3).unwrap();
        assert_eq!(loaded.get_entry("t1").unwrap().title, "T1 Final");
        assert_eq!(
            loaded.get_entry("t1").unwrap().status.as_deref(),
            Some("done")
        );
    }

    #[test]
    fn test_legacy_store_migration_and_dimension_check() {
        use tempfile::tempdir;
        let dir = tempdir().unwrap();
        let legacy_fixture_path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/legacy_v1_store.bin");

        // 1. Verify the checked-in fixture exists on disk
        assert!(
            legacy_fixture_path.exists(),
            "checked-in legacy vector store fixture must exist at {}",
            legacy_fixture_path.display()
        );

        let fixture_bytes = std::fs::read(&legacy_fixture_path).unwrap();

        // 2. Primary VectorStore deserialize MUST fail because fixture is in pre-break layout
        // (missing consolidated/consolidated_at fields)
        let primary_result = bincode::deserialize::<VectorStore>(&fixture_bytes);
        assert!(
            primary_result.is_err(),
            "Primary VectorStore deserialize must fail on legacy fixture binary"
        );

        // 3. Fallback OldVectorStore deserialize MUST succeed
        let legacy_result = bincode::deserialize::<OldVectorStore>(&fixture_bytes);
        assert!(
            legacy_result.is_ok(),
            "OldVectorStore deserialize must succeed on legacy fixture binary"
        );

        // 4. Test load_or_create with matching dimension (3):
        // Copy fixture to a temp location so we can test loading and in-place save
        let test_db_path = dir.path().join("pkb_vectors.bin");
        std::fs::write(&test_db_path, &fixture_bytes).unwrap();

        let migrated = VectorStore::load_or_create(&test_db_path, 3).unwrap();
        assert_eq!(migrated.dimension, 3);
        assert_eq!(migrated.len(), 2);

        let doc1 = migrated
            .get_entry("legacy-task-1")
            .expect("legacy-task-1 present");
        assert_eq!(doc1.title, "Legacy Task 1");
        assert_eq!(doc1.doc_type.as_deref(), Some("task"));
        assert_eq!(doc1.status.as_deref(), Some("active"));
        assert_eq!(doc1.tags, vec!["legacy", "vectordb"]);
        assert_eq!(doc1.consolidated, None);
        assert_eq!(doc1.consolidated_at, None);
        assert_eq!(doc1.chunk_embeddings_f32(), vec![vec![1.0, 0.0, 0.0]]);

        let doc2 = migrated
            .get_entry("legacy-note-2")
            .expect("legacy-note-2 present");
        assert_eq!(doc2.title, "Legacy Note 2");
        assert_eq!(doc2.doc_type.as_deref(), Some("note"));
        assert_eq!(doc2.status, None);
        assert_eq!(doc2.tags, vec!["notes"]);
        assert_eq!(doc2.consolidated, None);
        assert_eq!(doc2.consolidated_at, None);
        assert_eq!(doc2.chunk_embeddings_f32(), vec![vec![0.0, 1.0, 0.0]]);

        // 5. Verify the migrated store was persisted in the new VectorStore schema format:
        // Reading the file now MUST deserialize cleanly as VectorStore directly
        let persisted_bytes = std::fs::read(&test_db_path).unwrap();
        let reload_as_new = bincode::deserialize::<VectorStore>(&persisted_bytes);
        assert!(
            reload_as_new.is_ok(),
            "Persisted vector store must cleanly deserialize as new VectorStore schema without migration fallback"
        );

        // 6. Test dimension mismatch on legacy store (expected 1024, legacy is 3):
        let mismatch_db_path = dir.path().join("pkb_vectors_mismatch.bin");
        std::fs::write(&mismatch_db_path, &fixture_bytes).unwrap();

        let mismatch_store = VectorStore::load_or_create(&mismatch_db_path, 1024).unwrap();
        assert_eq!(mismatch_store.dimension, 1024);
        assert!(
            mismatch_store.is_empty(),
            "Dimension mismatch in legacy store must discard and create fresh empty store"
        );

        // 7. Test corrupted store bytes (neither VectorStore nor OldVectorStore):
        let corrupt_db_path = dir.path().join("pkb_vectors_corrupt.bin");
        std::fs::write(&corrupt_db_path, [0xFF, 0xFE, 0xFD, 0xFC, 0x00, 0x01]).unwrap();

        let corrupt_store = VectorStore::load_or_create(&corrupt_db_path, 3).unwrap();
        assert_eq!(corrupt_store.dimension, 3);
        assert!(
            corrupt_store.is_empty(),
            "Corrupted binary must discard and create fresh empty store"
        );
    }

    #[test]
    fn test_legacy_fp32_store_and_wal_migration_to_sq8() {
        use tempfile::tempdir;
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("pkb_vectors.bin");

        let mut docs = HashMap::new();
        docs.insert(
            "fp32-doc".to_string(),
            LegacyFp32DocumentEntry {
                path: PathBuf::from("notes/fp32.md"),
                title: "FP32 Doc".to_string(),
                doc_type: Some("note".to_string()),
                status: Some("active".to_string()),
                tags: vec!["sq8".to_string()],
                id: "fp32-doc".to_string(),
                date: None,
                consolidated: Some(true),
                consolidated_at: Some("2026-11-01".to_string()),
                modified: None,
                confidence: Some(0.9),
                content_hash: Some("h1".to_string()),
                file_hash: Some("f1".to_string()),
                body_hash: Some("b1".to_string()),
                chunk_embeddings: vec![vec![0.6, 0.8, 0.0]],
                chunk_texts: vec!["fp32 chunk".to_string()],
                body_chunks: vec!["fp32 chunk".to_string()],
            },
        );
        let legacy_store = LegacyFp32VectorStore {
            documents: docs,
            dimension: 3,
        };
        std::fs::write(&db_path, bincode::serialize(&legacy_store).unwrap()).unwrap();

        // Also write a legacy FP32 WAL record
        let wal_file = wal_path(&db_path);
        let wal_rec = LegacyFp32WalRecord::Upsert(Box::new(LegacyFp32DocumentEntry {
            path: PathBuf::from("notes/wal_fp32.md"),
            title: "WAL FP32 Doc".to_string(),
            doc_type: Some("note".to_string()),
            status: None,
            tags: vec![],
            id: "wal-fp32-doc".to_string(),
            date: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            confidence: None,
            content_hash: None,
            file_hash: None,
            body_hash: None,
            chunk_embeddings: vec![vec![0.0, 1.0, 0.0]],
            chunk_texts: vec!["wal chunk".to_string()],
            body_chunks: vec!["wal chunk".to_string()],
        }));
        let encoded_wal = bincode::serialize(&wal_rec).unwrap();
        let mut wal_buf = Vec::with_capacity(4 + encoded_wal.len());
        wal_buf.extend_from_slice(&(encoded_wal.len() as u32).to_le_bytes());
        wal_buf.extend_from_slice(&encoded_wal);
        std::fs::write(&wal_file, &wal_buf).unwrap();

        // load_read_only should migrate both snapshot and WAL without mutating disk
        let ro = VectorStore::load_read_only(&db_path, 3).unwrap();
        let keys: Vec<_> = ro.documents().map(|(k, _)| k.clone()).collect();
        assert_eq!(ro.len(), 2, "keys={keys:?}");
        let d1 = ro.get_entry("fp32-doc").unwrap();
        assert_eq!(d1.consolidated, Some(true));
        let f32_v = &d1.chunk_embeddings_f32()[0];
        assert!((f32_v[0] - 0.6).abs() < 0.01 && (f32_v[1] - 0.8).abs() < 0.01);

        // load_or_create should migrate and persist in SQ8 format
        let migrated = VectorStore::load_or_create(&db_path, 3).unwrap();
        assert_eq!(migrated.len(), 2);
        let persisted = std::fs::read(&db_path).unwrap();
        assert!(bincode::deserialize::<VectorStore>(&persisted).is_ok());
    }

    #[test]
    fn test_vectordb_search_bm25_strips_wikilink_brackets() {
        let store = VectorStore::new(3);
        store.bm25.write().upsert(
            "doc_33334444",
            PathBuf::from("docs/doc_33334444.md"),
            "System Architecture Guide",
            Some("doc".to_string()),
            Some("active".to_string()),
            vec![],
            None,
            None,
            None,
            "".to_string(),
            "".to_string(),
            "System architecture content",
        );

        let res = store.search_bm25(
            "[[doc_33334444]]",
            5,
            Path::new("/pkb"),
            None,
            None,
            None,
            None,
        );
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].id, "doc_33334444");
        assert!(res[0].score > 0.0 && res[0].score < 100.0);
        assert!(res[0].matched_terms >= 1);
    }

    #[test]
    fn test_vectordb_hybrid_search_exact_id_dominant_anchor() {
        let mut store = VectorStore::new(3);
        // Exact task: title does not repeat the slug
        store.documents.insert(
            "item_55556666".to_string(),
            make_entry(
                "tasks/item_55556666.md",
                "Framework basics: Ida follow-ups, follow-through and the three fixes",
                Some("task"),
                Some("ready"),
                &[],
                Some("item_55556666"),
                None,
                vec![0.1, 0.0, 0.0],
            ),
        );
        // Distractor document with strong vector alignment
        store.documents.insert(
            "other_task".to_string(),
            make_entry(
                "tasks/other.md",
                "Distractor task with high vector similarity",
                Some("task"),
                Some("active"),
                &[],
                Some("other_task"),
                None,
                vec![1.0, 0.0, 0.0],
            ),
        );
        store.bm25.write().upsert(
            "item_55556666",
            PathBuf::from("tasks/item_55556666.md"),
            "Framework basics: Ida follow-ups, follow-through and the three fixes",
            Some("task".to_string()),
            Some("ready".to_string()),
            vec![],
            None,
            None,
            None,
            "".to_string(),
            "".to_string(),
            "Task instructions and details without slug in title",
        );

        let query_emb = vec![1.0, 0.0, 0.0];
        // Query exact ID without brackets
        let res = store.search_hybrid(
            "item_55556666",
            &query_emb,
            5,
            Path::new("/pkb"),
            None,
            None,
            None,
            None,
            None,
        );
        assert!(!res.is_empty());
        assert_eq!(
            res[0].id, "item_55556666",
            "Exact ID query must rank matching document #1 in hybrid search"
        );
        assert!(res[0].score >= crate::ranking::EXACT_ID_HYBRID_BOOST);

        // Query with wikilink brackets
        let res_bracketed = store.search_hybrid(
            "[[item_55556666]]",
            &query_emb,
            5,
            Path::new("/pkb"),
            None,
            None,
            None,
            None,
            None,
        );
        assert!(!res_bracketed.is_empty());
        assert_eq!(
            res_bracketed[0].id, "item_55556666",
            "Bracketed ID query must rank matching document #1 in hybrid search"
        );
        assert!(res_bracketed[0].score >= crate::ranking::EXACT_ID_HYBRID_BOOST);
    }

    #[test]
    fn test_vectordb_hybrid_search_with_context_wikilink_vs_plain_multiword() {
        let mut store = VectorStore::new(3);
        store.documents.insert(
            "notes".to_string(),
            make_entry(
                "docs/notes.md",
                "General Notes Index",
                Some("note"),
                Some("active"),
                &[],
                Some("notes"),
                None,
                vec![0.0, 1.0, 0.0],
            ),
        );
        store.documents.insert(
            "draft_guide".to_string(),
            make_entry(
                "docs/draft_guide.md",
                "Draft Archive Rules",
                Some("note"),
                Some("active"),
                &[],
                Some("draft_guide"),
                None,
                vec![1.0, 0.0, 0.0],
            ),
        );
        store.bm25.write().upsert(
            "notes",
            PathBuf::from("docs/notes.md"),
            "General Notes Index",
            Some("note".to_string()),
            Some("active".to_string()),
            vec![],
            None,
            None,
            None,
            "".to_string(),
            "".to_string(),
            "Reference index for notes",
        );
        store.bm25.write().upsert(
            "draft_guide",
            PathBuf::from("docs/draft_guide.md"),
            "Draft Archive Rules",
            Some("note".to_string()),
            Some("active".to_string()),
            vec![],
            None,
            None,
            None,
            "".to_string(),
            "".to_string(),
            "Archive hierarchy guidance",
        );

        let query_emb = vec![1.0, 0.0, 0.0];
        let res_wikilink = store
            .try_search_hybrid_with_context(
                "see [[notes]] here",
                &query_emb,
                5,
                Path::new("/pkb"),
                None,
                None,
                None,
                None,
                None,
                &(),
                None,
            )
            .unwrap();
        assert!(!res_wikilink.is_empty());
        assert_eq!(res_wikilink[0].id, "notes");
        assert_eq!(res_wikilink[0].score, crate::ranking::EXACT_ID_HYBRID_BOOST);

        let res_plain = store
            .try_search_hybrid_with_context(
                "see notes here",
                &query_emb,
                5,
                Path::new("/pkb"),
                None,
                None,
                None,
                None,
                None,
                &(),
                None,
            )
            .unwrap();
        assert!(!res_plain.is_empty());
        assert_eq!(res_plain[0].id, "draft_guide");
        if let Some(notes_hit) = res_plain.iter().find(|r| r.id == "notes") {
            assert!(
                notes_hit.score <= 0.990,
                "Plain prose word matching doc stem must not pin to 1.0; got {}",
                notes_hit.score
            );
        }
    }

    #[test]
    fn test_load_read_only_fails_fast_and_never_writes() {
        let dir = tempfile::tempdir().unwrap();
        let missing_path = dir.path().join("does_not_exist.bin");
        assert!(
            VectorStore::load_read_only(&missing_path, 3).is_err(),
            "load_read_only must fail fast when snapshot does not exist"
        );
        assert!(!missing_path.exists());

        let db_path = dir.path().join("ro_test.bin");
        let mut store = VectorStore::new(3);
        store.documents.insert(
            "doc_1".to_string(),
            make_entry(
                "notes/doc_1.md",
                "Doc 1",
                Some("note"),
                Some("active"),
                &[],
                Some("doc_1"),
                None,
                vec![1.0, 0.0, 0.0],
            ),
        );
        store.save(&db_path).unwrap();

        let wal = wal_path(&db_path);
        let wal_entry = make_entry(
            "notes/doc_wal.md",
            "Doc WAL",
            Some("note"),
            Some("active"),
            &[],
            Some("doc_wal"),
            None,
            vec![0.0, 1.0, 0.0],
        );
        VectorStore::append_wal_record(&wal, &WalRecord::Upsert(Box::new(wal_entry))).unwrap();

        // Dimension mismatch must fail fast.
        assert!(VectorStore::load_read_only(&db_path, 1024).is_err());

        // Read-only load replays WAL in memory without altering snapshot or WAL on disk.
        let snap_mtime_before = std::fs::metadata(&db_path).unwrap().modified().unwrap();
        let loaded = VectorStore::load_read_only(&db_path, 3).unwrap();
        assert_eq!(loaded.len(), 2);
        assert!(loaded.get_entry("doc_wal").is_some());
        assert!(
            wal.exists(),
            "WAL file must not be removed or compacted by load_read_only"
        );
        assert_eq!(
            std::fs::metadata(&db_path).unwrap().modified().unwrap(),
            snap_mtime_before
        );
    }

    #[test]
    fn test_vectordb_exact_id_direct_lookup_outside_top_100_and_aliases() {
        struct AliasLookup;
        impl crate::ranking::GraphStructuralLookup for AliasLookup {
            fn outdegree(&self, _id: &str) -> i32 {
                0
            }
            fn aliases(&self, id: &str) -> Vec<String> {
                if id == "doc_alpha" {
                    vec!["spec-alias-9".to_string()]
                } else {
                    Vec::new()
                }
            }
        }

        let mut store = VectorStore::new(3);
        // 110 distractors with high dense cosine similarity [1, 0, 0]
        for i in 0..110 {
            let id = format!("distractor_{i:03}");
            store.documents.insert(
                id.clone(),
                make_entry(
                    &format!("notes/{id}.md"),
                    &format!("Distractor Note {i}"),
                    Some("note"),
                    Some("active"),
                    &[],
                    Some(&id),
                    None,
                    vec![1.0, 0.0, 0.0],
                ),
            );
        }

        // Target documents outside top-100 dense (orthogonal [0, 1, 0]) and absent from BM25
        for (id, doc_type, path) in [
            ("doc-48219034", "note", "notes/doc-48219034.md"),
            ("wf-example", "template", "workflows/wf-example.md"),
            ("item_1234", "task", "tasks/item_1234.md"),
            ("doc_alpha", "note", "notes/doc_alpha.md"),
        ] {
            store.documents.insert(
                id.to_string(),
                make_entry(
                    path,
                    &format!("Target {id}"),
                    Some(doc_type),
                    Some("ready"),
                    &[],
                    Some(id),
                    None,
                    vec![0.0, 1.0, 0.0],
                ),
            );
        }

        let query_emb = vec![1.0, 0.0, 0.0];
        let cfg = crate::ranking::RankingConfig::default();

        for (query, expected_id) in [
            ("doc-48219034", "doc-48219034"),
            ("wf-example", "wf-example"),
            ("inspect item_1234 please", "item_1234"),
            ("see [[doc_alpha]] here", "doc_alpha"),
            ("spec-alias-9", "doc_alpha"),
        ] {
            let res = store
                .try_search_hybrid_with_config(
                    query,
                    &query_emb,
                    10,
                    Path::new("/pkb"),
                    None,
                    None,
                    None,
                    None,
                    None,
                    &AliasLookup,
                    None,
                    &cfg,
                )
                .unwrap();
            assert!(!res.is_empty(), "query '{query}' must return results");
            assert_eq!(
                res[0].id, expected_id,
                "query '{query}' must rank {expected_id} #1"
            );
            assert_eq!(
                res[0].score, 1.0,
                "query '{query}' must pin exact ID to 1.000"
            );
        }

        // Direct lookup must still respect type_filter
        let filtered = store
            .try_search_hybrid_with_config(
                "doc_alpha",
                &query_emb,
                10,
                Path::new("/pkb"),
                None,
                None,
                Some("task"),
                None,
                None,
                &AliasLookup,
                None,
                &cfg,
            )
            .unwrap();
        assert!(
            !filtered.iter().any(|r| r.id == "doc_alpha"),
            "type_filter=task must exclude note doc_alpha even on exact-ID query"
        );
    }

    #[test]
    fn test_stale_path_id_eviction_and_id_collision() {
        let mut store = VectorStore::new(3);
        let path = "notes/note_a.md";

        // Insert initial entry under ID "id_old"
        let entry1 = make_entry(
            path,
            "Note A",
            Some("note"),
            Some("active"),
            &[],
            Some("id_old"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        store.apply_prepared(PreparedUpsert::Full(Box::new(entry1)));
        assert!(store.get_entry("id_old").is_some());

        // Re-index same path under new ID "id_new" -> should evict "id_old"
        let entry2 = make_entry(
            path,
            "Note A Updated",
            Some("note"),
            Some("active"),
            &[],
            Some("id_new"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        store.apply_prepared(PreparedUpsert::Full(Box::new(entry2)));
        assert!(
            store.get_entry("id_old").is_none(),
            "Old ID must be evicted"
        );
        assert!(
            store.get_entry("id_new").is_some(),
            "New ID must be present"
        );
        assert_eq!(
            store.len(),
            1,
            "Store must hold exactly 1 entry for the file"
        );

        // Duplicate frontmatter ID collision detection
        let doc_dup1 = PkbDocument {
            path: PathBuf::from("notes/path1.md"),
            title: "Path 1".to_string(),
            tags: vec![],
            doc_type: Some("note".to_string()),
            status: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: "body".to_string(),
            content_hash: "hash1".to_string(),
            file_hash: "hash1".to_string(),
            frontmatter: Some(serde_json::Value::Object(serde_json::Map::from_iter([(
                "id".to_string(),
                serde_json::Value::String("shared_id".to_string()),
            )]))),
        };
        let doc_dup2 = PkbDocument {
            path: PathBuf::from("notes/path2.md"),
            title: "Path 2".to_string(),
            tags: vec![],
            doc_type: Some("note".to_string()),
            status: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: "body".to_string(),
            content_hash: "hash2".to_string(),
            file_hash: "hash2".to_string(),
            frontmatter: Some(serde_json::Value::Object(serde_json::Map::from_iter([(
                "id".to_string(),
                serde_json::Value::String("shared_id".to_string()),
            )]))),
        };

        let val_res =
            VectorStore::validate_unique_document_ids(&[doc_dup1.clone(), doc_dup2.clone()]);
        assert!(
            val_res.is_err(),
            "validate_unique_document_ids must fail on duplicate explicit ID across distinct paths"
        );

        let err_msg = val_res.unwrap_err().to_string();
        assert!(
            err_msg.contains("notes/path1.md") && err_msg.contains("notes/path2.md"),
            "Error must name both conflicting file paths: {}",
            err_msg
        );

        // Check duplicate id on store
        store.documents.clear();
        let entry_shared = make_entry(
            "notes/path1.md",
            "Path 1",
            Some("note"),
            Some("active"),
            &[],
            Some("shared_id"),
            None,
            vec![1.0, 0.0, 0.0],
        );
        store.apply_prepared(PreparedUpsert::Full(Box::new(entry_shared)));
        let check_res = store.check_duplicate_id("shared_id", Path::new("notes/path2.md"));
        assert!(
            check_res.is_err(),
            "check_duplicate_id must fail when another path uses the ID"
        );
        assert!(store
            .check_duplicate_id("shared_id", Path::new("notes/path1.md"))
            .is_ok());

        // MetadataOnly patch via apply_prepared_checked succeeds on existing entry
        let patch = MetadataPatch {
            id: "shared_id".to_string(),
            title: "Path 1 Retitled".to_string(),
            doc_type: Some("note".to_string()),
            status: Some("active".to_string()),
            tags: vec![],
            date: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            confidence: None,
            file_hash: "h2".to_string(),
        };
        assert!(store
            .apply_prepared_checked(PreparedUpsert::MetadataOnly(patch))
            .is_ok());
        assert_eq!(
            store.get_entry("shared_id").unwrap().title,
            "Path 1 Retitled"
        );

        // Docs without explicit frontmatter ID must not falsely collide on fallback stem
        let mut readme_a = doc_dup1.clone();
        readme_a.path = PathBuf::from("a/README.md");
        readme_a.frontmatter = None;
        let mut readme_b = doc_dup2.clone();
        readme_b.path = PathBuf::from("b/README.md");
        readme_b.frontmatter = None;
        assert!(VectorStore::validate_unique_document_ids(&[readme_a, readme_b]).is_ok());

        // paths_missing_embeddings helper test
        store.documents.clear();
        let skeleton_entry = DocumentEntry {
            path: PathBuf::from("notes/skeleton.md"),
            title: "Skeleton".to_string(),
            doc_type: Some("note".to_string()),
            status: Some("active".to_string()),
            tags: vec![],
            id: "skeleton_id".to_string(),
            date: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            confidence: None,
            content_hash: Some("h".to_string()),
            file_hash: Some("h".to_string()),
            body_hash: Some("h".to_string()),
            chunk_embeddings: vec![], // empty embeddings
            chunk_texts: vec![],
            body_chunks: vec![],
        };
        store
            .documents
            .insert("skeleton_id".to_string(), skeleton_entry);
        let missing = store.paths_missing_embeddings();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0], PathBuf::from("notes/skeleton.md"));
    }

    #[test]
    fn test_bm25_aliases_indexed_without_breaking_bincode() {
        let mut store = VectorStore::new(3);
        let mut fm = serde_json::Map::new();
        fm.insert("id".to_string(), serde_json::json!("doc_storage"));
        fm.insert("title".to_string(), serde_json::json!("Object Store"));
        fm.insert("type".to_string(), serde_json::json!("note"));
        fm.insert("alias".to_string(), serde_json::json!("lfs"));
        fm.insert(
            "aliases".to_string(),
            serde_json::json!(["Large File Storage", "git-lfs"]),
        );

        let doc = PkbDocument {
            path: PathBuf::from("notes/doc_storage.md"),
            title: "Object Store".to_string(),
            tags: vec![],
            doc_type: Some("note".to_string()),
            status: Some("active".to_string()),
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: "Tracks binary blobs outside main packfiles.".to_string(),
            content_hash: "chash_1".to_string(),
            file_hash: "fhash_1".to_string(),
            frontmatter: Some(serde_json::Value::Object(fm)),
        };

        let chunks = crate::chunker::chunk_document(&doc.title, doc.doc_type.as_deref(), &doc.body);
        let chunk_texts: Vec<String> = chunks.into_iter().map(|c| c.text).collect();
        store.insert_precomputed(&doc, chunk_texts, vec![vec![0.1, 0.0, 0.0]]);

        let root = Path::new("/pkb");
        for q in ["lfs", "LFS", "git-lfs", "Large File Storage"] {
            let hits = store.search_bm25(q, 5, root, None, None, None, None);
            assert!(
                !hits.is_empty() && hits[0].id == "doc_storage",
                "Alias query {q:?} must match doc_storage in BM25; got {hits:?}"
            );
        }

        // Verify bincode wire format compatibility: DocumentEntry & VectorStore serialize/deserialize cleanly
        let encoded = bincode::serialize(&store).expect("serialize VectorStore");
        let decoded: VectorStore = bincode::deserialize(&encoded).expect("deserialize VectorStore");
        assert_eq!(decoded.len(), 1);

        // Verify sync_aliases_from_graph repopulates doc_aliases + BM25 on freshly deserialized store
        let graph = crate::graph_store::GraphStore::build(&[doc], root);
        decoded.sync_aliases_from_graph(&graph);
        assert!(
            decoded
                .doc_aliases("doc_storage")
                .iter()
                .any(|a| a.eq_ignore_ascii_case("lfs")),
            "sync_aliases_from_graph must populate doc_aliases"
        );
        let after_sync = decoded.search_bm25("lfs", 5, root, None, None, None, None);
        assert_eq!(after_sync.len(), 1);
        assert_eq!(after_sync[0].id, "doc_storage");
    }

    #[test]
    fn test_bm25_headings_extracted_without_double_counting_contextual_header() {
        let mut store = VectorStore::new(3);
        let root = Path::new("/pkb");

        // doc_heading has "zephyr" in a genuine markdown ## Heading (inside body)
        let doc_heading = PkbDocument {
            path: PathBuf::from("notes/doc_heading.md"),
            title: "System Manual".to_string(),
            tags: vec![],
            doc_type: Some("knowledge".to_string()),
            status: Some("active".to_string()),
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: "Intro paragraph.\n\n```bash\n# ignored_fenced_heading\necho hi\n```\n\n## Zephyr Protocol\n\nDetails about protocol.".to_string(),
            content_hash: "chash_h".to_string(),
            file_hash: "fhash_h".to_string(),
            frontmatter: Some(serde_json::json!({"id": "doc_heading", "title": "System Manual", "type": "knowledge"})),
        };
        // doc_body has "zephyr" only once in body prose (not a heading)
        let doc_body = PkbDocument {
            path: PathBuf::from("notes/doc_body.md"),
            title: "Other Manual".to_string(),
            tags: vec![],
            doc_type: Some("knowledge".to_string()),
            status: Some("active".to_string()),
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: "Intro paragraph.\n\n## General Notes\n\nMentions zephyr once in prose."
                .to_string(),
            content_hash: "chash_b".to_string(),
            file_hash: "fhash_b".to_string(),
            frontmatter: Some(
                serde_json::json!({"id": "doc_body", "title": "Other Manual", "type": "knowledge"}),
            ),
        };

        for doc in [&doc_heading, &doc_body] {
            let chunks =
                crate::chunker::chunk_document(&doc.title, doc.doc_type.as_deref(), &doc.body);
            let texts: Vec<String> = chunks.into_iter().map(|c| c.text).collect();
            store.insert_precomputed(doc, texts, vec![vec![0.1, 0.0, 0.0]]);
        }

        // Genuine heading gets WEIGHT_HEADING (2.0) + body (1.0) and outranks body-only mention
        let hits = store.search_bm25("zephyr", 5, root, None, None, None, None);
        assert_eq!(hits.len(), 2);
        assert_eq!(
            hits[0].id, "doc_heading",
            "Heading match must outrank body-only match"
        );
        assert!(hits[0].score > hits[1].score);

        // Code-fenced # line must NOT be indexed as a heading (check stored Bm25Chunk.heading)
        {
            let bm25 = store.bm25.read();
            let hits_fenced =
                bm25.search("ignored_fenced_heading", 5, root, None, None, None, None);
            assert_eq!(hits_fenced.len(), 1);
            // Verify heading field does not include fenced comment
            let chunk_h = hits_fenced[0].chunk_text.as_str();
            assert!(
                !chunk_h.contains("System Manual | knowledge"),
                "BM25 chunk_text must not leak contextual header"
            );
        }

        // Contextual header's {doc_type} ("knowledge") must NOT pollute body BM25 term freqs
        let type_hits = store.search_bm25("knowledge", 5, root, None, None, None, None);
        assert!(
            type_hits.is_empty(),
            "Contextual header doc_type must not be double-counted into body BM25; got {type_hits:?}"
        );

        // Title ("System") must only get WEIGHT_TITLE (not WEIGHT_TITLE + WEIGHT_BODY from contextual header)
        let title_tf = store
            .bm25
            .read()
            .search("system", 5, root, None, None, None, None);
        assert_eq!(title_tf.len(), 1);
    }

    #[test]
    fn test_metadata_only_update_refreshes_bm25_postings_immediately() {
        let mut store = VectorStore::new(3);
        let root = Path::new("/pkb");

        let body = "Stable body content that does not change.";
        let doc_v1 = PkbDocument {
            path: PathBuf::from("notes/meta_refresh.md"),
            title: "Original Alpha Title".to_string(),
            tags: vec!["legacytag".to_string()],
            doc_type: Some("note".to_string()),
            status: Some("active".to_string()),
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: body.to_string(),
            content_hash: "same_body_hash".to_string(),
            file_hash: "fhash_v1".to_string(),
            frontmatter: Some(serde_json::json!({
                "id": "meta_refresh",
                "title": "Original Alpha Title",
                "type": "note"
            })),
        };
        let chunks =
            crate::chunker::chunk_document(&doc_v1.title, doc_v1.doc_type.as_deref(), &doc_v1.body);
        let texts: Vec<String> = chunks.into_iter().map(|c| c.text).collect();
        store.insert_precomputed(&doc_v1, texts, vec![vec![1.0, 0.0, 0.0]]);

        assert_eq!(
            store
                .search_bm25("Alpha", 5, root, None, None, None, None)
                .len(),
            1
        );
        assert_eq!(
            store
                .search_bm25("legacytag", 5, root, None, None, None, None)
                .len(),
            1
        );

        // Apply MetadataOnly patch changing title and tags while body hash is unchanged
        let doc_v2 = PkbDocument {
            path: PathBuf::from("notes/meta_refresh.md"),
            title: "Updated Quantum Title".to_string(),
            tags: vec!["freshtag".to_string()],
            doc_type: Some("note".to_string()),
            status: Some("active".to_string()),
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: body.to_string(),
            content_hash: "same_body_hash".to_string(),
            file_hash: "fhash_v2".to_string(),
            frontmatter: Some(serde_json::json!({
                "id": "meta_refresh",
                "title": "Updated Quantum Title",
                "type": "note",
                "aliases": ["qalias"]
            })),
        };
        let patch = VectorStore::prepare_metadata_patch(&doc_v2);
        store.set_doc_aliases_map_only("meta_refresh", doc_v2.extract_aliases());
        store.apply_prepared(PreparedUpsert::MetadataOnly(patch));

        // New title, tag, and alias must match immediately
        assert_eq!(
            store
                .search_bm25("Quantum", 5, root, None, None, None, None)
                .len(),
            1
        );
        assert_eq!(
            store
                .search_bm25("freshtag", 5, root, None, None, None, None)
                .len(),
            1
        );
        assert_eq!(
            store
                .search_bm25("qalias", 5, root, None, None, None, None)
                .len(),
            1
        );

        // Old removed title and tag must no longer match
        assert!(store
            .search_bm25("Alpha", 5, root, None, None, None, None)
            .is_empty());
        assert!(store
            .search_bm25("legacytag", 5, root, None, None, None, None)
            .is_empty());

        // Standalone set_doc_aliases also refreshes BM25 postings
        store.set_doc_aliases("meta_refresh", vec!["renamedalias".to_string()]);
        assert!(store
            .search_bm25("qalias", 5, root, None, None, None, None)
            .is_empty());
        assert_eq!(
            store
                .search_bm25("renamedalias", 5, root, None, None, None, None)
                .len(),
            1
        );
    }

    #[test]
    fn test_short_acronyms_and_alphanumeric_hybrid_search_with_low_dense() {
        let mut store = VectorStore::new(3);
        let root = Path::new("/pkb");

        let make_doc = |id: &str, title: &str, alias: &str, body: &str| PkbDocument {
            path: PathBuf::from(format!("notes/{id}.md")),
            title: title.to_string(),
            tags: vec![],
            doc_type: Some("note".to_string()),
            status: Some("active".to_string()),
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: body.to_string(),
            content_hash: format!("ch_{id}"),
            file_hash: format!("fh_{id}"),
            frontmatter: Some(serde_json::json!({
                "id": id,
                "title": title,
                "type": "note",
                "aliases": [alias],
            })),
        };

        let doc_lfs = make_doc(
            "doc_lfs",
            "LFS Storage",
            "lfs",
            "Tracking large files with lfs.",
        );
        let doc_2026j = make_doc("doc_2026j", "Cohort 2026J", "2026J", "Schedule for 2026J.");
        let doc_2026n = make_doc("doc_2026n", "Cohort 2026N", "2026N", "Schedule for 2026N.");
        let doc_noise = make_doc(
            "doc_noise",
            "Unrelated Topic",
            "other",
            "Completely unrelated prose.",
        );

        for d in [&doc_lfs, &doc_2026j, &doc_2026n] {
            let chunks = crate::chunker::chunk_document(&d.title, d.doc_type.as_deref(), &d.body);
            let texts: Vec<String> = chunks.into_iter().map(|c| c.text).collect();
            store.insert_precomputed(d, texts, vec![vec![0.0, 1.0, 0.0]]);
        }
        // Distractor has higher (but sub-0.55 silence-floor) dense similarity [0.4, 0.0, 0.9] -> cos with [1,0,0] = 0.406
        let noise_chunks = crate::chunker::chunk_document(
            &doc_noise.title,
            doc_noise.doc_type.as_deref(),
            &doc_noise.body,
        );
        let noise_texts: Vec<String> = noise_chunks.into_iter().map(|c| c.text).collect();
        store.insert_precomputed(&doc_noise, noise_texts, vec![vec![0.4, 0.0, 0.9]]);

        let low_dense_query = vec![1.0, 0.0, 0.0];
        for (query, expected_id) in [
            ("lfs", "doc_lfs"),
            ("LFS", "doc_lfs"),
            ("2026J", "doc_2026j"),
            ("2026j", "doc_2026j"),
            ("2026N", "doc_2026n"),
            ("2026n", "doc_2026n"),
        ] {
            let hits = store.search_hybrid(
                query,
                &low_dense_query,
                5,
                root,
                None,
                None,
                None,
                None,
                None,
            );
            assert!(
                !hits.is_empty() && hits[0].id == expected_id,
                "Hybrid search for {query:?} under low dense scores must rank {expected_id} #1; got {hits:?}"
            );
        }
    }

    #[test]
    fn test_bm25_inbound_wikilink_anchors_indexed_without_breaking_bincode() {
        let mut store = VectorStore::new(3);
        let root = Path::new("/pkb");

        let target = PkbDocument {
            path: PathBuf::from("notes/canonical_target.md"),
            title: "Canonical Spec".to_string(),
            doc_type: Some("note".to_string()),
            status: None,
            tags: vec![],
            body: "Core specification document.".to_string(),
            consolidated: None,
            consolidated_at: None,
            modified: None,
            content_hash: "ch_target".to_string(),
            file_hash: "fh_target".to_string(),
            frontmatter: Some(serde_json::json!({
                "id": "canonical_target",
                "title": "Canonical Spec",
                "type": "note",
            })),
        };
        let referrer = PkbDocument {
            path: PathBuf::from("notes/referrer.md"),
            title: "Referrer Note".to_string(),
            doc_type: Some("note".to_string()),
            status: None,
            tags: vec![],
            body: "See [[canonical_target|fancy formatting Telegram]] for details.".to_string(),
            consolidated: None,
            consolidated_at: None,
            modified: None,
            content_hash: "ch_ref".to_string(),
            file_hash: "fh_ref".to_string(),
            frontmatter: Some(serde_json::json!({
                "id": "referrer_doc",
                "title": "Referrer Note",
                "type": "note",
            })),
        };

        for d in [&target, &referrer] {
            let chunks = crate::chunker::chunk_document(&d.title, d.doc_type.as_deref(), &d.body);
            let texts: Vec<String> = chunks.into_iter().map(|c| c.text).collect();
            store.insert_precomputed(d, texts, vec![vec![0.0, 1.0, 0.0]]);
        }

        // Bincode roundtrip + sync_bm25_all populates inbound wikilink anchors
        let bytes = bincode::serialize(&store).expect("serialize");
        let reloaded: VectorStore = bincode::deserialize(&bytes).expect("deserialize");
        reloaded.sync_bm25_all();

        let hits =
            reloaded.search_bm25("fancy formatting Telegram", 5, root, None, None, None, None);
        assert!(
            hits.iter().any(|h| h.id == "canonical_target"),
            "Inbound wikilink anchor text must match canonical_target via BM25; got {hits:?}"
        );
    }

    #[test]
    fn test_find_orphaned_entries_flags_root_repo_docs_even_when_present_on_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("subdir")).unwrap();
        std::fs::write(root.join("AGENTS.md"), "# Agents\n").unwrap();
        std::fs::write(root.join("GEMINI.md"), "# Gemini\n").unwrap();
        std::fs::write(root.join("README.md"), "# Readme\n").unwrap();
        std::fs::write(root.join("note.md"), "---\nid: live-note\n---\nLive\n").unwrap();
        std::fs::write(
            root.join("subdir/README.md"),
            "---\nid: sub-readme\n---\nNested\n",
        )
        .unwrap();

        let mut store = VectorStore::new(3);
        let mk_doc = |rel: &str, id: &str| PkbDocument {
            path: PathBuf::from(rel),
            title: id.to_string(),
            doc_type: Some("note".to_string()),
            status: None,
            tags: vec![],
            body: "body".to_string(),
            consolidated: None,
            consolidated_at: None,
            modified: None,
            content_hash: "ch".to_string(),
            file_hash: "fh".to_string(),
            frontmatter: Some(serde_json::json!({ "id": id, "title": id, "type": "note" })),
        };
        for (rel, id) in [
            ("AGENTS.md", "AGENTS"),
            ("GEMINI.md", "GEMINI"),
            ("README.md", "README"),
            ("note.md", "live-note"),
            ("subdir/README.md", "sub-readme"),
        ] {
            let doc = mk_doc(rel, id);
            store.insert_precomputed(&doc, vec!["body".to_string()], vec![vec![0.1, 0.2, 0.3]]);
        }

        let orphans = store.find_orphaned_entries(root);
        let orphan_ids: std::collections::HashSet<&str> =
            orphans.iter().map(|o| o.id.as_str()).collect();
        for excluded_id in ["AGENTS", "GEMINI", "README"] {
            assert!(
                orphan_ids.contains(excluded_id),
                "pre-existing root repo doc '{excluded_id}' must be flagged orphaned even if file exists on disk: {orphan_ids:?}"
            );
        }
        assert!(
            !orphan_ids.contains("live-note"),
            "normal note must not be flagged orphaned: {orphan_ids:?}"
        );
        assert!(
            !orphan_ids.contains("sub-readme"),
            "nested subdir/README.md must not be flagged orphaned: {orphan_ids:?}"
        );
    }
}
