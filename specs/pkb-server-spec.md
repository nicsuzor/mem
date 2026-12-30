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
- **US5 Connected work graph.** Every task connects into the work tree via `parent:` (optional for root containers). Strategic destinations (`target`) link via `links` (`serves`). "Project" is not a hierarchy level: it is the routing slug in the `project:` field, own or inherited. Disconnected tasks are invisible to prioritisation, so the server exposes topology for finding orphans and dependencies.
- **US6 Capture everything, deliver just-in-time.** Capture is low-friction (routing, IDs and timestamps are automatic). Retrieval is always query-driven; the server never surfaces anything unasked.
- **US7 Deterministic engine, agent judgment.** The server runs the deterministic flow-rule engine (`specs/flow-rule.md`, `specs/ranking.md`) to compute `gain`, `loss_averted`, `decision_value`, and graph diagnostics (counts, depths, degrees, centrality), and returns structured data. Judgment about meaning, pricing, and action stays with the owner and AI agents.

## Behaviour Contracts

- **Freshness & background reconciliation.** Read tools validate the in-memory graph against the files on disk (`ensure_graph_fresh()`) and rebuild it if something changed outside the server (another writer, git sync, a text editor). When external disk changes are detected (as well as at startup and periodically), non-blocking background vector reconciliation enqueues newly added, hash-mismatched, and empty-embedding documents onto the coalesced embed queue and evicts deleted `VectorStore` orphans without blocking concurrent reads or searches. No manual refresh is needed.
- **Strict validation.** A write that would leave malformed frontmatter is rejected.
- **Flexible resolution.** Title fragments, filename stems and aliases resolve to a unique ID where possible; otherwise the error lists the candidates.
- **Hybrid search.** Semantic relevance is boosted by graph proximity to `boost_id` when given; with no `boost_id` it is plain relevance. Ranking is specified in [`specs/search.md`](search.md).
- **Relationship transparency.** `get_task` always includes the task's neighbourhood (parents, children, dependencies, blockers).
- **Orphans are type-aware.**
  - Tasks live in a tree whose backbone is `parent`. A task is an orphan if its `parent` is absent or dangling; dependency or link edges do not excuse a missing parent.
  - Every other node type lives in a web of associations. It is an orphan only if it has no valid parent and no deliberate edge in either direction. Body `[[wikilinks]]` count as deliberate links; auto-computed `similar_to` edges do not.

## MCP Tool Inventory (24 published tools)

`tools/list` publishes 24 tools (`PkbSearchServer::get_published_tools()`). Parameters and output shapes are defined by the schemas in `src/mcp_server/schemas.rs`, not here. Every published tool declares `additionalProperties: false`, and input validation enforces declared JSON Schema types, `enum` values and numeric `minimum`/`maximum` bounds across all published tools. An undeclared or invalid argument is rejected before the handler runs: over MCP the call returns a tool error (`isError: true`) whose text names the offending parameter, the value given and the allowed options (internally `INVALID_PARAMS`, never `INTERNAL_ERROR`).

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
| | `list_tasks` | Filter and paginate tasks in flow order. `status` matches the stored status exactly (`ready` means stored `ready`); whether a task is blocked is a computed flag on each row; `unhandled: true` selects stopped tasks (`done`/`partial`/`failed` with `released_at`, or `review`) where `handled_at` is unset |
| | `create_task` | Create a task or target with project slug, parent and dependency links, and a body |
| | `update_task` | Update frontmatter fields on a task or document (including nullable `verdict_id`, `handled_at`, `handled_by`, `reason`) |
| | `claim_task` | Move a task to `in_progress` |
| | `release_task` | Synchronously hand back or close a task (`done`, `review`, `partial`, `cancelled`, `failed`), optionally cascading to task descendants |
| | `decompose_task` | Create several child tasks under a parent in one call |
| Document CRUD | `create` | Create a document of any node type |
| | `update_body` | Replace a body, preserving frontmatter |
| | `edit_body` | Edit a body by exact string replacement, section replacement or unified diff |
| | `upsert_section` | Insert or replace a section by heading, guarded by an `expected_modified` check |
| | `append` | Append a timestamped entry to a `type: log` document only |
| | `convert_document` | Retype, move and rename a document in place, recording its old identifiers as aliases |
| | `delete` | Delete one or more documents, cleaning up index and graph |
| Graph & system | `export_graph` | Export the knowledge/task graph as GraphViz DOT or JSON (bounded subgraph, compact inline with `allow_full: true`, or file pointer with `format: "file"`) |
| | `status` | Index counts, queue depth, write-lock state and freshness |
| | `feed` | Read the chronological event feed and/or post a `comment.posted` event |

