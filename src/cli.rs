//! PKB — semantic search, task management, and MCP server for your knowledge base
//!
//! Provides subcommands: search, reindex, tasks, focus, mcp, ...

use mem::{
    document_crud, embeddings, eval, excalidraw, graph, graph_display, graph_store, lint,
    mcp_server, metrics, pkb, task_index, vectordb,
};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use parking_lot::RwLock;
use rmcp::ServiceExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Parser)]
#[command(
    name = "pkb",
    version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("BUILD_GIT_HASH"), ")"),
    about = "PKB — semantic search, task management, and MCP server for your knowledge base"
)]
struct Cli {
    /// Path to the PKB root directory (formerly --pkb-root, which is deprecated)
    #[arg(
        long = "root",
        visible_alias = "pkb-root",
        global = true,
        default_value_t = default_pkb_root()
    )]
    root: String,

    /// Path to the persistent vector database file (sidecar .stamps/.wal/.lock files live beside it)
    #[arg(long, global = true, env = "PKB_DB_PATH")]
    db_path: Option<PathBuf>,

    /// Default domain folder for new tasks when no parent domain is available (e.g. 'projects')
    #[arg(long = "default-domain", global = true, env = "PKB_DEFAULT_DOMAIN")]
    default_domain: Option<String>,

    #[arg(
        long = "model",
        global = true,
        env = "AOPS_MODEL_VARIANT",
        value_enum,
        help = "Embedding model weights: auto, quantized (int8), fp16, or fp32",
        long_help = "Embedding model weights: auto, quantized (int8), fp16, or fp32.\n\n\
            `auto` (default) prefers `quantized (int8)` if cached and falls back to `fp32` (never selects `fp16`).\n\
            `fp16` selects half-precision `model_fp16.onnx` (~1.1 GB, half the weight/VRAM footprint of `fp32`) for GPU reindexing; `quantized (int8)` runs ~10x slower under CUDA.\n\
            All three precision variants share one 1024-dim index, so an `fp32`- or `fp16`-built index can be served with `quantized (int8)` queries.\n\n\
            Note: `pkb search` queries the PKB server by default unless `--local` is passed; `--model` applies to local embedding paths (`search --local`, `reindex`, `bench-reindex`, `status`, `mcp`)."
    )]
    model: Option<ModelArg>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Clone, Copy, ValueEnum)]
enum ModelArg {
    Auto,
    Quantized,
    Fp16,
    Fp32,
}

impl ModelArg {
    fn as_str(self) -> &'static str {
        match self {
            ModelArg::Auto => "auto",
            ModelArg::Quantized => "quantized",
            ModelArg::Fp16 => "fp16",
            ModelArg::Fp32 => "fp32",
        }
    }
}

#[derive(Clone, ValueEnum)]
enum TaskFilter {
    /// Actionable leaf tasks with no unmet dependencies
    Ready,
    /// Tasks waiting on unfinished dependencies
    Blocked,
    /// All open tasks (excludes done/cancelled/failed/archived)
    All,
}

impl std::fmt::Display for TaskFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TaskFilter::Ready => write!(f, "ready"),
            TaskFilter::Blocked => write!(f, "blocked"),
            TaskFilter::All => write!(f, "all"),
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// Semantic search across your knowledge base
    Search {
        /// Search query
        query: Vec<String>,

        /// Maximum number of results
        #[arg(short = 'n', long, default_value_t = 5)]
        limit: usize,

        /// Filter by document type (e.g. 'task', 'workflow', 'note', '!task', or comma-separated)
        #[arg(short = 'T', long = "type")]
        doc_type: Option<String>,

        /// Show full snippets (not truncated)
        #[arg(short, long)]
        full: bool,

        /// Only show documents with date >= YYYY-MM-DD
        #[arg(long)]
        since: Option<String>,

        /// Only show documents with date <= YYYY-MM-DD
        #[arg(long)]
        before: Option<String>,

        /// PKB MCP server to query (default: $PKB_MCP_URL). Searching the
        /// server is the default; it is required unless --local is given.
        #[arg(long, value_name = "URL", conflicts_with = "local")]
        server: Option<String>,

        /// Search the local index in-process instead of the PKB server
        /// (loads the embedding and reranker models; slow)
        #[arg(long)]
        local: bool,
    },

    /// List documents with optional filters (type, tag, status)
    #[command(alias = "docs", alias = "list")]
    Documents {
        /// Filter by document type (e.g. task, template, note, memory, !task)
        #[arg(short = 'T', long = "type")]
        doc_type: Option<String>,

        /// Filter by tag
        #[arg(short = 't', long = "tag")]
        tag: Option<String>,

        /// Filter by status
        #[arg(short = 's', long = "status")]
        status: Option<String>,

        /// Maximum number of documents to return
        #[arg(short = 'n', long)]
        limit: Option<usize>,

        /// Offset for pagination
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },

    /// Add a file to the index
    Add {
        /// Path(s) to markdown files to add
        files: Vec<PathBuf>,
    },

    /// Reindex all PKB files
    Reindex {
        /// Force reindex even if files unchanged
        #[arg(short, long)]
        force: bool,

        /// Max ONNX sessions (default: auto from CPU count)
        #[arg(short, long)]
        sessions: Option<usize>,

        /// Threads per ONNX session (default: 2)
        #[arg(short, long)]
        threads: Option<usize>,

        /// Chunks per ONNX sub-batch (default: 32)
        #[arg(short, long)]
        batch_size: Option<usize>,
    },

    /// Benchmark reindex: process a few stale docs with tunable parallelism
    BenchReindex {
        /// Number of stale documents to process (default 4)
        #[arg(short = 'n', long, default_value_t = 4)]
        count: usize,

        /// Max ONNX sessions (default: auto from CPU count)
        #[arg(short, long)]
        sessions: Option<usize>,

        /// Threads per ONNX session (default: 2)
        #[arg(short, long)]
        threads: Option<usize>,

        /// Chunks per ONNX sub-batch (default: 32)
        #[arg(short, long)]
        batch_size: Option<usize>,

        /// Force re-embed even if docs are up-to-date (picks random docs)
        #[arg(short, long)]
        force: bool,
    },

    /// Show index status
    Status,

    /// List tasks (ready, blocked, or all) — tree view by default
    Tasks {
        /// Which tasks to show
        #[arg(default_value = "ready", value_enum)]
        filter: TaskFilter,

        /// Filter by project
        #[arg(short, long)]
        project: Option<String>,

        /// Show flat table instead of tree
        #[arg(long)]
        flat: bool,

        /// Sort order: default (flow display order), gain, loss_averted,
        /// decision_value, gain_per_effort, loss_averted_per_effort, due, id
        #[arg(short, long)]
        sort: Option<String>,
    },

    /// Show top focus tasks — what to work on right now
    Focus {
        /// Maximum number of focus picks
        #[arg(short = 'n', long, default_value_t = 5)]
        limit: usize,
    },

    /// Show details, metadata, and local graph context for any document
    #[command(alias = "task")]
    Show {
        /// Document ID (flexible resolution)
        id: String,
    },

    /// Show the dependency neighbourhood of a task: upstream blockers, the
    /// task itself, and downstream dependents — as a single ASCII tree.
    #[command(alias = "neighbourhood")]
    Deps {
        /// Task ID
        id: String,

        /// Recursion depth in each direction (default: 2)
        #[arg(short, long, default_value_t = 2)]
        depth: usize,

        /// Hide soft (informational) dependencies
        #[arg(long)]
        no_soft: bool,

        /// Hide parent-child edges in the downstream view
        /// (relevant for epics/projects)
        #[arg(long)]
        no_children: bool,

        /// Strip ANSI colour codes — produces clean text suitable for LLM tools
        #[arg(long)]
        plain: bool,

        /// Legacy: kept for backwards compat. The new view is always a tree.
        #[arg(long, hide = true)]
        tree: bool,
    },

    /// Show network metrics for a document or all tasks
    Metrics {
        /// Document/task ID (omit for summary)
        id: Option<String>,
    },

    /// Create a new task
    New {
        /// Task title
        title: Vec<String>,

        /// Parent task ID
        #[arg(long)]
        parent: Option<String>,

        /// Allow creating the task even if --parent does not resolve to an
        /// existing node. Without this flag, an unresolvable parent ID is a
        /// hard error (prevents silent orphan creation).
        #[arg(long)]
        allow_missing_parent: bool,

        /// Intent band (0=Critical, 1=Active intent, 2=Active work, 3=Planned, 4=Backlog)
        #[arg(short, long, alias = "priority")]
        intent: Option<i32>,

        /// Project name
        #[arg(long)]
        project: Option<String>,

        /// Tags (comma-separated)
        #[arg(short, long, value_delimiter = ',')]
        tags: Option<Vec<String>>,

        /// Dependencies (comma-separated task IDs)
        #[arg(long = "depends-on", value_delimiter = ',')]
        depends_on: Option<Vec<String>>,

        /// Assignee
        #[arg(long)]
        assignee: Option<String>,

        /// Complexity/Size
        #[arg(short, long)]
        complexity: Option<String>,

        /// Override subdirectory placement
        #[arg(long)]
        dir: Option<String>,

        /// Markdown body
        #[arg(long)]
        body: Option<String>,
    },

    /// Create a sub-task attached to a parent task (dot-notation ID, e.g. demo-0001.1)
    Subtask {
        /// Parent task ID
        parent_id: String,

        /// Sub-task title
        title: Vec<String>,

        /// Body text / description
        #[arg(short, long)]
        body: Option<String>,
    },

    /// Create a new document (note, knowledge, memory, or any type)
    Remember {
        /// Document title
        title: Vec<String>,

        /// Document type (default: note). Examples: note, knowledge, memory, insight, observation
        #[arg(short = 'T', long = "type", default_value = "note")]
        doc_type: String,

        /// Tags (comma-separated)
        #[arg(short, long, value_delimiter = ',')]
        tags: Option<Vec<String>>,

        /// Status
        #[arg(short, long)]
        status: Option<String>,

        /// Intent band (0=Critical, 1=Active intent, 2=Active work, 3=Planned, 4=Backlog)
        #[arg(short, long, alias = "priority")]
        intent: Option<i32>,

        /// Parent document ID
        #[arg(long)]
        parent: Option<String>,

        /// Project name
        #[arg(long)]
        project: Option<String>,

        /// Source context (e.g. session ID)
        #[arg(long)]
        source: Option<String>,

        /// Body text
        #[arg(short, long)]
        body: Option<String>,

        /// Override subdirectory placement
        #[arg(long)]
        dir: Option<String>,
    },

    /// Append timestamped content to an existing document
    Append {
        /// Document ID (flexible resolution)
        id: String,

        /// Content to append
        #[arg(allow_hyphen_values = true)]
        content: Vec<String>,

        /// Target section heading (e.g. "Log", "References")
        #[arg(long)]
        section: Option<String>,
    },

    /// Delete a task or memory by ID
    Delete {
        /// Task or memory ID
        id: String,
    },

    /// Mark a task as done
    Done {
        /// Task ID
        id: String,
    },

    /// Update task frontmatter fields
    Update {
        /// Task ID
        id: String,

        /// Status (inbox, ready, queued, in_progress, review, blocked, paused, someday, done, cancelled, partial, failed, archived)
        #[arg(short, long)]
        status: Option<String>,

        /// Intent band (0=Critical, 1=Active intent, 2=Active work, 3=Planned, 4=Backlog)
        #[arg(short, long, alias = "priority")]
        intent: Option<i32>,

        /// Project name
        #[arg(long)]
        project: Option<String>,

        /// Assignee
        #[arg(short, long)]
        assignee: Option<String>,

        /// Tags (comma-separated, replaces existing)
        #[arg(short, long, value_delimiter = ',')]
        tags: Option<Vec<String>>,
    },

    /// Show full knowledge neighbourhood for a node
    Context {
        /// Node ID, task ID, filename stem, or title
        id: String,

        /// Neighbourhood radius in hops
        #[arg(long, default_value_t = 2)]
        hops: usize,
    },

    /// Find shortest paths between two nodes
    Trace {
        /// Source node (ID, filename, or title)
        from: String,

        /// Target node (ID, filename, or title)
        to: String,

        /// Maximum paths to show
        #[arg(short = 'n', long, default_value_t = 3)]
        max_paths: usize,
    },

    /// Find orphan nodes with no valid parent
    Orphans {
        /// Filter by node type (e.g. task, project, note)
        #[arg(short = 'T', long = "type")]
        node_type: Option<String>,

        /// Filter by project
        #[arg(short = 'P', long)]
        project: Option<String>,
    },

    /// Export knowledge graph
    Graph {
        /// Output format: json, graphml, mcp-index, excalidraw, all
        #[arg(short, long, default_value = "all")]
        format: String,

        /// Output file base name (for 'all' format) or path (for single format)
        #[arg(short, long)]
        output: Option<String>,

        /// Focus node ID for ego network layout (used by excalidraw format)
        #[arg(short = 'F', long)]
        focus: Option<String>,

        /// Number of hops for ego network layout (default: 2)
        #[arg(short = 'H', long, default_value_t = 2)]
        hops: usize,
    },

    /// Search memories by semantic similarity
    Recall {
        /// Search query
        query: Vec<String>,

        /// Filter by tags (comma-separated)
        #[arg(short, long, value_delimiter = ',')]
        tags: Option<Vec<String>>,

        /// Maximum number of results
        #[arg(short = 'n', long, default_value_t = 10)]
        limit: usize,
    },

    /// List or search tags across the knowledge base
    Tags {
        /// Tags to search for (comma-separated). Omit to show tag summary.
        #[arg(value_delimiter = ',')]
        search_tags: Option<Vec<String>>,

        /// Filter by document type
        #[arg(short = 'T', long = "type")]
        doc_type: Option<String>,

        /// Show only counts
        #[arg(long)]
        count: bool,
    },

    /// Delete a memory by ID
    Forget {
        /// Memory ID
        id: String,
    },

    /// List memories
    Memories {
        /// Filter by tags (comma-separated)
        #[arg(short, long, value_delimiter = ',')]
        tags: Option<Vec<String>>,

        /// Maximum number of results
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
    },

    /// Show what completing a task would unblock — downstream view of the
    /// dependency neighbourhood (`pkb deps` shows both directions).
    Blocks {
        /// Task ID
        id: String,

        /// Recursion depth (default: 3)
        #[arg(short, long, default_value_t = 3)]
        depth: usize,

        /// Strip ANSI colour codes — clean text for LLM tools
        #[arg(long)]
        plain: bool,

        /// Legacy: kept for backwards compat.
        #[arg(long, hide = true)]
        tree: bool,
    },

    /// Rename an ID across the entire PKB (updates all references)
    RenameId {
        /// The old ID to find
        old: String,

        /// The new ID to replace it with
        new: String,
    },

    /// Merge source nodes into a canonical node, reparenting all their children
    ///
    /// Redirects all references (parent, depends_on, blocks, wikilinks, etc.) from
    /// each source ID to the canonical ID, then archives the source nodes
    /// (status=done, superseded_by=canonical). Unlike rename-id, the source file
    /// is preserved as an archived record.
    MergeNode {
        /// ID of the canonical node to merge into (must already exist)
        canonical_id: String,

        /// One or more source node IDs to merge and archive
        #[arg(long = "source", required = true)]
        source_ids: Vec<String>,

        /// Preview changes without writing anything
        #[arg(long)]
        dry_run: bool,
    },

    /// Lint and format PKB files (frontmatter validation, markdown hygiene, reference checks)
    Lint {
        /// Specific files to lint (omit to lint entire PKB)
        files: Vec<PathBuf>,

        /// Auto-fix fixable issues in place (optionally scoped, e.g. `--fix tier`)
        #[arg(long, num_args = 0..=1, default_missing_value = "all", value_name = "SCOPE")]
        fix: Option<String>,

        /// Check cross-references (parent, depends_on, wikilinks) — slower, requires full scan
        #[arg(long)]
        refs: bool,

        /// Only report broken wikilinks (implies --refs)
        #[arg(long)]
        broken_links: bool,

        /// Only show errors (suppress warnings and style)
        #[arg(long)]
        errors_only: bool,

        /// Output format: text (default), json
        #[arg(long, default_value = "text")]
        format: String,
    },

    /// Run search evaluation with golden queries
    Eval {
        /// Number of results per query (default: 10)
        #[arg(short = 'k', long, default_value_t = 10)]
        top_k: usize,
    },

    /// Batch operations on the task graph
    #[command(subcommand)]
    Batch(BatchCommands),

    /// Excalidraw visual canvas operations (export, diff, sync)
    #[command(subcommand)]
    Excalidraw(ExcalidrawCommands),

    /// One-shot data migrations over the PKB
    #[command(subcommand)]
    Migrate(MigrateCommands),

    /// Show graph health statistics
    GraphStats {
        /// Filter by project
        #[arg(short, long)]
        project: Option<String>,
    },

    /// Start the MCP server on stdio (for Claude, Cursor, etc.)
    Mcp {
        /// Serve over HTTP/SSE instead of stdio
        #[arg(long)]
        http: bool,

        /// HTTP listen port (default: 8026)
        #[arg(long, default_value_t = 8026)]
        port: u16,

        /// HTTP listen address (default: 127.0.0.1)
        #[arg(long, default_value = "127.0.0.1")]
        host: String,

        /// Allowed values for the incoming `Host` header (rmcp 1.5+ enforces
        /// a loopback-only allowlist by default and 403s everything else).
        /// Pass each public hostname:port the server is reachable as, e.g.
        /// `--allowed-hosts pkb.example.ts.net:8026`. Repeat the
        /// flag or comma-separate to allow multiple. When empty, falls back
        /// to rmcp's default loopback allowlist.
        #[arg(long, value_delimiter = ',')]
        allowed_hosts: Vec<String>,
    },

    /// Start the PKB Language Server Protocol (LSP) server on stdio (for VS Code, etc.)
    Lsp {
        /// Accept --stdio flag passed automatically by LSP clients (VS Code, etc.)
        #[arg(long)]
        stdio: bool,
    },

    /// Find potential duplicate tasks
    Duplicates {
        /// Filter by project
        #[arg(short, long)]
        project: Option<String>,

        /// Detection mode: title, semantic, or both
        #[arg(long, default_value = "title")]
        mode: String,

        /// Title similarity threshold (0.0-1.0, default: 0.7)
        #[arg(long, default_value_t = 0.7)]
        title_threshold: f64,

        /// Semantic similarity threshold (0.0-1.0, default: 0.85)
        #[arg(long, default_value_t = 0.85)]
        semantic_threshold: f64,

        /// Maximum clusters to show
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
    },

    /// Show MCP tool usage telemetry
    Stats {
        /// Sort by: count (default), bytes, latency, errors
        #[arg(short, long, default_value = "count")]
        sort: String,
    },

    /// Find nodes semantically similar to a given node
    Similarity {
        /// Node ID (flexible resolution)
        id: String,

        /// Similarity threshold (0.0-1.0, default: 0.85)
        #[arg(short, long, default_value_t = 0.85)]
        threshold: f64,

        /// Maximum results to show
        #[arg(short = 'n', long, default_value_t = 10)]
        limit: usize,
    },

    /// Run empirical analysis on semantic similarity across the whole PKB
    SimilarityBench {
        /// Similarity threshold (0.0-1.0, default: 0.85)
        #[arg(short, long, default_value_t = 0.85)]
        threshold: f64,
    },
}

#[derive(Subcommand)]
pub enum ExcalidrawCommands {
    /// Export graph or ego-network to an Excalidraw JSON canvas
    Export {
        /// Destination file path for Excalidraw JSON canvas
        output_path: PathBuf,

        /// Focus node ID for ego network layout (omit to export the union of the top-10 focus picks' ego neighborhoods)
        #[arg(short, long)]
        focus: Option<String>,

        /// Number of hops for ego network layout (default: 2)
        #[arg(short = 'H', long, default_value_t = 2)]
        hops: usize,
    },

    /// Compute 3-way diff between canvas and live PKB
    Diff {
        /// Path to modified Excalidraw JSON canvas
        canvas_path: PathBuf,

        /// Optional base snapshot path for 3-way diff
        #[arg(short, long)]
        base: Option<PathBuf>,

        /// Output raw JSON diff instead of human-readable summary
        #[arg(long)]
        json: bool,
    },

    /// Apply visual mutations from Excalidraw canvas to PKB markdown files
    Sync {
        /// Path to modified Excalidraw JSON canvas
        canvas_path: PathBuf,

        /// Optional base snapshot path for 3-way diff
        #[arg(short, long)]
        base: Option<PathBuf>,

        /// Preview changes without modifying files on disk
        #[arg(long)]
        dry_run: bool,

        /// Synchronize dependency edge removals by removing target from depends_on in frontmatter
        #[arg(long)]
        sync_edge_removals: bool,
    },
}

