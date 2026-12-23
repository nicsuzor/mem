---
id: pkb-server
title: PKB Server Specification
type: spec
status: ready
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
- [[work-management]] — task lifecycle and graph insertion
- [[caller-session]] — attributing every MCP call to the agent session that made it

## Users

- **The PKB owner** works at the terminal through the CLI: quick searches, task triage, creating notes and tasks, understanding dependencies, graph maintenance. Working memory is limited, so answers must be immediate and cheap to read.
- **AI agents** use the MCP tools: gathering context before work, managing tasks, capturing knowledge, reading the work graph. Agents need raw data, not recommendations: deterministic computation lives in the server, judgment in the LLM.

The CLI exists for the human. Everything an agent needs is an MCP tool; the CLI is not a second catalogue of them.

## Foundational User Stories

- **US1 Human-readable without tools.** Every note is a markdown file with YAML frontmatter that opens in any editor. The server is an overlay, not a replacement: if it dies, the files stay fully usable.
- **US2 Find by meaning, not location.** Semantic search is the primary retrieval path. Tags, types and projects are secondary filters. Nobody should need a file path.
- **US3 One place for task state.** The server is the single source of truth for task state, and all task operations go through it, so format stays consistent.
- **US4 Guaranteed task integrity.** Writes are validated and fail fast on malformed data. No silent failures.
- **US5 Connected work graph.** Every task connects into the work tree via `parent:` (optional for root containers). Strategic destinations (`target`) link via `contributes_to` / `links`. "Project" is not a hierarchy level: it is the routing slug in the `project:` field, own or inherited. Disconnected tasks are invisible to prioritisation, so the server exposes topology for finding orphans and dependencies.
- **US6 Capture everything, deliver just-in-time.** Capture is low-friction (routing, IDs and timestamps are automatic). Retrieval is always query-driven; the server never surfaces anything unasked.
- **US7 Dumb server, smart agent.** The server computes deterministic metrics (counts, depths, degrees, centrality) and returns raw structures. It does not recommend, score by "value", or analyse meaning beyond vector similarity.

## Behaviour Contracts

- **Freshness.** Read tools validate the in-memory graph against the files on disk and rebuild it if something changed outside the server (another writer, git sync, a text editor). No manual refresh is needed.
- **Strict validation.** A write that would leave malformed frontmatter is rejected.
- **Flexible resolution.** Title fragments, filename stems and aliases resolve to a unique ID where possible; otherwise the error lists the candidates.
- **Hybrid search.** Semantic relevance is boosted by graph proximity to `boost_id` when given; with no `boost_id` it is plain relevance. Ranking is specified in [`specs/search.md`](search.md).
- **Relationship transparency.** `get_task` always includes the task's neighbourhood (parents, children, dependencies, blockers).
- **Orphans are type-aware.**
  - Tasks live in a tree whose backbone is `parent`. A task is an orphan if its `parent` is absent or dangling; dependency or link edges do not excuse a missing parent.
  - Every other node type lives in a web of associations. It is an orphan only if it has no valid parent and no deliberate edge in either direction. Body `[[wikilinks]]` count as deliberate links; auto-computed `similar_to` edges do not.

## MCP Tool Inventory (23 published tools)

`tools/list` publishes 23 tools (`PkbSearchServer::get_published_tools()`). Parameters and output shapes are defined by the schemas in `src/mcp_server/schemas.rs`, not here. Every published tool declares `additionalProperties: false`, so an undeclared parameter is rejected with `INVALID_PARAMS`.