Published names with a `pkb_` prefix also resolve (`canonical_tool_name()`). There are no retired tools or dispatch-only shims; unknown tool names return `METHOD_NOT_FOUND`.

Excalidraw canvases (`*.excalidraw`) may sit beside the markdown. They are files, not documents: no frontmatter, not graph nodes, never indexed. The standalone `pkb-excalidraw` CLI manages them.

### Known gap: search `floor` / `min_score`

`handlers_search.rs` reads a `floor` (or `min_score`) value in `[0.0, 1.0]` as a strict relevance floor, but the `search` schema does not declare it. Because undeclared parameters are rejected, a caller that sends it gets `INVALID_PARAMS`. Whether the schema or the handler should change is for the owner to decide.

## Behaviour that schemas cannot express

### Reads and lists

MCP read surfaces are bounded and paginated so rate and volume limits can apply across multiple requests; bulk corpus access belongs on the filesystem or git repository. JSON wire fields for nullable offsets (`next_offset`, `next_body_offset`) use `integer | null`.

#### Bounds & Paging

| Tool | Scope | Limit / Cap | Paging & Body / Field Bounds |
| --- | --- | --- | --- |
| `search` (hybrid & literal) | Published | Default `10` (hybrid) / `20` (literal); max `50` (schema `1..=50`; values `> 50` rejected with `INVALID_PARAMS`) | `detail`: `ids`, `metadata`, `summary`, `snippet` *(default)*, `chunk` (`full` rejected with `INVALID_PARAMS` in both hybrid and literal modes). `max_bytes`: `1..=32,768` (values outside the range rejected with `INVALID_PARAMS`). `offset` (default `0`), `has_more`, `next_offset` (`integer \| null`); markdown paging footer when `has_more`. |
| `get_document`, `get_task` | Published | Max `10` `ids` (`INVALID_PARAMS` above `10`) | `max_bytes`: default and max `32,768` (`1..=32,768`; values outside the range rejected with `INVALID_PARAMS`). Raw UTF-8 `body` slice in `structured_content["body"]` with `truncated`, `body_bytes`, `next_body_offset` (`integer \| null`), paged via `body_offset` (default `0`, snapped to a UTF-8 char boundary). When `fields` includes `"body"` and the body is cut, `truncated`, `body_bytes`, and `next_body_offset` are retained even if omitted from `fields`. `include_fan_in` / `include_routes` arrays are budgeted separately from `body` (32 KiB default, or `max_bytes` across non-body fields when explicit) so large bodies do not drop modest fan-in arrays. |
| `get_task_status` | Published | Single task | Lean status, readiness, and blocker flags (no body). |
| `list_tasks`, `list_documents` | Published | Default `50`; max `100` (schema `1..=100`; values `> 100` rejected with `INVALID_PARAMS`) | `offset` (default `0`), `has_more`, `next_offset` (`integer \| null`). |
| `resolve` | Published | Max `25` `ids` (`INVALID_PARAMS` above `25`) | Prompt-extracted ID candidates are also capped at `25`. |
| `feed` | Published | Default `50`; max `100` (schema `1..=100`; values outside the range rejected with `INVALID_PARAMS`) | `since_seq`, `next_seq`, `latest_seq` (see Events). |
| `hydrate` | Published | `max_items <= 5`, `max_chars <= 2,500` | Prompt truncated at 8,192 UTF-8 bytes; see [`specs/search.md`](search.md) §9.6. |
| `locate` | Published | `<= 10` `candidates` | Returns canonical document pointer and headings; see [`specs/search.md`](search.md) §9.7. |
| `status` | Published | `stale_paths` capped at `100` when `include_stale_paths: true` | Emits `stale_paths_truncated` and `stale_paths_total`. |
| `export_graph` | Published | Intentionally uncapped when `allow_full: true` | Emits graph metadata, scores, and edges only (no document bodies and no contact PII). |