#[derive(Subcommand)]
pub enum BatchCommands {
    /// Update frontmatter fields across multiple tasks
    Update {
        /// Set a field: key=value (repeatable)
        #[arg(long = "set", value_name = "KEY=VALUE")]
        set_fields: Option<Vec<String>>,

        /// Remove a field (repeatable)
        #[arg(long = "unset", value_name = "KEY")]
        unset_fields: Option<Vec<String>>,

        /// Add a tag (repeatable)
        #[arg(long = "add-tag", value_name = "TAG")]
        add_tags: Option<Vec<String>>,

        /// Remove a tag (repeatable)
        #[arg(long = "remove-tag", value_name = "TAG")]
        remove_tags: Option<Vec<String>>,

        /// Dry run — preview changes without writing
        #[arg(long)]
        dry_run: bool,

        /// Skip confirmation prompt
        #[arg(long)]
        yes: bool,

        #[command(flatten)]
        filters: BatchFilterArgs,
    },

    /// Move multiple tasks to a new parent
    Reparent {
        /// ID of new parent (flexible resolution)
        #[arg(long)]
        new_parent: String,

        /// Don't cascade parent's project field
        #[arg(long)]
        no_cascade: bool,

        /// Dry run — preview changes without writing
        #[arg(long)]
        dry_run: bool,

        /// Skip confirmation prompt
        #[arg(long)]
        yes: bool,

        #[command(flatten)]
        filters: BatchFilterArgs,
    },

    /// Archive tasks (set status to done). Dry-run by default.
    Archive {
        /// Actually execute (archive is dry-run by default)
        #[arg(long)]
        execute: bool,

        /// Archive reason (appended to task body)
        #[arg(long)]
        reason: Option<String>,

        /// Skip confirmation prompt
        #[arg(long)]
        yes: bool,

        #[command(flatten)]
        filters: BatchFilterArgs,
    },

    /// Merge duplicate tasks into a canonical task
    Merge {
        /// ID of the canonical task to keep
        #[arg(long)]
        canonical: String,

        /// IDs of tasks to merge into canonical (comma-separated)
        #[arg(long, value_delimiter = ',')]
        merge: Vec<String>,

        /// Dry run — preview changes without writing
        #[arg(long)]
        dry_run: bool,
    },

    /// Create epic containers and reparent tasks under them
    CreateEpics {
        /// Load epic definitions from YAML file
        #[arg(long)]
        from: String,

        /// Parent for all new epics
        #[arg(long)]
        parent: Option<String>,

        /// Project for all new epics
        #[arg(long)]
        project: Option<String>,

        /// Dry run — preview changes without writing
        #[arg(long)]
        dry_run: bool,
    },

    /// Change document type and move to correct directory
    Reclassify {
        /// New document type (task, memory, note, knowledge, project, epic, goal)
        #[arg(long)]
        new_type: String,

        /// Dry run — preview changes without writing
        #[arg(long)]
        dry_run: bool,

        #[command(flatten)]
        filters: BatchFilterArgs,
    },
}

#[derive(Subcommand)]
enum MigrateCommands {
    /// Convert illegal `parent: <target/goal>` edges into `contributes_to`
    /// edges (targets are not structural parents). Idempotent and dry-runnable.
    TargetParents {
        /// Preview changes without writing (default: applies changes)
        #[arg(long)]
        dry_run: bool,

        /// Output format: text (default), json
        #[arg(long, default_value = "text")]
        format: String,
    },
    /// Flow migration commands.
    Flow {
        /// Preview changes without writing
        #[arg(long)]
        dry_run: bool,

        /// Apply flow migration
        #[arg(long)]
        apply: bool,

        /// Revert flow migration using ledger path
        #[arg(long)]
        revert: Option<std::path::PathBuf>,

        /// Inspect migration status and list statusless tasks
        #[arg(long)]
        status: bool,

        /// Cleanup legacy fields using ledger path
        #[arg(long)]
        cleanup: Option<std::path::PathBuf>,

        /// Confirm destructive cleanup
        #[arg(long)]
        confirm: bool,
    },
}

/// Shared filter arguments for batch commands.
#[derive(clap::Args, Debug, Clone)]
pub struct BatchFilterArgs {
    /// Explicit task IDs (comma-separated)
    #[arg(long, value_delimiter = ',')]
    ids: Option<Vec<String>>,

    /// Filter by project
    #[arg(long)]
    project: Option<String>,

    /// Include tasks without a project when filtering by project
    #[arg(long)]
    include_untagged: bool,

    /// Filter by parent (direct children)
    #[arg(long)]
    parent: Option<String>,

    /// Filter by subtree (all descendants)
    #[arg(long)]
    subtree: Option<String>,

    /// Filter by status
    #[arg(long)]
    status: Option<String>,

    /// Filter by exact intent
    #[arg(long, alias = "priority")]
    intent: Option<i32>,

    /// Filter by minimum intent (>=)
    #[arg(long, alias = "priority_gte")]
    intent_gte: Option<i32>,

    /// Filter by tags (must have ALL, comma-separated)
    #[arg(long, value_delimiter = ',')]
    tags: Option<Vec<String>>,

    /// Filter by document type
    #[arg(long = "type")]
    doc_type: Option<String>,

    /// Filter by age: older than N days (format: "90d")
    #[arg(long)]
    older_than: Option<String>,

    /// Filter by staleness: not modified in N days (format: "60d")
    #[arg(long)]
    stale: Option<String>,

    /// Filter orphan tasks (no parent, no project)
    #[arg(long)]
    orphan: bool,

    /// Filter by title substring (case-insensitive)
    #[arg(long)]
    title_contains: Option<String>,

    /// Filter by complexity
    #[arg(long)]
    complexity: Option<String>,
}

fn default_pkb_root() -> String {
    std::env::var("ACA_DATA").unwrap_or_default()
}

fn resolve_db_path(explicit: Option<PathBuf>, pkb_root: &Path) -> PathBuf {
    explicit
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| pkb_root.join("pkb_vectors.bin"))
}

fn is_blank_search_query(query_text: &str) -> bool {
    query_text.trim().is_empty()
}

struct OtelGuard(Option<opentelemetry_sdk::trace::SdkTracerProvider>);

impl Drop for OtelGuard {
    fn drop(&mut self) {
        if let Some(provider) = self.0.take() {
            if let Err(e) = provider.shutdown() {
                eprintln!("Warning: failed to shut down OpenTelemetry tracer provider: {e}");
            }
        }
    }
}

#[derive(Debug)]
struct ExitCodeError(u8);

impl std::fmt::Display for ExitCodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "process exited with status {}", self.0)
    }
}

impl std::error::Error for ExitCodeError {}

fn command_name(command: &Commands) -> &'static str {
    match command {
        Commands::Search { .. } => "search",
        Commands::Documents { .. } => "documents",
        Commands::Add { .. } => "add",
        Commands::Reindex { .. } => "reindex",
        Commands::BenchReindex { .. } => "bench-reindex",
        Commands::Status => "status",
        Commands::Tasks { .. } => "tasks",
        Commands::Focus { .. } => "focus",
        Commands::Show { .. } => "show",
        Commands::Deps { .. } => "deps",
        Commands::Metrics { .. } => "metrics",
        Commands::New { .. } => "new",
        Commands::Subtask { .. } => "subtask",
        Commands::Remember { .. } => "remember",
        Commands::Append { .. } => "append",
        Commands::Delete { .. } => "delete",
        Commands::Done { .. } => "done",
        Commands::Update { .. } => "update",
        Commands::Context { .. } => "context",
        Commands::Trace { .. } => "trace",
        Commands::Orphans { .. } => "orphans",
        Commands::Graph { .. } => "graph",
        Commands::Recall { .. } => "recall",
        Commands::Tags { .. } => "tags",
        Commands::Forget { .. } => "forget",
        Commands::Memories { .. } => "memories",
        Commands::Blocks { .. } => "blocks",
        Commands::RenameId { .. } => "rename-id",
        Commands::MergeNode { .. } => "merge-node",
        Commands::Lint { .. } => "lint",
        Commands::Eval { .. } => "eval",
        Commands::Batch(_) => "batch",
        Commands::Excalidraw(_) => "excalidraw",
        Commands::Migrate(_) => "migrate",
        Commands::GraphStats { .. } => "graph-stats",
        Commands::Mcp { .. } => "mcp",
        Commands::Lsp { .. } => "lsp",
        Commands::Duplicates { .. } => "duplicates",
        Commands::Stats { .. } => "stats",
        Commands::Similarity { .. } => "similarity",
        Commands::SimilarityBench { .. } => "similarity-bench",
    }
}

fn load_store(db_path: &Path, dim: usize) -> Result<Arc<RwLock<vectordb::VectorStore>>> {
    Ok(Arc::new(RwLock::new(
        vectordb::VectorStore::load_or_create(db_path, dim)?,
    )))
}

/// Build the knowledge graph from the PKB directory, optionally including similarity edges.
fn load_graph(
    pkb_root: &std::path::Path,
    _db_path: &std::path::Path,
    opt_store: Option<&vectordb::VectorStore>,
) -> graph_store::GraphStore {
    use rayon::prelude::*;
    let files = crate::pkb::scan_directory(pkb_root);
    let docs: Vec<crate::pkb::PkbDocument> = files
        .par_iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, pkb_root))
        .collect();

    match opt_store {
        Some(store) => graph_store::GraphStore::build_with_store(&docs, pkb_root, store),
        None => graph_store::GraphStore::build(&docs, pkb_root),
    }
}

/// Detect whether the local PKB checkout is likely stale relative to a remote MCP server.
///
/// The CLI reads from the local filesystem; when a remote MCP server (e.g. one set
/// via `PKB_MCP_URL`) is the canonical writer, freshly-created nodes are not visible
/// to the CLI until the local checkout is synced (typically a 5-min cron pull).
///
/// Returns `Some(reason)` if we believe the local view is stale, `None` otherwise.
fn detect_stale_local_pkb(pkb_root: &std::path::Path) -> Option<String> {
    // Only warn if a remote MCP server is configured. If `PKB_MCP_URL` is unset,
    // the local CLI and MCP server are reading the same disk and there's no gap.
    let mcp_url = std::env::var("PKB_MCP_URL").ok()?;
    if mcp_url.is_empty() {
        return None;
    }

    // Try to find the most recent git commit timestamp under pkb_root.
    // If git is unavailable or the dir is not a repo, fall back to "warn".
    let output = mem::cmd::BoundedCommand::new("git")
        .arg("-C")
        .arg(pkb_root)
        .args(["log", "-1", "--format=%ct"])
        .output()
        .ok()?;

    if !output.status.success() {
        return Some(format!(
            "PKB_MCP_URL is set ({mcp_url}) but local PKB at {} is not a git repo — \
             cannot verify freshness",
            pkb_root.display()
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let last_commit_ts: i64 = stdout.trim().parse().ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let age_secs = now.saturating_sub(last_commit_ts);

    // 60s threshold — if the last sync was more than a minute ago, freshly-created
    // nodes from the remote MCP may not have landed yet.
    if age_secs > 60 {
        let mins = age_secs / 60;
        Some(format!(
            "local PKB last synced {mins}m ago (remote MCP at {mcp_url}); \
             cron pulls every 5m"
        ))
    } else {
        None
    }
}

/// Print a loud, actionable warning when an ID lookup fails AND we suspect the
/// local CLI view lags the canonical MCP server.
fn print_staleness_warning(pkb_root: &std::path::Path, missing_id: &str) {
    if let Some(reason) = detect_stale_local_pkb(pkb_root) {
        eprintln!();
        eprintln!("\x1b[33m  ⚠  Possible CLI ↔ MCP visibility gap\x1b[0m");
        eprintln!("     {reason}");
        eprintln!("     If '{missing_id}' was just created via MCP tools, the local checkout");
        eprintln!("     hasn't synced yet. Try one of:");
        eprintln!("       • query via MCP: get_task / search (canonical, always fresh)");
        eprintln!("       • wait for next cron sync (~5m) or run repo-sync-cron.sh manually");
        eprintln!();
    }
}

/// Run `pkb search` against the PKB MCP server and print results in the
/// same layout as the local search.
fn remote_search(
    server: Option<&str>,
    query_text: &str,
    limit: usize,
    doc_type: Option<&str>,
    full: bool,
    since: Option<&str>,
    before: Option<&str>,
) -> Result<()> {
    if is_blank_search_query(query_text) {
        eprintln!("Error: search query cannot be empty");
        return Err(ExitCodeError(1).into());
    }
    let url = mem::remote::resolve_server_url(server)?;

    let mut args = serde_json::json!({
        "query": query_text,
        "limit": limit,
        "format": "json",
        "detail": if full { "chunk" } else { "snippet" },
    });
    for (key, val) in [("type", doc_type), ("since", since), ("before", before)] {
        if let Some(v) = val {
            args[key] = serde_json::Value::String(v.to_string());
        }
    }

    let result = mem::remote::call_tool(&url, "search", args)?;
    let results = result
        .get("structuredContent")
        .and_then(|s| s.get("results"))
        .and_then(|r| r.as_array())
        .cloned()
        .unwrap_or_default();

    if results.is_empty() {
        println!("No results found for: {query_text}");
        return Ok(());
    }

    println!();
    let mut first_id = String::new();
    for (i, r) in results.iter().enumerate() {
        let get = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or("");
        let id_str = get("id");
        if i == 0 {
            first_id = id_str.to_string();
        }
        let score = r.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
        let tags: Vec<&str> = r
            .get("tags")
            .and_then(|t| t.as_array())
            .map(|a| a.iter().filter_map(|t| t.as_str()).collect())
            .unwrap_or_default();
        let tags = if tags.is_empty() {
            String::new()
        } else {
            format!("  [{}]", tags.join(", "))
        };
        let type_badge = match get("type") {
            "" | "untyped" => " \x1b[2m[untyped]\x1b[0m".to_string(),
            t => format!(" \x1b[33m[{t}]\x1b[0m"),
        };
        println!(
            "  \x1b[1;36m{}.\x1b[0m \x1b[1m{}\x1b[0m{type_badge} {}{tags}",
            i + 1,
            get("title"),
            score_to_bar(score),
        );
        if !id_str.is_empty() {
            println!("     \x1b[36m{id_str}\x1b[0m");
        }
        let extract = get("extract");
        let snippet = if full {
            extract.to_string()
        } else {
            truncate_snippet(extract, 120)
        };
        if !snippet.is_empty() {
            println!("     {snippet}");
        }
        println!();
    }
    if !first_id.is_empty() {
        println!("  \x1b[2mTip: pkb task {first_id}  — show full details\x1b[0m");
    }
    Ok(())
}

fn format_embeddings_label(embedder: &embeddings::Embedder) -> String {
    if embedder.is_dummy() {
        format!("dummy ({}-dim zero vectors)", embedder.dimension())
    } else {
        format!(
            "BGE-M3 ONNX ({}-dim, {})",
            embedder.dimension(),
            embedder.model_file_name()
        )
    }
}

fn service_name_for_command(command: &Commands) -> &'static str {
    match command {
        Commands::Mcp { .. } => "mem-mcp",
        Commands::Lsp { .. } => "pkb-lsp",
        _ => "pkb-cli",
    }
}

fn default_otel_filter() -> tracing_subscriber::EnvFilter {
    tracing_subscriber::EnvFilter::new("info").add_directive("rmcp=warn".parse().unwrap())
}

fn extract_env_parent_context() -> Option<opentelemetry::Context> {
    use opentelemetry::propagation::{TextMapCompositePropagator, TextMapPropagator};
    use opentelemetry::trace::TraceContextExt;
    use opentelemetry_sdk::propagation::{BaggagePropagator, TraceContextPropagator};

    let traceparent = std::env::var("TRACEPARENT").ok()?;
    let trimmed_tp = traceparent.trim();
    if trimmed_tp.is_empty() {
        return None;
    }
    let mut carrier = std::collections::HashMap::new();
    carrier.insert("traceparent".to_string(), trimmed_tp.to_string());
    for (env_key, header_key) in [("TRACESTATE", "tracestate"), ("BAGGAGE", "baggage")] {
        if let Ok(val) = std::env::var(env_key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                carrier.insert(header_key.to_string(), trimmed.to_string());
            }
        }
    }
    let mut parent_cx = opentelemetry::global::get_text_map_propagator(|p| p.extract(&carrier));
    if !parent_cx.span().span_context().is_valid() {
        let fallback = TextMapCompositePropagator::new(vec![
            Box::new(TraceContextPropagator::new()),
            Box::new(BaggagePropagator::new()),
        ]);
        parent_cx = fallback.extract(&carrier);
    }
    parent_cx
        .span()
        .span_context()
        .is_valid()
        .then_some(parent_cx)
}

fn create_cli_span(command: &Commands) -> tracing::Span {
    let span = tracing::info_span!("pkb.cli", command = command_name(command), surface = "cli",);
    if let Some(parent_cx) = extract_env_parent_context() {
        use tracing_opentelemetry::OpenTelemetrySpanExt;
        let _ = span.set_parent(parent_cx);
    }
    span
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    // The embedder reads its model variant from the environment; forward the
    // --model switch there before anything constructs an Embedder.
    if let Some(model) = cli.model {
        std::env::set_var(mem::embeddings::ModelVariant::ENV, model.as_str());
    }
    if std::env::args().any(|arg| arg == "--pkb-root" || arg.starts_with("--pkb-root=")) {
        eprintln!("warning: --pkb-root is deprecated, please use --root instead");
    }
    let command = cli.command.unwrap_or(Commands::Focus { limit: 20 });
    let is_protocol_server = matches!(command, Commands::Mcp { .. } | Commands::Lsp { .. });

    // Protocol server mode: info-level logging to stderr (stdout is protocol).
    // CLI mode: only warnings.
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        let mut filter =
            tracing_subscriber::EnvFilter::new(if is_protocol_server { "info" } else { "warn" });
        if matches!(command, Commands::Mcp { .. }) {
            // Keep rmcp transport noise below INFO so `pkb::tool_call` remains
            // the one INFO line per transaction.
            filter = filter.add_directive("rmcp=warn".parse().unwrap());
        }
        filter
    });

    use tracing::Instrument;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    use tracing_subscriber::Layer;

    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(env_filter);

    let result = {
        let _otel_guard = OtelGuard(mem::otel::init_telemetry_with_service(
            service_name_for_command(&command),
        ));

        if let Some(provider) = &_otel_guard.0 {
            use opentelemetry::trace::TracerProvider;
            let tracer = provider.tracer("mem");
            let otel_filter = tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| default_otel_filter());
            let otel_layer = tracing_opentelemetry::layer()
                .with_tracer(tracer)
                .with_filter(otel_filter);
            tracing_subscriber::registry()
                .with(fmt_layer)
                .with(otel_layer)
                .init();
        } else {
            tracing_subscriber::registry().with(fmt_layer).init();
        }

        // Run inside the root CLI span in this block so `pkb.cli` ends before
        // `OtelGuard::drop` flushes and shuts down the tracer provider on every path.
        if !is_protocol_server {
            let cli_span = create_cli_span(&command);
            run_cli(cli.root, cli.db_path, cli.default_domain, command)
                .instrument(cli_span)
                .await
        } else {
            run_cli(cli.root, cli.db_path, cli.default_domain, command).await
        }
    };

    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            if let Some(exit) = err.downcast_ref::<ExitCodeError>() {
                std::process::ExitCode::from(exit.0)
            } else {
                eprintln!("Error: {err:?}");
                std::process::ExitCode::FAILURE
            }
        }
    }
}