| Group | Tool | Purpose |
| --- | --- | --- |
| Search & resolution | `search` | Hybrid dense + BM25 + graph-proximity search, with optional reranking and pagination |
| | `resolve` | Deterministic resolution of IDs, aliases, prefixes, exact titles and inline mentions |
| | `locate` | Find the canonical target through `index` routers before writing; returns its ID, `modified` time and section headings |
| | `hydrate` | Budget-bounded `<pkb-context>` brief with tier and privacy filtering |
| | `get_document` | Read one or several documents (body and/or frontmatter) by ID or alias |
| | `list_documents` | Browse and filter documents, with pagination |
| Tasks | `get_task` | Task detail, relationships and flow context, single or batch |
| | `get_task_status` | Lean status, readiness and blocker flags |
| | `list_tasks` | Filter and paginate tasks in flow order. `status` matches the stored status exactly (`ready` means stored `ready`); whether a task is blocked is a computed flag on each row |
| | `create_task` | Create a task or target with routing, parent and dependency links, and a body |
| | `update_task` | Update frontmatter fields on a task or document; manual `verdict_id` and `verdict_history` edits are rejected |
| | `claim_task` | Move a task to `in_progress`, or instantiate a workflow template (`type: work`, `genre: template`) as a dated task |
| | `release_task` | Hand back or close a task (`done`, `review`, `partial`, `cancelled`, `failed`), optionally cascading to task descendants; see Release and the verifier |
| | `decompose_task` | Create several child tasks under a parent in one call |
| Document CRUD | `create` | Create a document of any node type |
| | `update_body` | Replace a body, preserving frontmatter |
| | `edit_body` | Edit a body by exact string replacement, section replacement or unified diff |
| | `upsert_section` | Insert or replace a section by heading, guarded by an `expected_modified` check |
| | `append` | Append a timestamped entry to a `type: log` document only |
| | `convert_document` | Retype, move and rename a document in place, recording its old identifiers as aliases |
| | `delete` | Delete one or more documents, cleaning up index and graph |
| System | `status` | Index counts, queue depth, write-lock state and freshness |
| | `feed` | Read the chronological event feed and/or post a `comment.posted` event |

### Tools that resolve but are not published

Two groups still answer `tools/call` without appearing in `tools/list`, so older callers keep working. New callers should use published tools only.

- **Retired tools** are listed by `get_retired_tools()` (22): `top_n_by_metric`, `nested_tasks`, `get_dependency_tree`, `pkb_trace`, `detect_weight_divergence`, `task_summary`, `find_duplicates`, `get_consolidation_cluster`, `apply_consolidation_batch`, `batch_update`, `batch_merge`, `batch_create_epics`, `export_graph`, `get_stats`, `refresh_graph`, `repair_index_orphans`, and the six Excalidraw tools (`list_`, `get_`, `write_`, `graph_`, `diff_`, `sync_excalidraw`).
- **Dispatch-only shims** are handled in the dispatch table in `src/mcp_server/mod.rs` with no retired-tool definition: `complete_task`, `create_memory`, `retrieve_memory`, `list_memories`, `search_by_tag`, `task_search`, `get_network_metrics`, `get_task_children`, `pkb_orphans`, `get_semantic_neighbors`, `graph_stats`, `batch_reparent`, `batch_archive`, `merge_node`, `batch_reclassify`, `add_observations`, `delete_observations`, and `edit` (an alias for `edit_body`). Published names with a `pkb_` prefix also resolve (`canonical_tool_name()`).

Excalidraw canvases (`*.excalidraw`) may sit beside the markdown. They are files, not documents: no frontmatter, not graph nodes, never indexed. Only the retired Excalidraw shims touch them.

### Known gap: search `floor` / `min_score`

`handlers_search.rs` reads a `floor` (or `min_score`) value in `[0.0, 1.0]` as a strict relevance floor, but the `search` schema does not declare it. Because undeclared parameters are rejected, a caller that sends it gets `INVALID_PARAMS`. Whether the schema or the handler should change is for the owner to decide.

## Behaviour that schemas cannot express

### Reads and lists

MCP read surfaces are bounded and paginated so rate and volume limits can apply across multiple requests; bulk corpus access belongs on the filesystem or git repository. JSON wire fields for nullable offsets (`next_offset`, `next_body_offset`) use `integer | null`.

#### Bounds & Paging

