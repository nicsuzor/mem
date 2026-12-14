---
id: pkb-server
title: PKB Server Specification
type: spec
status: inbox
tier: data
depends_on: [work-management]
tags: [spec, pkb, mcp, cli, mem]
created: 2026-02-22
---

# PKB Server Specification

Combined CLI + MCP server for personal knowledge base operations.

**Implementation**: [mem](https://github.com/nicsuzor/mem) (Rust, `pkb` CLI + `pkb mcp` MCP server)

## Giving Effect

- `pkb` CLI binary — direct terminal access and `pkb mcp` stdio/HTTP server mode
- [[knowledge-management-philosophy]] — foundational design principles
- [[work-management]] — task lifecycle and graph insertion
- [[mcp-decomposition-tools]] — "Dumb Server, Smart Agent" principle
- [[caller-session]] — attributing every MCP call to the agent session that made it

## Users

### User 1: PKB Owner (CLI)

Academic researcher with ADHD. Uses the CLI directly at terminal for:

- Quick searches ("what do I know about X?")
- Task triage ("what should I work on?")
- Creating tasks and notes during work
- Understanding task dependencies and blockers
- Graph exploration and maintenance

**Key constraint**: Working memory limitations. Answers must be immediate. Cognitive load must be minimal. The system remembers so the user doesn't have to.

### User 2: AI Agents (MCP)

LLM agents operating in tool-use sessions. Use MCP tools for:

- Gathering context before executing work (search, task state)
- Managing work items (create, update, complete tasks)
- Capturing knowledge (create documents, memories)
- Understanding the work graph (dependencies, blockers, metrics)

**Key constraint**: Agents need raw data, not recommendations. Per "Dumb Server, Smart Agent" principle (P#78): deterministic computation in server, judgment in LLM.

## Foundational User Stories

Extracted from [[knowledge-management-philosophy]], [[tasks-mcp-server]], and [[task-state-index]].

### US1: Human-readable without tools

> I can open any file with a text editor and read it.

No lock-in. Files are markdown with YAML frontmatter. If the server dies, files remain fully usable. The server is an **overlay**, not a replacement.

### US2: Find by meaning, not location

> I think "what do I know about X?" not "where did I save X?"

Semantic search is the primary retrieval mechanism. Tags, types, and projects are secondary filters. The user should never need to know file paths.

### US3: One place for task state

> As an overwhelmed academic with ADHD, I want one place that knows what all my tasks are and what state they're in, so that I can trust it and build views/automations on top of it.

The PKB server is the single source of truth for task state. All task operations go through it. Format consistency is enforced. No state corruption.

### US4: Guaranteed task integrity

> I want guaranteed task state integrity through exclusive MCP-controlled write access, so that agents can't bypass scripts to corrupt task data.

All CRUD operations work reliably 100% of the time. Format consistency enforced. Fail-fast on malformed data. No silent failures.

### US5: Connected work graph

> Every task connects into the work tree via `parent:` (optional for root containers); strategic destinations (`target`) link via `contributes_to` / `links` metadata. "Project" is not a hierarchy level — it is the project-registry routing slug carried in the `project:` frontmatter field (own or inherited).

Disconnected tasks are invisible to prioritisation. The server exposes graph topology so agents and humans can identify orphans, understand dependencies, and maintain structural integrity.

### US6: Capture everything, deliver just-in-time

> Capture comprehensively. Deliver precisely. Reduce cognitive load.

The server supports comprehensive capture (create documents, memories, tasks with minimal friction) and precise retrieval (semantic search, filters, graph traversal). It never proactively surfaces information — always query-driven.

### US7: Dumb server, smart agent

> The MCP server is a data access layer only. It exposes raw data structures that enable LLM agents to reason and make decisions.

The server computes deterministic metrics (counts, depths, degrees). It does NOT make recommendations, score by "value", generate proposals, or perform semantic analysis beyond vector similarity. Judgment stays in the LLM.

## User Expectations

### Performance & Availability

- **Immediate Feedback**: CLI commands (search, tasks, status) respond in <500ms for typical PKBs (<5,000 nodes).
- **Search Latency**: MCP hybrid search returns results within 2 seconds. A fan-out of 5 parallel searches completes in under twice the latency of a single query without serialising, supported by a pre-warmed multi-session embedding pool sized to the host's cores and capped by its memory limit.
- **Self-invalidating graph index (validate-on-read)**: the in-memory graph index validates on-disk freshness against a fast stat-only generation stamp (`file_count` + `max_mtime`, ~32–45ms for 8,000 files). If an external write occurs (a write from another `pkb mcp` process, git-sync sidecar, CLI mutation, or direct text edit), read operations (`list_tasks`, `get_task`, `task_search`, `task_summary`, etc.) automatically invalidate and rebuild the graph before responding. `refresh_graph` remains available as an explicit escape hatch but is no longer a precondition for freshness. Internal in-place graph mutations (e.g. `upsert_node_in_place`) maintain this generation stamp incrementally in O(1) time without rescanning the filesystem while holding the exclusive graph write lock.

### Data Integrity & Portability

- **Human First**: Every file created or modified remains a standard Markdown file with valid YAML frontmatter. Users can edit files in any text editor without breaking the system.
- **Strict Validation**: The server rejects any write operation that would result in malformed frontmatter.
- **Zero Lock-in**: If the PKB server is removed, the knowledge base remains fully functional as a collection of Markdown files.

### Retrieval & Intelligence

- **Semantic Discovery**: Users expect to find information by intent ("what do I know about...") rather than path or filename.
- **Hybrid Precision**: Search results prioritize semantic relevance but are boosted by graph proximity to the current context (via `boost_id`).
- **Data over Judgment**: The server provides raw data, counts, and metrics. It never proactively suggests "best" tasks or interprets the "meaning" of work beyond vector similarity.

### Graph & Connectivity

- **Orphan Detection**: Disconnected nodes (orphans) can be identified by users and agents through specific graph traversal tools or dedicated commands. Orphan-ness is **type-aware**, reflecting the two structural models the PKB uses:
  - **Actionable types** (`task`, via `ACTIONABLE_TYPES`) live in a *tree* whose backbone is the `parent` field. One is an orphan iff its `parent` is absent or dangling — dependency or link edges do not excuse a missing hierarchy parent. (Keeps `pkb_orphans`'s actionable default in step with `graph_stats.orphan_count`.)
  - **All other primitives** — `knowledge`, `work`, `contact`, `index`, `log`, out-of-tree strategic `target` nodes, and untyped documents — live in a *web* of associations. One is an orphan only if it has no valid parent **and** no deliberate structural edge to another node, in either direction (an inbound link rescues a node just as an outbound one does — connectivity, not authorship, is what is being measured). Body `[[wikilinks]]` are auto-extracted into `link` edges, so a `knowledge` node carrying one wikilink to a related concept is *not* an orphan; likewise a parentless `target` that work `contributes_to` is *not* an orphan. Auto-computed `similar_to` (similarity) edges are excluded — only deliberate links rescue a node.
- **Relationship Transparency**: Every task retrieval (`get_task`) includes its immediate neighborhood (parents, children, dependencies, blockers) by default.
- **Deterministic Metrics**: Centrality metrics (PageRank, betweenness, degree) and flow figures are stable and reproducible.

### Capture & Friction

- **Zero-Friction Entry**: Creating a task or memory requires only a title. The server handles routing, ID generation, and timestamping automatically.
- **Flexible Resolution**: The system resolves ambiguous identifiers (title fragments, stems) to unique IDs whenever possible, failing gracefully with a list of candidates if truly ambiguous.

## MCP Tool Inventory (23 canonical published tools)

Target and shipped surface: 23 canonical tools published via `tools/list` across 4 groups (`PkbSearchServer::get_published_tools()`). Retired aliases and tools (including `task_search`, `get_network_metrics`, `create_memory`, `pkb_context`, `pkb_trace`, `pkb_orphans`, `reindex`, `export_graph`, `*_excalidraw`, `batch_*`, `find_duplicates`, `task_summary`, `get_stats`, and `refresh_graph`) resolve via internal `tools/call` backwards-compatibility shims without appearing in `tools/list`.

| #  | Tool               | Group               | Purpose                                                                                                                                                                                                    |
| -- | ------------------ | ------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1  | `search`           | Search & Resolution | Hybrid dense + BM25 + graph-proximity search (with optional reranking and pagination; primary search tool)                                                                                                 |
| 2  | `resolve`          | Search & Resolution | Deterministic identifier and inline mention resolution across IDs, aliases, prefixes, and exact titles                                                                                                     |
| 3  | `locate`           | Search & Resolution | Traverse `index` routers first (with optional `domain` filter) to locate canonical target ID, `modified` timestamp, and section headings before writing                                                     |
| 4  | `hydrate`          | Search & Resolution | Budget-bounded `<pkb-context>` prompt hydration with pre-pool tier/privacy filtering and deadline degradation                                                                                              |
| 5  | `get_document`     | Search & Resolution | Read document contents and/or frontmatter by ID or alias (single or batch)                                                                                                                                 |
| 6  | `list_documents`   | Search & Resolution | Browse and filter documents by tag, type, status, project, and date range with pagination (`has_more`, `next_offset`)                                                                                      |
| 7  | `get_task`         | Tasks               | Single or batch task detail + relationships (parent, children, depends_on, blocks) and flow context                                                                                                        |
| 8  | `get_task_status`  | Tasks               | Lean task status, readiness/blocker flags, and active blockers without full body overhead                                                                                                                  |
| 9  | `list_tasks`       | Tasks               | List and paginate tasks with filters (project, status, priority, assignee, release feed) and flow display ordering; `status` supports `ready` and `blocked` (computed, see `references/TAXONOMY.md`)        |
| 10 | `create_task`      | Tasks               | Create a new task or target (`type: "task"` or `"target"`) with frontmatter routing (`project`, `role`), parent/dependency linking, and Markdown body content                                                |
| 11 | `update_task`      | Tasks               | Update frontmatter fields and/or internal completion evidence on existing tasks or documents (rejects manual `verdict_id` edits)                                                                             |
| 12 | `claim_task`       | Tasks               | Transition a task to `in_progress`, clearing stale blockers and recording extracted caller session metadata                                                                                                |
| 13 | `release_task`     | Tasks               | Hand back or close a task (`done`, `review`, `partial`, `cancelled`, `failed`), with task-scoped `recursive` cascades, Phase 1 inline Argdown gate (`src/argdown.rs`), `wait: false` async `settling` / `wait: true` verifier execution on `done`, and immutable `verdict_id` stamping |
| 14 | `decompose_task`   | Tasks               | Batch-create child tasks under an existing parent task                                                                                                                                                     |
| 15 | `create`           | Document CRUD       | Create a canonical document (`index`, `knowledge`, `work`, `contact`, `task`, `target`, `log`) with `project`/`role` metadata and size/schema validation                                                   |
| 16 | `update_body`      | Document CRUD       | Replace a document body cleanly while validating single-frontmatter preservation and primitive byte caps                                                                                                   |
| 17 | `edit_body`        | Document CRUD       | Edit document body via exact `old_str`/`new_str`, optional `section` replacement, or unified diff                                                                                                          |
| 18 | `upsert_section`   | Document CRUD       | Insert or replace a markdown section by heading with `expected_modified` CAS, enforcing `<= 6,000` B on `knowledge` and `<= 4,000` B on `index`                                                            |
| 19 | `append`           | Document CRUD       | Append timestamped content exclusively to `type: log` documents (rejecting non-`log` types), optionally under a target heading and guarded by `expected_modified` CAS                                         |
| 20 | `convert_document` | Document CRUD       | Retype (to a canonical primitive), move, and rename a document in place while recording historical aliases                                                                                                 |
| 21 | `delete`           | Document CRUD       | Delete one or more documents by ID (`id` or `ids`) with index and graph cleanup                                                                                                                            |
| 22 | `status`           | System              | Index operational counts, queue depth, write lock state, and freshness (`stale_documents`; path lists opt-in via `include_stale_paths`)                                                                    |
| 23 | `feed`             | System              | Query the chronological SQLite WAL event feed (`project`, `since_seq`, `limit`) and/or post a `comment.posted` event (`post_comment`, `task_id`, `doc_id`, `role`)                                         |

## Core Functions

### 1. Search & Retrieval

The primary job. "What do I know about X?"

| Function     | CLI              | MCP              | Purpose                                  |
| ------------ | ---------------- | ---------------- | ---------------------------------------- |
| Search       | `search <query>` | `search`         | Hybrid semantic + graph-proximity search |
| Task search  | —                | `task_search`    | Semantic search filtered to tasks        |
| Get document | —                | `get_document`   | Full file contents                       |
| List/filter  | `list`           | `list_documents` | Browse by tag, type, status, project     |

#### Search Tool Schema (`search`)

End-to-end retrieval specification lives in [`specs/search.md`](search.md).

**Parameters**:
- `query` (string, required): Natural language search query.
- `limit` (integer, optional, default 10, max 50): Maximum number of results to return.
- `type` (string, optional): Filter by document type or comma-separated types.
- `actionable_only` (boolean, optional): Restrict results to actionable tasks.
- `include_done` (boolean, optional): Include completed/cancelled tasks (default false).
- `since` / `before` (string, optional): ISO date range filters.
- `boost_id` (string, optional): Target node ID for graph-proximity boosting.
- `floor` / `min_score` (number, optional, default 0.0): Strict relevance floor in `[0.0, 1.0]`. Items below floor are never promoted above floor by recency or read priors.
- `detail` (string, optional, enum: `["chunk", "snippet", "summary", "full", "metadata", "ids"]`, default `"snippet"`): Level of text detail in results. 'chunk' returns matching chunk text; 'snippet' returns short ~300-char extract; 'summary' returns hit summary; 'full' returns complete document body (uncapped when `max_bytes` is omitted, or truncated with a single notice plus `truncated` and `total_bytes` when explicit `max_bytes` is provided); 'metadata' returns lean metadata only (id, title, type, status, score; omitting ranking internals and tag lists); 'ids' returns matching IDs only. Unknown values return `INVALID_PARAMS`.
- `offset` (integer, optional, default 0): Pagination offset into the pre-limit scored hit list (`total` reflects pre-limit match count, alongside `has_more`).
- `ids_only` (boolean, optional): Return only matching document IDs.
- `max_bytes` (integer, optional): Explicit byte cap for returned extracts (`truncated` and `total_bytes` are emitted on hits when provided).
- `format` (string, optional, enum: `["markdown", "json"]`): Output formatting mode.

**Structured Output (`results`)**:
Search responses return a single `results` array (never duplicating entries under `items`).
Each returned result item contains:
- `id` (string): Canonical document identifier.
- `title` (string): Document title.
- `type` (string): Canonical primitive node type (`index`, `knowledge`, `work`, `contact`, `task`, `target`, `log`).
- `score` (number): Final composite score after RRF fusion, cross-encoder reranking, graph proximity, recency decay, and access boost under floor invariance.
- `tags` (array of strings, omitted when `detail: "metadata"`): Tags defined in document frontmatter.
- `status` (string, optional): Task status if applicable.
- `project` (string, optional, omitted when `detail: "metadata"`): Canonical project routing slug if applicable.
- `extract` (string, optional, omitted when `detail: "metadata"`): Best-matching contextual chunk text or snippet.
- `recency_decay` (number, omitted when `detail: "metadata"`): Document recency factor in `[0.85, 1.0]`. Daily `log` notes decay via `0.85 + 0.15 * exp(-age / 14)`; `task` and `target` primitives are immune (`1.0`).
- `recent_read_boost` (number, omitted when `detail: "metadata"`): Multiplicative access boost factor in `[1.0, 1.20]` derived from salience.
- `salience` (number, omitted when `detail: "metadata"`): Decayed salience score (`[0.0, 100.0]`) tracking historical document access frequency and recency.
- `as_at` / `maturity` / `confidence` / `superseded_by` / `conflict_warnings` (optional): Compact epistemic provenance and incoming `harms` / `alternative` conflict cues surfaced on `search` and `hydrate` results when present.

#### Document Retrieval Schema (`get_document`)

**Parameters**:
- `id` (string, optional): Document ID, title, or filename stem.
- `ids` (array of strings, optional): Batch read of document IDs.
- `detail` (string, optional, enum: `["metadata", "summary", "full"]`, default `"full"`): Content detail level. 'full' returns complete document body and metadata; 'summary' returns excerpted body up to 300 chars; 'metadata' returns frontmatter and document metadata without body. Unknown values return `INVALID_PARAMS`.
- `fields` (string or array of strings, optional): Field projection in JSON mode. When specified, only named keys are retained in output.
- `metadata_only` (boolean, optional): Return only parsed frontmatter (preserving explicit `[]` list fields such as `tags: []` and `depends_on: []` in `frontmatter`).
- `max_bytes` (integer, optional, default none / full body): Maximum body length before truncation. When omitted, single reads return the full body. When truncated, the returned body carries an in-text notice at the cut naming the cut and explaining how to read the rest.
- `format` (string, optional, enum: `["markdown", "json", "body"]`): Return format (`"body"` returns pure prose body without heading or frontmatter wrapper, round-tripping cleanly into `update_body` via `new_body` or `body`).

**Structured Output**:
Single and batch reads return each document payload once using `body` (the redundant `content` key is removed; batch reads carry them under `items`). Empty-list `[]` frontmatter fields are preserved on `update_body` / `update_task` and `get_document(metadata_only=true)`; `null`, empty strings, and empty objects are stripped (and empty arrays are stripped when `metadata_only` is false).
- `id` (string): Resolved canonical ID (always the canonical node ID, even when requested by alias).
- `title` (string): Document title.
- `frontmatter` (object): Parsed YAML frontmatter (`null`, empty strings, and empty objects stripped; explicit `[]` list fields preserved when `metadata_only` is true).
- `links_in` (array of objects, optional): Inbound links and edges pointing to this node (wikilinks, dependencies, hierarchy, and flow links), listing each source ID in `from`.
- `body` (string): Document body text (full by default; carries cut notice if truncated by `max_bytes`).
- `truncated` (boolean): Whether content was truncated by `max_bytes`.
- `body_bytes` (integer): Total un-truncated body byte size.
- `salience` (number): Document salience score, updated exponentially upon MCP retrieval access.

#### Document Listing Schema (`list_documents`)

**Parameters**:
- `tag` (string, optional): Filter by tag.
- `tags` (string or array of strings, optional): Filter requiring all specified tags.
- `type` (string, optional): Filter by document type.
- `status` (string, optional): Filter by task status.
- `title_contains` (string, optional): Case-insensitive substring filter on document title.
- `since` / `before` (string, optional): ISO date / RFC3339 range filters on document `modified` time.
- `fields` (string or array of strings, optional): Field projection in JSON mode.
- `limit` (integer, optional): Maximum results to return (capped at `MAX_RESULTS`).
- `offset` (integer, optional, default 0): Result pagination offset.
- `budget_ms` (integer, optional): Soft deadline in milliseconds for partial results.
- `format` (string, optional, enum: `["markdown", "json"]`, default `"markdown"`): Output formatting mode.

**Structured Output (`documents`)**:
Responses carry matching documents under a single `documents` array (never duplicating under `items`). Empty matches return `"documents": []`.
- `id` (string): Canonical document identifier.
- `title` (string): Document title.
- `type` (string, optional): Node document type.
- `tags` (array of strings): Tags defined on document.
- `status` (string, optional): Document status if present.
- `modified` (string): Last modified timestamp in RFC 3339 format, resolved from frontmatter `modified` or falling back to the file's disk modification time. Never `null` when the file has a modified time.

#### Task Listing Schema (`list_tasks`)

**Structured Output (`tasks`)**:
Responses carry matching tasks under a single `tasks` array (never duplicating under `items`). Empty matches return `"tasks": []`. Batch task reads (`get_task` with `ids`) return `items` and honour `fields` projection. Detail level on `get_task` supports `"full"`, `"summary"`, `"metadata"`, and rejects unknown values with `INVALID_PARAMS`. Null and empty frontmatter keys are stripped in `get_task` responses, while `list_tasks` retains typed nullable and array fields on each task row per its Draft 2020-12 `outputSchema` (and explicit `[]` list fields remain preserved on disk across updates and on `get_document(metadata_only=true)`).

**Success criteria**:

- 80%+ of queries return relevant results in top 5
- Response time < 2 seconds
- User thinks "what do I know about X?" not "where did I save X?"
- **AC1: Single Payload Body and Alias Resolution on Node Read**: `pkb_get_document` replies, single and batch, carry the body under one `body` key without redundant `content`. A read by alias returns the node under its canonical ID in both single and batch reads for `get_document` and `get_task`.
  - Mapped tests:
    - `test_ac1_payload_carried_once_per_named_tool`
    - `test_ac1_get_document_single_by_alias_returns_canonical_id`
    - `test_ac1_get_document_batch_by_alias_returns_canonical_id`
    - `test_ac1_get_task_single_and_batch_by_alias_returns_canonical_id`
- **AC2: Inbound Links on Node Read**: A read of a note with inbound wikilinks or edges lists each source ID in `links_in`.
  - Mapped tests:
    - `test_ac2_get_document_note_with_inbound_wikilinks_lists_source_in_links_in`
    - `test_ac2_get_document_note_with_inbound_edges_lists_source_in_links_in`

### 2. Task Management

Track work across sessions. "What needs doing? What's blocked?"

| Function      | CLI                           | MCP                   | Purpose                                                       |
| ------------- | ----------------------------- | --------------------- | ------------------------------------------------------------- |
| List tasks    | `tasks [ready\|blocked\|all]` | `list_tasks`          | Task state with filters (project, status, priority, assignee) |
| Get task      | `task <id>`                   | `get_task`            | Task details + all relationships                              |
| Create task   | `new <title>`                 | `create_task`         | Add work item                                                 |
| Update task   | `update <id>`                 | `update_task`         | Change status, priority, etc.                                 |
| Complete task | `done <id>`                   | `complete_task`       | Mark done                                                     |
| Dependencies  | `deps <id>`                   | (via `get_task`)      | Dependency tree                                               |
| Metrics       | `metrics [id]`                | `get_network_metrics` | PageRank, betweenness, degree                                 |

#### Task Retrieval Schema (`get_task`)

**Parameters**:
- `id` (string, optional): Task ID, title, or filename stem.
- `ids` (array of strings, optional): Batch read of task IDs.
- `detail` (string, optional, enum: `["metadata", "summary", "full"]`): Content detail level.
- `metadata_only` (boolean, optional): Return only parsed frontmatter.
- `max_bytes` (integer, optional, default none / full body): Maximum body length before truncation. When omitted, the full body is returned. When truncated, the returned body carries an in-text notice at the cut naming the cut and explaining how to read the rest.
- `fields` (string or array of strings, optional): Specific fields to retain in output.
- `include_routes` (boolean, optional, default true): Whether to compute flow routes.

**Task lifecycle and statuses**: Single source of truth is `references/TAXONOMY.md` (Status Values and Transitions). The 13 canonical statuses are `inbox`, `ready`, `queued`, `in_progress`, `settling` (server-managed two-phase release verification lock), `review`, `done`, `paused`, `someday`, `cancelled`, `partial`, `failed`, and `archived`. `blocked` is a computed graph condition (`is_blocked: true`) rather than a stored status.

**Archived notes**: `archived` is accepted as a status on any note (both tasks and non-task documents). Per [[pkb-rules]] (`specs/pkb-rules.md`), archived and log material stays in place within the PKB, hidden from hydration and default search at query time and reachable on explicit request (via `tiers`). Nothing is moved out of the PKB into the sessions repository or deleted by an archive script.

**Retention and deletion**: Settled tasks are deleted after a retention period once their durable knowledge has been extracted to canonical notes.

**Success criteria**:

- All CRUD operations work reliably (>99% success rate)
- Format consistency enforced (frontmatter validation)
- Fail-fast on malformed data
- Zero state corruption

### 3. Document CRUD

Create and maintain knowledge artifacts. Notes, memories, insights.

| Function       | CLI                     | MCP                       | Purpose                                                      |
| -------------- | ----------------------- | ------------------------- | ------------------------------------------------------------ |
| Create         | `remember <title>`      | `create`, `create_memory` | New document using canonical primitives                      |
| Locate         | —                       | `locate`                  | Router-first `index` discovery returning target ID + headings |
| Upsert Section | —                       | `upsert_section`          | Heading-addressed insert/replace with CAS & size cap check   |
| Append         | `append <id> <content>` | `append`                  | Append timestamped entry to a `type: log` document           |
| Delete         | `delete <id>`           | `delete`                  | Remove document                                              |
| Convert        | —                       | `convert_document`        | Retype, move and rename a document in place                  |

**Document types**: 7 canonical primitives (`index`, `knowledge`, `work`, `contact`, `task`, `target`, `log`); legacy frontmatter types normalize deterministically at load time. (`project` is an operational routing slug, never a node type.)

**Routing**: Documents auto-route to subdirectories by type (`tasks/`, `targets/`, `works/`, `contacts/`, `logs/`, `daily/` when `genre: daily`, `[<project>/]workflows/` when `work` + `genre: template`, else `notes/`).

**Size Bounds & Immutability**: `index` documents enforce `<= 4,000` B bodies and `knowledge` documents enforce `<= 6,000` B bodies across `create`, `create_memory`, `update_document`, `update_body`, `edit_body`, and `upsert_section`. `work` documents are uncapped and flagged `immutable: true` against automated consolidation/gardening.

**Batch Deletion** (`delete`): Accepts either a single `id` or a list of `ids`. When passed a list of `ids`, one call attempts to delete all specified documents, updating the graph and vector index for each. Missing or invalid IDs are reported with individual failure outcomes without aborting the deletion of valid IDs in the list.

**Convert and Rename in place** (`convert_document`): given an existing document ID, optionally a new `type`, new `title`, and/or filename `slug`, the server updates frontmatter `title` and/or `type`, moves and renames the *same* file to `<dir>/<id>_<title_or_slug>.md` (`<dir>/<snake_case id>.md` for `work` with `genre: template`), and reindexes it (graph patch, vector entry re-keyed to the new path). The canonical `id` is retained in frontmatter; any differing previous filename stem or previous `id` (never the canonical `id` itself) is recorded under `alias` so the note remains continuously reachable by its historical identifiers. When `type` is omitted, the document preserves its existing type. `dir` defaults to the routing directory for the document type (`task` → `tasks/`, `target` → `targets/`, `work` → `works/`, `contact` → `contacts/`, `log` → `logs/`, `index`/`knowledge` → `notes/`). Converting to a task type always leaves a valid task status: the `status` argument, else the existing status, else `inbox`. An existing status that is not a valid task status is rejected unless `status` replaces it. Every check runs before any write. The retype and the move are separate git commits, so git records the move as a rename. Re-running with the same arguments is a no-op, and finishes a conversion whose move step failed. Parent, project and other fields are set afterwards with `update_task`.

**Success criteria**:

- Frontmatter always valid YAML with required fields (id, title, type, created, modified)
- Files human-readable without tools (US1)
- Flexible ID resolution (by ID, filename stem, or title)
- **AC1: Non-Task Write Replies**: Write tools (`create`, `update_task`, `upsert_section`, `append`, `update_body`, `edit_body`, `delete`, `release_task`, `complete_task`) label their reply with the written node's own canonical primitive (e.g. `Knowledge`, `Work`, `Log`, `Target`) rather than generic "Document" or "Task", include `"type": "<node_type>"` in structured payloads, and suppress task-specific hints on non-task nodes.
  - Mapped tests:
    - `write_reply_type_tests::test_ac1_create_non_task_replies_with_node_type`
    - `write_reply_type_tests::test_ac1_update_non_task_replies_with_node_type`
    - `write_reply_type_tests::test_ac1_append_non_task_replies_with_node_type`
    - `write_reply_type_tests::test_ac1_edit_non_task_replies_with_node_type`
    - `write_reply_type_tests::test_ac1_delete_non_task_replies_with_node_type`
    - `write_reply_type_tests::test_ac1_release_non_task_replies_with_node_type`
- **AC2: Task Write Replies**: Task writes continue to reply naming tasks (e.g. `Task updated`, `Task created`, `Deleted task`, `Released task`).
  - Mapped tests:
    - `write_reply_type_tests::test_create_task_names_task_type`
    - `write_reply_type_tests::test_update_task_on_task_names_task_and_keeps_release_hint`
    - `write_reply_type_tests::test_delete_task_names_task_type`
    - `write_reply_type_tests::test_release_task_on_task_names_task_type`

### 4. Knowledge Graph

Understand relationships and structure. "What depends on what? What's disconnected?"

| Function | CLI                 | MCP                   | Purpose                                          |
| -------- | ------------------- | --------------------- | ------------------------------------------------ |
| Context  | `context <id>`      | `pkb_context`         | Full neighbourhood: backlinks, nearby nodes      |
| Trace    | `trace <from> <to>` | `pkb_trace`           | Shortest paths between nodes                     |
| Orphans  | `orphans`           | `pkb_orphans`         | Disconnected nodes                               |
| Metrics  | `metrics [id]`      | `get_network_metrics` | PageRank, betweenness, degree                    |
| Export   | `graph --format F`  | `export_graph` (shim) | Export graph (JSON, DOT) -- bounded subgraphs or `format: "file"` pointer for large full-graph dumps |

**Edge types**: `DependsOn` (hard blocking), `SoftDependsOn` (informational), `Parent` (hierarchy), `Link` (wikilink references)

**Success criteria**:

- Graph reflects all wikilinks and frontmatter relationships
- Metrics are deterministic and reproducible
- Orphan detection catches all disconnected nodes

### 5. Index Management

Keep the index in sync with files on disk.

| Function | CLI                 | MCP       | Purpose                 |
| -------- | ------------------- | --------- | ----------------------- |
| Reindex  | `reindex [--force]` | `reindex` | Full re-scan + rebuild  |
| Status   | `status`            | `status`  | Operational counts, queue depth, write state, and freshness (`stale_documents` count); stale document path lists (`freshness.stale_document_paths`, `index.last_reindex.stale_documents`) are omitted by default and included only when `include_stale_paths: true` |
| Add      | `add <files>`       | —         | Add specific files      |

## CLI vs MCP Boundary

The CLI and MCP server share the same core engine but have different affordances:

| Aspect               | CLI                           | MCP                                        |
| -------------------- | ----------------------------- | ------------------------------------------ |
| **Audience**         | Human at terminal             | AI agent in session                        |
| **Output**           | Formatted text, tables, trees | Structured JSON                            |
| **Graph export**     | Yes (`graph` command)         | Bounded subgraphs or `format: "file"` via retired `export_graph` `tools/call` shim |
| **Hybrid search**    | No (human uses `search`)      | Yes (`pkb_search` with graph boost)        |
| **Task search**      | No (human uses `tasks`)       | Yes (`task_search` for semantic filtering) |
| **Batch operations** | No (one at a time)            | No (one at a time)                         |

**Principle**: CLI optimises for human scanning (tree views, colour, truncation). MCP optimises for machine parsing (full data, structured output).

## HTTP Routes

When the MCP server runs over Streamable HTTP (`pkb mcp --http`):

| Route | Protocol | Session Management | Response Format | Purpose |
| ----- | -------- | ------------------ | --------------- | ------- |
| `/mcp` | MCP `2026-07-28`, `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05` | Stateless (`NeverSessionManager`) | Direct JSON (`application/json`) | Single stateless MCP endpoint serving `server/discover`, stateless `initialize`, `notifications/initialized` (`202 Accepted`), `tools/list`, `tools/call`, `prompts/list`, and `prompts/get` with per-request metadata and optional session attribution. |
| `/events` | HTTP `GET` (SSE) | None | `text/event-stream` | Live Server-Sent Events stream of chronological PKB events filtered by optional `project` (canonicalized via the project registry) and replayed after `since_seq` query parameter or `Last-Event-ID` header fallback (default `0`). |
| `/health` | HTTP `GET` | None | JSON (`application/json`) | Readiness and index health probe returning `200 OK` (`status: "ok"`) when ready or `503 Service Unavailable` (`status: "unhealthy"`) when `!ready` (`index_empty` where `graph_doc_count > 0 && vector_count == 0`, `!embedder_loaded`, or an enabled reranker with `!reranker_loaded`). Payload includes `status`, `ready`, `index_empty`, `graph_doc_count`, `vector_count`, `empty_embeddings`, `embed_pending`, `stale_count`, `embedder_loaded`, `reranker_loaded`, `active_waiters`, `last_successful_embed_age_ms`, `max_mutex_hold_ms`, and `last_reindex` (whose `outcome` reports `"ok"`, `"partial: ..."`, or `"error: ..."`). |

### Route Semantics (`/mcp`)

- Requests negotiate MCP `2026-07-28`, `2025-11-25`, `2025-06-18`, `2025-03-26`, or `2024-11-05` via `MCP-Protocol-Version` (echoed on HTTP responses), with `2026-07-28` calls carrying `Mcp-Method`, `Mcp-Name` for `tools/call` and `prompts/get`, and `params._meta` protocol, capabilities, and `clientInfo` fields.
- Clients discover server capabilities and instructions via `server/discover` (cached `ttl_ms = 300_000`, `cache_scope = "public"`) and tool definitions via `tools/list` (`ttl_ms = 86_400_000`, `cache_scope = "public"`). The published `tools/list` catalog exposes the 23 canonical tools; retired tools (including `find_duplicates`, `task_summary`, `get_stats`, `refresh_graph`, and the `batch_*` tools) remain callable via `tools/call` compatibility shims (`get_retired_tools()`).
- Responses return directly as `application/json` with no SSE streaming or transport session headers.
- Caller session attribution (`x-session-id` / `baggage["session.id"]` / `_meta.session_id`, `_session`, or deprecated `arguments["session_id"]`) is recorded per request; calls without a `session_id` succeed on reads and writes, recording unattributed session metadata (`source = "none"`, `missing = true`) on the server span per [[caller-session]].
- Trace context is parented under any supplied W3C `traceparent`, and `allowed_hosts` / HTTP/2 `Host` normalization guard against DNS rebinding.

### Event Stream Semantics (`/events` and `feed`)

- `GET /events?project=&since_seq=` subscribes to the in-process broadcast channel before querying SQLite for events strictly after `since_seq` (falling back to the `Last-Event-ID` header, clamped `>= 0`), deduplicates by `seq`, and recovers from `RecvError::Lagged` via SQLite replay.
- Each SSE frame emits `id: <seq>`, `event: <event_type>`, and `data: <JSON EventRecord>` with periodic keep-alive frames until server shutdown.
- The 8 emitted `event_type` values are `task.created`, `task.claimed`, `task.ready`, `task.released`, `task.done`, `task.remanded`, `knowledge.updated`, and `comment.posted`.
- Event summaries normalize `\r\n` to `\n`, trim and drop empty lines, keep at most 2 lines, and truncate cleanly on a UTF-8 char boundary at 280 characters/bytes (`...` suffix), falling back to `event_type` if empty.
- The `feed` MCP tool (`readOnlyHint: false`, `destructiveHint: false`, `idempotentHint: false`, `openWorldHint: false`) queries events (`project`, `since_seq` >= 0 default `0`, `limit` `1..=500` default `50`) and optionally appends a `comment.posted` event when `post_comment` is provided (accepting `task_id`, `doc_id`, `role`, and resolving `project` from `task_id`/`doc_id` when omitted), returning `{ ok, events, count, next_seq, posted, seq }`.

## Data Format


### Files

All PKB files are markdown with YAML frontmatter. This is non-negotiable (US1).

```yaml
---
id: unique-identifier
title: Human-readable title
type: index|knowledge|work|contact|task|target|log
created: 2026-02-22T10:00:00Z
modified: 2026-02-22T10:00:00Z
# Optional:
alias: [former-id-or-name]  # only when renamed and external references may exist
permalink: custom-slug      # only when distinct from id
status: ready
priority: 0-4
project: project-a   # registry-validated routing slug; inherited from nearest ancestor when omitted
role: reviewer       # optional role metadata
tags: [tag1, tag2]
assignee: user|bot
depends_on: [other-id]
parent: parent-id
verdict_id: v-123456      # immutable verifier verdict stamped on release_task(status="done")
---

Markdown body content.
```

Excalidraw canvases (`*.excalidraw`) may sit beside the markdown. They are files, not documents: they carry no frontmatter, are not graph nodes, and are never indexed. MCP clients reach them by PKB-relative path through `list_excalidraw`, `get_excalidraw` and `write_excalidraw`. Writes are validated as Excalidraw scenes and are atomic.

### Vector Store

Binary vector database persisted at `--db-path` / `PKB_DB_PATH` (defaulting to `<pkb_root>/pkb_vectors.bin`). Contains BGE-M3 embeddings (1024 dimensions). This is a derived cache — can be rebuilt from files at any time.

#### Index Integrity, Single-Writer Lock, and Freshness

- **Single-Writer Lock**: `pkb mcp` (stdio and HTTP) and CLI write commands (`pkb reindex`, `pkb add`, `pkb forget`) acquire an exclusive advisory lock (`{db_path}.lock`) at startup and fail fast with an explicit error if another writer already holds it. While holding the lock, the MCP server marks itself as the lock owner (`owns_index_lock`) so background saves and WAL compaction proceed without self-deadlock.
- **Stale Path-ID Eviction & Duplicate Frontmatter ID Refusal**: Re-indexing a file path under a new document ID evicts any prior vector/BM25 entry still bound to that path. Creating a document with an explicit frontmatter `id` already owned by another file path is rejected before disk write (`INVALID_PARAMS`, naming both conflicting paths), and full `pkb reindex` fails explicitly if two files declare the same explicit frontmatter `id`.
- **Inline Small-Write Embedding & Reconciliation**: Writes with bodies `<= 4 KB` attempt synchronous inline embedding on the background ONNX lane under a `50 ms` session-acquire timeout (`INLINE_EMBED_ACQUIRE_TIMEOUT_MS`) without spawning detached threads, falling back immediately to a metadata/skeleton entry plus asynchronous background embedding when sessions are contended or a foreground query is waiting on a single-session pool. On `pkb mcp` startup and every 60 seconds thereafter, the server runs `reconcile_empty_embeddings` to queue any remaining skeleton entries with empty embeddings for background embedding.
- **Model Asset Verification (`models.toml`)**: Loading local BGE-M3 ONNX/tokenizer assets from disk cache verifies pinned assets against the embedded `models.toml` manifest (`tokenizer.json` SHA-256 `6710678b12670bc442b99edc952c4d996ae309a7020c1fa0096dd245c2faf790`) via `model_manifest::verify_file_integrity` (shared with reranker manifest bounds checks). Unpinned optional ONNX assets pass without hash pinning; dummy embedder mode skips asset verification.
- **Empty-Index Error & Zero-Hit Semantics (`search`)**: When the knowledge graph has file-backed document nodes (`graph_doc_count > 0`) while the vector store is empty (`store.is_empty()`), `search` fails explicitly with `INTERNAL_ERROR` (`"index_empty: ..."`) instead of silently returning zero hits. When the vault itself has no document nodes or a query matches zero documents against a populated index, `search` returns empty text (`""`) in `content[0].text` alongside the structured zero-hit payload (`{ "query": <query>, "total": 0, "showing": 0, "count": 0, "offset": 0, "has_more": false, "results": [], "ranking": "fused"|"reranked", "reranker_loaded": bool, "reranker_degraded": bool }`, plus `"reranker_reason"` when `!reranker_loaded`).

#### Persisted Format & Schema Evolution Policy

1. **Version Field & Layout**: The binary store (`pkb_vectors.bin`) uses `bincode` (1.3) positional serialization for `VectorStore`, encoding `documents` (`HashMap<String, DocumentEntry>`) and `dimension` (`usize`). The store does not currently carry an explicit leading `version` field. Because `bincode` is positional, changes to `DocumentEntry`'s field order or count break binary deserialization.
2. **Default Disposition on Break**: The default disposition for any format break is **discard-and-reindex**, not migrate. Because `pkb_vectors.bin` is a derived cache fully rebuildable from markdown notes on disk at any startup or reindex, the cost of a format break is one-time re-embedding wall time with zero risk of durable data loss.
3. **Single PR Rule**: Any schema format break and its handling (whether clean discard-and-reindex or migration) must ship together in **one** pull request, never as a chaser.
4. **Migration Conditions**: If an explicit migration pathway is authored (such as the legacy `OldVectorStore` fallback for historical snapshots), it must strictly satisfy all four conditions:
   - A leading `version` field (or explicit discrimination) evaluated before structural decoding, rather than relying on decode failure cascades that grow unbounded with no lifecycle for dropping past tiers;
   - Embedding dimension check enforced on the migrated store across all execution paths (`dimension == expected`), falling back to a fresh store on mismatch;
   - An immediate `save` of the migrated store to disk so migration does not re-run on subsequent read-only startups;
   - A fixture round-trip test against a checked-in pre-break binary file exercising the real migration and discrimination path.

### Knowledge Graph

In-memory graph built from frontmatter relationships and wikilinks on each startup/reindex. Not persisted separately — rebuilt from files.

### Event Feed Store

Chronological event log stored in an SQLite WAL database alongside the vector index (`db_path` with extension replaced by `.events.db`, e.g. `<pkb_root>/pkb_vectors.events.db`, falling back to an in-memory SQLite database if the disk path cannot be opened) and paired with an in-process Tokio broadcast channel (capacity `1024`) triggered under the SQLite write mutex so subscriber order matches commit `seq` order.

- **Schema (`events`)**: `seq` (`INTEGER PRIMARY KEY AUTOINCREMENT`), `timestamp` (`TEXT NOT NULL`, RFC 3339), `event_type` (`TEXT NOT NULL`), `project` (`TEXT`), `role` (`TEXT`), `actor` (`TEXT`), `task_id` (`TEXT`), `doc_id` (`TEXT`), `verdict_id` (`TEXT`), `artifacts` (`TEXT NOT NULL`, JSON array), and `summary` (`TEXT NOT NULL`), indexed by `idx_events_project_seq ON events(project, seq)`.
- **PRAGMAs**: `journal_mode = WAL`, `synchronous = NORMAL`, `busy_timeout = 5000`.

## Environment

| Variable                 | Default                      | Purpose                                                                                                                                                                     |
| ------------------------ | ---------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `PKB_DB_PATH`            | `<pkb_root>/pkb_vectors.bin` | Persistent vector store database file path                                                                                                                                  |
| `PKB_MCP_URL`            | unset                        | Remote PKB MCP server HTTP URL for CLI requests                                                                                                                             |
| `RUST_LOG`               | `info,rmcp=warn`             | Log filter (see Logging)                                                                                                                                                    |
| `MEM_VERIFIER_URL`          | unset                        | Optional HTTP POST webhook URL (e.g. `http://127.0.0.1:8030/adjudicate`) for Phase 2 verification during `release_task(status="done")` (plus `complete_task` / `update_task(status="done")`) |
| `MEM_VERIFIER_TIMEOUT_SECS` | `180`                        | Positive integer timeout in seconds for release verifier HTTP `POST` requests (invalid or zero values log a warning and fall back to `180s`) |
| `MEM_VERIFIER_FAIL_OPEN`    | `false`                      | When `"true"` (case-insensitive), `release_task(status="done")` proceeds without `verdict_id` on verifier transport/HTTP/parse errors (never bypasses `REVISE`/`FAIL` verdicts) |

CLI flags (`--root`, `--db-path`, `--model`) override environment defaults; offline/dummy embedder modes and external project-registry paths are configurable via server flags and environment settings.

### Logging

`pkb mcp` logs to stderr. With `RUST_LOG` unset the filter is `info,rmcp=warn`,
and each MCP tool call emits exactly one INFO line on target `pkb::tool_call`:

```
INFO pkb::tool_call: tool call tool=create_task status=ok latency_ms=54 response_bytes=1800 session=<id>
```

Per-request and per-write detail is DEBUG: `create_task invocation` key dumps,
`adhoc_grouping` routing, `git commit succeeded`, `Saved vector store`, and
cross-process index-lock deferrals.
Startup, reload, and drain events stay INFO; failures stay WARN/ERROR.
`RUST_LOG=info,mem=debug,pkb=debug,adhoc_grouping=debug` restores the detail.
Covered by `tests/server_log_levels.rs`.

### MCP Protocol and Schema Contract

- **Published surface**: `tools/list` publishes 23 canonical tools (retired aliases resolve via internal dispatch only). Every published tool declares `"additionalProperties": false` in `inputSchema` and typed Draft 2020-12 properties in `outputSchema` (`structuredContent`).
- **Centralized envelope handling**: `execute_tool_call` strips `_session`, `_meta`, `_client`, `_baggage_session_id`, and legacy top-level `session_id` before centralized unknown-parameter validation, emits `mcp.deprecated.session_id` telemetry when legacy `session_id` is used, preserves structured `McpError.data` (e.g. `machine_specific_path`) in error `CallToolResult` responses, and passes extracted `session_id` context cleanly to `claim_task`, `release_task`, and `create_task`.
- **Body editing & section upsert (`edit_body`, `update_body`, `upsert_section`)**: `edit_body` accepts exact `old_str`/`new_str` and optional `section` heading replacement alongside unified `diff`, `update_body` accepts `body` as an alias for `new_body`, and `upsert_section` inserts or replaces a heading-addressed section with `expected_modified` CAS while enforcing `index` (`<= 4,000` B) and `knowledge` (`<= 6,000` B) byte bounds. `append` is restricted exclusively to `type: log` documents.
- **Task-scoped closure cascades**: `open_descendants` and `recursive=true` close cascades scope strictly to `type == "task"` descendants so `knowledge`, `work`, `index`, `contact`, and `log` children neither block closure nor receive cascade-stamped `done`.
- **Release verifier webhook, inline Argdown gate, & two-phase `settling`**: When `MEM_VERIFIER_URL` is set, `release_task(status="done")` runs Phase 1 inline Argdown format checking (`src/argdown.rs`) on `handback` (falling back to `summary`), rejecting invalid payloads with `INVALID_PARAMS` and structured `{ code, line, column, message, remediation, elapsed_us, http_status: 422, status: 422 }`. Phase 2 posts `{ task_id, ask, acceptance, standard_of_proof, summary, artifacts, claims, provider_override }` with `MEM_VERIFIER_TIMEOUT_SECS` (`180s` default). By default (`wait: false`), `release_task` transitions the task under `with_path_lock` into server-managed `settling`, persists the handback block, spawns detached verification, and returns `{ ok: true, status: "settling", accepted: true, http_status: 202 }` before settling to `done` (cascading descendants before emitting `task.done`) or remanding `settling -> in_progress` (`## Verifier Critique`, `task.remanded`). With `wait: true` (or `complete_task` / `update_task(status="done")`), verification runs synchronously before cascades or disk writes and emits `task.released`. `PASS`/`AMENDED` requires a non-empty `verdict_id`, stamps it immutably into frontmatter, and persists `AMENDED` findings in the release block; `REVISE`/`FAIL` and fail-closed errors keep/revert the task to `in_progress`; `settling` tasks are locked across all write paths and manual `status: "settling"` writes are rejected.
- **Stale blocker cleanup**: `claim_task` and `release_task(status="done")` clear stale `reason` and `blocker` fields.
- **List pagination and field projection**: `list_tasks` and `list_documents` emit `has_more` and `next_offset`, and `list_tasks` `fields` projection preserves `pr_url`, `branch`, `type`, and `created`.
- **Bounded graph exports (`export_graph`)**: `export_graph` preserves `serves` edges, `helps`/`harms` polarity, `quantum`, `probability`, typed weights, and `salience` in bounded subgraphs (`focus`/`project` with `max_depth: 2`), and requires `format: "file"` pointer output for large unbounded full-graph dumps.
- **Tool safety hints and idempotency**: `claim_task` (`title: "Claim Task"`), `release_task`, `update_task`, and `feed` mark `idempotentHint: false` (`feed` declares `readOnlyHint: false`, `destructiveHint: false`, `idempotentHint: false`, `openWorldHint: false`); `update_task` deduplicates identical appended `## Completion Evidence` blocks; `update_body` marks `destructiveHint: true`.
- **Stateless HTTP/2 and protocol negotiation**: `/mcp` negotiates `2026-07-28`, `2025-11-25`, `2025-06-18`, `2025-03-26`, and `2024-11-05` without sticky sessions (`NeverSessionManager`), handling stateless `initialize` + `notifications/initialized` (`202 Accepted`) alongside `2026-07-28` `server/discover` (`resultType: "complete"` on tool calls) and echoing `MCP-Protocol-Version` on HTTP responses. `ServerHandler::get_info()` instructions remain 100% byte-static, and `src/remote.rs` emits `Mcp-Param-Project` / `Mcp-Param-Id` routing headers without injecting `session_id`.

### Project registry

`project:` frontmatter values are operational routing slugs validated against
the project-slug registry config (`projects:` map key = canonical slug, optional
`slug:` override, per-project `aliases:`, plus top-level `project_aliases:`
shorthand map; all other keys are ignored). Lookup checks the PKB root-local
registry file first (so isolated test roots are deterministic), followed by
configured external registry locations.

Write paths (`create`, `create_task`, `update_task`, `batch_update`, `pkb update
--project`) hard-fail on values that do not resolve; matches are canonicalized
to the registry slug before being written (and used as the ID/filename
prefix). Builtin slugs `task` and `adhoc-sessions` are always valid with no
registry. When a task omits `project`, it inherits the nearest parent-chain
ancestor's explicit value (computed at graph build). Read paths (`list_tasks`
/ batch filters) resolve aliases through the same registry but degrade to
literal matching when the registry is missing or malformed.

## Non-Goals

- **AI-powered recommendations** — server returns data, agents make judgments
- **Proactive notifications** — always query-driven (US6)
- **Database as source of truth** — files are the data, index is derived (US1)
- **Multi-user** — single-user system
- **Web UI** — CLI and MCP only
- **Email/calendar integration** — handled by other MCP servers (outlook-mcp)

## Design Decisions

### D1: CLI task-specific search — No

`pkb tasks` with `--project` filtering covers "what needs doing". Human scans `pkb search` results visually. Agent gets `task_search`. No CLI equivalent needed.

### D2: MCP tool consolidation — 23 canonical published tools

Published `tools/list` exposes 23 canonical tools while retired shims remain callable via `tools/call`. `list_tasks` consolidates ready/blocked filters, `get_task` always includes relationships, `search` unifies dense + BM25 + graph-proximity retrieval, `feed` exposes the chronological event stream and comments, and CRUD names are concise (`create`, `append`, `delete`, `locate`, `upsert_section`, `convert_document`).

### D3: Keep `create_memory` as a retired compatibility shim

`create` is the universal document creator across the 7 primitives; `create_memory` remains callable via `tools/call` for backwards compatibility while validating `memory_type` against `VALID_NODE_TYPES` (`try_normalize_node_type`).

### D4: No `--json` CLI output — not now

MCP serves the machine-readable need. `--json` for shell scripting is low priority. Add later if demand arises.

### D5: Search graph boost — implicit via boost_id

`search` with no `boost_id` = pure vector search. `search` with `boost_id=<node>` = hybrid (semantic + graph proximity). No separate flag needed. Clean API, no change required.

### D6: Blocker info — inline per task

When `list_tasks(status="blocked")`, each task includes a `blocked_by` array with blocker details (id, title, status). Consistent with how `get_task` returns relationships. Agent sees _why_ a task is blocked without a second lookup.

## Scope Boundaries

The `pkb` binary and MCP server own local markdown indexing, semantic/lexical search, graph computation, and PKB CRUD operations. External domain integrations (email, calendar, citation managers) remain separate services.