- **`search` filters & ranking:** Accepts an optional `genre` filter; `workflow` is a canonical type, and legacy `type: template`, `genre: "template"` (alone or with `type: "work"`), and `=workflow`/`=template` filters resolve to `type: workflow`. Its `type` input schema documents and lists the canonical document types (`index`, `knowledge`, `work`, `workflow`, `contact`, `task`, `target`, `log`), comma/`=`/`!`/`!=` filter syntax, and directs project filtering to `list_documents`/`list_tasks`'s `project` parameter. Passing `project` in `type` (in either hybrid or literal mode) is rejected with `INVALID_PARAMS` because `project` is a routing slug, not a document type. Passing `detail: "full"` in either hybrid or literal mode is rejected and directs callers to read individual documents by ID via `get_document` or `get_task`. Ranking and recency: [`specs/search.md`](search.md).
- `search` with `mode: "literal"` scans file text (with legacy contact PII frontmatter keys stripped before matching) for an exact string (or a regex with `regex: true`) and returns a true `total` — every match, unlike semantic `search`, whose `total` is the candidate-pool size — with match counts, line numbers, and snippets. It honours `format` (`json` and `markdown`), `detail`, `ids_only`, `max_bytes` (UTF-8 safe truncation with `truncated` and `total_bytes`), `since`, `before`, `genre`, `actionable_only`, shared taxonomic `type` family/`=`/`!=` filtering, `include_done`, `include_private`, and `include_superseded` (excluding both `superseded_by` edges and `status: superseded` by default).
- **`get_document` & `get_task` details:** Both return the node under its canonical ID even when requested by alias, omit unbounded fan-in arrays (`links_in`, `children`, `subtasks`, `blocks`, `soft_blocks`, `contributed_by`) by default and emit exact `*_count` integers instead (pass `include_fan_in: true` or explicit `fields` to include them; `include_routes` on `get_task` also defaults to `false`), and strip legacy contact PII keys from serialized `frontmatter` (see Data Format). `get_task`'s `fields` input schema enumerates all valid field names matching `GET_TASK_FIELDS`. `get_document` appends a human-readable cut/paging notice in `content[0].text` when truncated in both `format: "markdown"` (the default) and `format: "body"`, while keeping `structured_content["body"]` raw.
- `list_documents` calls `ensure_graph_fresh()` and lists and filters directly from `GraphStore` so every parsed disk file is returned with current frontmatter (`status`, `tags`, `title`, `type`, `genre`, `project`), independent of vector-index lag. It honours `genre`, `project` (case-insensitive literal match), `parent`, `title_contains`, `since`/`before`, and taxonomic `type` filters (including `workflow`, legacy `template`, and `genre: "template"` alone or with `type: "work"` resolving to `type: workflow`), and honours `fields` in both JSON and markdown output. Its `type` input schema documents and lists the canonical document types, comma/`=`/`!`/`!=` filter syntax, and directs project filtering to `project`. Its `fields` input schema enumerates all valid field names (`alias`, `aliases`, `description`, `genre`, `id`, `modified`, `parent`, `project`, `status`, `tags`, `title`, `type`). Passing `project` in `type` is rejected with `INVALID_PARAMS` and directs callers to the `project` parameter.
- `list_tasks` honours `complexity` filtering, consistently projects `"type"` (including in nested JSON), and honours `fields` in both JSON and markdown output. Its `status` input schema enumerates the valid stored status values (`VALID_STATUSES`: `inbox`, `ready`, `queued`, `in_progress`, `review`, `done`, `paused`, `someday`, `cancelled`, `partial`, `failed`, `archived`; not computed states such as `active` or `blocked`). Invalid `view`, `sort`, or `format` enum values are rejected with `INVALID_PARAMS`.
- `list_tasks` and `list_documents` return `has_more` and `next_offset`. When `budget_ms` expires mid-page on flat output, `showing` reflects the rendered rows and `next_offset` advances to `offset + showing` without skipping unread rows. When zero items match the filters and a JSON format is effective (`format: "json"`, `list_tasks` nested JSON formats `nested_json`/`json_tree` or `nested: true`/`view: "tree"` with `format: "json"`, or implicit JSON when `fields` or `budget_ms` is passed without `format`), `content[0].text` serialises the valid empty JSON envelope (`total: 0`, `showing: 0`, `offset`, `has_more: false`, `next_offset: null`, `tasks: []` or `documents: []`, plus `tree: ""` for nested JSON and `timed_out: []` when `budget_ms` is set on flat output) rather than a plain-text empty-result message; markdown and ASCII tree formats retain human-readable empty-result messages.
- `resolve` matches exact IDs/permalinks, aliases, unique prefixes (`>= 6` chars), and exact titles. For multi-word `prompt` prose, it extracts inline `[[wikilink]]` and identifier mentions without emitting a spurious whole-sentence `unknown` entry (while still resolving exact multi-word titles, aliases, and deleted records). A deleted file reports `state: "deleted"` only for a while after background orphan eviction, then `unknown` (see [`search.md`](search.md) §9.5).
- `locate` traverses `index` routers first, strictly enforces `domain` across routed non-index targets (and never crosses into an index router belonging to a different domain), and abstains cleanly (`canonical_id: null`, `abstained: true`, `candidates: []`) when zero candidates are relevant.
- `hydrate` enforces an outer `budget_ms` timeout (default 2500 ms, max 5000 ms) in `execute_tool_call`, returning `abstained: true, reason: "overloaded"` instead of hanging to a client-side timeout; retrieval rules are specified in [`specs/search.md`](search.md).
- Read tools that accept `fields` (`get_task`, `get_document`, `list_tasks`, `list_documents`) reject unknown field names with `INVALID_PARAMS`, naming the unknown fields and listing the valid ones.
- Statuses and transitions: [`references/TAXONOMY.md`](../references/TAXONOMY.md) ("Status Values and Transitions"). `blocked` is a computed condition, not a stored status.
- Archived material stays in place and is hidden from hydration and default search; see [[pkb-rules]].
- How long settled tasks are kept is curation policy ([[pkb-rules]]), not server behaviour. The server never deletes a task on a timer.