| Tool | Scope | Limit / Cap | Paging & Body / Field Bounds |
| --- | --- | --- | --- |
| `search` (hybrid & literal) | Published | Default `10` (hybrid) / `20` (literal); max `50` (values `> 50` clamped; schema `1..=50`) | `detail`: `ids`, `metadata`, `summary`, `snippet` *(default)*, `chunk` (`full` rejected with `INVALID_PARAMS` in both hybrid and literal modes). `max_bytes`: `1..=32,768` (`< 1` rejected with `INVALID_PARAMS`). `offset` (default `0`), `has_more`, `next_offset` (`integer \| null`); markdown paging footer when `has_more`. |
| `get_document`, `get_task` | Published | Max `10` `ids` (`INVALID_PARAMS` above `10`) | `max_bytes`: default and max `32,768` (`1..=32,768`; `< 1` rejected with `INVALID_PARAMS`, `> 32,768` clamped). Raw UTF-8 `body` slice in `structured_content["body"]` with `truncated`, `body_bytes`, `next_body_offset` (`integer \| null`), paged via `body_offset` (default `0`, snapped to a UTF-8 char boundary). Default 32 KiB cap also sheds unbounded `include_fan_in` / `include_routes` arrays while preserving compact frontmatter. |
| `get_task_status` | Published | Single task | Lean status, readiness, and blocker flags (no body). |
| `list_tasks`, `list_documents` | Published | Default `50`; max `100` (values `> 100` clamped; schema `1..=100`) | `offset` (default `0`), `has_more`, `next_offset` (`integer \| null`). |
| `resolve` | Published | Max `25` `ids` (`INVALID_PARAMS` above `25`) | Prompt-extracted ID candidates are also capped at `25`. |
| `feed` | Published | Default `50`; max `100` (`< 1` rejected with `INVALID_PARAMS`; schema `1..=100`) | `since_seq`, `next_seq`, `latest_seq` (see Events). |
| `hydrate` | Published | `max_items <= 5`, `max_chars <= 2,500` | Prompt truncated at 8,192 UTF-8 bytes; see [`specs/search.md`](search.md) §9.6. |
| `locate` | Published | `<= 10` `candidates` | Returns canonical document pointer and headings; see [`specs/search.md`](search.md) §9.7. |
| `status` | Published | `stale_paths` capped at `100` when `include_stale_paths: true` | Emits `stale_paths_truncated` and `stale_paths_total`. |
| `export_graph` | Retired | Intentionally uncapped when `allow_full: true` | Emits graph metadata, scores, and edges only (no document bodies and no contact PII). |
| `retrieve_memory` | Dispatch shim | Default `10`; max `50` | 500-byte excerpt per hit (no full file bodies). |
| `task_search`, `get_semantic_neighbors` | Dispatch shim | Default `10`; max `50` | Clamped to `SEARCH_MAX_LIMIT` (`50`). |
| `search_by_tag`, `find_duplicates`, `top_n_by_metric`, `list_memories`, `get_task_children`, `nested_tasks`, `list_excalidraw`, `pkb_orphans`, `detect_weight_divergence` | Retired / shim | Default `<= 50` (`top_n_by_metric`: `10`; `list_memories`: `20`; `search_by_tag`, `find_duplicates`, `get_task_children`, `nested_tasks`, `list_excalidraw`, `pkb_orphans`: `50`); max `100` | `offset`, `has_more`, `next_offset` (`integer \| null`) on `nested_tasks`, `list_excalidraw`, `pkb_orphans`, and `detect_weight_divergence`. |
| `get_consolidation_cluster` | Retired | Max `10` total nodes (`max_nodes` `1..=10`); `vector_top_k` max `50` | Excludes `work` and `contact` candidates; strips legacy contact PII keys from `frontmatter`; bounds bodies. |
| `get_dependency_tree` | Retired | `max_depth` max `20`; max `100` rows | Cycle-guarded traversal. |
| `pkb_trace` | Retired | `max_paths` max `20` | Shortest paths between two nodes. |
| `graph_excalidraw` | Retired | `hops` clamped to `1..=5` | Ego-network canvas export. |

- **`search` filters & ranking:** Accepts an optional `genre` filter, and a single-token `type` of `template` or `workflow` (case-insensitive, optional `=` prefix) resolves to `type: work` with `genre: template` (including legacy `type: template` nodes, whose `genre` is inferred on load). Passing `detail: "full"` in either hybrid or literal mode directs callers to read individual documents by ID via `get_document` or `get_task`. Ranking and recency: [`specs/search.md`](search.md).
- **`get_document` & `get_task` details:** Both return the node under its canonical ID even when requested by alias, keep `include_fan_in` (and `include_routes` on `get_task`) defaulting to `false`, and strip legacy contact PII keys from serialized `frontmatter` (see Data Format). `get_document` lists inbound links and edges in `links_in` and includes a human-readable cut/paging notice in rendered markdown `content[0].text` when truncated (`format: "markdown"`, the default).
- **`list_documents` filters:** Accepts optional `genre` and `project` filters (`project` resolves registry aliases and falls back to case-insensitive literal matching), maps single-token `type` of `template` or `workflow` (case-insensitive, optional `=` prefix) to `type: work` with `genre: template`, and supports `"genre"` in `fields`.
- **`fields` validation:** Read tools that accept `fields` (`get_task`, `get_document`, `list_tasks`, `list_documents`) reject unknown field names with `INVALID_PARAMS`, naming the unknown fields and listing the valid ones.
- **Statuses & retention:** Statuses and transitions are in [`references/TAXONOMY.md`](../references/TAXONOMY.md) ("Status Values and Transitions"); `blocked` is computed, not stored, and `settling` is server-managed (see Release). Archived material stays in place and is hidden from hydration and default search ([[pkb-rules]]). Settled-task retention is curation policy ([[pkb-rules]]), not server behaviour; the server never deletes a task on a timer.

