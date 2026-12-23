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

- **Freshness & background reconciliation.** Read tools validate the in-memory graph against the files on disk (`ensure_graph_fresh()`) and rebuild it if something changed outside the server (another writer, git sync, a text editor). When external disk changes are detected (as well as at startup and periodically), non-blocking background vector reconciliation enqueues newly added, hash-mismatched, and empty-embedding documents onto the coalesced embed queue and evicts deleted `VectorStore` orphans without blocking concurrent reads or searches. No manual refresh is needed.
- **Strict validation.** A write that would leave malformed frontmatter is rejected.
- **Flexible resolution.** Title fragments, filename stems and aliases resolve to a unique ID where possible; otherwise the error lists the candidates.
- **Hybrid search.** Semantic relevance is boosted by graph proximity to `boost_id` when given; with no `boost_id` it is plain relevance. Ranking is specified in [`specs/search.md`](search.md).
- **Relationship transparency.** `get_task` always includes the task's neighbourhood (parents, children, dependencies, blockers).
- **Orphans are type-aware.**
  - Tasks live in a tree whose backbone is `parent`. A task is an orphan if its `parent` is absent or dangling; dependency or link edges do not excuse a missing parent.
  - Every other node type lives in a web of associations. It is an orphan only if it has no valid parent and no deliberate edge in either direction. Body `[[wikilinks]]` count as deliberate links; auto-computed `similar_to` edges do not.

## MCP Tool Inventory (23 published tools)

`tools/list` publishes 23 tools (`PkbSearchServer::get_published_tools()`). Parameters and output shapes are defined by the schemas in `src/mcp_server/schemas.rs`, not here. Every published tool declares `additionalProperties: false`, and input validation enforces declared JSON Schema types and `enum` values across all published tools. An undeclared or invalid argument is rejected before the handler runs: over MCP the call returns a tool error (`isError: true`) whose text names the offending parameter, the value given and the allowed options (internally `INVALID_PARAMS`, never `INTERNAL_ERROR`).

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

- `search` returns one `results` array; `detail` runs from `ids` to `full`, and `full` is uncapped unless `max_bytes` is given. Ranking and recency: [`specs/search.md`](search.md). It accepts an optional `genre` filter, and a single-token `type` of `template` or `workflow` (case-insensitive, with optional `=` prefix) resolves to `type: work` with `genre: template` (including legacy `type: template` nodes, whose `genre` is inferred on load).
- `search` with `mode: "literal"` scans raw file text for an exact string (or a regex with `regex: true`) and returns a true `total` — every match, unlike semantic `search`, whose `total` is the candidate-pool size — with match counts, line numbers, and snippets. It honours `format` (`json` and `markdown`), `detail`, `ids_only`, `max_bytes` (UTF-8 safe truncation with `truncated` and `total_bytes`), `since`, `before`, `genre`, `actionable_only`, shared taxonomic `type` family/`=`/`!=` filtering, `include_done`, `include_private`, and `include_superseded` (excluding both `superseded_by` edges and `status: superseded` by default).
- `get_document` and `get_task` return the node under its canonical ID even when asked by alias, carry the body once under `body`, and mark truncation by `max_bytes` with an in-text notice at the cut. Both omit unbounded fan-in arrays (`links_in`, `children`, `subtasks`, `blocks`, `soft_blocks`, `contributed_by`) by default and emit exact `*_count` integers instead; pass `include_fan_in: true` or explicit `fields` to include them.
- `list_documents` calls `ensure_graph_fresh()` and lists and filters directly from `GraphStore` so every parsed disk file is returned with current frontmatter (`status`, `tags`, `title`, `type`, `genre`, `project`), independent of vector-index lag. It honours `genre`, `project` (resolving registry aliases with literal fallback), `parent`, `title_contains`, `since`/`before`, and taxonomic `type` filters (including `template`/`workflow` mapping to `type: work`, `genre: template`), and honours `fields` in both JSON and markdown output.
- `list_tasks` honours `complexity` filtering, consistently projects `"type"` (including in nested JSON), and honours `fields` in both JSON and markdown output. Invalid `view`, `sort`, or `format` enum values are rejected with `INVALID_PARAMS`.
- `list_tasks` and `list_documents` return `has_more` and `next_offset`. When `budget_ms` expires mid-page on flat output, `showing` reflects the rendered rows and `next_offset` advances to `offset + showing` without skipping unread rows.
- `resolve` matches exact IDs/permalinks, aliases, unique prefixes (`>= 6` chars), and exact titles. For multi-word `prompt` prose, it extracts inline `[[wikilink]]` and identifier mentions without emitting a spurious whole-sentence `unknown` entry (while still resolving exact multi-word titles, aliases, and deleted records). A deleted file reports `state: "deleted"` only for a while after background orphan eviction, then `unknown` (see [`search.md`](search.md) §9.5).
- `locate` traverses `index` routers first, strictly enforces `domain` across routed non-index targets (and never crosses into an index router belonging to a different domain), and abstains cleanly (`canonical_id: null`, `abstained: true`, `candidates: []`) when zero candidates are relevant.
- `hydrate` enforces an outer `budget_ms` timeout (default 2500 ms, max 5000 ms) in `execute_tool_call`, returning `abstained: true, reason: "overloaded"` instead of hanging to a client-side timeout; retrieval rules are specified in [`specs/search.md`](search.md).
- Read tools that accept `fields` (`get_task`, `get_document`, `list_tasks`, `list_documents`) reject unknown field names with `INVALID_PARAMS`, naming the unknown fields and listing the valid ones.
- Statuses and transitions: [`references/TAXONOMY.md`](../references/TAXONOMY.md) ("Status Values and Transitions"). `blocked` is a computed condition, not a stored status. `settling` is server-managed (see Release).
- Archived material stays in place and is hidden from hydration and default search; see [[pkb-rules]].
- How long settled tasks are kept is curation policy ([[pkb-rules]]), not server behaviour. The server never deletes a task on a timer.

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
- **Deterministic callers.** Deterministic (non-agent, mechanical) callers bypass the external claim checker and settle `done` directly without `settling`, without stamping `verdict_id`, and without requiring `completion_evidence` on `update_task` or `complete_task` (still emitting `task.released` with no `verdict_id`). A caller is deterministic only when trusted transport metadata marks it so — protocol-level `params._meta.caller_kind` (or `callerKind` / `io.modelcontextprotocol/callerKind`) or HTTP header `x-caller-kind` equal to `"deterministic"` (case-insensitive), or a trusted `client_name` matching `MEM_VERIFIER_DETERMINISTIC_CLIENTS` — never from tool `arguments` or `arguments._meta`. Any agent indicator (`caller_kind: "agent"`, `agent_id`, `prompt_id`, or `antigravity.google/*` conversation IDs) overrides deterministic classification and forces verification. Existing `settling` write-locks and local structural checks (`open_descendants` / `recursive`, frontmatter validation) still apply.

