# mem — Developer Reference

## Specifications (SSoT)

**Always check the specs directory first** for design intent, feature specs, methodology, or architecture decisions. The canonical home for specifications is `specs/`. Specs describe approved current state only. Agents are forbidden from writing change memos, ADRs, or decision records that narrate motion.

## Path Discovery

To discover project locations, read `.agents/INDEX.md` in the relevant repo. A missing or stale index is NOT a hard HALT — if you are already inside a mounted worktree, fall back to the repo's README/CLAUDE.md and top-level layout, and refresh the index where you can.

## Fail-Fast / Halt Rule (ENFORCED)

If you cannot do what was asked, **STOP and report** — do NOT search broadly, do NOT invent workarounds.

- **Missing Paths**: If a documented path does not exist, HALT.
- **No Broad Grep**: Never grep `$HOME` or `/` to find source repos or documents. Use `.agents/INDEX.md` for discovery.
- **Tool Failures**: If a tool doesn't work as documented, report the failure — do not invent alternatives.
- **Ambiguity**: If instructions conflict or are ambiguous, ask for clarification.

## Overview

Semantic search + knowledge graph MCP server for a personal knowledge base (PKB) of markdown files with YAML frontmatter. Built in Rust. Version 2.0.0-pre.x.

## Architecture

```
src/
  cli.rs            — main() for pkb binary (CLI + MCP server via `pkb mcp`)
  mcp_server/       — MCP server module: tool schemas, dispatch, HTTP routes (/mcp, /events, /health), handlers
  event_feed.rs     — SQLite WAL event feed (<db>.events.db) + Tokio broadcast channel for SSE & feed tool
  verifier.rs       — Release-time verification webhook client (MEM_VERIFIER_URL, MEM_VERIFIER_TIMEOUT_SECS, MEM_VERIFIER_FAIL_OPEN)
  graph_store.rs    — GraphStore: builds/queries knowledge graph from PKB docs
  graph.rs          — GraphNode (fields include stakeholder, waiting_since), Edge, EdgeType, link resolution helpers
  graph_display.rs  — Graph rendering/display utilities
  vectordb.rs       — VectorStore: cosine similarity search over embeddings
  embeddings.rs     — Embedder: BGE-M3 via ONNX Runtime (1024-dim)
  pkb.rs            — PkbDocument parsing, directory scanning
  polecat_config.rs — project-slug registry (validation + alias resolution)
  document_crud.rs  — Create/update/delete/upsert_section/log-append for markdown docs
  metrics.rs        — Network centrality (PageRank, betweenness, degree)
  task_index.rs     — MCP index export (used by CLI graph command)
  distance.rs       — Distance/similarity calculations
  eval.rs           — Evaluation utilities
  lint.rs           — PKB linting/validation
  path_lint.rs      — rejects new machine-specific paths to PKB files (`~/brain/...`) in bodies written via MCP
  lsp.rs            — PKB Language Server Protocol (LSP) server (hover preview & goto-def/links)
  remote.rs         — HTTP client for a running PKB MCP server (used by CLI `pkb search`; URL from `--server` or `PKB_MCP_URL`, no fallback)
  reproduction.rs   — Reproduction/test helpers
  lib.rs            — Library root
editors/
  vscode/           — VS Code LSP client extension (hover preview & open referenced files in new tab)
```

## MCP Tools (23 published; retired shims via `tools/call`)

`tools/list` publishes 23 canonical tools (`schemas.rs::build_published_tools()`). Retired tools (`get_retired_tools()`, 22 tools) and legacy dispatch shims/aliases in `src/mcp_server/mod.rs` remain callable via `tools/call` without appearing in `tools/list`.

### Published Tools (23)

#### Search & Navigation
- `search` — hybrid semantic + graph-proximity (dense + BM25 + optional cross-encoder reranking)
- `resolve` — deterministic ID/alias/prefix/title resolution
- `locate` — router-first `index` traversal returning canonical ID, `modified`, and ATX headings
- `hydrate` — budget-bounded `<pkb-context>` brief assembly
- `get_document` — read full file contents and/or frontmatter
- `list_documents` — browse/filter with pagination