async fn run_cli(
    root: String,
    cli_db_path: Option<PathBuf>,
    cli_default_domain: Option<String>,
    command: Commands,
) -> Result<()> {
    // `pkb search` goes to the PKB server unless --local is given. The URL
    // comes from --server or $PKB_MCP_URL; there is no fallback.
    if let Commands::Search {
        query,
        limit,
        doc_type,
        full,
        since,
        before,
        server,
        local: false,
    } = &command
    {
        return remote_search(
            server.as_deref(),
            &query.join(" "),
            *limit,
            doc_type.as_deref(),
            *full,
            since.as_deref(),
            before.as_deref(),
        );
    }

    let pkb_root = if !root.is_empty() {
        PathBuf::from(mem::document_crud::expand_env_vars(&root))
    } else if let Ok(aca) = std::env::var("ACA_DATA") {
        PathBuf::from(mem::document_crud::expand_env_vars(&aca))
    } else if matches!(command, Commands::Lsp { .. }) {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
    } else {
        eprintln!("error: ACA_DATA environment variable is not set");
        return Err(ExitCodeError(1).into());
    };

    let db_path = resolve_db_path(cli_db_path, &pkb_root);

    let default_domain = match cli_default_domain
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match document_crud::normalize_domain_name(raw) {
            Ok(dom) => Some(dom),
            Err(e) => {
                eprintln!("error: {e}");
                return Err(ExitCodeError(1).into());
            }
        },
        None => None,
    };

    // Disable GPU for quick interactive commands unless explicitly overridden.
    // We explicitly list interactive commands here instead of whitelisting batch ops
    // so that any new, unknown commands will safely default to using the GPU,
    // avoiding silent massive performance regressions in heavy processing tasks.
    let disables_gpu = matches!(
        command,
        Commands::Search { .. }
            | Commands::Documents { .. }
            | Commands::Add { .. }
            | Commands::Tasks { .. }
            | Commands::Focus { .. }
            | Commands::Show { .. }
            | Commands::Deps { .. }
            | Commands::Metrics { .. }
            | Commands::Lsp { .. }
            | Commands::New { .. }
            | Commands::Subtask { .. }
            | Commands::Remember { .. }
            | Commands::Append { .. }
            | Commands::Delete { .. }
            | Commands::Done { .. }
            | Commands::Update { .. }
            | Commands::Context { .. }
            | Commands::Trace { .. }
            | Commands::Orphans { .. }
            | Commands::Graph { .. }
            | Commands::Excalidraw { .. }
            | Commands::Recall { .. }
            | Commands::Tags { .. }
            | Commands::Forget { .. }
            | Commands::Memories { .. }
            | Commands::Blocks { .. }
            | Commands::RenameId { .. }
            | Commands::MergeNode { .. }
            | Commands::Lint { .. }
            | Commands::Eval { .. }
            | Commands::GraphStats { .. }
            | Commands::Duplicates { .. }
            | Commands::Stats { .. }
            | Commands::Similarity { .. }
            | Commands::Batch(BatchCommands::Reparent { .. })
            | Commands::Batch(BatchCommands::Archive { .. })
            | Commands::Batch(BatchCommands::Merge { .. })
            | Commands::Batch(BatchCommands::CreateEpics { .. })
            | Commands::Batch(BatchCommands::Reclassify { .. })
            | Commands::Migrate(..)
    );
    if disables_gpu && std::env::var("AOPS_GPU").is_err() {
        std::env::set_var("AOPS_GPU", "0");
    }

    // Exclusive lock for index updates (single-writer model: pkb mcp and CLI writers
    // acquire the exclusive lock at startup and fail fast if already held).
    let needs_exclusive_lock = matches!(
        command,
        Commands::Reindex { .. }
            | Commands::BenchReindex { .. }
            | Commands::Add { .. }
            | Commands::Forget { .. }
            | Commands::Mcp { .. }
    );

    let mut _index_lock = if needs_exclusive_lock {
        Some(vectordb::VectorStore::acquire_lock(&db_path)?)
    } else {
        None
    };
    let _lock_guard = if let Some(ref mut l) = _index_lock {
        Some(l.try_write().map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                anyhow::anyhow!(
                    "Index lock ({}) is held by another writer process. Failing fast — only one writer may hold the index lock at a time.",
                    db_path.with_extension("lock").display()
                )
            } else {
                anyhow::anyhow!("Failed to acquire index lock: {e}")
            }
        })?)
    } else {
        None
    };

    // Only load embedder + vector store for commands that need them
    let needs_embedder = matches!(
        command,
        Commands::Search { .. }
            | Commands::Add { .. }
            | Commands::Reindex { .. }
            | Commands::BenchReindex { .. }
            | Commands::Status
            | Commands::Recall { .. }
            | Commands::Eval { .. }
            | Commands::Mcp { .. }
    );

    // Some commands need the store but not the embedder
    let needs_store_only = matches!(
        command,
        Commands::Documents { .. }
            | Commands::Tags { .. }
            | Commands::Memories { .. }
            | Commands::Forget { .. }
            | Commands::Duplicates { .. }
            | Commands::Similarity { .. }
            | Commands::SimilarityBench { .. }
    );

    let (embedder, store) = if needs_embedder {
        let mut e = embeddings::Embedder::new()?;
        // Apply parallelism overrides for reindex/bench-reindex
        let overrides = match &command {
            Commands::Reindex {
                sessions,
                threads,
                batch_size,
                ..
            }
            | Commands::BenchReindex {
                sessions,
                threads,
                batch_size,
                ..
            } => Some((
                sessions.unwrap_or(0),
                threads.unwrap_or(0),
                batch_size.unwrap_or(0),
            )),
            _ => None,
        };
        if let Some((s, t, b)) = overrides {
            e = e.with_overrides(s, t, b);
        }
        e.log_info();
        let e = Arc::new(e);
        let s = load_store(&db_path, e.dimension())?;
        (Some(e), Some(s))
    } else if needs_store_only {
        let s = load_store(&db_path, embeddings::EMBEDDING_DIM)?;
        (None, Some(s))
    } else {
        (None, None)
    };

    match command {
        Commands::Search {
            query,
            limit,
            doc_type,
            full,
            since,
            before,
            ..
        } => {
            let embedder = embedder.as_ref().unwrap();
            let store = store.as_ref().unwrap();
            let query_text = query.join(" ");
            if is_blank_search_query(&query_text) {
                eprintln!("Error: search query cannot be empty");
                return Err(ExitCodeError(1).into());
            }

            if let Err(e) = mem::date_filter::DateFilter::parse(since.as_deref(), before.as_deref())
            {
                eprintln!("Error: {e}");
                return Err(ExitCodeError(1).into());
            }

            let query_embedding = embedder.encode_query(&query_text)?;
            let reranker =
                mem::rerank::CrossEncoderReranker::new(mem::rerank::RerankerConfig::default());
            let ranking_config = mem::ranking::RankingConfig {
                rerank_top_n: reranker.config().top_n_candidates,
                ..Default::default()
            };
            let results = store.read().try_search_hybrid_with_config(
                &query_text,
                &query_embedding,
                limit,
                &pkb_root,
                since.as_deref(),
                before.as_deref(),
                doc_type.as_deref(),
                Some(&reranker),
                None,
                &(),
                None,
                &ranking_config,
            )?;

            if results.is_empty() {
                println!("No results found for: {query_text}");
                return Ok(());
            }

            println!();
            let mut first_id = String::new();
            for (i, result) in results.iter().enumerate() {
                let score_bar = score_to_bar(result.score);
                let tags = if result.tags.is_empty() {
                    String::new()
                } else {
                    format!("  [{}]", result.tags.join(", "))
                };
                let type_badge = match result.doc_type.as_deref() {
                    Some(t) => format!(" \x1b[33m[{t}]\x1b[0m"),
                    None => " \x1b[2m[untyped]\x1b[0m".to_string(),
                };

                // Show ID prominently if available
                let id_str = result.id.as_str();
                if i == 0 && !id_str.is_empty() {
                    first_id = id_str.to_string();
                }

                println!(
                    "  \x1b[1;36m{}.\x1b[0m \x1b[1m{}\x1b[0m{type_badge} {score_bar}{tags}",
                    i + 1,
                    result.title,
                );
                if !id_str.is_empty() {
                    println!(
                        "     \x1b[36m{id_str}\x1b[0m  \x1b[2m{}\x1b[0m",
                        result.path.display()
                    );
                } else {
                    println!("     \x1b[2m{}\x1b[0m", result.path.display());
                }

                if !result.snippet.is_empty() || !result.chunk_text.is_empty() {
                    let snippet = if full {
                        result.chunk_text.clone()
                    } else {
                        truncate_snippet(&result.snippet, 120)
                    };
                    if !snippet.is_empty() {
                        println!("     {snippet}");
                    }
                }
                println!();
            }

            // Navigation hint
            if !first_id.is_empty() {
                println!("  \x1b[2mTip: pkb task {first_id}  — show full details\x1b[0m");
            }
        }

        Commands::Documents {
            doc_type,
            tag,
            status,
            limit,
            offset,
        } => {
            let store = store.as_ref().unwrap();
            let results = store.read().list_documents(
                tag.as_deref(),
                doc_type.as_deref(),
                status.as_deref(),
                &pkb_root,
            );
            let total = results.len();
            if total == 0 {
                println!("No documents found matching filters.");
                return Ok(());
            }

            let page: Vec<_> = results
                .into_iter()
                .skip(offset)
                .take(limit.unwrap_or(total))
                .collect();
            let showing = page.len();

            println!(
                "\x1b[1m{total} documents found\x1b[0m (showing {showing}, offset {offset})\n"
            );

            for r in &page {
                let id = &r.id;
                let type_str = r
                    .doc_type
                    .as_deref()
                    .map(|t| format!(" \x1b[33m[{t}]\x1b[0m"))
                    .unwrap_or_default();
                let tags_str = if !r.tags.is_empty() {
                    format!(" \x1b[2m({})\x1b[0m", r.tags.join(", "))
                } else {
                    String::new()
                };
                println!(
                    "  - \x1b[1m{}\x1b[0m{type_str}{tags_str} — \x1b[36m`{}`\x1b[0m",
                    r.title, id
                );
            }
        }

        Commands::Add { files } => {
            let embedder = embedder.as_ref().unwrap();
            let store = store.as_ref().unwrap();
            if files.is_empty() {
                eprintln!("Error: specify at least one file to add");
                return Err(ExitCodeError(1).into());
            }

            let mut added = 0;
            let mut failed = 0;

            for file in &files {
                let path = if file.is_absolute() {
                    file.clone()
                } else {
                    std::env::current_dir()?.join(file)
                };

                if !path.exists() {
                    eprintln!("  \x1b[31m✗\x1b[0m {}: file not found", path.display());
                    failed += 1;
                    continue;
                }

                match pkb::parse_file_relative(&path, &pkb_root) {
                    Some(doc) => {
                        let title = doc.title.clone();
                        match store.write().upsert(&doc, embedder) {
                            Ok(()) => {
                                println!("  \x1b[32m✓\x1b[0m {title}");
                                added += 1;
                            }
                            Err(e) => {
                                eprintln!("  \x1b[31m✗\x1b[0m {}: {e}", path.display());
                                failed += 1;
                            }
                        }
                    }
                    None => {
                        eprintln!("  \x1b[31m✗\x1b[0m {}: failed to parse", path.display());
                        failed += 1;
                    }
                }
            }

            // Save
            store.read().save(&db_path)?;
            println!(
                "\n{added} added, {failed} failed, {} total",
                store.read().len()
            );
        }

        Commands::Reindex {
            force,
            sessions: _,
            threads: _,
            batch_size: _,
        } => {
            let embedder = embedder.as_ref().unwrap();
            let store = store.as_ref().unwrap();
            let (indexed, removed, total) = index_pkb(&pkb_root, &db_path, store, embedder, force)?;
            store.read().save(&db_path)?;

            println!("✓ {total} documents ({indexed} indexed, {removed} removed)");
        }

        Commands::BenchReindex {
            count,
            sessions: _,
            threads: _,
            batch_size: _,
            force,
        } => {
            let embedder = embedder.as_ref().unwrap();
            let store = store.as_ref().unwrap();
            bench_reindex(&pkb_root, &db_path, store, embedder, count, force)?;
        }

        Commands::Status => {
            let embedder = embedder.as_ref().unwrap();
            let store = store.as_ref().unwrap();
            let s = store.read();
            let total = s.len();
            let db_size = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);

            println!("PKB root:    {}", pkb_root.display());
            println!("DB path:     {}", db_path.display());
            println!("Embeddings:  {}", format_embeddings_label(embedder));
            println!("Documents:   {total}");
            println!("DB size:     {:.1} MB", db_size as f64 / 1_048_576.0);

            // Index freshness
            let num_stale_documents = mem::check_index_staleness(&pkb_root, store);
            if num_stale_documents > 0 {
                println!(
                    "Index:       {}⚠ stale — {} document(s) need re-indexing{}",
                    colors::YELLOW,
                    num_stale_documents,
                    colors::RESET
                );
            } else {
                println!("Index:       {}✓ fresh{}", colors::GREEN, colors::RESET);
            }

            // Graph stats
            let gs = load_graph(&pkb_root, &db_path, None);
            println!(
                "Graph:       {} nodes, {} edges",
                gs.node_count(),
                gs.edge_count()
            );

            let ready = gs.ready_tasks().len();
            let blocked = gs.blocked_tasks().len();
            let all = gs.all_tasks().len();
            println!(
                "Tasks:       {} open ({} ready, {} blocked)",
                all, ready, blocked
            );
        }

        Commands::Tasks {
            filter,
            project: _,
            flat,
            sort,
        } => {
            let gs = load_graph(&pkb_root, &db_path, None);

            let tasks: Vec<&graph::GraphNode> = match filter {
                TaskFilter::Blocked => gs.blocked_tasks(),
                TaskFilter::All => gs.all_tasks(),
                TaskFilter::Ready => gs.ready_tasks(),
            };

            // Apply --sort if specified
            let mut tasks: Vec<&graph::GraphNode> = tasks;
            let today = chrono::Utc::now().date_naive();
            let buffer_days = mem::display_rank::DISPLAY_CLIFF_BUFFER_DAYS;

            // Ordering (AC1/AC6): flow display order via the same comparator the
            // MCP `list_tasks` handler uses, or the explicit `--sort` key.
            let task_sort = sort
                .as_deref()
                .and_then(mem::display_rank::TaskSort::from_str_loose)
                .unwrap_or(mem::display_rank::TaskSort::Default);
            graph_store::GraphStore::sort_by_display_with_sort(
                &mut tasks,
                task_sort,
                today,
                buffer_days,
            );

            if tasks.is_empty() {
                println!("No {} tasks found.", filter);
                return Ok(());
            }

            if flat {
                // ── Flat table ──
                let width = term_width();
                println!();
                print_dashboard(&tasks, &filter);
                println!();
                println!(
                    "  {}PRI  {:<45}  {:>7}  {:>7}  {:>10}  {:<14}{}",
                    colors::BOLD,
                    "TITLE",
                    "GAIN",
                    "LOSS",
                    "DUE",
                    "ID",
                    colors::RESET
                );
                println!("  {}", "\u{2500}".repeat(width.saturating_sub(4)));

                for task in &tasks {
                    let pri = task.intent.unwrap_or(4);
                    let color = pri_color(pri);
                    let gain_str = task
                        .flow
                        .as_ref()
                        .and_then(|f| f.gain)
                        .map(|g| format!("{:.2}", g))
                        .unwrap_or_else(|| "-".to_string());
                    let loss_str = task
                        .flow
                        .as_ref()
                        .and_then(|f| f.loss_averted)
                        .map(|l| format!("{:.2}", l))
                        .unwrap_or_else(|| "-".to_string());
                    let due_str = task.due.as_deref().unwrap_or("-");
                    let tid = task.task_id.as_deref().unwrap_or(&task.id);
                    let age = days_since_created(task.created.as_deref())
                        .map(|d| format!("  {}", format_staleness(d)))
                        .unwrap_or_default();
                    println!(
                        "  {color}P{pri}{}   {:<45}  {:>7}  {:>7}  {:>10}  {}[{tid}]{}{age}",
                        colors::RESET,
                        task.label,
                        gain_str,
                        loss_str,
                        due_str,
                        colors::DIM_GRAY,
                        colors::RESET,
                    );
                }
                println!(
                    "\n  {}{} {} tasks{}",
                    colors::DIM,
                    tasks.len(),
                    filter,
                    colors::RESET
                );
            } else {
                // ── Tree view (default) ──
                let width = term_width();

                // ── Dashboard ──
                println!();
                print_dashboard(&tasks, &filter);

                // ── Focus picks (only for default ready view) ──
                if matches!(filter, TaskFilter::Ready) {
                    let pick_ids = gs.focus_picks(5);
                    let picks: Vec<&graph::GraphNode> =
                        pick_ids.iter().filter_map(|id| gs.get_node(id)).collect();
                    if !picks.is_empty() {
                        println!();
                        println!(
                            "  {}\u{2501}\u{2501} Today\u{2019}s Focus \u{2501}\u{2501}{}",
                            colors::BOLD_WHITE,
                            colors::RESET
                        );
                        println!();
                        for pick in &picks {
                            println!("    {}", format_task_line(pick, width.saturating_sub(4)));
                        }
                        println!();
                        println!(
                            "  {}{}{}",
                            colors::DIM,
                            "\u{2500}".repeat(width.saturating_sub(4)),
                            colors::RESET
                        );
                    }
                }

                // ── Task tree ──
                let total = tasks.len();
                println!();

                let lines = graph_display::render_nested_task_ascii_tree(&gs, &tasks, width, false);
                for line in &lines {
                    println!("{line}");
                }
                println!(
                    "\n  {}{} {} tasks{}",
                    colors::DIM,
                    total,
                    filter,
                    colors::RESET
                );
            }
        }

        Commands::Focus { limit } => {
            let gs = load_graph(&pkb_root, &db_path, None);
            let pick_ids = gs.focus_picks(limit);

            if pick_ids.is_empty() {
                println!("No focus tasks.");
                return Ok(());
            }

            let width = term_width();

            println!();
            for id in &pick_ids {
                if let Some(pick) = gs.get_node(id) {
                    println!("  {}", format_task_line(pick, width.saturating_sub(2)));
                }
            }
            println!();
        }

        Commands::Show { id } => {
            let gs = load_graph(&pkb_root, &db_path, None);

            match gs.resolve(&id) {
                Some(node) => {
                    println!();
                    println!("  \x1b[1m{}\x1b[0m", node.label);
                    println!(
                        "  \x1b[2m{}\x1b[0m",
                        abs_node_path(&node.path, &pkb_root).display()
                    );
                    println!();

                    // --- Metadata ---
                    if let Some(ref t) = node.node_type {
                        println!("  Type:     {t}");
                    }
                    if let Some(ref s) = node.status {
                        println!("  Status:   {s}");
                    }
                    if let Some(p) = node.intent {
                        println!("  Intent:   {p}");
                    }
                    if let Some(ref due) = node.due {
                        println!("  Due:      {due}");
                    }
                    if let Some(ref a) = node.assignee {
                        println!("  Assignee: {a}");
                    }
                    if !node.tags.is_empty() {
                        println!("  Tags:     {}", node.tags.join(", "));
                    }
                    if let Some(ref created) = node.created {
                        println!("  Created:  {created}");
                    }

                    // --- Context (ASCII Graph) ---
                    println!("\n  \x1b[1mContext:\x1b[0m");
                    let graph_lines = graph_display::render_ascii_graph(&gs, &node.id);
                    for line in graph_lines {
                        println!("    {line}");
                    }

                    // --- Flow figures ---
                    if let Some(ref flow) = node.flow {
                        println!("\n  \x1b[1mFlow:\x1b[0m");
                        if let Some(gain) = flow.gain {
                            println!("    Gain:            {:.2}", gain);
                        }
                        if let Some(loss) = flow.loss_averted {
                            println!("    Loss averted:    {:.2}", loss);
                        }
                        if let Some(dec) = flow.decision_value {
                            println!("    Decision value:  {:.2}", dec);
                        }
                        println!("    Status:          {:?}", flow.flow_status);
                        for (target, val) in &flow.stake {
                            println!("    Stake [{}]:      {:.2}", target, val);
                        }
                        for (target, val) in &flow.loop_extra {
                            println!("    Loop extra [{}]: {:.2}", target, val);
                        }
                        if let Some((_routes, _trunc, explanation)) = gs.routes_for_node(&node.id) {
                            if !explanation.is_empty() {
                                println!("    Explanation:     {explanation}");
                            }
                        }
                    }

                    // --- Body ---
                    let file_path = abs_node_path(&node.path, &pkb_root);
                    if let Ok(content) = std::fs::read_to_string(&file_path) {
                        let body = if content.starts_with("---") {
                            content.splitn(3, "---").nth(2).unwrap_or("").trim()
                        } else {
                            content.trim()
                        };
                        if !body.is_empty() {
                            println!("\n  \x1b[1mBody:\x1b[0m");
                            for line in body.lines() {
                                println!("  {line}");
                            }
                        }
                    }

                    // Navigation hints
                    let node_id = node.task_id.as_deref().unwrap_or(&node.id);
                    println!();
                    println!(
                        "  \x1b[2mTip: pkb context {node_id}  — show full knowledge neighbourhood\x1b[0m"
                    );
                }
                None => {
                    eprintln!("Document not found: {id}");
                    print_staleness_warning(&pkb_root, &id);
                    return Err(ExitCodeError(1).into());
                }
            }
        }

        Commands::Deps {
            id,
            depth,
            no_soft,
            no_children,
            plain,
            tree: _,
        } => {
            let gs = load_graph(&pkb_root, &db_path, None);
            let target = match gs.resolve(&id) {
                Some(n) => n,
                None => {
                    eprintln!("Task not found: {id}");
                    print_staleness_warning(&pkb_root, &id);
                    return Err(ExitCodeError(1).into());
                }
            };
            let opts = graph_display::NeighbourhoodOpts {
                upstream_depth: depth,
                downstream_depth: depth,
                include_soft: !no_soft,
                include_children: !no_children,
                plain,
            };
            println!();
            for line in graph_display::render_neighbourhood(&gs, &target.id, &opts) {
                println!("  {line}");
            }
            println!();
            if !plain {
                println!("  \x1b[2mTip: pkb context {id}  — semantic + graph neighbourhood\x1b[0m");
                println!();
            }
        }

        Commands::Metrics { id } => {
            let gs = load_graph(&pkb_root, &db_path, None);
            let node_ids: Vec<String> = gs.nodes().map(|n| n.id.clone()).collect();
            let edges = gs.edges();

            match id {
                Some(ref nid) => {
                    let node = gs.get_node(nid);
                    if node.is_none() {
                        eprintln!("Node not found: {nid}");
                        return Err(ExitCodeError(1).into());
                    }
                    let node = node.unwrap();
                    let m = metrics::compute_network_metrics(nid, &node_ids, edges);
                    if let Some(m) = m {
                        println!();
                        println!("  \x1b[1m{}\x1b[0m", node.label);
                        println!("  In-degree:           {}", m.in_degree);
                        println!("  Out-degree:          {}", m.out_degree);
                        println!("  Betweenness:         {:.4}", m.betweenness);
                        println!("  PageRank:            {:.4}", m.pagerank);
                        println!();
                    }
                }
                None => {
                    let pr = metrics::compute_pagerank(&node_ids, edges);
                    let bc = metrics::compute_betweenness_centrality(&node_ids, edges);
                    let degrees = metrics::compute_degrees(&node_ids, edges);

                    let trunc = |s: &str, max: usize| -> String {
                        if s.chars().count() > max {
                            let t: String = s.chars().take(max - 3).collect();
                            format!("{}...", t)
                        } else {
                            s.to_string()
                        }
                    };

                    // Helper: print a centrality table (top 15 nodes)
                    let print_centrality = |title: &str,
                                            primary_hdr: &str,
                                            secondary_hdr: &str,
                                            primary: &std::collections::HashMap<String, f64>,
                                            secondary: &std::collections::HashMap<String, f64>| {
                        let mut sorted: Vec<_> = primary.iter().collect();
                        sorted.sort_by(|a, b| b.1.partial_cmp(a.1).unwrap_or(std::cmp::Ordering::Equal));
                        println!();
                        println!("  \x1b[1m=== Top 15 by {} ===\x1b[0m", title);
                        println!("  {:<35} {:>8} {:>8} {:>6} {:>6}", "NODE", primary_hdr, secondary_hdr, "IN", "OUT");
                        println!("  {}", "-".repeat(67));
                        for (id, score) in sorted.iter().take(15) {
                            let id_str: &str = id;
                            let label = gs.get_node(id_str).map(|n| n.label.as_str()).unwrap_or("?");
                            let sec = secondary.get(id_str).copied().unwrap_or(0.0);
                            let (ind, outd) = degrees.get(id_str).copied().unwrap_or((0, 0));
                            println!("  {:<35} {:>8.4} {:>8.4} {:>6} {:>6}", trunc(label, 35), score, sec, ind, outd);
                        }
                    };

                    print_centrality("PageRank", "PAGERANK", "BETWEEN", &pr, &bc);
                    print_centrality("Betweenness", "BETWEEN", "PAGERANK", &bc, &pr);

                    // Helper: print a ready-tasks table (top 20)
                    let print_ready = |title: &str, nodes: &[&graph::GraphNode]| {
                        println!();
                        println!("  \x1b[1m=== Top 20 {} ===\x1b[0m", title);
                        println!(
                            "  {:<35} {:>4} {:>8} {:>8}",
                            "TASK", "PRI", "PAGERANK", "BETWEEN"
                        );
                        println!("  {}", "-".repeat(59));
                        for node in nodes.iter().take(20) {
                            let p = pr.get(node.id.as_str()).copied().unwrap_or(0.0);
                            let b = bc.get(node.id.as_str()).copied().unwrap_or(0.0);
                            println!(
                                "  {:<35} P{:<3} {:>8.4} {:>8.4}",
                                trunc(&node.label, 35),
                                node.intent.unwrap_or(4),
                                p,
                                b
                            );
                        }
                    };

                    let ready_nodes = gs.ready_tasks();

                    let mut ready_by_pr: Vec<_> = ready_nodes
                        .iter()
                        .map(|node| {
                            let p = pr.get(node.id.as_str()).copied().unwrap_or(0.0);
                            (*node, p)
                        })
                        .collect();
                    ready_by_pr
                        .sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                    let sorted_by_pr: Vec<_> = ready_by_pr.iter().map(|(n, _)| *n).collect();
                    print_ready("Ready Tasks by PageRank", &sorted_by_pr);

                    println!(
                        "\n  {} nodes, {} edges, {} ready tasks",
                        gs.node_count(),
                        gs.edge_count(),
                        ready_nodes.len()
                    );
                    println!();
                }
            }
        }

        Commands::New {
            title,
            parent,
            allow_missing_parent,
            intent,
            project,
            tags,
            depends_on,
            assignee,
            complexity,
            dir,
            body,
        } => {
            let title_str = title.join(" ");
            if title_str.is_empty() {
                eprintln!("Error: title cannot be empty");
                return Err(ExitCodeError(1).into());
            }

            let project_opt = project.filter(|s| !s.is_empty());
            let mut gs_cache: Option<crate::graph_store::GraphStore> = None;
            if project_opt.is_none() {
                let mut resolves_project = false;
                if let Some(ref parent_id) = parent {
                    let gs = load_graph(&pkb_root, &db_path, None);
                    if let Some(parent_node) = gs.resolve(parent_id) {
                        if parent_node.project.is_some() {
                            resolves_project = true;
                        }
                    }
                    gs_cache = Some(gs);
                }
                if !resolves_project {
                    eprintln!(
                        "Warning: task has no explicit project and parent does not resolve a project node."
                    );
                }
            }

            // Referential-integrity check: reject (or warn on) an unresolvable
            // parent ID. Default = reject — silently dropping the parent edge
            // accretes orphans no one notices.
            let mut parent_domain: Option<String> = None;
            if let Some(ref parent_id) = parent {
                let gs = gs_cache.unwrap_or_else(|| load_graph(&pkb_root, &db_path, None));
                if gs.resolve(parent_id).is_none() {
                    if allow_missing_parent {
                        eprintln!(
                            "Warning: parent ID '{parent_id}' not found in PKB. \
                             Proceeding because --allow-missing-parent was given. \
                             The created task will reference a non-existent parent."
                        );
                    } else {
                        eprintln!(
                            "Error: parent ID '{parent_id}' not found in PKB. \
                             Create the parent first, fix the ID, or pass \
                             --allow-missing-parent to override."
                        );
                        return Err(ExitCodeError(1).into());
                    }
                }
                // Targets/goals are black holes — they cannot be structural parents.
                if let Err(msg) = gs.reject_target_as_parent(parent_id) {
                    eprintln!("Error: {msg}");
                    return Err(ExitCodeError(1).into());
                }
                parent_domain = gs.resolve_domain_for_node(parent_id, &pkb_root);
            }

            let resolved_dir = dir.or_else(|| {
                let project_norm = project_opt
                    .as_deref()
                    .and_then(|p| document_crud::validate_project_slug(p).ok());
                Some(document_crud::resolve_task_subdir(
                    &pkb_root,
                    Some("task"),
                    parent_domain.as_deref(),
                    default_domain.as_deref(),
                    project_norm.as_deref(),
                ))
            });

            let fields = document_crud::TaskFields {
                title: title_str,
                parent,
                intent,
                project: project_opt,
                tags: tags.unwrap_or_default(),
                depends_on: depends_on.unwrap_or_default(),
                assignee,
                complexity,
                dir: resolved_dir,
                body,
                ..Default::default()
            };

            match document_crud::create_task(&pkb_root, fields) {
                Ok(path) => {
                    // Extract ID from filename (e.g. "item-a1b2c3d4-some-title.md" -> "item-a1b2c3d4")
                    let id = extract_id_from_path(&path);
                    let title_display = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    println!("Created \x1b[1m{id}\x1b[0m: {title_display}");
                    println!("  \x1b[2m{}\x1b[0m", path.display());
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    return Err(ExitCodeError(1).into());
                }
            }
        }

        Commands::Subtask {
            parent_id,
            title,
            body,
        } => {
            let title_str = title.join(" ");
            if title_str.is_empty() {
                eprintln!("Error: title cannot be empty");
                return Err(ExitCodeError(1).into());
            }

            let subtask_root = {
                let gs = load_graph(&pkb_root, &db_path, None);
                let domain = gs
                    .resolve_domain_for_node(&parent_id, &pkb_root)
                    .or_else(|| default_domain.clone());
                if let Some(dom) = domain {
                    let dom_root = pkb_root.join(&dom);
                    let dom_tasks = dom_root.join("tasks");
                    if let Err(e) = std::fs::create_dir_all(&dom_tasks) {
                        eprintln!("Error: failed to create {}: {e}", dom_tasks.display());
                        return Err(ExitCodeError(1).into());
                    }
                    dom_root
                } else {
                    pkb_root.clone()
                }
            };

            let fields = document_crud::SubtaskFields {
                parent_id,
                title: title_str,
                body,
            };

            match document_crud::create_subtask(&subtask_root, fields) {
                Ok(path) => {
                    let id = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.display().to_string());
                    println!("Created sub-task \x1b[1m{id}\x1b[0m");
                    println!("  \x1b[2m{}\x1b[0m", path.display());
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    return Err(ExitCodeError(1).into());
                }
            }
        }

        Commands::Remember {
            title,
            doc_type,
            tags,
            status,
            intent,
            parent,
            project: _,
            source,
            body,
            dir,
        } => {
            let title_str = title.join(" ");
            if title_str.is_empty() {
                eprintln!("Error: title cannot be empty");
                return Err(ExitCodeError(1).into());
            }

            let resolved_dir = if dir.is_none() && graph::normalize_node_type(&doc_type) == "task" {
                let parent_domain = parent.as_deref().and_then(|pid| {
                    let gs = load_graph(&pkb_root, &db_path, None);
                    gs.resolve_domain_for_node(pid, &pkb_root)
                });
                Some(document_crud::resolve_task_subdir(
                    &pkb_root,
                    Some("task"),
                    parent_domain.as_deref(),
                    default_domain.as_deref(),
                    None,
                ))
            } else {
                dir
            };

            let fields = document_crud::DocumentFields {
                title: title_str,
                doc_type,
                tags: tags.unwrap_or_default(),
                status,
                intent,
                parent,
                source,
                body,
                dir: resolved_dir,
                ..Default::default()
            };

            match document_crud::create_document(&pkb_root, fields) {
                Ok(path) => {
                    let id = extract_id_from_path(&path);
                    let title_display = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default();
                    println!("Created \x1b[1m{id}\x1b[0m: {title_display}");
                    println!("  \x1b[2m{}\x1b[0m", path.display());
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    return Err(ExitCodeError(1).into());
                }
            }
        }

        Commands::Append {
            id,
            content,
            section,
        } => {
            let content_str = content.join(" ");
            if content_str.is_empty() {
                eprintln!("Error: content cannot be empty");
                return Err(ExitCodeError(1).into());
            }

            let gs = load_graph(&pkb_root, &db_path, None);

            match gs.resolve(&id) {
                Some(node) => {
                    let path = abs_node_path(&node.path, &pkb_root);
                    match document_crud::append_to_document(
                        &path,
                        &content_str,
                        section.as_deref(),
                        None,
                    ) {
                        Ok(_) => {
                            let byte_count = content_str.len();
                            let first_line = content_str
                                .lines()
                                .find(|l| !l.trim().is_empty())
                                .unwrap_or("")
                                .trim();
                            let last_line = content_str
                                .lines()
                                .rev()
                                .find(|l| !l.trim().is_empty())
                                .unwrap_or("")
                                .trim();
                            let first_disp = truncate_snippet(first_line, 40);
                            let last_disp = truncate_snippet(last_line, 40);
                            println!(
                                "Appended to: {} ({}) [{} bytes | first: {:?} | last: {:?}]",
                                node.label, id, byte_count, first_disp, last_disp
                            );
                        }
                        Err(e) => {
                            eprintln!("Error: {e}");
                            return Err(ExitCodeError(1).into());
                        }
                    }
                }
                None => {
                    eprintln!("Document not found: {id}");
                    return Err(ExitCodeError(1).into());
                }
            }
        }

        Commands::Delete { id } => {
            // Try graph resolution first, fall back to filesystem glob
            let gs = load_graph(&pkb_root, &db_path, None);

            let (path, label) = match gs.resolve(&id) {
                Some(node) => (abs_node_path(&node.path, &pkb_root), node.label.clone()),
                None => {
                    // Filesystem fallback: search for files starting with the ID
                    let mut found = None;
                    for subdir in &["tasks", "memories", "."] {
                        let dir = pkb_root.join(subdir);
                        if dir.is_dir() {
                            if let Ok(entries) = std::fs::read_dir(&dir) {
                                for entry in entries.flatten() {
                                    if *subdir == "."
                                        && pkb::is_excluded_root_filename(&entry.file_name())
                                    {
                                        continue;
                                    }
                                    let name = entry.file_name().to_string_lossy().to_string();
                                    if name.starts_with(&id) && name.ends_with(".md") {
                                        found = Some(entry.path());
                                        break;
                                    }
                                }
                            }
                        }
                        if found.is_some() {
                            break;
                        }
                    }
                    match found {
                        Some(p) => {
                            let name = p
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .to_string();
                            (p, name)
                        }
                        None => {
                            eprintln!("Not found: {id}");
                            return Err(ExitCodeError(1).into());
                        }
                    }
                }
            };

            match document_crud::delete_document(&path) {
                Ok(_) => {
                    println!("Deleted: {} ({})", label, id);
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    return Err(ExitCodeError(1).into());
                }
            }
        }

        Commands::Done { id } => {
            let gs = load_graph(&pkb_root, &db_path, None);

            match gs.get_node(&id) {
                Some(node) => {
                    let path = abs_node_path(&node.path, &pkb_root);
                    let mut updates = std::collections::HashMap::new();
                    updates.insert(
                        "status".to_string(),
                        serde_json::Value::String("done".to_string()),
                    );

                    document_crud::update_document(&path, updates)?;
                    println!("Done: {} ({})", node.label, id);
                }
                None => {
                    eprintln!("Task not found: {id}");
                    return Err(ExitCodeError(1).into());
                }
            }
        }

        Commands::Update {
            id,
            status,
            intent,
            project,
            assignee,
            tags,
        } => {
            let gs = load_graph(&pkb_root, &db_path, None);

            match gs.get_node(&id) {
                Some(node) => {
                    let path = abs_node_path(&node.path, &pkb_root);
                    let mut updates = std::collections::HashMap::new();

                    if let Some(s) = status {
                        updates.insert("status".to_string(), serde_json::Value::String(s));
                    }
                    if let Some(p) = intent {
                        updates.insert(
                            "intent".to_string(),
                            serde_json::Value::Number(serde_json::Number::from(p)),
                        );
                    }
                    if let Some(proj) = project {
                        // Validate + normalize project slug syntax — this path
                        // calls update_document directly, bypassing the MCP
                        // server's update handler.
                        let canonical = match mem::document_crud::validate_project_slug(&proj) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("error: {e:#}");
                                return Err(ExitCodeError(1).into());
                            }
                        };
                        updates.insert("project".to_string(), serde_json::Value::String(canonical));
                    }
                    if let Some(a) = assignee {
                        updates.insert("assignee".to_string(), serde_json::Value::String(a));
                    }
                    if let Some(t) = tags {
                        let tag_values: Vec<serde_json::Value> =
                            t.into_iter().map(serde_json::Value::String).collect();
                        updates.insert("tags".to_string(), serde_json::Value::Array(tag_values));
                    }

                    if updates.is_empty() {
                        eprintln!(
                            "No updates specified. Use --status, --intent, --assignee, or --tags."
                        );
                        return Err(ExitCodeError(1).into());
                    }

                    document_crud::update_document(&path, updates)?;
                    println!("Updated: {} ({})", node.label, id);
                }
                None => {
                    eprintln!("Task not found: {id}");
                    return Err(ExitCodeError(1).into());
                }
            }
        }

        Commands::Context { id, hops } => {
            let gs = load_graph(&pkb_root, &db_path, None);

            match gs.resolve(&id) {
                Some(node) => {
                    let node_id = node.id.clone();
                    println!();
                    println!("  \x1b[1m{}\x1b[0m", node.label);
                    println!(
                        "  \x1b[2m{}\x1b[0m",
                        abs_node_path(&node.path, &pkb_root).display()
                    );
                    println!();

                    if let Some(ref t) = node.node_type {
                        println!("  Type:     {t}");
                    }
                    if let Some(ref s) = node.status {
                        println!("  Status:   {s}");
                    }
                    if let Some(p) = node.intent {
                        println!("  Intent:   {p}");
                    }
                    if let Some(ref due) = node.due {
                        println!("  Due:      {due}");
                    }
                    if !node.tags.is_empty() {
                        println!("  Tags:     {}", node.tags.join(", "));
                    }

                    // Relationships
                    if !node.depends_on.is_empty() {
                        println!("\n  \x1b[1mDepends on:\x1b[0m");
                        for dep in &node.depends_on {
                            let label = gs.get_node(dep).map(|n| n.label.as_str()).unwrap_or("?");
                            println!("    <- {dep} ({label})");
                        }
                    }
                    if !node.blocks.is_empty() {
                        println!("\n  \x1b[1mBlocks:\x1b[0m");
                        for b in &node.blocks {
                            let label = gs.get_node(b).map(|n| n.label.as_str()).unwrap_or("?");
                            println!("    -> {b} ({label})");
                        }
                    }
                    if !node.children.is_empty() {
                        println!("\n  \x1b[1mChildren:\x1b[0m");
                        for c in &node.children {
                            let label = gs.get_node(c).map(|n| n.label.as_str()).unwrap_or("?");
                            let status = gs
                                .get_node(c)
                                .and_then(|n| n.status.as_deref())
                                .unwrap_or("?");
                            println!("    {c} [{status}] {label}");
                        }
                    }
                    if let Some(ref p) = node.parent {
                        let label = gs.get_node(p).map(|n| n.label.as_str()).unwrap_or("?");
                        println!("\n  \x1b[1mParent:\x1b[0m {p} ({label})");
                    }

                    // Backlinks by type
                    let backlinks = gs.backlinks_by_type(&node_id);
                    if !backlinks.is_empty() {
                        println!("\n  \x1b[1mBacklinks:\x1b[0m");
                        let mut types: Vec<_> = backlinks.keys().collect();
                        types.sort();
                        for ntype in types {
                            let entries = &backlinks[ntype];
                            println!("    \x1b[36m{ntype}\x1b[0m ({} links)", entries.len());
                            for (src, edge_type) in entries {
                                println!(
                                    "      {} \x1b[2m[{}]\x1b[0m {}",
                                    src.id,
                                    edge_type.as_str(),
                                    src.label
                                );
                            }
                        }
                    }

                    // Ego subgraph
                    let nearby = gs.ego_subgraph(&node_id, hops);
                    if !nearby.is_empty() {
                        println!("\n  \x1b[1mNearby ({hops}-hop):\x1b[0m");
                        let mut sorted = nearby;
                        sorted.sort_by_key(|(_, d)| *d);
                        for (nid, dist) in &sorted {
                            let label = gs.get_node(nid).map(|n| n.label.as_str()).unwrap_or("?");
                            println!("    [{dist}] {nid} ({label})");
                        }
                    }

                    println!();
                    println!(
                        "  \x1b[2mTip: pkb deps {node_id}  — focused dependency tree (upstream + downstream)\x1b[0m"
                    );
                    println!();
                }
                None => {
                    eprintln!("Node not found: {id}");
                    return Err(ExitCodeError(1).into());
                }
            }
        }

        Commands::Trace {
            from,
            to,
            max_paths,
        } => {
            let gs = load_graph(&pkb_root, &db_path, None);

            let from_node = match gs.resolve(&from) {
                Some(n) => n,
                None => {
                    eprintln!("Source node not found: {from}");
                    return Err(ExitCodeError(1).into());
                }
            };
            let from_id = from_node.id.clone();

            let to_node = match gs.resolve(&to) {
                Some(n) => n,
                None => {
                    eprintln!("Target node not found: {to}");
                    return Err(ExitCodeError(1).into());
                }
            };
            let to_id = to_node.id.clone();

            let paths = gs.all_shortest_paths(&from_id, &to_id, max_paths);

            if paths.is_empty() {
                println!("No path found between {from_id} and {to_id}");
                return Ok(());
            }

            println!();
            println!(
                "  \x1b[1m{} path(s)\x1b[0m ({} hops)",
                paths.len(),
                paths[0].len() - 1
            );
            println!();

            for (i, path) in paths.iter().enumerate() {
                println!("  Path {}:", i + 1);
                for (j, nid) in path.iter().enumerate() {
                    let label = gs.get_node(nid).map(|n| n.label.as_str()).unwrap_or("?");
                    if j == 0 {
                        println!("    {nid} ({label})");
                    } else {
                        println!("    \x1b[2m→\x1b[0m {nid} ({label})");
                    }
                }
                println!();
            }
        }

        Commands::Orphans {
            node_type,
            project: _,
        } => {
            let gs = load_graph(&pkb_root, &db_path, None);
            let mut orphans = gs.orphans();

            if let Some(ref t) = node_type {
                orphans.retain(|n| {
                    n.node_type
                        .as_deref()
                        .map(|nt| nt.eq_ignore_ascii_case(t))
                        .unwrap_or(false)
                });
            }

            if orphans.is_empty() {
                println!("No orphan nodes found.");
                return Ok(());
            }

            orphans.sort_by(|a, b| a.label.cmp(&b.label));

            let type_desc = node_type
                .as_ref()
                .map(|t| format!(" [{t}]"))
                .unwrap_or_default();

            println!();
            println!(
                "  \x1b[1m{} orphan nodes{type_desc}\x1b[0m (no valid parent)\n",
                orphans.len()
            );

            for node in &orphans {
                let type_str = node
                    .node_type
                    .as_deref()
                    .map(|t| format!(" \x1b[35m[{t}]\x1b[0m"))
                    .unwrap_or_default();
                println!("  \x1b[1m{}\x1b[0m{type_str}", node.label,);
                println!(
                    "  \x1b[2m{}\x1b[0m\n",
                    abs_node_path(&node.path, &pkb_root).display()
                );
            }
        }

        Commands::Graph {
            format,
            output,
            focus,
            hops,
        } => {
            let gs = load_graph(&pkb_root, &db_path, None);

            match format.to_lowercase().as_str() {
                "all" => {
                    let sessions_default = std::env::var("AOPS_SESSIONS")
                        .ok()
                        .map(|s| format!("{s}/graph"));
                    let base = output
                        .as_deref()
                        .unwrap_or_else(|| sessions_default.as_deref().unwrap_or("graph"));
                    let base = base
                        .trim_end_matches(".json")
                        .trim_end_matches(".graphml")
                        .trim_end_matches(".excalidraw");

                    let written = gs.output_all_files(base)?;
                    for path in &written {
                        println!("  Saved {path}");
                    }
                    println!(
                        "Graph: {} nodes, {} edges ({} files)",
                        gs.node_count(),
                        gs.edge_count(),
                        written.len(),
                    );
                }
                "mcp-index" => {
                    let index = task_index::build_mcp_index(&gs, &pkb_root);
                    let json = serde_json::to_string_pretty(&index)?;

                    match output {
                        Some(path) => {
                            std::fs::write(&path, &json)?;
                            println!(
                                "MCP index: {} tasks, {} ready, {} blocked -> {}",
                                index.tasks.len(),
                                index.ready.len(),
                                index.blocked.len(),
                                path,
                            );
                        }
                        None => print!("{json}"),
                    }
                }
                "json" => {
                    let content = gs.output_json()?;
                    match output {
                        Some(path) => {
                            std::fs::write(&path, &content)?;
                            println!(
                                "Graph: {} nodes, {} edges -> {}",
                                gs.node_count(),
                                gs.edge_count(),
                                path
                            );
                        }
                        None => print!("{content}"),
                    }
                }
                "graphml" => {
                    let content = gs.output_graphml();
                    match output {
                        Some(path) => {
                            std::fs::write(&path, &content)?;
                            println!(
                                "Graph: {} nodes, {} edges -> {}",
                                gs.node_count(),
                                gs.edge_count(),
                                path
                            );
                        }
                        None => print!("{content}"),
                    }
                }
                "excalidraw" => {
                    let (content, n_nodes, n_edges) =
                        gs.output_excalidraw(focus.as_deref(), hops)?;
                    match output {
                        Some(path) => {
                            std::fs::write(&path, &content)?;
                            println!(
                                "Excalidraw graph: {} nodes, {} edges -> {}",
                                n_nodes, n_edges, path
                            );
                        }
                        None => print!("{content}"),
                    }
                }
                other => {
                    eprintln!(
                        "Unknown format: {other}. Use: all, json, graphml, mcp-index, excalidraw"
                    );
                    return Err(ExitCodeError(1).into());
                }
            }
        }

        Commands::Recall { query, tags, limit } => {
            let embedder = embedder.as_ref().unwrap();
            let store = store.as_ref().unwrap();
            let query_text = query.join(" ");
            if is_blank_search_query(&query_text) {
                eprintln!("Error: search query cannot be empty");
                return Err(ExitCodeError(1).into());
            }

            let query_embedding = embedder.encode(&query_text)?;
            let results = store.read().search(
                &query_embedding,
                limit * 3,
                &pkb_root,
                None,
                None,
                None,
                None,
            );

            let memory_types = ["memory", "note", "insight", "observation"];
            let mut count = 0;

            println!();
            for r in &results {
                if count >= limit {
                    break;
                }
                let is_memory = r
                    .doc_type
                    .as_deref()
                    .map(|t| memory_types.iter().any(|mt| t.eq_ignore_ascii_case(mt)))
                    .unwrap_or(false);
                if !is_memory {
                    continue;
                }

                if let Some(ref required_tags) = tags {
                    let has_all = required_tags
                        .iter()
                        .all(|rt| r.tags.iter().any(|t| t.eq_ignore_ascii_case(rt)));
                    if !has_all {
                        continue;
                    }
                }

                count += 1;
                let score_bar = score_to_bar(r.score);
                let tags_str = if r.tags.is_empty() {
                    String::new()
                } else {
                    format!("  [{}]", r.tags.join(", "))
                };

                println!(
                    "  \x1b[1;36m{}.\x1b[0m \x1b[1m{}\x1b[0m {score_bar}{tags_str}",
                    count, r.title,
                );
                println!("     \x1b[2m{}\x1b[0m", r.path.display());

                // Show full body for memories
                if let Ok(content) = std::fs::read_to_string(&r.path) {
                    let body = if content.starts_with("---") {
                        content.splitn(3, "---").nth(2).unwrap_or("").trim()
                    } else {
                        content.trim()
                    };
                    if !body.is_empty() {
                        for line in body.lines().take(10) {
                            println!("     {line}");
                        }
                    }
                }
                println!();
            }

            if count == 0 {
                println!("No memories found for: {query_text}");
            }
        }

        Commands::Tags {
            search_tags,
            doc_type,
            count,
        } => {
            let store = store.as_ref().unwrap();

            match search_tags {
                None => {
                    // Show tag frequency summary
                    let all_tags = store.read().list_all_tags();
                    if all_tags.is_empty() {
                        println!("No tags found in index.");
                        return Ok(());
                    }

                    let mut sorted: Vec<_> = all_tags.into_iter().collect();
                    sorted.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

                    println!();
                    if count {
                        println!("  {} unique tags", sorted.len());
                    } else {
                        println!("  \x1b[1m{:<30} {:>6}\x1b[0m", "TAG", "COUNT");
                        println!("  {}", "-".repeat(38));
                        for (tag, cnt) in sorted.iter().take(30) {
                            println!("  {:<30} {:>6}", tag, cnt);
                        }
                        if sorted.len() > 30 {
                            println!("\n  \x1b[2m...and {} more tags\x1b[0m", sorted.len() - 30);
                        }
                    }
                    println!();
                }
                Some(ref tags_list) => {
                    // Search for documents with these tags
                    let s = store.read();
                    let all = s.list_documents(None, doc_type.as_deref(), None, &pkb_root);
                    let matching: Vec<_> = all
                        .into_iter()
                        .filter(|r| {
                            tags_list
                                .iter()
                                .all(|tag| r.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
                        })
                        .collect();

                    if matching.is_empty() {
                        println!("No documents with tags: {}", tags_list.join(", "));
                        return Ok(());
                    }

                    if count {
                        println!("{}", matching.len());
                    } else {
                        println!();
                        for r in &matching {
                            let type_str = r
                                .doc_type
                                .as_deref()
                                .map(|t| format!(" \x1b[35m[{t}]\x1b[0m"))
                                .unwrap_or_default();
                            println!(
                                "  \x1b[1m{}\x1b[0m{type_str}  [{}]",
                                r.title,
                                r.tags.join(", ")
                            );
                            println!("  \x1b[2m{}\x1b[0m\n", r.path.display());
                        }
                        println!(
                            "  {} documents with tags [{}]",
                            matching.len(),
                            tags_list.join(", ")
                        );
                    }
                }
            }
        }

        Commands::Forget { id } => {
            let gs = load_graph(&pkb_root, &db_path, None);

            match gs.resolve(&id) {
                Some(node) => {
                    let memory_types = ["memory", "note", "insight", "observation"];
                    let is_memory = node
                        .node_type
                        .as_deref()
                        .map(|t| memory_types.iter().any(|mt| t.eq_ignore_ascii_case(mt)))
                        .unwrap_or(false);

                    if !is_memory {
                        eprintln!(
                            "Not a memory document: {id} (type: {})",
                            node.node_type.as_deref().unwrap_or("unknown")
                        );
                        eprintln!("Use 'pkb delete' for non-memory documents.");
                        return Err(ExitCodeError(1).into());
                    }

                    let path = abs_node_path(&node.path, &pkb_root);
                    let rel_path = node.path.to_string_lossy().to_string();
                    let label = node.label.clone();

                    match document_crud::delete_document(&path) {
                        Ok(_) => {
                            println!("Forgot: {} ({})", label, id);

                            // Remove from vector store to keep index consistent
                            if let Some(ref store) = store {
                                let mut w = store.write();
                                w.remove(&rel_path);
                                let _ = w.save(&db_path);
                            }
                        }
                        Err(e) => {
                            eprintln!("Error: {e}");
                            return Err(ExitCodeError(1).into());
                        }
                    }
                }
                None => {
                    eprintln!("Memory not found: {id}");
                    return Err(ExitCodeError(1).into());
                }
            }
        }

        Commands::Memories { tags, limit } => {
            let store = store.as_ref().unwrap();
            let memory_types = ["memory", "note", "insight", "observation"];

            let s = store.read();
            let all = s.list_documents(None, None, None, &pkb_root);
            let mut memories: Vec<_> = all
                .into_iter()
                .filter(|r| {
                    r.doc_type
                        .as_deref()
                        .map(|t| memory_types.iter().any(|mt| t.eq_ignore_ascii_case(mt)))
                        .unwrap_or(false)
                })
                .collect();

            if let Some(ref required_tags) = tags {
                memories.retain(|r| {
                    required_tags
                        .iter()
                        .all(|rt| r.tags.iter().any(|t| t.eq_ignore_ascii_case(rt)))
                });
            }

            memories.truncate(limit);

            if memories.is_empty() {
                println!("No memories found.");
                return Ok(());
            }

            println!();
            for r in &memories {
                let type_str = r
                    .doc_type
                    .as_deref()
                    .map(|t| format!(" \x1b[35m[{t}]\x1b[0m"))
                    .unwrap_or_default();
                let tags_str = if r.tags.is_empty() {
                    String::new()
                } else {
                    format!("  [{}]", r.tags.join(", "))
                };
                println!("  \x1b[1m{}\x1b[0m{type_str}{tags_str}", r.title,);
                println!("  \x1b[2m{}\x1b[0m\n", r.path.display());
            }
            println!("  {} memories", memories.len());
        }

        Commands::Blocks {
            id,
            depth,
            plain,
            tree: _,
        } => {
            let gs = load_graph(&pkb_root, &db_path, None);
            let target = match gs.resolve(&id) {
                Some(n) => n,
                None => {
                    eprintln!("Task not found: {id}");
                    return Err(ExitCodeError(1).into());
                }
            };
            let opts = graph_display::NeighbourhoodOpts {
                upstream_depth: 0,
                downstream_depth: depth,
                include_soft: true,
                include_children: false,
                plain,
            };
            println!();
            for line in graph_display::render_neighbourhood(&gs, &target.id, &opts) {
                println!("  {line}");
            }
            println!();
            if !plain {
                println!("  \x1b[2mTip: pkb deps {id}  — full upstream + downstream tree\x1b[0m");
                println!();
            }
        }

        Commands::RenameId { old, new } => {
            let (files, refs) =
                lint::rename_id(&pkb_root, &old, &new).map_err(|e| anyhow::anyhow!(e))?;
            println!(
                "Renamed '{}' → '{}': {} files modified, {} references updated",
                old, new, files, refs
            );
        }

        Commands::MergeNode {
            canonical_id,
            source_ids,
            dry_run,
        } => {
            let summary =
                document_crud::merge_node(&pkb_root, &source_ids, &canonical_id, dry_run)?;
            if dry_run {
                println!(
                    "Dry run — merge '{}' → '{}':",
                    source_ids.join(", "),
                    canonical_id
                );
                println!("  {} files would be updated", summary.files_updated);
                println!(
                    "  {} references would be redirected",
                    summary.refs_redirected
                );
                println!("  {} node(s) would be archived", summary.nodes_archived);
            } else {
                println!("Merged '{}' → '{}':", source_ids.join(", "), canonical_id);
                println!("  {} files updated", summary.files_updated);
                println!("  {} references redirected", summary.refs_redirected);
                println!("  {} node(s) archived", summary.nodes_archived);
            }
        }

        Commands::Lint {
            mut files,
            fix,
            mut refs,
            broken_links,
            errors_only,
            format,
        } => {
            if broken_links {
                refs = true;
            }
            let fix_scope = match fix.as_deref() {
                None => lint::FixScope::None,
                Some(s) if s.eq_ignore_ascii_case("all") => lint::FixScope::All,
                Some(s) if s.eq_ignore_ascii_case("tier") => lint::FixScope::Tier,
                Some(other) => {
                    let candidate = PathBuf::from(other);
                    if candidate.exists() || other.contains('/') || other.ends_with(".md") {
                        files.push(candidate);
                        lint::FixScope::All
                    } else {
                        eprintln!("Unknown --fix scope '{}': expected 'all' or 'tier'", other);
                        return Err(ExitCodeError(2).into());
                    }
                }
            };
            let start = std::time::Instant::now();

            let (results, summary) = if files.is_empty() {
                // Lint entire PKB
                lint::lint_directory_scoped(&pkb_root, fix_scope, refs)
            } else {
                // Lint specific files
                let known_ids = if refs {
                    Some(lint::build_known_ids(&pkb_root))
                } else {
                    None
                };
                let results: Vec<lint::FileResult> = files
                    .iter()
                    .map(|f| lint::lint_file_scoped(f, fix_scope, known_ids.as_ref(), None, None))
                    .collect();
                let summary = lint::LintSummary::from_results(&results);
                (results, summary)
            };

            // Write fixes. A missing id self-heals unconditionally (see
            // lint_file), so this must run even when `--fix` wasn't passed —
            // otherwise `pkb lint --refs` alone can't self-heal in CI.
            let written = lint::write_fixes(&results);
            if written > 0 {
                eprintln!("Fixed {} files", written);
            }

            let elapsed = start.elapsed();

            if format == "json" {
                // JSON output for tooling integration
                let json_results: Vec<serde_json::Value> = results
                    .iter()
                    .map(|r| {
                        let filtered_diags: Vec<_> = r
                            .diagnostics
                            .iter()
                            .filter(|d| !errors_only || d.severity == lint::Severity::Error)
                            .filter(|d| !broken_links || d.rule == "ref-broken-wikilink")
                            .collect();
                        (r, filtered_diags)
                    })
                    .filter(|(_, diags)| !diags.is_empty())
                    .map(|(r, diags)| {
                        serde_json::json!({
                            "file": r.path.display().to_string(),
                            "diagnostics": diags.iter()
                                .map(|d| serde_json::json!({
                                    "severity": d.severity.to_string(),
                                    "rule": d.rule,
                                    "message": d.message,
                                    "line": d.line,
                                    "fixable": d.fixable,
                                    "agent_fix": d.agent_fix.to_string(),
                                    "subject": d.subject,
                                }))
                                .collect::<Vec<_>>(),
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&json_results)?);
            } else {
                // Human-readable text output
                let mut no_route_nodes = Vec::new();
                for r in &results {
                    let diags: Vec<&lint::Diagnostic> = r
                        .diagnostics
                        .iter()
                        .filter(|d| !errors_only || d.severity == lint::Severity::Error)
                        .filter(|d| !broken_links || d.rule == "ref-broken-wikilink")
                        .filter(|d| {
                            if d.rule == "flow-no-route" {
                                if let Some(lint::DiagnosticSubject::Node(ref id)) = d.subject {
                                    no_route_nodes.push(id.clone());
                                } else {
                                    no_route_nodes.push(
                                        r.path
                                            .file_stem()
                                            .map(|s| s.to_string_lossy().to_string())
                                            .unwrap_or_default(),
                                    );
                                }
                                false
                            } else {
                                true
                            }
                        })
                        .collect();
                    if diags.is_empty() {
                        continue;
                    }

                    let rel_path = r.path.strip_prefix(&pkb_root).unwrap_or(&r.path);
                    println!("\x1b[1m{}\x1b[0m", rel_path.display());
                    for d in &diags {
                        let color = match d.severity {
                            lint::Severity::Error => "\x1b[31m",   // red
                            lint::Severity::Warning => "\x1b[33m", // yellow
                            lint::Severity::Style => "\x1b[36m",   // cyan
                        };
                        let fix_mark = if d.fixable { " [fixable]" } else { "" };
                        if let Some(line) = d.line {
                            println!(
                                "  {}{}:{}\x1b[0m {} {}{fix_mark}",
                                color, d.severity, line, d.rule, d.message
                            );
                        } else {
                            println!(
                                "  {}{}\x1b[0m {} {}{fix_mark}",
                                color, d.severity, d.rule, d.message
                            );
                        }
                    }
                    println!();
                }

                if !no_route_nodes.is_empty() {
                    let count = no_route_nodes.len();
                    let first_ten = no_route_nodes
                        .iter()
                        .take(10)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ");
                    println!(
                        "\x1b[36mstyle\x1b[0m flow-no-route: {} open nodes with no route to a priced target (first 10: {})",
                        count, first_ten
                    );
                    println!();
                }

                // Summary line
                if broken_links {
                    let broken_count: usize = results
                        .iter()
                        .map(|r| {
                            r.diagnostics
                                .iter()
                                .filter(|d| d.rule == "ref-broken-wikilink")
                                .count()
                        })
                        .sum();
                    let broken_files = results
                        .iter()
                        .filter(|r| {
                            r.diagnostics
                                .iter()
                                .any(|d| d.rule == "ref-broken-wikilink")
                        })
                        .count();
                    eprintln!(
                        "Checked {} files in {:.1}s — {} broken wikilinks in {} files",
                        summary.files_checked,
                        elapsed.as_secs_f64(),
                        broken_count,
                        broken_files,
                    );
                } else {
                    eprintln!(
                        "Checked {} files in {:.1}s — {} errors, {} warnings, {} style ({} files with issues)",
                        summary.files_checked,
                        elapsed.as_secs_f64(),
                        summary.errors,
                        summary.warnings,
                        summary.style,
                        summary.files_with_issues,
                    );
                }
            }

            // Exit with non-zero if there are errors
            if summary.errors > 0 {
                return Err(ExitCodeError(1).into());
            }
        }

        Commands::Eval { top_k } => {
            let embedder = embedder.as_ref().unwrap();
            let store = store.as_ref().unwrap();
            let store_read = store.read();

            // Sample golden queries — representative searches for local evaluation
            let queries = vec![
                eval::GoldenQuery {
                    query: "semantic chunking paragraph-level embedding",
                    expected_hits: vec!["doc-001"],
                    expected_misses: vec![],
                    max_rank: 3,
                },
                eval::GoldenQuery {
                    query: "PKB search evaluation metrics quality",
                    expected_hits: vec!["doc-002"],
                    expected_misses: vec![],
                    max_rank: 3,
                },
                eval::GoldenQuery {
                    query: "reindex startup performance timeout",
                    expected_hits: vec!["doc-003"],
                    expected_misses: vec![],
                    max_rank: 5,
                },
                eval::GoldenQuery {
                    query: "atomic task locking concurrency",
                    expected_hits: vec!["doc-004"],
                    expected_misses: vec![],
                    max_rank: 3,
                },
                eval::GoldenQuery {
                    query: "embedding model quantization",
                    expected_hits: vec!["doc-005"],
                    expected_misses: vec![],
                    max_rank: 3,
                },
                eval::GoldenQuery {
                    query: "AOPS_MODEL_PATH",
                    expected_hits: vec!["embeddings"],
                    expected_misses: vec![],
                    max_rank: 3,
                },
                eval::GoldenQuery {
                    query: "how documents reference each other wikilinks",
                    expected_hits: vec!["wikilinks"],
                    expected_misses: vec![],
                    max_rank: 5,
                },
                eval::GoldenQuery {
                    query: "doc-006",
                    expected_hits: vec!["doc-006"],
                    expected_misses: vec![],
                    max_rank: 1,
                },
            ];

            let baseline = eval::evaluate_with_mode(
                &store_read,
                embedder,
                &queries,
                &pkb_root,
                top_k,
                eval::EvalMode::VectorOnly,
            );
            let hybrid = eval::evaluate_with_mode(
                &store_read,
                embedder,
                &queries,
                &pkb_root,
                top_k,
                eval::EvalMode::HybridReranked,
            );

            println!("{}", eval::format_report(&baseline, "Vector-Only Baseline"));
            println!(
                "{}",
                eval::format_report(&hybrid, "Hybrid BM25 + Vector + Rerank")
            );
            println!("{}", eval::format_comparison(&baseline, &hybrid));
        }

        Commands::Batch(batch_cmd) => {
            let graph = load_graph(&pkb_root, &db_path, None);
            handle_batch_command(batch_cmd, &graph, &pkb_root)?;
        }

        Commands::Excalidraw(excalidraw_cmd) => {
            handle_excalidraw_command(excalidraw_cmd, &pkb_root, &db_path)?;
        }

        Commands::Migrate(migrate_cmd) => {
            handle_migrate_command(migrate_cmd, &pkb_root)?;
        }

        Commands::GraphStats { project: _ } => {
            let graph = load_graph(&pkb_root, &db_path, None);
            let stats = mem::batch_ops::stats::graph_stats(&graph);
            print!("{}", stats.display());
        }

        Commands::Duplicates {
            project: _,
            mode,
            title_threshold,
            semantic_threshold,
            limit,
        } => {
            let graph = load_graph(&pkb_root, &db_path, None);
            let store = load_store(&db_path, embeddings::EMBEDDING_DIM)?;

            let filters = mem::batch_ops::filters::FilterSet::default();

            let dup_mode = mem::batch_ops::duplicates::DuplicateMode::from_str(&mode);
            let report = mem::batch_ops::duplicates::find_duplicates(
                &graph,
                &store.read(),
                &filters,
                dup_mode,
                title_threshold,
                semantic_threshold,
                &pkb_root,
            );

            if report.clusters.is_empty() {
                println!("No duplicates found.");
            } else {
                println!(
                    "Found {} duplicate clusters ({} total duplicates)\n",
                    report.total_clusters, report.total_duplicates
                );
                for (i, cluster) in report.clusters.iter().take(limit).enumerate() {
                    println!(
                        "Cluster {} (confidence: {:.2}, title: {:.2}, semantic: {:.2}):",
                        i + 1,
                        cluster.confidence,
                        cluster.similarity_scores.title,
                        cluster.similarity_scores.semantic,
                    );
                    for task in &cluster.tasks {
                        let marker = if task.id == cluster.canonical {
                            "★"
                        } else {
                            " "
                        };
                        println!("  {marker} {:<24} {}", task.id, task.title);
                    }
                    println!();
                }
            }
        }

        Commands::Similarity {
            id,
            threshold,
            limit,
        } => {
            let store = load_store(&db_path, embeddings::EMBEDDING_DIM)?;
            let store_read = store.read();
            let graph = load_graph(&pkb_root, &db_path, Some(&store_read));

            let neighbors = mem::batch_ops::similarity::find_neighbors(
                &id,
                &graph,
                &store_read,
                threshold,
                limit,
            );

            if neighbors.is_empty() {
                println!(
                    "No similar nodes found for '{}' above threshold {:.2}",
                    id, threshold
                );
            } else {
                println!(
                    "Semantic neighbors for '{}' (threshold {:.2}):\n",
                    id, threshold
                );
                println!("  {:<24} {:<48} {:<8} Edge", "ID", "Title", "Score");
                println!("  {}", "─".repeat(88));
                for n in neighbors {
                    let edge = if n.is_explicit_edge {
                        "explicit"
                    } else {
                        "none"
                    };
                    println!("  {:<24} {:<48} {:<8.3} {}", n.id, n.title, n.score, edge);
                }
            }
        }

        Commands::SimilarityBench { threshold } => {
            let store = load_store(&db_path, embeddings::EMBEDDING_DIM)?;
            let store_read = store.read();
            let graph = load_graph(&pkb_root, &db_path, Some(&store_read));

            let report = mem::batch_ops::similarity::run_analysis(&graph, &store_read, threshold);

            println!("Semantic Similarity Analysis (threshold {:.2})", threshold);
            println!("{}\n", "═".repeat(45));
            println!("Nodes checked:        {:>8}", report.total_nodes);
            println!("Pairs checked:        {:>8}", report.total_pairs_checked);
            println!("Similarity edges:     {:>8}", report.similarity_edges_found);
            println!(
                "Explicit edges:       {:>8} (skipped)",
                report.explicit_edges_skipped
            );

            let density = if report.total_pairs_checked > 0 {
                report.similarity_edges_found as f64 / report.total_pairs_checked as f64
            } else {
                0.0
            };
            println!("Graph density delta:  {:>8.4}%", density * 100.0);

            if !report.sample_neighbors.is_empty() {
                println!("\nTop Sample Similarity Pairs (not explicitly linked):");
                println!("  {:<24} <──> {:<24} {:<8}", "Source", "Target", "Score");
                println!("  {}", "─".repeat(64));
                for sample in report.sample_neighbors {
                    println!(
                        "  {:<24} <──> {:<24} {:<8.3}",
                        sample.source_id, sample.target_id, sample.score
                    );
                    println!(
                        "    {:<24}      {:<24}",
                        sample.source_title, sample.target_title
                    );
                }
            }
        }

        Commands::Stats { sort } => {
            let stats = mem::telemetry::get_stats();
            if stats.is_empty() {
                println!("No telemetry data found.");
                return Ok(());
            }

            let mut entries: Vec<_> = stats.into_iter().collect();
            match sort.as_str() {
                "bytes" => entries.sort_by_key(|b| std::cmp::Reverse(b.1.total_bytes)),
                "latency" => entries.sort_by_key(|b| std::cmp::Reverse(b.1.total_latency_ms)),
                "errors" => entries.sort_by_key(|b| std::cmp::Reverse(b.1.error_count)),
                _ => entries.sort_by_key(|b| std::cmp::Reverse(b.1.count)),
            }

            println!();
            println!(
                "  \x1b[1m{:<24} {:>8} {:>12} {:>12} {:>8}\x1b[0m",
                "TOOL", "CALLS", "TOTAL BYTES", "AVG LATENCY", "ERRORS"
            );
            println!("  {}", "-".repeat(68));

            for (name, s) in entries {
                let avg_latency = if s.count > 0 {
                    s.total_latency_ms / s.count as u128
                } else {
                    0
                };
                println!(
                    "  {:<24} {:>8} {:>12} {:>10}ms {:>8}",
                    name,
                    s.count,
                    format_bytes(s.total_bytes),
                    avg_latency,
                    s.error_count
                );
            }
            println!();
        }

        Commands::Lsp { .. } => {
            let lsp_root = pkb_root;
            let pid = std::process::id();
            eprintln!("🔍 PKB LSP Server starting over stdio...");
            eprintln!(
                "   Version:  {} ({})",
                env!("CARGO_PKG_VERSION"),
                env!("BUILD_GIT_HASH")
            );
            eprintln!("   PID:      {}", pid);
            eprintln!("   PKB root: {}", lsp_root.display());
            tracing::info!(
                version = env!("CARGO_PKG_VERSION"),
                git_hash = env!("BUILD_GIT_HASH"),
                pid = pid,
                pkb_root = %lsp_root.display(),
                "PKB LSP Server starting over stdio"
            );
            if !lsp_root.exists() {
                eprintln!(
                    "   warning: PKB root directory does not exist: {}",
                    lsp_root.display()
                );
                tracing::warn!(
                    pkb_root = %lsp_root.display(),
                    "PKB root directory does not exist"
                );
            }
            let server = mem::lsp::LspServer::new(lsp_root);
            server.run_stdio()?;
        }

        Commands::Mcp {
            http,
            port,
            host,
            allowed_hosts,
        } => {
            let embedder = embedder.unwrap();
            let store = store.unwrap();

            eprintln!("🔍 PKB Search MCP Server starting...");
            eprintln!(
                "   Version:    {} ({})",
                env!("CARGO_PKG_VERSION"),
                env!("BUILD_GIT_HASH")
            );
            eprintln!("   PKB root:   {}", pkb_root.display());
            eprintln!("   DB path:    {}", db_path.display());
            if let Some(ref dom) = default_domain {
                eprintln!("   Default domain: {dom}");
            }
            eprintln!("   Embeddings: {}", format_embeddings_label(&embedder));

            // Check index freshness
            eprintln!("   Checking index freshness...");
            let stale_count = mem::check_index_staleness(&pkb_root, &store);
            let total = store.read().len();
            // Surface the document count and any silently-empty embedding entries
            // — empty chunk_embeddings cannot match any query and produce zero
            // search hits without an error.
            let empty_embedding_docs = store.read().count_docs_missing_embeddings();
            if stale_count > 0 {
                eprintln!("   ⚠ Index is stale: {stale_count} document(s) need re-indexing.");
                eprintln!("   Run `pkb reindex` to update the search index.");
            } else {
                eprintln!("   ✓ Index is fresh ({total} documents)");
            }
            if empty_embedding_docs > 0 {
                eprintln!(
                    "   ⚠ {empty_embedding_docs} document(s) have empty embeddings \
                     and will not appear in search results. Run `pkb reindex --force` \
                     to rebuild the index."
                );
            }

            // Build graph store
            eprintln!("   Building knowledge graph...");
            let graph_store = graph_store::GraphStore::build_from_directory(&pkb_root);
            let graph = Arc::new(RwLock::new(graph_store));
            eprintln!(
                "   {} nodes, {} edges",
                graph.read().node_count(),
                graph.read().edge_count()
            );

            // Create MCP server
            let server = mcp_server::PkbSearchServer::new(
                store,
                embedder,
                pkb_root.clone(),
                db_path.clone(),
                graph,
            )
            .with_stale_count(stale_count)
            .with_default_domain(default_domain.clone());
            server.set_owns_index_lock(true);

            // Reconcile additions, edits, empty embeddings, and orphans when an index already exists
            // (preserving the fail-closed `index_empty` contract when the vector store has 0 entries).
            if total > 0 {
                server.schedule_vector_reconcile();
            }
            let server_reconcile = server.clone();
            let _reconcile_task = tokio::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
                interval.tick().await;
                loop {
                    interval.tick().await;
                    let srv = server_reconcile.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        if srv.has_indexed_vectors() {
                            srv.reconcile_vector_store();
                        }
                    })
                    .await;
                }
            });

            if http {
                // Stateless MCP Streamable HTTP mode (2026-07-28, 2025-11-25, 2025-06-18)
                let ct = tokio_util::sync::CancellationToken::new();
                eprintln!("   Allowed Host headers: {:?}", allowed_hosts);
                let app =
                    mem::mcp_server::build_http_router(server.clone(), ct.clone(), allowed_hosts);

                let addr: std::net::SocketAddr = format!("{host}:{port}").parse()?;
                let listener = tokio::net::TcpListener::bind(addr).await?;
                let bound_addr = listener.local_addr()?;
                eprintln!("   Starting MCP HTTP/SSE server on http://{bound_addr}/mcp");

                use axum::serve::ListenerExt;
                let keepalive = socket2::TcpKeepalive::new()
                    .with_time(std::time::Duration::from_secs(60))
                    .with_interval(std::time::Duration::from_secs(10));
                let listener = listener.tap_io(move |stream| {
                    let sock_ref = socket2::SockRef::from(&*stream);
                    if let Err(e) = sock_ref.set_tcp_keepalive(&keepalive) {
                        tracing::debug!("failed to set TCP keepalive: {e}");
                    }
                    let _ = stream.set_nodelay(true);
                });

                axum::serve(listener, app)
                    .with_graceful_shutdown(async move { ct.cancelled().await })
                    .await?;
                eprintln!("   ✓ Shutdown complete");
            } else {
                // Stdio mode (existing)
                eprintln!("   Starting MCP server on stdio...");
                let service = server.serve(rmcp::transport::stdio()).await?;
                eprintln!("   ✓ MCP server ready");

                // Wait for client to disconnect
                service.waiting().await?;
                eprintln!("   ✓ Shutdown complete");
            }
        }
    }

    Ok(())
}