### Events

`GET /events` and the `feed` tool read the same chronological event log (`task.created`, `task.claimed`, `task.ready`, `task.released`, `task.done`, `task.remanded`, `knowledge.updated`, `comment.posted`). `/events` subscribes before replaying from SQLite, so a client that reconnects with `since_seq` or `Last-Event-ID` misses nothing and sees no duplicates. In `feed`, omitting `since_seq` returns the newest `limit` matching events in chronological (ascending `seq`) order, passing `since_seq` catches up ascending on `seq > since_seq`, and every response includes `latest_seq` (the current head sequence number across the event log, even when the page is empty or filtered).

## HTTP Routes

When the MCP server runs over Streamable HTTP (`pkb mcp --http`):

| Route | Purpose |
| --- | --- |
| `/mcp` | The single, stateless MCP endpoint (no sticky sessions; JSON responses). Serves `server/discover`, `initialize`, `tools/list`, `tools/call`, `prompts/list`, `prompts/get`, `resources/list` and `resources/read`. |
| `/events` | Server-sent events stream of the event log, filtered by optional `project` and replayed after `since_seq` or `Last-Event-ID`. |
| `/health` | `200` with `status: "ok"` when the index and embedder are ready, `503` otherwise. |

`/mcp` negotiates the MCP revisions `2026-07-28`, `2025-11-25`, `2025-06-18`, `2025-03-26` and `2024-11-05` through the `MCP-Protocol-Version` header, and echoes the chosen version on its responses. `ServerHandler::get_info()` instructions are byte-static, compiled from `instructions/instructions.md` with strict fail-fast YAML frontmatter (`name` and `description` required on every `instructions/**/*.md`, no fallbacks); static resources cover CRUD, schema, and search guides only (`pkb://instructions`, `pkb://guides/*`; workflows live in PKB `genre: template` notes, not compiled into `mem`), and `tools/list`, `prompts/list`, `resources/list`, `resources/read`, and `server/discover` emit `SEP-2549` `ttlMs: 300_000` (5 min) with `cacheScope: "public"`. Trace context is parented under any supplied W3C `traceparent`, and `allowed_hosts` with `Host` normalisation guards against DNS rebinding. Caller attribution is in [[caller-session]]; calls without a session ID still succeed. `ServerHandler::read_resource` (`resources/read`) emits a `SpanKind::Server` OpenTelemetry span named `mcp.read_resource` with `mcp.method.name` set to `resources/read`, `mcp.resource.uri`, `mcp.response_bytes` on success, and the same client and session attributes extracted for `tools/call`.

## Data Format

All PKB files are markdown with YAML frontmatter (US1). Keys include `id`, `title`, `type`, `created`, `modified`, and optionally `alias`, `permalink`, `status`, `project`, `role`, `tags`, `assignee`, `depends_on`, `parent`, `verdict_id` and `verdict_history`. Node types are in [`specs/pkb-type-taxonomy.md`](pkb-type-taxonomy.md).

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
| `MEM_VERIFIER_DETERMINISTIC_CLIENTS` | `overwhelm-dashboard,pkb-cli,pkb-vscode` | Comma-separated client names treated as deterministic callers (empty disables client-name bypass) |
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