#### Tasks
- `get_task` — frontmatter + body + relationship context
- `get_task_status` — fastpath task status, readiness, blocker, and assignee lookup (`< 150` bytes)
- `list_tasks` — list with filters; `status="ready"` and `status="blocked"` filter stored status (`blocked` is computed on each row)
- `create_task` — new task or target (`type: "task"` or `"target"`) with frontmatter (`project` and `role` supported)
- `update_task` — patch frontmatter fields (rejects manual `verdict_id` edits)
- `claim_task` — start a task (`in_progress`) or instantiate a workflow template (`type: work, genre: template`); creates a datestamped task instance and returns it via `get_task`
- `release_task` — terminal status release and session handover (populates `session_id`, `pr_url`, `branch`, `issue_url`, `release_summary`); handles ad-hoc creation if ID omitted; on `status="done"` with `MEM_VERIFIER_URL` set, the verifier reads `handback` (falling back to `summary`) as written, natural-language Argdown with no format gate, and the release defaults `wait: false` (transitioning to `settling` locked against external writes, returning `{ok, id, status: "settling", accepted: true, http_status: 202, ...}`, then settling to `done` + `verdict_id` + `task.done` or remanding `settling -> in_progress` + `task.remanded` in the background; `wait: true` runs synchronously before cascades/writes and emits `task.released`) and returns `{ok, id, status, message, verdict_id?, neighborhood}` JSON envelope with compact graph context (see `specs/mutation-neighborhood.md`)
- `decompose_task` — batch create subtasks under a parent

#### Document CRUD
- `create` — canonical document creation across the 7 primitives (`index`, `knowledge`, `work`, `contact`, `task`, `target`, `log`), supporting `project` and `role`, enforcing `index` (`<= 4,000` B) and `knowledge` (`<= 6,000` B) caps; workflow templates (`type: work, genre: template`) are filed as `<snake_case id>.md` in `[<project>/]workflows/`
- `update_body` — atomically rewrite a document's prose body, preserving frontmatter and enforcing size caps
- `edit_body` — surgical diff / string replacement / section edit with optional CAS and size checks
- `upsert_section` — insert or replace a markdown section by heading with `expected_modified` CAS, enforcing `knowledge` (`<= 6,000` B) and `index` (`<= 4,000` B) byte limits
- `append` — timestamped append restricted exclusively to `type: log` documents (with optional `section` and `expected_modified` CAS)
- `convert_document` — convert an existing doc in place to a canonical primitive, move + rename to `<dir>/<id>_<slug>.md` (workflows go to `[<project>/]workflows/<snake_case id>.md`), reindex
- `delete` — remove doc(s) from disk + index; optional `type` param guards deletion to a normalized matching primitive

#### Server & Events
- `feed` — query the chronological SQLite WAL event feed (`project`, `since_seq`, `limit`) and/or post a `comment.posted` event (`post_comment`, `task_id`, `doc_id`, `role`)
- `status` — build identity, operational counts, queue depth, write lock state, and freshness

### Retired Shims & Dispatch Aliases (`tools/call` only)

- **Retired tools (`get_retired_tools()`, 22)**:
  - *Tasks & Graph*: `top_n_by_metric`, `nested_tasks`, `get_dependency_tree`, `pkb_trace`, `detect_weight_divergence`, `task_summary`, `find_duplicates`
  - *Batch & Consolidation*: `get_consolidation_cluster`, `apply_consolidation_batch`, `batch_update`, `batch_merge`, `batch_create_epics`
  - *Excalidraw canvas files*: `list_excalidraw`, `get_excalidraw`, `write_excalidraw`, `graph_excalidraw`, `diff_excalidraw`, `sync_excalidraw` (canvases are files, not graph nodes, and are never indexed)
  - *Graph / Index / Telemetry*: `export_graph`, `get_stats`, `refresh_graph`, `repair_index_orphans` (detects or purges semantic-index entries whose backing document is gone; `refresh_graph` rebuilds only the graph and never touches the vector index)
