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

## MCP Tool Inventory (24 published tools)

`tools/list` publishes 24 tools (`PkbSearchServer::get_published_tools()`). Parameters and output shapes are defined by the schemas in `src/mcp_server/schemas.rs`, not here. Every published tool declares `additionalProperties: false`, so an undeclared parameter is rejected with `INVALID_PARAMS`.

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

- `search` returns one `results` array; `detail` runs from `ids` to `full`, and `full` is uncapped unless `max_bytes` is given. Ranking and recency: [`specs/search.md`](search.md).
- `get_document` and `get_task` return the node under its canonical ID even when asked by alias, carry the body once under `body`, and mark truncation by `max_bytes` with an in-text notice at the cut. `get_document` lists inbound links and edges in `links_in`.
- `list_tasks` and `list_documents` return `has_more` and `next_offset`.
- Read tools that accept `fields` (`get_task`, `get_document`, `list_tasks`, `list_documents`) reject unknown field names with `INVALID_PARAMS`, naming the unknown fields and listing the valid ones.
- Statuses and transitions: [`references/TAXONOMY.md`](../references/TAXONOMY.md) ("Status Values and Transitions"). `blocked` is a computed condition, not a stored status.
- Archived material stays in place and is hidden from hydration and default search; see [[pkb-rules]].
- How long settled tasks are kept is curation policy ([[pkb-rules]]), not server behaviour. The server never deletes a task on a timer.

### Writes

- **Node types, routing and size limits** are in [`specs/pkb-type-taxonomy.md`](pkb-type-taxonomy.md). Documents are filed into a subdirectory by type (`tasks/`, `targets/`, `works/`, `contacts/`, `logs/`, `daily/` when `genre: daily`, `[<project>/]workflows/` for templates, else `notes/`). `project` is a routing slug, never a node type.
- Write replies name the written node's own type (`Knowledge`, `Work`, `Log`, `Target`), include `"type"` in structured output, and show task-only hints only for tasks. Task writes keep task wording (`Task updated`, `Released task`).
- `append` accepts `type: log` documents only. Logs are the one type that grows by accumulation; for any other type use `upsert_section` or `edit_body`, which are guarded against concurrent edits.
- `delete` takes `id` or `ids`. Missing IDs are reported individually without aborting the valid ones.
- `convert_document` keeps the canonical `id`, records any previous filename stem or ID under `alias` so old identifiers still resolve, and moves the file as a separate git commit so git sees a rename. Converting to a task type always leaves a valid task status (the `status` argument, else the existing one, else `inbox`). All checks run before any write, and re-running with the same arguments is a no-op that finishes a half-done conversion.
- A write whose body contains a machine-specific path to a PKB file (`~/brain/...`) is rejected (`path_lint.rs`).
- `project` values are validated for syntax (`^[a-z0-9][a-z0-9_-]{0,63}$` after trimming and lowercasing) and written in lowercase.
- `update_task` appends an identical `## Completion Evidence` block only once.
- `claim_task` and `release_task(status="done")` clear stale `reason` and `blocker` fields.
- Cascades (`recursive=true`) and `open_descendants` checks consider only descendants of `type: task`. Other node types never block a close and never receive a cascaded `done`.
- The reply to `release_task` carries a small graph neighbourhood; see [`specs/mutation-neighborhood.md`](mutation-neighborhood.md).

### Release

`release_task` is synchronous and performs local CRUD checks only: valid `status` (`done`, `review`, `cancelled`, `partial`, `failed`), non-empty `summary`, non-empty `reason` for non-`done` statuses, disk status not already terminal, writable frontmatter, no unticked acceptance items for `done`, no open task descendants unless `recursive=true`, and scalar length limits.

On success it updates `status`, sets `released_at`, clears `handled_at` and `handled_by` (and `reason`/`blocker` for `done`), appends a `## Release: <status>` block, cascades `done` to task descendants if requested, emits `task.released` (with `verdict_id: null`) and `task.ready` for newly unblocked tasks, and returns `{ ok: true, id, type, title, status, modified, message, neighborhood, created_id? }`.

### Events

`GET /events` and the `feed` tool read the same chronological event log (`task.created`, `task.claimed`, `task.ready`, `task.released`, `knowledge.updated`, `comment.posted`). `/events` subscribes before replaying from SQLite, so a client that reconnects with `since_seq` or `Last-Event-ID` misses nothing and sees no duplicates. In `feed`, omitting `since_seq` returns the newest `limit` matching events in chronological (ascending `seq`) order, passing `since_seq` catches up ascending on `seq > since_seq`, and every response includes `latest_seq` (the current head sequence number across the event log, even when the page is empty or filtered). The nullable `verdict_id` column remains in `.events.db` for backward compatibility with historical rows; new events emitted by `mem` always set it to `null`.

## HTTP Routes

When the MCP server runs over Streamable HTTP (`pkb mcp --http`):

| Route | Purpose |
| --- | --- |
| `/mcp` | The single, stateless MCP endpoint (no sticky sessions; JSON responses). Serves `server/discover`, `initialize`, `tools/list`, `tools/call`, `resources/list` and `resources/read`. |
| `/events` | Server-sent events stream of the event log, filtered by optional `project` and replayed after `since_seq` or `Last-Event-ID`. |
| `/health` | `200` with `status: "ok"` when the index and embedder are ready, `503` otherwise. |

`/mcp` negotiates the MCP revisions `2026-07-28`, `2025-11-25`, `2025-06-18`, `2025-03-26` and `2024-11-05` through the `MCP-Protocol-Version` header, and echoes the chosen version on its responses. `ServerHandler::get_info()` instructions are byte-static. Trace context is parented under any supplied W3C `traceparent`, and `allowed_hosts` with `Host` normalisation guards against DNS rebinding. Caller attribution is in [[caller-session]]; calls without a session ID still succeed.

## Data Format

All PKB files are markdown with YAML frontmatter (US1). Keys include `id`, `title`, `type`, `created`, `modified`, and optionally `alias`, `permalink`, `status`, `project`, `role`, `tags`, `assignee`, `depends_on`, `parent`, `handled_at`, `handled_by` and `verdict_id`. Node types are in [`specs/pkb-type-taxonomy.md`](pkb-type-taxonomy.md).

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

CLI flags (`--root`, `--db-path`, `--model`) override environment defaults.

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