/// Convert CLI filter args to a FilterSet.
fn to_filter_set(args: &BatchFilterArgs) -> mem::batch_ops::filters::FilterSet {
    mem::batch_ops::filters::FilterSet {
        ids: args.ids.clone(),
        parent: args.parent.clone(),
        subtree: args.subtree.clone(),
        status: args.status.clone(),
        intent: args.intent,
        intent_gte: args.intent_gte,
        tags: args.tags.clone(),
        doc_type: args.doc_type.clone(),
        older_than_days: args.older_than.as_deref().and_then(parse_duration_days),
        stale_days: args.stale.as_deref().and_then(parse_duration_days),
        orphan: if args.orphan { Some(true) } else { None },
        title_contains: args.title_contains.clone(),
        assignee: None,
        complexity: args.complexity.clone(),
        project: args.project.clone(),
        include_untagged: if args.include_untagged {
            Some(true)
        } else {
            None
        },
    }
}

/// Parse duration like "90d" into days.
fn parse_duration_days(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(stripped) = s.strip_suffix('d') {
        stripped.parse().ok()
    } else {
        s.parse().ok()
    }
}

/// Handle batch subcommands.
fn handle_migrate_command(cmd: MigrateCommands, pkb_root: &std::path::Path) -> Result<()> {
    match cmd {
        MigrateCommands::TargetParents { dry_run, format } => {
            let report = mem::migrations::migrate_target_parents(pkb_root, dry_run)?;

            if format == "json" {
                println!("{}", serde_json::to_string_pretty(&report)?);
                return Ok(());
            }

            let mode = if report.dry_run { "DRY RUN" } else { "APPLIED" };
            println!(
                "migrate target-parents [{}]: {} file(s) — {} migrated, {} already-linked (parent dropped, no duplicate edge)",
                mode,
                report.total(),
                report.migrated(),
                report.already_linked(),
            );
            for c in &report.changes {
                let verb = match c.kind {
                    mem::migrations::ChangeKind::Migrated => "parent→contributes_to",
                    mem::migrations::ChangeKind::AlreadyLinked => "parent dropped (already linked)",
                };
                println!(
                    "  {}  [{}]  {} → {}",
                    c.file.display(),
                    verb,
                    c.old_parent,
                    c.target_id,
                );
            }
            if report.dry_run && report.total() > 0 {
                println!("\nRe-run without --dry-run to apply.");
            }
        }
        MigrateCommands::Flow {
            dry_run,
            apply,
            revert,
            status,
            cleanup,
            confirm,
        } => {
            if dry_run {
                let report = mem::flow_migration::generate_dry_run_report(pkb_root)?;
                print!("{}", report);
                return Ok(());
            }

            if apply {
                let ledger = mem::flow_migration::apply_flow_migration(pkb_root)?;
                println!(
                    "Successfully applied flow migration ({}):",
                    ledger.migration
                );
                println!("  Changed nodes: {}", ledger.report.changed_nodes);
                println!("  Total rows:    {}", ledger.report.total_rows);
                println!(
                    "  Ledger path:   .agents/migrations/{}.json",
                    ledger.migration
                );
                if let Some(ref commit) = ledger.snapshot_commit {
                    println!("  Snapshot base: {}", commit);
                }
                return Ok(());
            }

            if let Some(ref ledger_path) = revert {
                let report = mem::flow_migration::revert_flow_migration(pkb_root, ledger_path)?;
                println!("Reverted flow migration using {}:", ledger_path.display());
                println!("  Files reverted: {}", report.files_reverted);
                println!("  Rows reverted:  {}", report.rows_reverted);
                if !report.drifted_rows.is_empty() {
                    println!("  Drifted rows (skipped): {}", report.drifted_rows.len());
                    for row in &report.drifted_rows {
                        println!("    - [{}] {} on {}", row.node_id, row.key_path, row.path);
                    }
                }
                if report.ledger_removed {
                    println!("  Ledger removed.");
                }
                return Ok(());
            }

            if status {
                let report = mem::flow_migration::status_flow_migration(pkb_root, None)?;
                println!("pkb migrate flow status:");
                println!(
                    "  Migration applied: {}",
                    if report.migration_applied {
                        "yes"
                    } else {
                        "no"
                    }
                );
                if let Some(ref lpath) = report.ledger_file {
                    println!("  Active ledger:     {}", lpath.display());
                }
                println!("  Drifted rows:      {}", report.drifted_rows.len());
                for r in &report.drifted_rows {
                    println!("    - [{}] {} on {}", r.node_id, r.key_path, r.path);
                }
                println!("  Statusless tasks:  {}", report.statusless_tasks.len());
                for n in &report.statusless_tasks {
                    println!("    - [{}] {}", n.node_id, n.note);
                }
                println!(
                    "  Targets lacking worth: {}",
                    report.targets_lacking_worth.len()
                );
                for (id, label) in &report.targets_lacking_worth {
                    println!("    - [{id}] {label}");
                }
                return Ok(());
            }

            if let Some(ref ledger_path) = cleanup {
                let report =
                    mem::flow_migration::cleanup_flow_migration(pkb_root, ledger_path, confirm)?;
                println!("Cleaned up legacy fields using {}:", ledger_path.display());
                println!("  Files cleaned:   {}", report.files_cleaned);
                println!("  Fields removed:  {}", report.fields_removed);
                if let Some(ref commit) = report.commit_hash {
                    println!("  Cleanup commit:  {}", commit);
                }
                return Ok(());
            }

            println!(
                "pkb migrate flow: specify --status, --dry-run, --apply, --revert <LEDGER>, or --cleanup <LEDGER>."
            );
        }
    }
    Ok(())
}