### Writes

- **Node types, routing and size limits** are in [`specs/pkb-type-taxonomy.md`](pkb-type-taxonomy.md). Documents are filed into a subdirectory by type (`tasks/`, `targets/`, `works/`, `contacts/`, `logs/`, `daily/` when `genre: daily`, `[<project>/]workflows/` for templates, else `notes/`). `project` is a routing slug, never a node type.
- Write replies name the written node's own type (`Knowledge`, `Work`, `Log`, `Target`), include `"type"` in structured output, and show task-only hints only for tasks. Task writes keep task wording (`Task updated`, `Released task`).
- `append` accepts `type: log` documents only. Logs are the one type that grows by accumulation; for any other type use `upsert_section` or `edit_body`, which are guarded against concurrent edits.
- `delete` takes `id` or `ids`. Missing IDs are reported individually without aborting the valid ones. When other records still link to a deleted node (wikilinks, `depends_on`, `parent`, typed links, as in `links_in`), the result carries `still_linked_from: [{id, title}]`, de-duplicated and excluding records deleted in the same call, and the text message names them and tells the caller to repoint or remove each link. The field is omitted when nothing links in. It never blocks the delete.
- Post-mutation lint reporting is non-blocking across `delete` (linting surviving inbound linker files against the post-delete graph) and write tools (`create`, `create_task`, `update_task`, `update_body`, `edit_body`, `upsert_section`, `convert_document`, `append`). When `lint_file` reports `warning` or `error` diagnostics (for example broken wikilinks, dangling frontmatter references, or invalid frontmatter values), the response includes `lint_warnings: [{id, rule, severity, message, line?}]` and a one-line summary in `message`. The key is omitted when no warnings or errors are found. Style-level diagnostics are excluded to avoid noisy auto-fix hints on writes.
- `convert_document` keeps the canonical `id`, records any previous filename stem or ID under `alias` so old identifiers still resolve, and moves the file as a separate git commit so git sees a rename. Converting to a task type always leaves a valid task status (the `status` argument, else the existing one, else `inbox`). All checks run before any write, and re-running with the same arguments is a no-op that finishes a half-done conversion.
- A write whose body contains a machine-specific path to a PKB file (`~/brain/...`) is rejected (`path_lint.rs`).
- `project` values are validated against the project registry (below) and written as the canonical slug.
- `claim_task` and `release_task(status="done")` clear stale `reason` and `blocker` fields.
- Cascades (`recursive=true`) and `open_descendants` checks consider only descendants of `type: task`. Other node types never block a close and never receive a cascaded `done`.
- The reply to `release_task` carries a small graph neighbourhood; see [`specs/mutation-neighborhood.md`](mutation-neighborhood.md).

### Release and the verifier

When `MEM_VERIFIER_URL` is set, `release_task(status="done")` is checked by an external claim checker before the task counts as done (`update_task(status="done")` and `complete_task` also run this check synchronously with `completion_evidence`, without `settling`). The server posts `{ claims }` — `handback` when provided and non-empty, falling back to `summary` (or `completion_evidence`) as written, with no format gate — and omits `provider_override` so the checker's configured route governs.

The checker returns `{ ref_id, clean, incomplete, format_valid, restated_argdown, argdown, module_findings, findings, latency_ms | total_duration_ms }` (directly or in a JSON-RPC `result` envelope), not verdict labels:

- **Default (`wait: false`).** The task moves to `settling` and the call returns at once with `{ ok: true, status: "settling", accepted: true, http_status: 202 }`. Verification then runs in the background. On a clean check the task becomes `done` (descendants cascade first) and `task.done` is emitted with `verdict_id` set to `ref_id`. Otherwise it returns to `in_progress` and `task.remanded` is emitted with a single-line critique summary. Nothing is appended to the task body.
- **`wait: true`.** Verification runs before any cascade or write, and `task.released` is emitted with `verdict_id` set to `ref_id`.
- **Clean checks and `verdict_id` history.** A clean check (`clean: true`, `incomplete: false`, `format_valid != false`) requires a non-empty `ref_id`; the server stamps it into frontmatter `verdict_id`. When a `done` task is reopened (or a legacy already-reopened task transitions status), its prior `verdict_id` is retired into `verdict_history` (oldest-first, deduplicated) rather than overwritten.
- **Objections and input rejections.** When `format_valid: false` (submission rejected by input safety) or `clean: false` with `incomplete: false` (Stage 1 gaps or Stage 2 objections), the task stays or returns to `in_progress` with `verdict_id` unstamped, and the critique (Stage 1 `// restate gaps` and Stage 2 `objections_argdown`, falling back to `argdown`) is returned to the caller or emitted on `task.remanded`. Never bypassed by `MEM_VERIFIER_FAIL_OPEN` (whether HTTP 2xx or non-2xx).
- **Incomplete checks.** When `format_valid != false` and either `incomplete: true` or any `module_findings` (or `findings`) entry has a status other than `COMPLETED`, the check could not finish (e.g., Stage 1 failure or Stage 2 lens timeout/provider error). It is never accepted as done, even with `MEM_VERIFIER_FAIL_OPEN=true`, and the task stays or returns to `in_progress` with a plain "check could not run" message.
- **Why `settling` is locked and local checks run first.** While verification is in flight, every write path refuses the task and a manual `status: "settling"` is rejected, so nothing changes under the verifier. For the same reason `verdict_id` and `verdict_history` cannot be edited by hand: a stamp or history entry always means the server/verifier produced it. Release preconditions (disk status not terminal or `settling`, writable frontmatter, unticked acceptance items, open descendants unless `recursive=true`, writable non-`settling` recursive descendants, scalar lengths) are checked before calling the verifier.
- **Transport and parse failures.** A transport, HTTP, or parse error (including a response without boolean `clean`, or `clean: true` without a non-empty `ref_id`) fails closed. With `MEM_VERIFIER_FAIL_OPEN=true`, the release proceeds without a `verdict_id` on those errors only; it never bypasses objections, input rejections, or incomplete checks.

### Events

`GET /events` and the `feed` tool read the same chronological event log (`task.created`, `task.claimed`, `task.ready`, `task.released`, `task.done`, `task.remanded`, `knowledge.updated`, `comment.posted`). `/events` subscribes before replaying from SQLite, so a client that reconnects with `since_seq` or `Last-Event-ID` misses nothing and sees no duplicates. In `feed`, omitting `since_seq` returns the newest `limit` (default `50`, max `100`, `< 1` rejected with `INVALID_PARAMS`) matching events in chronological (ascending `seq`) order, passing `since_seq` catches up ascending on `seq > since_seq`, and every response includes `next_seq` and `latest_seq` (the current head sequence number across the event log, even when the page is empty or filtered).

## HTTP Routes

When the MCP server runs over Streamable HTTP (`pkb mcp --http`):

| Route | Purpose |
| --- | --- |
| `/mcp` | The single, stateless MCP endpoint (no sticky sessions; JSON responses). Serves `server/discover`, `initialize`, `tools/list`, `tools/call`, `prompts/list`, `prompts/get`, `resources/list` and `resources/read`. |
| `/events` | Server-sent events stream of the event log, filtered by optional `project` and replayed after `since_seq` or `Last-Event-ID`. |
| `/health` | `200` with `status: "ok"` when the index and embedder are ready, `503` otherwise. |

`/mcp` negotiates the MCP revisions `2026-07-28`, `2025-11-25`, `2025-06-18`, `2025-03-26` and `2024-11-05` through the `MCP-Protocol-Version` header, and echoes the chosen version on its responses. `ServerHandler::get_info()` instructions are byte-static, compiled from `instructions/instructions.md` with strict fail-fast YAML frontmatter (`name` and `description` required on every `instructions/**/*.md`, no fallbacks); static resources cover CRUD, schema, and search guides only (`pkb://instructions`, `pkb://guides/*`; workflows live in PKB `genre: template` notes, not compiled into `mem`), and `tools/list`, `prompts/list`, `resources/list`, `resources/read`, and `server/discover` emit `SEP-2549` `ttlMs: 300_000` (5 min) with `cacheScope: "public"`. Trace context is parented under any supplied W3C `traceparent`, and `allowed_hosts` with `Host` normalisation guards against DNS rebinding. Caller attribution is in [[caller-session]]; calls without a session ID still succeed. `ServerHandler::read_resource` (`resources/read`) emits a `SpanKind::Server` OpenTelemetry span named `mcp.read_resource` with `mcp.method.name` set to `resources/read`, `mcp.resource.uri`, `mcp.response_bytes` on success, and the same client and session attributes extracted for `tools/call`.