### Writes

- **Node types, routing and size limits** are in [`specs/pkb-type-taxonomy.md`](pkb-type-taxonomy.md). When `dir` is omitted, `create` and `convert_document` route non-task documents by type (`targets/`, `memories/`, `contacts/`, `logs/`, `daily/` for daily logs, `[<project>/]workflows/` for `workflow` and legacy `template`, `works/`, else `notes/`; memory creation routes to `<project>/` when `project` is set, else `memories/`). New `type: task` files route to `<parent domain>/tasks/` (walking the `parent` chain for the nearest ancestor in a domain folder), falling back to `<PKB_DEFAULT_DOMAIN>/tasks/` (or `--default-domain`), an existing `<project>/tasks/`, or `tasks/` — never creating a top-level folder from `project` or an ID prefix, and never writing loose in a domain root (`target` routes to `targets/`, legacy `goal` to `goals/`). `project` is a routing slug, never a node type.
- Write replies name the written node's own type (`Knowledge`, `Work`, `Log`, `Target`), include `"type"` in structured output, and show task-only hints only for tasks. Task writes keep task wording (`Task updated`, `Released task`).
- `append` accepts `type: log` documents only. Logs are the one type that grows by accumulation; for any other type use `upsert_section` or `edit_body`, which are guarded against concurrent edits.
- `delete` takes `id` or `ids`. Missing IDs are reported individually without aborting the valid ones. When other records still link to a deleted node (wikilinks, `depends_on`, `parent`, typed links, as in `links_in`), the result carries `still_linked_from: [{id, title}]`, de-duplicated and excluding records deleted in the same call, and the text message names them and tells the caller to repoint or remove each link. The field is omitted when nothing links in. It never blocks the delete.
- Post-mutation lint reporting is non-blocking across `delete` (linting surviving inbound linker files against the post-delete graph) and write tools (`create`, `create_task`, `update_task`, `update_body`, `edit_body`, `upsert_section`, `convert_document`, `append`). When `lint_file` reports `warning` or `error` diagnostics (for example broken wikilinks, dangling frontmatter references, or invalid frontmatter values), the response includes `lint_warnings: [{id, rule, severity, message, line?}]` and a one-line summary in `message`. The key is omitted when no warnings or errors are found. Style-level diagnostics are excluded to avoid noisy auto-fix hints on writes.
- `convert_document` keeps the canonical `id`, records any previous filename stem or ID under `alias` so old identifiers still resolve, and moves the file as a separate git commit so git sees a rename. Converting to a task type always leaves a valid task status (the `status` argument, else the existing one, else `inbox`). All checks run before any write, and re-running with the same arguments is a no-op that finishes a half-done conversion.
- A write whose body contains a machine-specific path to a PKB file (matching known machine-specific root prefixes checked by `src/path_lint.rs`, or the server's active PKB root) is rejected.
- `project` values are validated for syntax (`^[a-z0-9][a-z0-9_-]{0,63}$` after trimming and lowercasing) and written in lowercase.
- Cascades (`recursive=true`) and `open_descendants` checks consider only descendants of `type: task`. Other node types never block a close and never receive a cascaded `done`.
- The reply to `release_task` carries a small graph neighbourhood; see [`specs/mutation-neighborhood.md`](mutation-neighborhood.md).

### Release

`release_task` is synchronous and performs local CRUD checks only: valid `status` (`done`, `review`, `cancelled`, `partial`, `failed`), non-empty `summary`, non-empty `reason` for non-`done` statuses, disk status not already terminal, writable frontmatter, no unticked acceptance items for `done`, no open task descendants unless `recursive=true`, and scalar length limits.

On success it updates `status`, sets `released_at`, clears `handled_at` and `handled_by` (and a stale `reason` or `blocker` for `done`), cascades `done` to task descendants if requested, emits `task.released` (with `verdict_id: null`, the `summary` and any `reason`) and `task.ready` for newly unblocked tasks, and returns `{ ok: true, id, type, title, status, modified, message, neighborhood, created_id? }`. Nothing is appended to the task body.

### Events

`GET /events`, `POST /events`, and the `feed` tool share the same chronological SQLite WAL event log (`task.created`, `task.claimed`, `task.ready`, `task.released`, `knowledge.updated`, `comment.posted`, plus arbitrary external event types submitted via `POST /events`). `GET /events` subscribes before replaying from SQLite, so a client that reconnects with `since_seq` or `Last-Event-ID` misses nothing and sees no duplicates. In `feed`, the optional `project`, `task_id`, `doc_id` and `role` arguments are exact-match filters on reads (ANDed), as well as attribution for `post_comment`. Omitting `since_seq` returns the newest `limit` (default `50`, max `100`; values outside `1..=100` rejected with `INVALID_PARAMS`) matching events in chronological (ascending `seq`) order, passing `since_seq` catches up ascending on `seq > since_seq`, and every response includes `next_seq` and `latest_seq` (the current head sequence number across the event log, even when the page is empty or filtered).

Event records persist nullable `client_name`, `user_agent`, `session_id`, and `trace_id` columns in `.events.db` (added via a backwards-compatible `ALTER TABLE` migration that preserves existing rows and sequence numbers) and return them consistently (`null` when absent) on `feed` and `GET /events` SSE payloads. MCP mutation handlers populate these attribution fields from `ClientContext` and the active trace context, and derive `actor` from explicit `assignee` or verified transport/protocol caller identity without allowing argument spoofing (see [[caller-session]]). The nullable `verdict_id` column remains in `.events.db` for backward compatibility with historical rows; new events emitted by MCP mutations always set it to `null`.

`POST /events` provides generic, uncoupled JSON event ingestion for external tools. It accepts `event_type` and `summary` (both required, non-empty strings; `event_type` rejects control characters and newlines) plus optional `project` (trimmed and lowercased), `role`, `actor`, `task_id`, `doc_id`, `verdict_id`, `artifacts`, `client_name`, `user_agent`, `session_id`, and `trace_id`. When `client_name`, `user_agent`, `session_id`, or `trace_id` are omitted from the JSON body, `POST /events` falls back to HTTP request headers (`x-client-name`, `x-forwarded-user-agent`/`user-agent`, `x-session-id`/`session-id`/`baggage`, and `traceparent`). It applies `truncate_summary`, persists and broadcasts the event via `EventFeed::emit`, and returns `201 Created` with the persisted `EventRecord` JSON (or `400 Bad Request` on invalid JSON or validation failure).

### Outbound HTTP and CLI telemetry

- **No redirect following.** All outbound HTTP clients — remote CLI MCP calls (`PKB_MCP_URL` / `--server`) and the OTLP HTTP trace exporter (`OTEL_EXPORTER_OTLP_*` / `GENAI_ENGINE_TRACE_ENDPOINT`) — never follow HTTP `3xx` redirects (`.redirects(0)` for `ureq` clients; `reqwest::redirect::Policy::none()` for OTLP export). `CF-Access-Client-Id`, `CF-Access-Client-Secret`, and other custom headers are therefore never forwarded to redirect targets.
- **Redirect and transport error sanitisation.** Remote CLI calls fail on `3xx` responses with the HTTP status, a sanitised `Location` header (userinfo, query string, and fragment stripped), and an authentication hint. Connection and transport errors also sanitise URLs (stripping userinfo/password, query string, and fragment).
- **CLI root span and flushing.** Every non-server CLI subcommand (all `pkb` commands other than `pkb mcp` and `pkb lsp`) runs inside a root OpenTelemetry span named `pkb.cli` with `command` and `surface = "cli"` attributes. The span ends before process exit so an RAII guard flushes and shuts down the tracer provider cleanly.
- **Trace-parent propagation and filtering.** When `TRACEPARENT` is set to a valid W3C traceparent, `pkb.cli` extracts it alongside optional `TRACESTATE` and `BAGGAGE` as its parent trace context. Remote CLI calls (`pkb.remote.call_tool`) propagate the active trace context (falling back to a valid `TRACEPARENT` when tracing is inactive) in both HTTP headers (`traceparent`, `tracestate`, `baggage`) and JSON-RPC `params._meta`. The OpenTelemetry tracing layer filters using `RUST_LOG` when set, defaulting to `info,rmcp=warn`.

## HTTP Routes

When the MCP server runs over Streamable HTTP (`pkb mcp --http`):

| Route | Purpose |
| --- | --- |
| `/mcp` | The single, stateless MCP endpoint (no sticky sessions; JSON responses). Serves `server/discover`, `initialize`, `tools/list`, `tools/call`, `resources/list` and `resources/read`. |
| `/events` | `GET /events` serves a server-sent events stream of the event log (filtered by optional `project`, replayed after `since_seq` or `Last-Event-ID`). `POST /events` ingests a generic JSON event record (`201 Created` with persisted JSON, or `400 Bad Request` on invalid input), persisting and broadcasting it to live subscribers. |
| `/health` | `200` with `status: "ok"` when the index and embedder are ready, `503` otherwise. |

`/mcp` negotiates the MCP revisions `2026-07-28`, `2025-11-25`, `2025-06-18`, `2025-03-26` and `2024-11-05` through the `MCP-Protocol-Version` header, and echoes the chosen version on its responses. `ServerHandler::get_info()` instructions are byte-static, compiled from `instructions/instructions.md` with strict fail-fast YAML frontmatter (`name` and `description` required on every `instructions/**/*.md`, no fallbacks); static resources cover CRUD, schema, and search guides only (`pkb://instructions`, `pkb://guides/*`; workflows live in PKB `type: workflow` notes, not compiled into `mem`), and `tools/list`, `prompts/list`, `resources/list`, `resources/read`, and `server/discover` emit `SEP-2549` `ttlMs: 300_000` (5 min) with `cacheScope: "public"`. Trace context is parented under any supplied W3C `traceparent`, and `allowed_hosts` with `Host` normalisation guards against DNS rebinding. Caller attribution is in [[caller-session]]; calls without a session ID still succeed. `ServerHandler::read_resource` (`resources/read`) emits a `SpanKind::Server` OpenTelemetry span named `mcp.read_resource` with `mcp.method.name` set to `resources/read`, `mcp.resource.uri`, `mcp.response_bytes` on success, and the same client and session attributes extracted for `tools/call`.

## Data Format

All PKB files are markdown with YAML frontmatter (US1). Keys include `id`, `title`, `type`, `created`, `modified`, and optionally `alias`, `permalink`, `status`, `project`, `role`, `tags`, `assignee`, `depends_on`, `parent`, `handled_at`, `handled_by` and `verdict_id`. Top-level `role` remains supported as task/document metadata for event-feed attribution where set. Legacy contact PII keys (`name`, `kind`, `email`, `org`, `organization`, `organisation`, `affiliation`, `phone`, `url`, `handle`, `orcid`, `contact`) belong in the markdown body rather than YAML frontmatter: they are not accepted on `create`/`update_task`, are stripped from serialized `frontmatter` on `get_document` and `get_task` and before matching in literal/regex `search`, and are omitted from `GraphNode` and `export_graph`. Node types are in [`specs/pkb-type-taxonomy.md`](pkb-type-taxonomy.md).

### Derived stores

All three can be rebuilt from the markdown files.

- **Vector store**: embeddings (BGE-M3, 1024 dimensions) at `--db-path` / `PKB_DB_PATH` (default `<pkb_root>/pkb_vectors.bin`).
- **Knowledge graph**: built in memory from frontmatter and wikilinks at startup and reindex; not persisted.
- **Event store**: an SQLite database beside the vector store (`.events.db`).

Behaviour that matters to callers:

- **One writer.** `pkb mcp` and the CLI write commands take an exclusive advisory lock (`<db_stem>.lock`, e.g. `pkb_vectors.lock`, matching `path.with_extension("lock")` in `src/vectordb.rs`) and fail fast if another writer holds it.
- **Duplicate IDs.** Creating a document whose explicit frontmatter `id` is already used by another file is rejected before anything is written, and a full reindex fails if two files declare the same `id`.
- **Empty index.** If the graph has documents but the vector store is empty, `search` fails with `INTERNAL_ERROR` (`index_empty`) rather than returning no hits. A populated index with no match returns an empty result normally.
- **Reindex reporting.** `status.index.last_reindex.outcome` uses `"ok"`, `"partial: ..."`, and `"error: ..."` to reflect parse failures, empty or missing embeddings, unindexed documents, and unresolved background embed failures (cleared when a document embeds or is removed). Offline `pkb reindex` exits non-zero on batch embed failures and does not write file stamps for failed or unparseable documents.
- **Format changes.** The vector store is a rebuildable cache, so a format change discards it and re-embeds instead of migrating, and ships in one pull request with its handling. A migration is written only with a version marker checked before decoding, a dimension check, an immediate save, and a test against a checked-in old file.

## Environment

| Variable | Default | Purpose |
| --- | --- | --- |
| `ACA_DATA` | required for local commands | Root directory of the Markdown PKB repository |
| `PKB_DB_PATH` | `<pkb_root>/pkb_vectors.bin` | Vector store path |
| `PKB_DEFAULT_DOMAIN` | unset | Default top-level domain folder for new `type: task` files when no parent domain is available (files land in `<domain>/tasks/`) |
| `PKB_MCP_URL` | unset | Remote PKB MCP server URL used by CLI commands such as `pkb search` |
| `PKB_MCP_TOOL_PREFIX` | `pkb_` | Tool-name prefix sent by the remote CLI; set to `""` for unprefixed endpoints |
| `CF_ACCESS_CLIENT_ID` | unset | Optional Cloudflare Access service-token client ID sent only to `https://` endpoints (never plaintext `http://`); outbound clients do not follow `3xx` redirects; must be paired with `CF_ACCESS_CLIENT_SECRET` (partial pair fails fast for remote CLI calls; warns on stderr and skips headers for OTLP export) |
| `CF_ACCESS_CLIENT_SECRET` | unset | Optional Cloudflare Access service-token client secret sent only to `https://` endpoints (never plaintext `http://`); outbound clients do not follow `3xx` redirects; must be paired with `CF_ACCESS_CLIENT_ID` (partial pair fails fast for remote CLI calls; warns on stderr and skips headers for OTLP export) |
| `TRACEPARENT` | unset | Optional W3C `traceparent` extracted as the parent context for the `pkb.cli` span and used as a fallback by remote CLI calls (`pkb.remote.call_tool`) when tracing is inactive |
| `TRACESTATE` | unset | Optional W3C `tracestate` extracted alongside `TRACEPARENT` for the `pkb.cli` span |
| `BAGGAGE` | unset | Optional W3C `baggage` extracted alongside `TRACEPARENT` for the `pkb.cli` span |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | unset | Base OTLP endpoint for OpenTelemetry trace export (`/v1/traces` appended) |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | unset | Explicit OTLP traces endpoint (used verbatim; overrides `OTEL_EXPORTER_OTLP_ENDPOINT`) |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/protobuf` | OTLP transport protocol (only `http/protobuf` is compiled in; other values warn on stderr and still attempt HTTP/protobuf) |
| `OTEL_EXPORTER_OTLP_TRACES_PROTOCOL` | unset | Trace-specific OTLP protocol (overrides `OTEL_EXPORTER_OTLP_PROTOCOL`) |
| `OTEL_EXPORTER_OTLP_HEADERS` | unset | Optional comma-separated `key=value` headers for OTLP export |
| `OTEL_EXPORTER_OTLP_TRACES_HEADERS` | unset | Optional comma-separated `key=value` headers for OTLP trace export |
| `OTEL_SERVICE_NAME` | `mem-mcp` / `pkb-lsp` / `pkb-cli` | OpenTelemetry `service.name` resource attribute; defaults per surface (`mem-mcp` for `pkb mcp`, `pkb-lsp` for `pkb lsp`, `pkb-cli` for CLI commands); also last-resort project name fallback unless generic: `pkb`, `mem-mcp`, `pkb-cli`, `pkb-lsp` |
| `PHOENIX_PROJECT` | unset | Highest-precedence OpenTelemetry project name (`openinference.project.name` / `project.name`) |
| `OPENINFERENCE_PROJECT_NAME` | unset | OpenTelemetry project name fallback after `PHOENIX_PROJECT` |
| `AOPS_OTEL_PROJECT` | unset | OpenTelemetry project name fallback after `OPENINFERENCE_PROJECT_NAME` and `PHOENIX_PROJECT_NAME` (before `PHOENIX_MCP_PROJECT`, `GENAI_ENGINE_PROJECT_NAME`, non-generic `OTEL_SERVICE_NAME`, and default `academicOps`) |
| `GENAI_ENGINE_TRACE_*` | unset | Legacy trace overrides (`GENAI_ENGINE_TRACE_ENDPOINT`, `GENAI_ENGINE_TRACE_PROTOCOL`, `GENAI_ENGINE_TASK_ID`) |
| `AOPS_MODEL_VARIANT` | `auto` | Embedding model precision: `auto`, `quantized`, `fp16`, or `fp32` |
| `AOPS_GPU` | auto-detect | Set to `0` to disable CUDA or `1` to force GPU selection |
| `AOPS_MODEL_PATH` | cache dir | Explicit local directory containing embedding model and tokenizer files |
| `AOPS_OFFLINE` | `false` | `true` disables automatic model and ONNX Runtime downloads |
| `RUST_LOG` | `info,rmcp=warn` | Log filter. Each tool call logs one INFO line on target `pkb::tool_call`; per-write detail is DEBUG. |

CLI flags (`--root`, `--db-path`, `--model`, `--default-domain`) override environment defaults.

### Project slugs

`project:` values are validated for syntax only: trimmed, lowercased ASCII, matching `^[a-z0-9][a-z0-9_-]{0,63}$`. The server consults no external project registry. Write paths (`create`, `create_task`, `update_task`, ad-hoc `release_task`) reject invalid syntax and write the normalized lowercase slug. A task without `project` inherits the nearest ancestor's explicit value when the graph is built. Read filters match `project` case-insensitively.

## Non-Goals

- **AI-powered recommendations**: the server returns data; agents judge.
- **Proactive notifications**: always query-driven (US6).
- **Database as source of truth**: files are the data, the index is derived (US1).
- **Multi-user**: single-user system.
- **Web UI**: CLI and MCP only.
- **Email/calendar integration**: other MCP servers handle it.

## Scope Boundaries

The `pkb` binary and MCP server own local markdown indexing, semantic and lexical search, graph computation and PKB CRUD. External domain integrations (email, calendar, citation managers) remain separate services.