fn handle_batch_command(
    cmd: BatchCommands,
    graph: &graph_store::GraphStore,
    pkb_root: &std::path::Path,
) -> Result<()> {
    match cmd {
        BatchCommands::Update {
            set_fields,
            unset_fields,
            add_tags,
            remove_tags,
            dry_run,
            yes: _,
            filters,
        } => {
            let filter_set = to_filter_set(&filters);
            if filter_set.is_empty() {
                eprintln!("Error: at least one filter is required for batch update");
                return Err(ExitCodeError(1).into());
            }

            // Build updates JSON
            let mut updates = serde_json::Map::new();
            if let Some(set_fields) = set_fields {
                for field in set_fields {
                    if let Some((key, value)) = field.split_once('=') {
                        // Try to parse as number or bool, fall back to string
                        let json_val = if let Ok(n) = value.parse::<i64>() {
                            serde_json::Value::Number(n.into())
                        } else if value == "true" {
                            serde_json::Value::Bool(true)
                        } else if value == "false" {
                            serde_json::Value::Bool(false)
                        } else {
                            serde_json::Value::String(value.to_string())
                        };
                        updates.insert(key.to_string(), json_val);
                    } else {
                        eprintln!("Warning: ignoring malformed --set: {field}");
                    }
                }
            }
            if let Some(unset_fields) = unset_fields {
                for field in unset_fields {
                    updates.insert(field, serde_json::Value::Null);
                }
            }
            if let Some(tags) = add_tags {
                updates.insert(
                    "_add_tags".to_string(),
                    serde_json::Value::Array(
                        tags.into_iter().map(serde_json::Value::String).collect(),
                    ),
                );
            }
            if let Some(tags) = remove_tags {
                updates.insert(
                    "_remove_tags".to_string(),
                    serde_json::Value::Array(
                        tags.into_iter().map(serde_json::Value::String).collect(),
                    ),
                );
            }

            if updates.is_empty() {
                eprintln!(
                    "Error: no updates specified (use --set, --unset, --add-tag, or --remove-tag)"
                );
                return Err(ExitCodeError(1).into());
            }

            let updates_val = serde_json::Value::Object(updates);
            let summary = mem::batch_ops::update::batch_update(
                graph,
                pkb_root,
                &filter_set,
                &updates_val,
                dry_run,
            );
            print!("{}", summary.display());
        }

        BatchCommands::Reparent {
            new_parent,
            no_cascade: _,
            dry_run,
            yes: _,
            filters,
        } => {
            let filter_set = to_filter_set(&filters);
            if filter_set.is_empty() {
                eprintln!("Error: at least one filter is required for batch reparent");
                return Err(ExitCodeError(1).into());
            }

            let summary = mem::batch_ops::reparent::batch_reparent(
                graph,
                pkb_root,
                &filter_set,
                &new_parent,
                dry_run,
            );
            print!("{}", summary.display());
        }

        BatchCommands::Archive {
            execute,
            reason,
            yes: _,
            filters,
        } => {
            let filter_set = to_filter_set(&filters);
            if filter_set.is_empty() {
                eprintln!("Error: at least one filter is required for batch archive");
                return Err(ExitCodeError(1).into());
            }

            let dry_run = !execute;
            let summary = mem::batch_ops::update::batch_archive(
                graph,
                pkb_root,
                &filter_set,
                reason.as_deref(),
                dry_run,
            );
            print!("{}", summary.display());
        }

        BatchCommands::Merge {
            canonical,
            merge,
            dry_run,
        } => {
            if merge.is_empty() {
                eprintln!("Error: at least one --merge ID is required");
                return Err(ExitCodeError(1).into());
            }
            let summary = mem::batch_ops::duplicates::batch_merge(
                graph, pkb_root, &canonical, &merge, dry_run,
            );
            print!("{}", summary.display());
        }

        BatchCommands::CreateEpics {
            from,
            parent,
            project: _,
            dry_run,
        } => {
            let content = match std::fs::read_to_string(&from) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("Error reading {from}: {e}");
                    return Err(ExitCodeError(1).into());
                }
            };

            #[derive(serde::Deserialize)]
            struct EpicsFile {
                #[serde(default)]
                parent: Option<String>,
                epics: Vec<mem::batch_ops::epics::EpicDef>,
            }

            let file: EpicsFile = match serde_yaml::from_str(&content) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("Error parsing YAML: {e}");
                    return Err(ExitCodeError(1).into());
                }
            };

            // CLI args override file-level defaults
            let parent = parent.as_deref().or(file.parent.as_deref());

            let summary = mem::batch_ops::epics::batch_create_epics(
                graph,
                pkb_root,
                parent,
                &file.epics,
                dry_run,
            );
            print!("{}", summary.display());
        }

        BatchCommands::Reclassify {
            new_type,
            dry_run,
            filters,
        } => {
            let filter_set = to_filter_set(&filters);
            if filter_set.is_empty() {
                eprintln!("Error: at least one filter is required for batch reclassify");
                return Err(ExitCodeError(1).into());
            }
            let summary = mem::batch_ops::reclassify::batch_reclassify(
                graph,
                pkb_root,
                &filter_set,
                &new_type,
                dry_run,
            );
            print!("{}", summary.display());
        }
    }

    Ok(())
}