- **Dispatch-only shims & aliases (`src/mcp_server/mod.rs`)**: `complete_task`, `create_memory`, `retrieve_memory`, `list_memories`, `search_by_tag`, `task_search`, `get_network_metrics`, `get_task_children`, `pkb_orphans`, `get_semantic_neighbors`, `graph_stats`, `batch_reparent`, `batch_archive`, `merge_node`, `batch_reclassify`, `add_observations`, `delete_observations`, `"edit"` (alias for `edit_body`), and `pkb_*` prefix aliases via `canonical_tool_name()`.

## Key Patterns

### Tool dispatch
`src/mcp_server/mod.rs` dispatches tool calls mapping tool name strings to handlers in `src/mcp_server/handlers_*.rs`. Tool registrations are in `src/mcp_server/schemas.rs`. Both must stay in sync.

### Graph rebuild — in-place patch + coalesced background rebuild
Single-doc CRUD operations patch the graph in place on the request thread and defer the full pipeline to a coalesced background worker.

- **Synchronous patch (request thread)**: `rebuild_graph_for_pkb_document` takes the graph write lock, calls `GraphStore::upsert_node_in_place` (HashMap insert + resolution-map patch + carry-over of derived fields from the prior node — pagerank, betweenness, degrees, target_ancestors, children, etc.), then runs cheap `reclassify()` (O(V+E)). The patched node id is recorded in `patched_during_rebuild` so a concurrent in-flight background rebuild re-applies it on swap. Direct reads after a write see the patched node by id, with fresh `status`/`parent`/`priority` and fresh ready/blocked *membership*.
- **Background rebuild (coalesced)**: `schedule_graph_rebuild` dispatches a full `rebuild_from_nodes_fast_with_embeddings` (flow figures, target ancestors, similarity edges) to `tokio::task::spawn_blocking`. `graph_rebuild_pending: AtomicBool` + `graph_rebuild_dirty: AtomicBool` collapse burst writes to a single in-flight rebuild plus at most one queued follow-up. The worker carries forward late-arriving patches on swap (lost-patch protection) and reclassifies ready/blocked/roots again (`display_rank::classify_graph_nodes`).

**What lags after a write returns**: derived metric *values* (flow figures — `gain`, `loss_averted`, `decision_value` — and therefore display order, similarity edges, target_ancestors for new nodes). Centrality and structural inverses are carried over from the prior node, so they're not "wrong" so much as "as of last rebuild"; the patched node's own `flow` is empty until the background rebuild lands. Body search lags too, because ONNX re-embed is deferred to `embed_pending` (see below). Background rebuild typically completes in 1–3s on a multi-thousand-node PKB.

### Deferred ONNX re-embed
`try_upsert_document` no longer blocks on ONNX. For existing entries, the metadata patch (`title`, `status`, `tags`, `id`, …) is applied synchronously and the body re-embed is queued onto `embed_pending: HashMap<path_key, PkbDocument>` for a single background worker (`embed_worker_running: AtomicBool`). Bursts of writes to the same document collapse to one embed (latest body wins). For new documents (no existing entry yet), the inline embed still runs so the entry exists at all — `MetadataOnly` apply drops the patch when no entry exists.

Bulk paths (`rebuild_graph()`, batch finalize, reindex) still run the full synchronous pipeline. The graph is **in-memory only** — it does not persist; it is reconstructed at startup via `GraphStore::build_from_directory` (~300 ms for a typical PKB). Only the vector store persists to `{db_path}` (bincode) plus `{db_path}.lock` for the cross-process advisory lock, and the event feed persists to `{db_path}` with extension `.events.db` (SQLite WAL).