## Data Format

All PKB files are markdown with YAML frontmatter (US1). Keys include `id`, `title`, `type`, `created`, `modified`, and optionally `alias`, `permalink`, `status`, `project`, `role`, `tags`, `assignee`, `depends_on`, `parent`, `verdict_id` and `verdict_history`. Top-level `role` remains supported as task/document metadata for event-feed attribution where set. Legacy contact PII keys (`name`, `kind`, `email`, `org`, `organization`, `organisation`, `affiliation`, `phone`, `url`, `handle`, `orcid`, `contact`) belong in the markdown body rather than YAML frontmatter: they are not accepted on `create`/`update_task`, are stripped from serialized `frontmatter` on `get_document`, `get_task`, and `get_consolidation_cluster`, and are omitted from `GraphNode` and `export_graph`. Node types are in [`specs/pkb-type-taxonomy.md`](pkb-type-taxonomy.md).

### Derived stores

All three can be rebuilt from the markdown files.

- **Vector store**: embeddings (BGE-M3, 1024 dimensions) at `--db-path` / `PKB_DB_PATH` (default `<pkb_root>/pkb_vectors.bin`).
- **Knowledge graph**: built in memory from frontmatter and wikilinks at startup and reindex; not persisted.
- **Event store**: an SQLite database beside the vector store (`.events.db`).

Behaviour that matters to callers:

- **One writer.** `pkb mcp` and the CLI write commands take an exclusive advisory lock (`{db_path}.lock`) and fail fast if another writer holds it.
- **Duplicate IDs.** Creating a document whose explicit frontmatter `id` is already used by another file is rejected before anything is written, and a full reindex fails if two files declare the same `id`.
- **Empty index.** If the graph has documents but the vector store is empty, `search` fails with `INTERNAL_ERROR` (`index_empty`) rather than returning no hits. A populated index with no match returns an empty result normally.
- **Format changes.** The vector store is a rebuildable cache, so a format change discards it and re-embeds instead of migrating, and ships in one pull request with its handling. A migration is written only with a version marker checked before decoding, a dimension check, an immediate save, and a test against a checked-in old file.

## Environment

| Variable | Default | Purpose |
| --- | --- | --- |
| `PKB_DB_PATH` | `<pkb_root>/pkb_vectors.bin` | Vector store path |
| `PKB_MCP_URL` | unset | Remote PKB MCP server URL for CLI requests |
| `RUST_LOG` | `info,rmcp=warn` | Log filter. Each tool call logs one INFO line on target `pkb::tool_call`; per-write detail is DEBUG. |
| `MEM_VERIFIER_URL` | unset | Verifier webhook for `release_task(status="done")` |
| `MEM_VERIFIER_TIMEOUT_SECS` | `180` | Verifier request timeout; zero or invalid values warn and use the default |
| `MEM_VERIFIER_FAIL_OPEN` | `false` | See Release and the verifier |

CLI flags (`--root`, `--db-path`, `--model`) override environment defaults.

### Project registry

`project:` values are routing slugs validated against the project-slug registry config (`projects:` map key = canonical slug, optional `slug:` override, per-project `aliases:`, plus a top-level `project_aliases:` map). The PKB root's own registry file is checked first, so isolated test roots are deterministic, then any configured external registries.

Write paths (`create`, `create_task`, `update_task`) reject values that do not resolve and write the canonical slug. The built-in slugs `task` and `adhoc-sessions` are always valid. A task without `project` inherits the nearest ancestor's explicit value when the graph is built. Read filters resolve aliases through the same registry and fall back to literal matching if the registry is missing or malformed.

## Non-Goals

- **AI-powered recommendations**: the server returns data; agents judge.
- **Proactive notifications**: always query-driven (US6).
- **Database as source of truth**: files are the data, the index is derived (US1).
- **Multi-user**: single-user system.
- **Web UI**: CLI and MCP only.
- **Email/calendar integration**: other MCP servers handle it.

## Scope Boundaries

The `pkb` binary and MCP server own local markdown indexing, semantic and lexical search, graph computation and PKB CRUD. External domain integrations (email, calendar, citation managers) remain separate services.