fn print_diff_summary(diff: &excalidraw::GraphDiff) {
    if diff.is_empty() {
        println!("No changes detected between canvas and live PKB.");
        return;
    }
    if !diff.added_nodes.is_empty() {
        println!("Added Nodes ({}):", diff.added_nodes.len());
        for n in &diff.added_nodes {
            println!(
                "  + [{}] {} (type: {}, status: {}{})",
                n.temp_id,
                n.title,
                n.node_type,
                n.status,
                n.parent
                    .as_deref()
                    .map(|p| format!(", parent: {p}"))
                    .unwrap_or_default()
            );
        }
    }
    if !diff.updated_nodes.is_empty() {
        println!("Updated Nodes ({}):", diff.updated_nodes.len());
        for u in &diff.updated_nodes {
            let mut changes = Vec::new();
            if let Some(ref t) = u.title {
                changes.push(format!("title: \"{t}\""));
            }
            if let Some(ref s) = u.status {
                changes.push(format!("status: {s}"));
            }
            if let Some(ref p) = u.intent {
                changes.push(format!("intent: {:?}", p));
            }
            if let Some(ref p) = u.parent {
                changes.push(format!("parent: {:?}", p));
            }
            if let Some(ref tags) = u.tags {
                changes.push(format!("tags: {:?}", tags));
            }
            println!("  * {} [{}]", u.node_id, changes.join(", "));
        }
    }
    if !diff.removed_from_canvas.is_empty() {
        println!(
            "Removed From Canvas ({} - non-destructive, markdown documents retained on disk):",
            diff.removed_from_canvas.len()
        );
        for id in &diff.removed_from_canvas {
            println!("  - {}", id);
        }
    }
    if !diff.added_edges.is_empty() {
        println!("Added Edges ({}):", diff.added_edges.len());
        for e in &diff.added_edges {
            println!("  + {} -> {} ({:?})", e.source, e.target, e.edge_type);
        }
    }
    if !diff.removed_edges.is_empty() {
        println!("Removed Edges ({}):", diff.removed_edges.len());
        for e in &diff.removed_edges {
            println!("  - {} -> {} ({:?})", e.source, e.target, e.edge_type);
        }
    }
    if !diff.retargeted_edges.is_empty() {
        println!("Retargeted Edges ({}):", diff.retargeted_edges.len());
        for r in &diff.retargeted_edges {
            println!(
                "  ~ {:?}: ({} -> {}) => ({} -> {})",
                r.edge_type, r.old_source, r.old_target, r.new_source, r.new_target
            );
        }
    }
    if !diff.visual_mutations.is_empty() {
        println!(
            "Visual / Layout Modifications ({} nodes):",
            diff.visual_mutations.len()
        );
        for v in &diff.visual_mutations {
            println!(
                "  ~ {} at ({:.0}, {:.0}) [{}x{}]",
                v.node_id, v.x, v.y, v.width, v.height
            );
        }
    }
    if !diff.conflicts.is_empty() {
        println!("Conflicts ({}):", diff.conflicts.len());
        for c in &diff.conflicts {
            println!(
                "  ! {} field '{}': base={:?}, live={:?}, canvas={:?}",
                c.node_id, c.field, c.base_value, c.live_value, c.canvas_value
            );
        }
    }
}