### Event feed & HTTP routes (`GET /events`, `release_task` verifier)
- **Event feed (`src/event_feed.rs`)**: Persists the 8 emitted `event_type` values — `task.created`, `task.claimed`, `task.ready`, `task.released`, `task.done`, `task.remanded`, `knowledge.updated`, and `comment.posted` — as records (`seq`, `timestamp`, `event_type`, `project`, `role`, `actor`, `task_id`, `doc_id`, `verdict_id`, `artifacts`, `summary` bounded to 2 lines / 280 chars) into `<db_path>.events.db` (SQLite WAL, falling back to in-memory SQLite if disk open fails) and broadcasts on an in-process Tokio channel (`1024` capacity) under the SQLite write mutex.
- **`GET /events`**: SSE endpoint on the HTTP router (`build_http_router` alongside `/mcp` and `/health`) accepting `?project=&since_seq=` and `Last-Event-ID` header fallback, subscribing before replaying SQLite to prevent missed/duplicate events, recovering from `RecvError::Lagged` via SQLite, and emitting `id: <seq>`, `event: <event_type>`, `data: <JSON EventRecord>` frames.
- **Release verifier (`src/verifier.rs`)**: On `release_task(status="done")` when `MEM_VERIFIER_URL` is set, the request is judged against `## Ask` (then `## Goal`) and `## Acceptance`; `handback` (falling back to `summary`) is sent as `claims` as written, with no format gate. It posts `{ task_id, ask, acceptance, standard_of_proof, summary, artifacts, claims, provider_override }` with `MEM_VERIFIER_TIMEOUT_SECS` (`180s` default; invalid/zero warns and uses default). With `wait: false` (default), `release_task` transitions to server-managed `settling` (locked under `with_path_lock` against external mutations; manual `status: "settling"` writes are rejected) and returns `202` before detached settlement either cascades descendants, writes `done` + `verdict_id` + `AMENDED` findings, and emits `task.done`, or remands `settling -> in_progress` with `## Verifier Critique` and emits `task.remanded`. With `wait: true` (or `complete_task` / `update_task(status="done")`), verification runs synchronously before cascades/writes (`task.released`). `PASS`/`AMENDED` stamps immutable `verdict_id` and writes a `## Verifier Verdict` block (label, id, reasons) on the task; a verifier `UNAVAILABLE` verdict (judge could not run) is never accepted, even with fail-open, and remands with a plain "check could not run" note; `REVISE`/`FAIL` or fail-closed errors keep/revert the task to `in_progress` (`MEM_VERIFIER_FAIL_OPEN=true` only permits proceeding without `verdict_id` on transport/HTTP/parse errors). `update_task`, `update_body`, and `edit_body` enforce `verdict_id` immutability and `settling` lock parity.

### Self-invalidating graph cache (validate-on-read)
Read paths automatically validate the cached in-memory graph against on-disk state via `ensure_graph_fresh()`. A fast stat-only scan (`scan_generation()`, ~32–45ms for 8,000 files) computes the current disk `GenerationStamp` (file count + max mtime). If an external write occurred (git-sync sidecar pull, CLI mutation, or direct editor change), the mismatch triggers an automatic in-place graph rebuild (`rebuild_graph()`) before the read executes. `refresh_graph` remains available as an explicit escape hatch.

### Flexible ID resolution
`GraphStore::resolve(query)` tries: exact ID match -> case-insensitive resolution map (id, task_id, filename stem, title, permalink). Used by most task/document tools.

### Status filters in list_tasks
`status=<S>` matches the node's stored frontmatter `status` field exactly (case-insensitive) — never a computed set. `status="ready"` matches only nodes literally stored `status: ready`; `status="blocked"` matches only nodes literally stored `status: blocked` (the computed unmet-deps view is exposed separately as the top-level `blocked` boolean on each row). An unsupported status value is rejected rather than silently aliased to a different set (e.g. `status="archived"` no longer returns `done`).

### Tags come from frontmatter only
`pkb::extract_tags` reads only the frontmatter `tags` field. Body `#tokens` (issue refs, numbered items, pasted transcripts) are never tags.

### String safety (Rust)
Always use `str.floor_char_boundary(n)` before byte-slicing strings for display truncation. Direct `&str[..n]` panics on multi-byte UTF-8.

## Build & Install

```bash
cargo install --path .    # install pkb binary to ~/.cargo/bin
make            # native Linux x86_64 (release build only, no install)
make apple      # cross-compile to aarch64-apple-darwin (requires zig 0.13 + cargo-zigbuild)
make release    # bump patch, build both, install, tag, push
```

**Local install**: Always use `cargo install --path .` — never manually copy binaries to /usr/local/bin.

Requires: Rust >= 1.91, zig 0.13 for cross-compile.

## Branch and Merge Policy

- **Default Branch**: `main`. The repository has no `dev` branch.
- **Merge Rule**: For now, pull requests merge straight into the default branch (`main`) as soon as their checks are green, with no approval wait.