fn handle_excalidraw_command(
    cmd: ExcalidrawCommands,
    pkb_root: &std::path::Path,
    db_path: &std::path::Path,
) -> Result<()> {
    match cmd {
        ExcalidrawCommands::Export {
            output_path,
            focus,
            hops,
        } => {
            let gs = load_graph(pkb_root, db_path, None);
            if output_path.exists() {
                if let Ok(existing_str) = std::fs::read_to_string(&output_path) {
                    if let Ok(existing_file) =
                        serde_json::from_str::<excalidraw::ExcalidrawFile>(&existing_str)
                    {
                        let all_ids: Vec<String> = if let Some(ref f) = focus {
                            let resolved = gs.resolve(f).map(|n| n.id.as_str()).unwrap_or(f);
                            let (nodes, _) = excalidraw::extract_ego_subgraph(&gs, resolved, hops);
                            nodes.into_iter().map(|n| n.id).collect()
                        } else {
                            gs.nodes().map(|n| n.id.clone()).collect()
                        };
                        let merged =
                            excalidraw::merge_canvas_with_live(&existing_file, &gs, &all_ids)?;
                        let content = serde_json::to_string_pretty(&merged)?;
                        std::fs::write(&output_path, content)?;
                        println!(
                            "Updated existing Excalidraw canvas (merged live state, preserved hand positions) -> {}",
                            output_path.display()
                        );
                        return Ok(());
                    }
                }
            }
            let (content, n_nodes, n_edges) = gs.output_excalidraw(focus.as_deref(), hops)?;
            std::fs::write(&output_path, content)?;
            println!(
                "Exported Excalidraw canvas ({} nodes, {} edges) -> {}",
                n_nodes,
                n_edges,
                output_path.display()
            );
        }
        ExcalidrawCommands::Diff {
            canvas_path,
            base,
            json,
        } => {
            let gs = load_graph(pkb_root, db_path, None);
            let canvas_str = std::fs::read_to_string(&canvas_path).with_context(|| {
                format!("Failed to read canvas file: {}", canvas_path.display())
            })?;
            let canvas = excalidraw::parse_canvas(&canvas_str)?;

            let base_snapshot = if let Some(base_p) = base {
                let base_str = std::fs::read_to_string(&base_p).with_context(|| {
                    format!("Failed to read base snapshot file: {}", base_p.display())
                })?;
                Some(excalidraw::parse_base_snapshot(&base_str)?)
            } else {
                None
            };

            let diff = excalidraw::diff_canvas(base_snapshot.as_ref(), &gs, &canvas)?;

            if json {
                println!("{}", serde_json::to_string_pretty(&diff)?);
            } else {
                print_diff_summary(&diff);
            }
        }
        ExcalidrawCommands::Sync {
            canvas_path,
            base,
            dry_run,
            sync_edge_removals,
        } => {
            let mut gs = load_graph(pkb_root, db_path, None);
            let canvas_str = std::fs::read_to_string(&canvas_path).with_context(|| {
                format!("Failed to read canvas file: {}", canvas_path.display())
            })?;
            let canvas = excalidraw::parse_canvas(&canvas_str)?;

            let base_snapshot = if let Some(base_p) = base {
                let base_str = std::fs::read_to_string(&base_p).with_context(|| {
                    format!("Failed to read base snapshot file: {}", base_p.display())
                })?;
                Some(excalidraw::parse_base_snapshot(&base_str)?)
            } else {
                None
            };

            let diff = excalidraw::diff_canvas(base_snapshot.as_ref(), &gs, &canvas)?;

            if dry_run {
                println!("=== Dry Run: Visual Canvas Sync ===");
                print_diff_summary(&diff);
            } else {
                let report = excalidraw::sync_canvas(pkb_root, &mut gs, &diff, sync_edge_removals)?;
                println!("=== Visual Canvas Sync Complete ===");
                if !report.created_nodes.is_empty() {
                    println!("Created {} new document(s):", report.created_nodes.len());
                    for (id, path) in &report.created_nodes {
                        println!("  + {} -> {}", id, path.display());
                    }
                }
                if !report.updated_nodes.is_empty() {
                    println!("Updated {} document(s):", report.updated_nodes.len());
                    for id in &report.updated_nodes {
                        println!("  * {}", id);
                    }
                }
                if report.updated_edges > 0 {
                    println!("Updated {} edge(s)", report.updated_edges);
                }
                if !report.rejected_cycles.is_empty() {
                    eprintln!(
                        "Rejected {} edge(s) that would form cycles:",
                        report.rejected_cycles.len()
                    );
                    for cycle in &report.rejected_cycles {
                        eprintln!("  ! {}", cycle);
                    }
                }
                if !report.warnings.is_empty() {
                    for w in &report.warnings {
                        eprintln!("Warning: {}", w);
                    }
                }
                if report.created_nodes.is_empty()
                    && report.updated_nodes.is_empty()
                    && report.updated_edges == 0
                {
                    println!("No changes to synchronize.");
                }
            }
        }
    }
    Ok(())
}

fn index_pkb(
    pkb_root: &std::path::Path,
    db_path: &std::path::Path,
    store: &Arc<RwLock<vectordb::VectorStore>>,
    embedder: &embeddings::Embedder,
    force_all: bool,
) -> Result<(usize, usize, usize)> {
    use indicatif::{ProgressBar, ProgressStyle};
    use rayon::prelude::*;

    let files = pkb::scan_directory(pkb_root);

    // The store is keyed by document id (frontmatter `id:`, or filename-stem
    // fallback), so staleness checks and stale-removal must key by id too.
    // Parse each file once up front; the parsed docs are reused for both the
    // staleness decision and chunking, so nothing is parsed twice.
    let all_docs: Vec<pkb::PkbDocument> = files
        .par_iter()
        .filter_map(|p| pkb::parse_file_relative(p, pkb_root))
        .collect();

    vectordb::VectorStore::validate_unique_document_ids(&all_docs)?;

    let parsed_paths: std::collections::HashSet<std::path::PathBuf> =
        all_docs.iter().map(|d| d.path.clone()).collect();
    let existing_ids: std::collections::HashSet<String> = all_docs.iter().map(|d| d.id()).collect();

    let removed = {
        let mut store = store.write();
        store.remove_deleted_by_ids(&existing_ids)
    };

    // Figure out which docs need updating via the single shared staleness
    // predicate (mem::document_needs_reindex) — the same one `status` and the
    // library indexer use, so the count and the reindex set can't diverge.
    let to_process: Vec<pkb::PkbDocument> = {
        let store = store.read();
        all_docs
            .into_iter()
            .filter(|doc| force_all || mem::document_needs_reindex(&store, doc))
            .collect()
    };

    let skipped = files.len() - to_process.len();
    if skipped > 0 {
        eprintln!("  {skipped} files unchanged, {} to index", to_process.len());
    }

    if to_process.is_empty() {
        let total = store.read().len();
        return Ok((0, removed, total));
    }

    // Chunk each stale doc in parallel (parsing already done above).
    let parsed: Vec<_> = to_process
        .into_par_iter()
        .map(|doc| {
            let chunks: Vec<String> =
                mem::chunker::chunk_document(&doc.title, doc.doc_type.as_deref(), &doc.body)
                    .into_iter()
                    .map(|c| c.text)
                    .collect();
            (doc, chunks)
        })
        .collect();

    let total_chunks: usize = parsed.iter().map(|(_, c)| c.len()).sum();
    eprintln!("  {} chunks across {} docs", total_chunks, parsed.len());

    // Group documents into batches such that each batch contains at most 20 documents
    // and at most 256 chunks (matching the GPU max batch size).
    // This maximizes GPU batch utilization while ensuring smooth progress reporting.
    let mut batches: Vec<Vec<(pkb::PkbDocument, Vec<String>)>> = Vec::new();
    let mut current_batch = Vec::new();
    let mut current_chunks = 0;

    for item in parsed {
        let chunk_count = item.1.len();
        if !current_batch.is_empty()
            && (current_batch.len() >= 20 || current_chunks + chunk_count > 256)
        {
            batches.push(std::mem::take(&mut current_batch));
            current_chunks = 0;
        }
        current_chunks += chunk_count;
        current_batch.push(item);
    }
    if !current_batch.is_empty() {
        batches.push(current_batch);
    }

    // Embed and store. Progress bar tracks chunk resolution for linear progress and stable ETA.
    let pb = ProgressBar::new(total_chunks as u64);
    pb.set_style(
        ProgressStyle::with_template("  {bar:30.cyan/dim} {pos}/{len} [{elapsed}<{eta}] {msg}")
            .unwrap()
            .progress_chars("━╸─"),
    );
    pb.set_message("embedding");
    pb.enable_steady_tick(std::time::Duration::from_millis(100));

    let mut indexed = 0;
    let mut failed_docs = 0usize;
    let mut failed_paths: std::collections::HashSet<std::path::PathBuf> =
        std::collections::HashSet::new();
    let mut first_error: Option<String> = None;
    let mut last_save = std::time::Instant::now();
    let save_interval = std::time::Duration::from_secs(30);

    for batch in batches {
        // Collect all chunks from this batch
        let mut all_chunks: Vec<&str> = Vec::new();
        let mut chunk_counts: Vec<usize> = Vec::new();

        for (_doc, chunks) in &batch {
            chunk_counts.push(chunks.len());
            for chunk in chunks {
                all_chunks.push(chunk.as_str());
            }
        }

        let batch_chunks_len = all_chunks.len();

        match embedder.encode_batch(&all_chunks) {
            Ok(all_embeddings) if all_embeddings.len() >= batch_chunks_len => {
                let mut emb_offset = 0;
                let mut s = store.write();
                for (i, (doc, chunks)) in batch.iter().enumerate() {
                    let count = chunk_counts[i];
                    let doc_embeddings = all_embeddings[emb_offset..emb_offset + count].to_vec();
                    emb_offset += count;
                    s.insert_precomputed(doc, chunks.clone(), doc_embeddings);
                    indexed += 1;
                }
            }
            Ok(all_embeddings) => {
                let msg = format!(
                    "batch embed returned {} vector(s) for {} chunk(s)",
                    all_embeddings.len(),
                    batch_chunks_len
                );
                pb.suspend(|| eprintln!("  ✗ {msg}"));
                failed_docs += batch.len();
                first_error.get_or_insert(msg);
                for (doc, _) in &batch {
                    failed_paths.insert(doc.path.clone());
                }
            }
            Err(e) => {
                pb.suspend(|| eprintln!("  ✗ batch embed failed: {e}"));
                failed_docs += batch.len();
                first_error.get_or_insert_with(|| e.to_string());
                for (doc, _) in &batch {
                    failed_paths.insert(doc.path.clone());
                }
            }
        }
        pb.inc(batch_chunks_len as u64);

        // Time-throttled progressive save to avoid constant disk writes of large database files
        if last_save.elapsed() >= save_interval {
            if let Err(e) = store.read().save(db_path) {
                pb.suspend(|| eprintln!("  ✗ progressive save failed: {e}"));
            }
            last_save = std::time::Instant::now();
        }
    }

    // Record filesystem stamps only for parsed files whose embedding succeeded (or did not need re-embedding)
    let mut initial_stamps = std::collections::HashMap::with_capacity(files.len());
    for file_path in &files {
        if let Ok(rel_path) = file_path.strip_prefix(pkb_root) {
            if !parsed_paths.contains(rel_path) || failed_paths.contains(rel_path) {
                continue;
            }
            if let Ok(meta) = file_path.metadata() {
                if let Some(stamp) = vectordb::FileStamp::from_metadata(&meta) {
                    initial_stamps.insert(rel_path.to_path_buf(), stamp);
                }
            }
        }
    }
    {
        let s = store.read();
        s.remove_stamps(&failed_paths);
        s.set_stamps(initial_stamps);
    }

    // Final save to guarantee successful batches and clean stamps are written to disk
    store.read().save(db_path)?;

    pb.finish_and_clear();

    if failed_docs > 0 {
        anyhow::bail!(
            "Reindex failed: {failed_docs} document(s) failed to embed ({indexed} indexed, {removed} removed): {}",
            first_error.unwrap_or_else(|| "unknown error".to_string())
        );
    }

    let total = store.read().len();
    Ok((indexed, removed, total))
}

/// Benchmark reindex: process a small number of stale (or random) docs with timing stats.
fn bench_reindex(
    pkb_root: &std::path::Path,
    db_path: &std::path::Path,
    store: &Arc<RwLock<vectordb::VectorStore>>,
    embedder: &embeddings::Embedder,
    count: usize,
    force: bool,
) -> anyhow::Result<()> {
    use std::time::Instant;

    let (eff_sessions, eff_threads, eff_batch) = embedder.effective_config();
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);

    println!("bench-reindex config:");
    println!("  model:        {}", embedder.model_file_name());
    println!("  cpu cores:    {cores}");
    println!("  sessions:     {eff_sessions}");
    println!("  threads/sess: {eff_threads}");
    println!("  batch size:   {eff_batch}");
    println!("  docs to run:  {count}");
    println!();

    let files = pkb::scan_directory(pkb_root);

    // Select documents to process
    let to_process: Vec<_> = if force {
        // Force mode: pick first N files (deterministic for reproducibility)
        files.into_iter().take(count).collect()
    } else {
        // Normal mode: find stale files (single lock for all checks)
        {
            let s = store.read();
            let mut stale = Vec::with_capacity(count);
            for file_path in files {
                if stale.len() >= count {
                    break;
                }
                // The store is keyed by document id, so the staleness check
                // must resolve the file's id (and file hash) by parsing it.
                let Some(doc) = pkb::parse_file_relative(&file_path, pkb_root) else {
                    continue;
                };
                if s.needs_update(&doc.id(), &doc.file_hash) {
                    stale.push(file_path);
                }
            }
            stale
        }
    };

    if to_process.is_empty() {
        println!("No stale documents found. Use --force to benchmark with up-to-date docs.");
        return Ok(());
    }

    println!("Selected {} documents:", to_process.len());

    // Parse
    let parse_start = Instant::now();
    let parsed: Vec<_> = to_process
        .iter()
        .filter_map(|path| {
            pkb::parse_file_relative(path, pkb_root).map(|doc| {
                let chunks: Vec<String> =
                    mem::chunker::chunk_document(&doc.title, doc.doc_type.as_deref(), &doc.body)
                        .into_iter()
                        .map(|c| c.text)
                        .collect();
                (doc, chunks)
            })
        })
        .collect();
    let parse_elapsed = parse_start.elapsed();

    let total_chunks: usize = parsed.iter().map(|(_, c)| c.len()).sum();
    for (doc, chunks) in &parsed {
        let rel = doc.path.strip_prefix(pkb_root).unwrap_or(&doc.path);
        println!("  {} ({} chunks)", rel.display(), chunks.len());
    }
    println!();
    println!(
        "parse:   {:>8.1}ms  ({} docs, {} chunks)",
        parse_elapsed.as_secs_f64() * 1000.0,
        parsed.len(),
        total_chunks
    );

    // Embed all chunks in a single batch (mirrors real reindex behavior)
    let mut all_chunks: Vec<&str> = Vec::new();
    let mut chunk_counts: Vec<usize> = Vec::new();
    for (_doc, chunks) in &parsed {
        chunk_counts.push(chunks.len());
        for chunk in chunks {
            all_chunks.push(chunk.as_str());
        }
    }

    // Warmup: force session scaling + one inference to eliminate cold-start from timing
    let warmup_start = Instant::now();
    embedder.encode("warmup sentence for benchmarking")?;
    let warmup_elapsed = warmup_start.elapsed();
    println!(
        "warmup:  {:>8.1}ms  (session init + 1 inference)",
        warmup_elapsed.as_secs_f64() * 1000.0
    );

    let embed_start = Instant::now();
    let all_embeddings = embedder.encode_batch(&all_chunks)?;
    let embed_elapsed = embed_start.elapsed();

    // Store results
    let store_start = Instant::now();
    let mut emb_offset = 0;
    {
        let mut s = store.write();
        for (i, (doc, chunks)) in parsed.iter().enumerate() {
            let c = chunk_counts[i];
            let doc_embeddings = all_embeddings[emb_offset..emb_offset + c].to_vec();
            emb_offset += c;
            s.insert_precomputed(doc, chunks.clone(), doc_embeddings);
        }
    }
    store.read().save(db_path)?;
    let store_elapsed = store_start.elapsed();

    let total_elapsed = parse_elapsed + embed_elapsed + store_elapsed;

    // Stats
    let embed_ms = embed_elapsed.as_secs_f64() * 1000.0;
    let total_ms = total_elapsed.as_secs_f64() * 1000.0;
    let docs_per_sec = if total_elapsed.as_secs_f64() > 0.0 {
        parsed.len() as f64 / total_elapsed.as_secs_f64()
    } else {
        0.0
    };
    let chunks_per_sec = if embed_elapsed.as_secs_f64() > 0.0 {
        total_chunks as f64 / embed_elapsed.as_secs_f64()
    } else {
        0.0
    };
    let ms_per_chunk = if total_chunks > 0 {
        embed_ms / total_chunks as f64
    } else {
        0.0
    };

    println!("embed:   {:>8.1}ms  ({} chunks)", embed_ms, total_chunks);
    println!("store:   {:>8.1}ms", store_elapsed.as_secs_f64() * 1000.0);
    println!("total:   {:>8.1}ms", total_ms);
    println!();
    println!("throughput:");
    println!("  {:.1} docs/s", docs_per_sec);
    println!("  {:.1} chunks/s", chunks_per_sec);
    println!("  {:.1} ms/chunk", ms_per_chunk);

    Ok(())
}

/// Reconstruct an absolute path from a (possibly relative) node path.
fn abs_node_path(path: &std::path::Path, pkb_root: &std::path::Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        pkb_root.join(path)
    }
}

/// Extract the document ID from a created file path.
/// E.g. "item-a1b2c3d4-some-title.md" -> "item-a1b2c3d4"
fn extract_id_from_path(path: &std::path::Path) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    // ID is prefix-8hexchars or prefix_8hexchars, match the pattern
    let re = regex::Regex::new(r"^([a-z0-9_]+_[0-9a-f]{8}|[a-z0-9-]+-[0-9a-f]{8})").unwrap();
    re.find(&stem)
        .map(|m| m.as_str().to_string())
        .unwrap_or_else(|| stem.to_string())
}

fn format_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn score_to_bar(score: f32) -> String {
    let normalized = ((score + 1.0) / 2.0).clamp(0.0, 1.0);
    let filled = (normalized * 10.0) as usize;
    let bar: String = "█".repeat(filled) + &"░".repeat(10 - filled);
    format!("\x1b[33m{bar}\x1b[0m \x1b[2m{score:.3}\x1b[0m")
}

fn truncate_snippet(text: &str, max_len: usize) -> String {
    if text.len() <= max_len {
        return text.to_string();
    }
    let mut end = max_len;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

// ── Task tree display helpers ──────────────────────────────────────

mod colors {
    pub const RESET: &str = "\x1b[0m";
    pub const BOLD: &str = "\x1b[1m";
    pub const DIM: &str = "\x1b[2m";
    pub const P0: &str = "\x1b[1;31m"; // bold red
    pub const P1: &str = "\x1b[1;33m"; // bold yellow
    pub const P2: &str = "\x1b[36m"; // cyan
    pub const P3: &str = "\x1b[2m"; // dim
    pub const RED: &str = "\x1b[31m";
    pub const GREEN: &str = "\x1b[32m";
    pub const YELLOW: &str = "\x1b[33m";
    pub const DIM_GRAY: &str = "\x1b[2;37m";
    pub const BOLD_WHITE: &str = "\x1b[1;37m";
}

fn term_width() -> usize {
    terminal_size::terminal_size()
        .map(|(w, _)| w.0 as usize)
        .unwrap_or(100)
}

fn strip_ansi(s: &str) -> String {
    let re = regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap();
    re.replace_all(s, "").to_string()
}

fn pri_color(pri: i32) -> &'static str {
    match pri {
        0 => colors::P0,
        1 => colors::P1,
        2 => colors::P2,
        _ => colors::P3,
    }
}

fn days_since_created(created: Option<&str>) -> Option<i64> {
    let created = created?;
    if created.len() < 10 {
        return None;
    }
    let created_dt =
        chrono::NaiveDate::parse_from_str(&created[..created.floor_char_boundary(10)], "%Y-%m-%d")
            .ok()?;
    let today = chrono::Utc::now().date_naive();
    Some((today - created_dt).num_days())
}

fn format_staleness(days: i64) -> String {
    let color = if days > 30 {
        colors::RED
    } else if days >= 14 {
        colors::YELLOW
    } else {
        colors::DIM
    };
    format!("{color}{days}d{}", colors::RESET)
}

fn format_due(due: &str) -> String {
    let today = chrono::Utc::now().date_naive();
    let len = std::cmp::min(10, due.len());
    if let Ok(due_date) =
        chrono::NaiveDate::parse_from_str(&due[..due.floor_char_boundary(len)], "%Y-%m-%d")
    {
        let days_until = (due_date - today).num_days();
        let color = if days_until < 0 {
            colors::RED
        } else if days_until <= 7 {
            colors::YELLOW
        } else {
            colors::DIM
        };
        format!("{color}due:{due_date}{}", colors::RESET)
    } else {
        format!("{}due:{due}{}", colors::DIM, colors::RESET)
    }
}

fn format_complexity(complexity: &str) -> String {
    format!("{}[{complexity}]{}", colors::DIM, colors::RESET)
}

/// Format a single task line for terminal display.
fn format_task_line(task: &graph::GraphNode, width: usize) -> String {
    let pri = task.intent.unwrap_or(4);
    let color = pri_color(pri);
    // Left: priority + label
    let left = format!("{color}P{pri} {} {}", colors::RESET, task.label);

    // Right: metadata pieces
    let mut right_parts: Vec<String> = Vec::new();

    if let Some(ref flow) = task.flow {
        if let Some(gain) = flow.gain {
            right_parts.push(format!("{}g:{:.2}{}", colors::DIM, gain, colors::RESET));
        }
        if let Some(loss) = flow.loss_averted {
            right_parts.push(format!("{}l:{:.2}{}", colors::DIM, loss, colors::RESET));
        }
    }
    if let Some(ref cx) = task.complexity {
        right_parts.push(format_complexity(cx));
    }
    if let Some(ref due) = task.due {
        right_parts.push(format_due(due));
    }
    if let Some(days) = days_since_created(task.created.as_deref()) {
        right_parts.push(format_staleness(days));
    }
    let tid = task.task_id.as_deref().unwrap_or(&task.id);
    right_parts.push(format!("{}[{tid}]{}", colors::DIM_GRAY, colors::RESET));

    let right = right_parts.join("  ");

    let left_vis = strip_ansi(&left).len();
    let right_vis = strip_ansi(&right).len();
    let padding = width
        .saturating_sub(left_vis)
        .saturating_sub(right_vis)
        .max(2);

    format!("{left}{:>pad$}{right}", "", pad = padding)
}

fn is_overdue(due: Option<&str>, today: chrono::NaiveDate) -> bool {
    due.and_then(|d| {
        let len = std::cmp::min(10, d.len());
        chrono::NaiveDate::parse_from_str(&d[..d.floor_char_boundary(len)], "%Y-%m-%d").ok()
    })
    .map(|d| d < today)
    .unwrap_or(false)
}

fn print_dashboard(tasks: &[&graph::GraphNode], filter: &TaskFilter) {
    let total = tasks.len();
    let urgent = tasks.iter().filter(|t| t.intent.unwrap_or(4) <= 1).count();
    let with_due = tasks.iter().filter(|t| t.due.is_some()).count();
    let overdue_count = {
        let today = chrono::Utc::now().date_naive();
        tasks
            .iter()
            .filter(|t| is_overdue(t.due.as_deref(), today))
            .count()
    };

    let oldest_days = tasks
        .iter()
        .filter_map(|t| days_since_created(t.created.as_deref()))
        .max()
        .unwrap_or(0);

    let mut parts: Vec<String> = vec![format!(
        "{}{} {filter}{}",
        colors::BOLD,
        total,
        colors::RESET
    )];
    if urgent > 0 {
        parts.push(format!(
            "{}{}  urgent{}",
            colors::RED,
            urgent,
            colors::RESET
        ));
    }
    if overdue_count > 0 {
        parts.push(format!(
            "{}{} overdue{}",
            colors::RED,
            overdue_count,
            colors::RESET
        ));
    }
    if with_due > 0 {
        parts.push(format!("{with_due} with deadlines"));
    }
    if oldest_days > 0 {
        parts.push(format!("oldest: {oldest_days}d"));
    }

    println!(
        "  {}",
        parts.join(&format!(" {}│{} ", colors::DIM, colors::RESET))
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_db_path_reads_pkb_db_path_env() {
        use clap::CommandFactory;
        let cmd = Cli::command();
        let arg = cmd
            .get_arguments()
            .find(|a| a.get_id() == "db_path")
            .expect("db_path arg");
        assert_eq!(arg.get_env(), Some(std::ffi::OsStr::new("PKB_DB_PATH")));
    }

    #[test]
    fn test_db_path_has_no_baked_default_and_follows_root() {
        use clap::CommandFactory;
        let cmd = Cli::command();
        let arg = cmd
            .get_arguments()
            .find(|a| a.get_id() == "db_path")
            .expect("db_path arg");
        assert!(
            arg.get_default_values().is_empty(),
            "db_path must not bake $ACA_DATA into Clap's default before --root is resolved, got: {:?}",
            arg.get_default_values()
        );

        let detached = Cli::command()
            .mut_arg("db_path", |a| a.env(None))
            .try_get_matches_from(["pkb", "--root", "/other/pkb", "status"])
            .expect("parse --root without --db-path");
        let parsed_db = detached.get_one::<PathBuf>("db_path").cloned();
        assert_eq!(parsed_db, None);
        assert_eq!(
            resolve_db_path(parsed_db, Path::new("/other/pkb")),
            PathBuf::from("/other/pkb/pkb_vectors.bin")
        );
        assert_eq!(
            resolve_db_path(Some(PathBuf::from("")), Path::new("/other/pkb")),
            PathBuf::from("/other/pkb/pkb_vectors.bin")
        );
        assert_eq!(
            resolve_db_path(
                Some(PathBuf::from("/custom/vec.bin")),
                Path::new("/other/pkb")
            ),
            PathBuf::from("/custom/vec.bin")
        );
    }

    #[test]
    fn test_is_blank_search_query_rejects_whitespace() {
        assert!(is_blank_search_query(""));
        assert!(is_blank_search_query("   \t\n  "));
        assert!(!is_blank_search_query("hello"));
        assert!(!is_blank_search_query("  hello  "));
    }

    #[test]
    fn test_cli_model_arg_parses_fp16_and_preserves_existing_variants() {
        use clap::CommandFactory;

        // Isolate default-omitted check from any ambient AOPS_MODEL_VARIANT in the environment.
        let detached_matches = Cli::command()
            .mut_arg("model", |a| a.env(None))
            .try_get_matches_from(["pkb", "status"])
            .expect("omitted --model");
        assert!(detached_matches.get_one::<ModelArg>("model").is_none());

        for (flag_val, expected) in [
            ("auto", "auto"),
            ("quantized", "quantized"),
            ("fp16", "fp16"),
            ("fp32", "fp32"),
        ] {
            let parsed = Cli::try_parse_from(["pkb", "--model", flag_val, "status"])
                .unwrap_or_else(|e| panic!("--model {flag_val} should parse: {e}"));
            assert_eq!(parsed.model.map(ModelArg::as_str), Some(expected));
        }

        assert!(
            Cli::try_parse_from(["pkb", "--model", "bogus", "status"]).is_err(),
            "--model bogus must fail to parse"
        );

        let mut cmd = Cli::command();
        let model_arg = cmd
            .get_arguments()
            .find(|a| a.get_id() == "model")
            .expect("model arg");
        assert_eq!(
            model_arg.get_env(),
            Some(std::ffi::OsStr::new("AOPS_MODEL_VARIANT"))
        );

        let short_help = cmd.render_help().to_string();
        let long_help = cmd.render_long_help().to_string();
        assert!(
            short_help.contains("--model") && short_help.contains("quantized (int8)"),
            "Rendered short help should show concise --model summary with quantized (int8), got: {short_help}"
        );
        assert!(
            long_help.contains("fp16")
                && long_help.contains("quantized (int8)")
                && long_help.contains("--local")
                && long_help.contains("half"),
            "Rendered long help should document fp16 footprint, quantized (int8), and --local search boundary, got: {long_help}"
        );
    }

    #[test]
    fn test_format_embeddings_label_handles_dummy_and_onnx_models() {
        let dummy = embeddings::Embedder::new_dummy();
        let dummy_label = format_embeddings_label(&dummy);
        assert!(
            dummy_label.contains("dummy") && !dummy_label.contains("ONNX"),
            "Dummy embedder must not claim ONNX, got: {dummy_label}"
        );

        let temp_dir = tempfile::tempdir().unwrap();
        let fp16 = embeddings::Embedder::from_config(embeddings::EmbeddingConfig::for_dir(
            temp_dir.path(),
            embeddings::ModelVariant::Fp16,
        ));
        assert_eq!(
            format_embeddings_label(&fp16),
            "BGE-M3 ONNX (1024-dim, model_fp16.onnx)"
        );
    }

    #[test]
    fn test_db_path_sidecars_follow_db_path() {
        let db = std::path::Path::new("/data/cache/pkb_vectors.bin");
        assert_eq!(
            vectordb::stamps_path(db).parent(),
            Some(std::path::Path::new("/data/cache"))
        );
    }

    // #686: "2026-01-0é" is 11 bytes; byte 10 is inside 'é' (bytes 9..11).
    const MULTIBYTE_DATE: &str = "2026-01-0\u{e9}";

    #[test]
    fn test_days_since_created_multibyte_does_not_panic() {
        assert_eq!(days_since_created(Some(MULTIBYTE_DATE)), None);
        assert!(days_since_created(Some("2026-01-01T00:00:00Z")).is_some());
    }

    #[test]
    fn test_format_due_multibyte_does_not_panic() {
        assert!(format_due(MULTIBYTE_DATE).contains(&format!("due:{MULTIBYTE_DATE}")));
        assert!(format_due("2026-01-01T00:00:00Z").contains("due:2026-01-01"));
    }

    #[test]
    fn test_is_overdue_multibyte_does_not_panic() {
        let today = chrono::NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        assert!(!is_overdue(Some(MULTIBYTE_DATE), today));
        assert!(is_overdue(Some("2026-01-01T00:00:00Z"), today));
        assert!(!is_overdue(Some("2026-12-01"), today));
        assert!(!is_overdue(None, today));
    }

    #[test]
    fn test_service_name_for_command() {
        assert_eq!(
            service_name_for_command(&Commands::Mcp {
                http: false,
                port: 8026,
                host: "127.0.0.1".to_string(),
                allowed_hosts: vec![],
            }),
            "mem-mcp"
        );
        assert_eq!(
            service_name_for_command(&Commands::Lsp { stdio: true }),
            "pkb-lsp"
        );
        assert_eq!(service_name_for_command(&Commands::Status), "pkb-cli");
    }

    #[test]
    fn test_default_otel_filter_suppresses_rmcp_info() {
        let filter = default_otel_filter().to_string();
        assert!(filter.contains("info"), "expected info default: {filter}");
        assert!(
            filter.contains("rmcp=warn"),
            "expected rmcp=warn directive: {filter}"
        );
    }

    #[test]
    fn test_cli_span_inherits_traceparent_from_env() {
        use opentelemetry::trace::TracerProvider;
        use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
        use tracing_subscriber::layer::SubscriberExt;

        static CLI_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        struct CliEnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for CliEnvGuard {
            fn drop(&mut self) {
                for (k, v) in self.0.drain(..).rev() {
                    match v {
                        Some(val) => std::env::set_var(k, val),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }

        let _lock = CLI_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = CliEnvGuard(
            ["TRACEPARENT", "TRACESTATE", "BAGGAGE"]
                .iter()
                .map(|&k| (k, std::env::var_os(k)))
                .collect(),
        );
        std::env::set_var(
            "TRACEPARENT",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        );
        std::env::set_var("TRACESTATE", "vendor=test");
        std::env::remove_var("BAGGAGE");

        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("mem")));
        tracing::subscriber::with_default(subscriber, || {
            let _entered = create_cli_span(&Commands::Status).entered();
        });
        let _ = provider.force_flush();
        let spans = exporter.get_finished_spans().expect("finished spans");
        let cli_span = spans
            .iter()
            .find(|s| s.name == "pkb.cli")
            .expect("expected pkb.cli span");
        assert_eq!(
            cli_span.span_context.trace_id().to_string(),
            "4bf92f3577b34da6a3ce929d0e0e4736"
        );
        assert_eq!(cli_span.parent_span_id.to_string(), "00f067aa0ba902b7");
    }

    #[test]
    fn test_cli_span_flushed_on_error_exit_code() {
        use opentelemetry::trace::TracerProvider;
        use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
        use tracing_subscriber::layer::SubscriberExt;

        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber = tracing_subscriber::registry()
            .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("mem")));

        let cmd = Commands::Search {
            query: vec!["   ".to_string()],
            limit: 10,
            doc_type: None,
            full: false,
            since: None,
            before: None,
            server: None,
            local: false,
        };

        let result = tracing::subscriber::with_default(subscriber, || {
            let _entered = create_cli_span(&cmd).entered();
            remote_search(None, "   ", 10, None, false, None, None)
        });

        let err = result.expect_err("blank query should fail with ExitCodeError");
        let exit = err
            .downcast_ref::<ExitCodeError>()
            .expect("expected ExitCodeError");
        assert_eq!(exit.0, 1);

        let _ = provider.force_flush();
        let spans = exporter.get_finished_spans().expect("finished spans");
        assert!(
            spans.iter().any(|s| s.name == "pkb.cli"),
            "expected pkb.cli span to be flushed on ExitCodeError path"
        );
    }
}
