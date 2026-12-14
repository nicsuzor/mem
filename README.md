# mem

A fast, local semantic search engine and knowledge graph for your personal knowledge base. Works with plain markdown files, exposes an [MCP](https://modelcontextprotocol.io/) server for AI assistants, and includes a CLI for direct access.

**What it does:** Point it at a directory of markdown files and it builds a searchable vector index + knowledge graph from YAML frontmatter links. AI assistants (Claude, Gemini, etc.) can then search, create, and manage documents through MCP tools. You can also use the CLI directly.

## Features

- **Semantic search** — BGE-M3 embeddings (1024-dim) via ONNX Runtime, with hybrid graph-proximity boosting
- **Knowledge graph** — Seven edge types extracted from frontmatter (`parent`, `depends_on`, `soft_depends_on`, `supersedes`, `contributes_to`) and body (`link` from wikilinks), plus auto-discovered `similar_to` edges from semantic similarity. PageRank, betweenness centrality, and path tracing
- **Task management** — Create, prioritize, and track tasks with dependency graphs; `ready` and `blocked` filters use graph analysis
- **Memory system** — Store and retrieve observations, notes, and insights with semantic search
- **MCP server** -- 23 published tools (plus retired backwards-compatibility shims) for AI assistants over stdio and stateless HTTP/2 transport, plus an SQLite WAL event feed (`feed` tool and `GET /events` SSE stream)
- **CLI** — Full-featured command-line interface for search, tasks, memory, and graph operations
- **Telemetry** — Built-in usage tracking for MCP tools (call counts, response sizes, latency)
- **Fast** — Lazy ONNX session pooling, SIMD-accelerated vector ops, parallel batch embedding
- **Local** — Everything runs on your machine. No cloud services, no API keys, no data leaves your disk
- **Auto-setup** — Model files and ONNX Runtime are downloaded automatically on first run

## Install

### Pre-built binaries (recommended)

```bash
curl -fsSL https://raw.githubusercontent.com/nicsuzor/mem/main/install.sh | sh
```

Supports Linux x86_64 and macOS Apple Silicon. Installs the `pkb` binary (MCP server + CLI in one) to `/usr/local/bin`.

### From source

```bash
cargo install --git https://github.com/nicsuzor/mem.git
```

Requires Rust >= 1.91.

### cargo-binstall

```bash
cargo binstall mem
```

## Quick Start

### 1. Set your PKB directory

```bash
export ACA_DATA=~/brain  # or wherever your markdown files live
```

### 2. Index your files

```bash
pkb reindex
```

### 3. Search

```bash
export PKB_MCP_URL=http://localhost:8026/mcp   # a running `pkb mcp --http` server
pkb search "how does authentication work"
```

`pkb search` queries the PKB server over HTTP by default, so it reuses the
server's loaded models and indexes. It needs `--server <URL>` or `PKB_MCP_URL`
and fails if neither is set. Pass `--local` to search the local index
in-process instead (this loads the models on every run, so it is slow).

### 4. Connect to an AI assistant

Add to your MCP client config (e.g. Claude Code `.mcp.json`):

```json
{
  "mcpServers": {
    "pkb": {
      "command": "pkb",
      "args": []
    }
  }
}
```

## Document Format

mem works with plain markdown files that have YAML frontmatter:

```markdown
---
id: my-task-123
title: Implement user auth
type: task
status: active
priority: 2
tags: [backend, security]
depends_on: [design-doc-456]
parent: project-789
---

The actual content of the document goes here.
Any markdown is fine.
```

All frontmatter fields are optional. Files without frontmatter are indexed by filename and content.

### Status values

Canonical task and node statuses (`references/TAXONOMY.md`):

| Status | Meaning |
|--------|---------|
| `inbox` | Untriaged intake capture (default initial state on creation) |
| `ready` | Decomposed leaf task with all hard blockers (`depends_on`) resolved |
| `queued` | Promoted and reified dispatch gate, awaiting immediate execution |
| `in_progress` | Actively claimed and being executed |
| `settling` | Server-managed asynchronous release verification lock (`release_task` Phase 2; cannot be set manually) |
| `review` | Manual human hold for inspection, sign-off, or approval |
| `done` | Completed deliverable meeting all acceptance criteria |
| `partial` | Stopped at a scope seam or external blocker before all acceptance criteria were met (requires `reason`) |
| `failed` | Terminal or verification failure that cannot be completed in this task (requires `reason`) |
| `cancelled` | Explicitly dropped, withdrawn, or superseded (requires `reason`) |
| `paused` | Intentionally suspended mid-flight with intent to resume later |
| `someday` | Parked aspirational idea or backlog item |
| `archived` | Retired historical record or knowledge document retained in place |

**Computed states:** `blocked` is a computed graph condition (`is_blocked: true` via unresolved `depends_on` edges), never a stored status.

**Aliases** (automatically normalized): `active`, `in-progress` → `in_progress`; `todo`, `open`, `draft` → `inbox`; `in_review`, `in-review`, `waiting` → `review`; `complete`, `completed`, `closed`, `resolved` → `done`; `dead`, `superseded`, `canceled` → `cancelled`; `deferred`, `dormant` → `paused`.

### Node types

`mem` enforces **7 canonical primitive node types** (`index`, `knowledge`, `work`, `contact`, `task`, `target`, `log`), with deterministic load-time normalization collapsing legacy aliases (`epic`/`pr`/`learn` → `task`, `goal` → `target`, `note`/`memory`/`reference` → `knowledge`, `document`/`review`/`spec`/`template` → `work` with optional `genre`, `daily`/`meeting`/`session-log` → `log`).

| Primitive | Role & Mechanics |
|-----------|------------------|
| `index` | Map-of-content router (`<= 4,000` B) traversed first by `locate` |
| `knowledge` | Bounded (`<= 6,000` B) canonical evergreen facts, updated via `upsert_section` / `edit_body` |
| `work` | Uncapped authored long-form documents (`manuscript`, `grant`, `review`, `case`, `spec`, `template` via optional `genre`), `immutable: true` to automated curation |
| `contact` | Structured person/organization metadata (`name`, `kind`, `email`, `org`, `role`, `phone`, `url`, `handle`, `orcid`) |
| `task` | Actionable work items and containers (`ACTIONABLE_TYPES = ["task"]`), root-level or parented |
| `target` | Priced out-of-tree strategic outcomes (`STRATEGIC_TARGET_TYPES = ["target"]`); carries open-ended finite `worth` |
| `log` | Append-only chronological records (`append` is restricted exclusively to `log` documents) |

### Priority levels

| Level | Label | Use |
|-------|-------|-----|
| `0` | P0 — Critical | Drop everything; this is what you're doing now |
| `1` | P1 — High | Active commitment; this week |
| `2` | P2 — Standard | Default; ordinary work |
| `3` | P3 — Low | Background; pick up when capacity exists |
| `4` | P4 — Backlog | May never happen; keep visible |

Priority is a stored field for filtering and display (`list_tasks intent=N` keeps tasks with intent ≤ N). It is not a ranking input; see Ranking.

### Edge types

The knowledge graph has seven edge types. Some are derived from frontmatter, others are computed automatically.

| Edge type | Source | Affects ready/blocked? | Carries worth in the flow? | Notes |
|-----------|--------|-------------------------|----------------------------------|-------|
| `parent` | `parent:` frontmatter or `children:` list | ✅ (via unfinished children) | ✅ | Hierarchy |
| `depends_on` | `depends_on:` list | ✅ blocks task | ✅ | Hard dependency |
| `soft_depends_on` | `soft_depends_on:` list | ❌ | ✅ | Informational ordering |
| `link` | `[[wikilinks]]` and markdown links in body | ❌ | ❌ | Cross-references; counted as backlinks |
| `supersedes` | `supersedes:` frontmatter | ❌ | ❌ | This node replaces the target |
| `contributes_to` | `contributes_to:` list with verbal weights | ❌ | ✅ (read as a `serves` link) | Strategic contribution (verbal contribution weights with Renooij-Witteman terms) |
| `similar_to` | Computed from BGE-M3 embeddings (cosine ≥ 0.85) | ❌ | ❌ | Auto-discovered semantic similarity; appears in `pkb_trace` |

`similar_to` edges are materialised when the graph is built with the vector store available (e.g. via the MCP server). They participate in pathfinding (`pkb_trace`) but are deliberately excluded from blocking analysis and ready/blocked classification — semantic similarity is informational, not causal.

## Ranking

`mem` ranks work with the flow engine ([`specs/flow-rule.md`](specs/flow-rule.md), [`specs/pkb-flow-engine.md`](specs/pkb-flow-engine.md)). For every open node it computes three figures from the links between nodes and the `worth` of targets:

- **gain**: what you would fail to gain if the work were never done;
- **loss averted**: what loss you would fail to avert (negative, "loss caused", when the work harms something you want);
- **decision value**: what finding out is worth, for work that settles an open decision.

Nothing else feeds the maths: not dates, type, tags, severity, stakeholders or priority. A target carries a `worth`; work carries `links` that say what it serves or needs, and how much:

```yaml
# A priced target
type: target
worth: high                       # a float, or an anchor word (flow-rule section 5.6)
due: 2026-05-07
deadline_class: hard              # fake | soft | hard; an unclassed date reads as fake

# Work that serves it
links:
  - to: <target-id>
    label: serves                 # serves | needs | part_of | supports | alternative | settles
    quantum: 0.6                  # how much of the target this delivers (0.0..=1.0, or a word)
    probability: probable         # how likely it delivers (0.0..=1.0, or a word)
    justification: "contractual obligation as assigned assessor"
```

`depends_on`, `soft_depends_on`, `contributes_to` and `parent` are still accepted and read as `needs`, `supports`, `serves` and `part_of` links until the flow migration retires them.

**Display order.** Every list (`list_tasks`, `nested_tasks`, `pkb tasks`, `pkb focus`, `export_graph`'s `display_rank`) uses one comparator, `display_cmp`: the hard-deadline cliff lane first (a `deadline_class: hard` task whose days left are within its effort plus 7 days), then work carrying figures by `gain + loss_averted` descending, then figureless work, then id. `list_tasks sort=` picks another key (`gain`, `loss_averted`, `decision_value`, `gain_per_effort`, `loss_averted_per_effort`, `due`, `id`). See [`specs/ranking.md`](specs/ranking.md) for the ready/blocked predicates and the graph diagnostics (PageRank, betweenness), which never enter the ranking.

`severity`, `goal_type`, `consequence`, `stakeholder`, `waiting_since` and `intent` stay as stored frontmatter for filtering and display; the ranking does not read them.

### Weight scale (Renooij-Witteman)

`contributes_to.weight` accepts only verbal terms — raw decimals are rejected at parse time. Weights represent a **verbal contribution-weight scale** (Renooij-Witteman elicitation anchors), not "percent contribution". A `contributes_to` entry is read as a `serves` link at `quantum = min(1, weight)`:

| Term | Anchor | Reading |
|------|--------|---------|
| Certain | 1.00 | Single point of failure — miss this and the target fails |
| Probable | 0.85 | Strong contributor |
| Expected | 0.75 | Likely needed |
| Fifty-Fifty | 0.50 | Redundancy exists |
| Uncertain | 0.25 | Possibly needed |
| Improbable | 0.15 | Marginal |
| Impossible | 0.00 | No contribution |

Non-linearity defeats the spacing and centring biases that corrupt linear scales.

## CLI Commands

### Search & Index

| Command | Description |
|---------|-------------|
| `pkb search <query> [-n limit] [--full] [--server URL \| --local]` | Hybrid search via the PKB server (`PKB_MCP_URL`), or in-process with `--local` |
| `pkb add <files...>` | Add markdown files to the index |
| `pkb reindex [--force] [-b batch]` | Re-scan and re-index all PKB files |
| `pkb status` | Show index statistics (document count, DB size) |

### Task Management

| Command | Description |
|---------|-------------|
| `pkb tasks [ready\|blocked\|all] [--project P] [--sort S]` | List tasks in display order (`--sort` takes a flow sort key) |
| `pkb task <id>` | Show task details and relationships |
| `pkb new <title> [--parent ID] [--priority N] [--project P] [--tags T] [--depends-on ID]` | Create a new task |
| `pkb done <id>` | Mark a task as done |
| `pkb update <id> [--status S] [--priority N] [--project P] [--tags T]` | Update task fields |
| `pkb deps <id> [--tree]` | Show dependency tree |
| `pkb blocks <id> [--tree]` | Show what completing a task would unblock |

### Memory

| Command | Description |
|---------|-------------|
| `pkb recall <query> [-n limit]` | Semantic search over memories and notes |
| `pkb memories [--tag T]` | List memory-type documents |
| `pkb tags [tag...] [--count] [--type T]` | Tag frequency summary or search by tags |
| `pkb forget <id>` | Delete a memory document |

### Knowledge Graph

| Command | Description |
|---------|-------------|
| `pkb context <id> [--hops N]` | Neighbourhood: metadata, backlinks, nearby nodes |
| `pkb trace <from> <to> [-n max_paths]` | Shortest paths between two nodes |
| `pkb orphans` | Disconnected nodes with no edges |
| `pkb metrics [id]` | PageRank, betweenness, degree centrality |
| `pkb graph [--format json\|graphml\|mcp-index\|all] [--output path]` | Export the knowledge graph |
| `pkb stats [--sort count\|bytes\|latency\|errors]` | Show MCP tool usage telemetry |

### Excalidraw (`pkb excalidraw`, `pkb-excalidraw`)

Two surfaces, documented in full in [`src/excalidraw/README.md`](src/excalidraw/README.md):

| Command | Description |
|---------|-------------|
| `pkb excalidraw export <out> [--focus <id>] [--hops N]` | Export the graph (or an ego-network) as an Excalidraw canvas; merges into an existing canvas instead of overwriting |
| `pkb excalidraw diff <canvas> [--base <snapshot>] [--json]` | 3-way diff of an edited canvas against the live PKB |
| `pkb excalidraw sync <canvas> [--base <snapshot>] [--dry-run] [--sync-edge-removals]` | Write card additions, frontmatter updates and new `depends_on`/`soft_depends_on`/`parent` edges back to markdown |

These need `ACA_DATA` set (`--pkb-root`/`--db-path` override its defaults; the vector index path can also be set with `PKB_DB_PATH`, precedence `--db-path` > `PKB_DB_PATH` > `$ACA_DATA/pkb_vectors.bin`, but the variable itself is still required for `pkb` to start).

`pkb-excalidraw` is the companion binary for inspecting, diffing, mutating, and validating any Excalidraw file (`.excalidraw` and `.excalidrawlib`) without touching the PKB and without `ACA_DATA`. It includes full built-in manual and subcommand help (`pkb-excalidraw --help`, `pkb-excalidraw help <subcommand>`) formatted like a Unix man page, rendered with ANSI colour on a TTY and plain text when piped or when `NO_COLOR` is set.

| Category | Commands & Synopsis | Description |
|----------|---------------------|-------------|
| **Inspection & Projections** | `summary`, `map`, `nodes`, `edges`, `inspect <id>`, `get <id> <field>`, `describe`, `style`, `query [--type T] [--filter K=V]` | Token-cheap structural projections, spatial scene summaries, and element queries |
| **Validation & Integrity** | `check`, `overlap`, `arrows-check` | Verify structural invariants, index ordering, 2D AABB box collisions, and arrow polyline intersections |
| **Comparison & Diffs** | `diff <file2>`, `struct-diff <file2>` | Comprehensive 2-way comparison and semantic structural diffs without coordinate jitter |
| **Mutation & CRUD** | `add-node --text "T" [OPTIONS]`, `update-node --id <id> [OPTIONS]`, `add-text --text "T"`, `connect --from A --to B [--label L] [--curved]`, `set-text <id> "T"` / `fit`, `move-elem <id> [--to\|--by]`, `delete-elem <id> [--cascade-arrows]`, `update <id> --set '<json>'`, `apply <patch.json>`, `batch <changes.json>`, `clear [--yes]` | Atomic element creation, styling, symmetrical text fitting, connected arrow routing, translation, and transactional batch patching |
| **Arrangement & Grouping** | `arrange align --ids ... --to <dir>`, `distribute`, `group`, `ungroup`, `lock`, `unlock`, `duplicate --ids ... [--offset DX,DY]` | Bounding-box alignment, equal distribution, group management, canvas locking, and element cloning |
| **Component Libraries** | `lib`, `item <selector> --after <index> [--at X,Y]` | Inspect `.excalidrawlib` components and extract items with re-keyed monotonic indices |
| **Lifecycle & Export** | `snapshot <save\|list\|restore>`, `export [--format json\|obsidian]`, `import <src> [--replace]`, `screenshot [--format svg\|png]` | Snapshot checkpoints in `.pkb_snapshots/`, Obsidian markdown conversion, and zero-dependency SVG rendering |
| **Themes & Styling** | `theme export [out.json]`, `theme apply <theme> [--all] [--id <id>]` | Export or apply semantic color roles and styling presets (`default`, `retro-terminal`, `aops-default`) |

For the node model, diff/sync semantics and known limitations, see [`src/excalidraw/README.md`](src/excalidraw/README.md). For the companion binary's invariants, see the [Excalidraw Tooling Specification](specs/excalidraw-tooling.md); for agent patterns and copy-paste templates, the [Excalidraw Agent Guide](references/EXCALIDRAW_AGENT_GUIDE.md).

#### Excalidraw tool comparison

Create / Read / Update / Delete / List mark whether the tool adds, reports on, modifies, removes, or enumerates (one entry per item) the items it acts on: PKB notes and their frontmatter for `pkb` and the MCP tools; canvas elements for `pkb-excalidraw` unless the Notes say otherwise. Writing an export or report file is not Create.

| Tool | Surface | What it does | Input | Output | Create | Read | Update | Delete | List | Notes |
|---|---|---|---|---|:-:|:-:|:-:|:-:|:-:|---|
| `pkb graph --format excalidraw` | `pkb` CLI | Renders the graph as an Excalidraw canvas: the ego-network of `--focus`, or the merged ego-networks of the top 10 focus picks when `--focus` is omitted | `--focus <id>`, `--hops <n>` (default 2), `-o <path>` | Canvas JSON to `<path>` or stdout | N | Y | N | N | N | [`src/cli.rs:2549`](src/cli.rs#L2549); no-focus behaviour [`src/graph_store.rs:2243`](src/graph_store.rs#L2243) |
| `pkb excalidraw export` | `pkb` CLI | Renders the graph (or the ego-network of `--focus`) as a canvas; if the output file already holds a canvas, merges live PKB state into it and keeps hand-placed positions | `<output_path>`, `--focus <id>`, `--hops <n>` (default 2) | Canvas JSON written to `<output_path>` | N | Y | N | N | N | [`src/cli.rs:3843`](src/cli.rs#L3843); merge [`src/excalidraw/merge.rs:164`](src/excalidraw/merge.rs#L164) |
| `pkb excalidraw diff` | `pkb` CLI | 3-way diff of an edited canvas against the live PKB, optionally against a base snapshot | `<canvas_path>`, `--base <path>`, `--json` | Diff summary, or `GraphDiff` JSON with `--json` | N | Y | N | N | N | [`src/cli.rs:3882`](src/cli.rs#L3882) |
| `pkb excalidraw sync` | `pkb` CLI | Writes canvas changes back to PKB markdown: new cards become notes; title, status, intent and parent edits and new `depends_on`/`soft_depends_on`/`parent` edges go to frontmatter | `<canvas_path>`, `--base <path>`, `--dry-run`, `--sync-edge-removals` | Sync report; markdown files modified unless `--dry-run` | Y | Y | Y | Y | N | Delete removes `depends_on` entries only, and only with `--sync-edge-removals`; never deletes notes. [`src/cli.rs:3910`](src/cli.rs#L3910); engine [`src/excalidraw/merge.rs:515`](src/excalidraw/merge.rs#L515) |
| `graph_excalidraw` | MCP | Same rendering as `pkb graph --format excalidraw`, returned inline | `node_id` (optional), `hops` (optional, default 2) | Canvas JSON text | N | Y | N | N | N | [`src/mcp_server/handlers_batch.rs:401`](src/mcp_server/handlers_batch.rs#L401); schema [`src/mcp_server/schemas.rs:588`](src/mcp_server/schemas.rs#L588) |
| `diff_excalidraw` | MCP | Same diff as `pkb excalidraw diff`, taking the canvas as a string | `canvas` (required), `base` (optional) | `GraphDiff` JSON text | N | Y | N | N | N | [`src/mcp_server/handlers_batch.rs:459`](src/mcp_server/handlers_batch.rs#L459); schema [`src/mcp_server/schemas.rs:623`](src/mcp_server/schemas.rs#L623) |
| `sync_excalidraw` | MCP | Same write-back as `pkb excalidraw sync`, taking the canvas as a string | `canvas` (required), `base`, `dry_run`, `sync_edge_removals` | Sync report JSON, or the diff when `dry_run` | Y | Y | Y | Y | N | Same Delete limits as `pkb excalidraw sync`. [`src/mcp_server/handlers_batch.rs:507`](src/mcp_server/handlers_batch.rs#L507); schema [`src/mcp_server/schemas.rs:638`](src/mcp_server/schemas.rs#L638) |
| `list_excalidraw` | MCP | Lists the PKB's `.excalidraw` files by PKB-relative path | `dir` (optional) | JSON `{count, canvases[{path, bytes, modified}]}` | N | N | N | N | Y | Items are canvas files, not notes. [`src/mcp_server/handlers_excalidraw.rs:36`](src/mcp_server/handlers_excalidraw.rs#L36); engine [`src/excalidraw/files.rs`](src/excalidraw/files.rs) |
| `get_excalidraw` | MCP | Returns one canvas file verbatim | `path` (required) | Raw canvas JSON text | N | Y | N | N | N | Items are canvas files. [`src/mcp_server/handlers_excalidraw.rs:43`](src/mcp_server/handlers_excalidraw.rs#L43) |
| `write_excalidraw` | MCP | Validates a canvas and writes it atomically to a PKB-relative path, creating or overwriting the file | `path`, `content` (both required) | JSON `{path, bytes, created, warning_count, warnings}` | Y | N | Y | N | N | Items are canvas files; the file is not indexed. [`src/mcp_server/handlers_excalidraw.rs:49`](src/mcp_server/handlers_excalidraw.rs#L49) |
| `pkb-excalidraw summary` | `pkb-excalidraw` CLI | Element counts by type, scene extents, index-ordering sanity | `FILE` | Text | N | Y | N | N | N | Default when no command is given. [`src/bin/pkb_excalidraw.rs:4955`](src/bin/pkb_excalidraw.rs#L4955) |
| `pkb-excalidraw map` | `pkb-excalidraw` CLI | One line per live element: shapes with geometry, colour and label; arrows with endpoints | `FILE` | TSV | N | Y | N | N | Y | [`src/bin/pkb_excalidraw.rs:4956`](src/bin/pkb_excalidraw.rs#L4956) |
| `pkb-excalidraw nodes` | `pkb-excalidraw` CLI | One line per node shape, bound text folded into its label | `FILE` | TSV | N | Y | N | N | Y | [`src/bin/pkb_excalidraw.rs:4957`](src/bin/pkb_excalidraw.rs#L4957) |
| `pkb-excalidraw edges` | `pkb-excalidraw` CLI | One line per arrow: source, target, label | `FILE` | TSV | N | Y | N | N | Y | Alias `arrows`. [`src/bin/pkb_excalidraw.rs:4958`](src/bin/pkb_excalidraw.rs#L4958) |
| `pkb-excalidraw inspect` | `pkb-excalidraw` CLI | Geometry, label, role, bindings and inbound/outbound arrows of one element | `FILE`, `<id>` | Text | N | Y | N | N | N | [`src/bin/pkb_excalidraw.rs:4959`](src/bin/pkb_excalidraw.rs#L4959) |
| `pkb-excalidraw get` | `pkb-excalidraw` CLI | Raw JSON of one element | `FILE`, `<id>` | JSON | N | Y | N | N | N | [`src/bin/pkb_excalidraw.rs:4966`](src/bin/pkb_excalidraw.rs#L4966) |
| `pkb-excalidraw describe` | `pkb-excalidraw` CLI | Scene overview: extents, counts, elements bucketed into rows, labelled arrow flows | `FILE` | Markdown | N | Y | N | N | Y | [`src/bin/pkb_excalidraw.rs:5782`](src/bin/pkb_excalidraw.rs#L5782) |
| `pkb-excalidraw style` | `pkb-excalidraw` CLI | Modal values and frequency counts of stroke, fill, roughness, opacity and font properties | `FILE` | Text | N | Y | N | N | N | [`src/bin/pkb_excalidraw.rs:4973`](src/bin/pkb_excalidraw.rs#L4973) |
| `pkb-excalidraw query` | `pkb-excalidraw` CLI | Live elements matching type, bounding box, `KEY=VAL` or JSON-pattern filters | `FILE`, `--type <type>`, `--bbox X1,Y1,X2,Y2`, `--filter KEY=VAL` (repeatable), `--filter-json '<json>'` | JSON array | N | Y | N | N | Y | [`src/bin/pkb_excalidraw.rs:6017`](src/bin/pkb_excalidraw.rs#L6017) |
| `pkb-excalidraw check` | `pkb-excalidraw` CLI | Invariant audit: duplicate IDs, array vs fractional-index order, container/text and arrow bindings | `FILE` | `OK` (exit 0) or failures (exit 1) | N | Y | N | N | N | [`src/bin/pkb_excalidraw.rs:4974`](src/bin/pkb_excalidraw.rs#L4974) |
| `pkb-excalidraw overlap` | `pkb-excalidraw` CLI | Bounding-box collisions between sibling elements | `FILE` | `OK` (exit 0) or collisions (exit 1) | N | Y | N | N | N | [`src/bin/pkb_excalidraw.rs:4987`](src/bin/pkb_excalidraw.rs#L4987) |
| `pkb-excalidraw arrows-check` | `pkb-excalidraw` CLI | Arrow segments that cut through boxes they are not bound to | `FILE` | `OK` (exit 0) or collisions (exit 1) | N | Y | N | N | N | [`src/bin/pkb_excalidraw.rs:5000`](src/bin/pkb_excalidraw.rs#L5000) |
| `pkb-excalidraw diff` | `pkb-excalidraw` CLI | Element-level comparison of two canvases: count deltas, added, deleted and modified elements, connection changes | `FILE1`, `FILE2` | Text | N | Y | N | N | N | [`src/bin/pkb_excalidraw.rs:5013`](src/bin/pkb_excalidraw.rs#L5013) |
| `pkb-excalidraw struct-diff` | `pkb-excalidraw` CLI | Node/edge-level comparison of two canvases, ignoring coordinates | `FILE1`, `FILE2` | Diff lines (`+ node`, `- edge`, ...) | N | Y | N | N | N | [`src/bin/pkb_excalidraw.rs:5035`](src/bin/pkb_excalidraw.rs#L5035) |
| `pkb-excalidraw lib` | `pkb-excalidraw` CLI | One line per item in a component library | `FILE.excalidrawlib` | Text | N | Y | N | N | Y | [`src/bin/pkb_excalidraw.rs:5060`](src/bin/pkb_excalidraw.rs#L5060) |
| `pkb-excalidraw item` | `pkb-excalidraw` CLI | Extracts one library item with fresh IDs and indices ordered after `--after` | `FILE.excalidrawlib`, `<selector>`, `--after <index>`, `--at X,Y` | Element JSON array on stdout | N | Y | N | N | N | Does not write any canvas. [`src/bin/pkb_excalidraw.rs:5063`](src/bin/pkb_excalidraw.rs#L5063) |
| `pkb-excalidraw add-node` | `pkb-excalidraw` CLI | Adds a rectangle, diamond or ellipse with bound, centred text | `FILE`, `--text "<text>"`, `--type`, `--at X,Y`, `--size W,H`, `--role`, `--color`, `--id`, `--angle`, `--roughness`, `--fill-style`, `--preset` | Writes `FILE`; prints new IDs | Y | N | N | N | N | [`src/bin/pkb_excalidraw.rs:5162`](src/bin/pkb_excalidraw.rs#L5162) |
| `pkb-excalidraw add-text` | `pkb-excalidraw` CLI | Adds a standalone text element | `FILE`, `--text "<text>"`, `--at X,Y`, `--font-size`, `--color` | Writes `FILE`; prints new ID | Y | N | N | N | N | [`src/bin/pkb_excalidraw.rs:5253`](src/bin/pkb_excalidraw.rs#L5253) |
| `pkb-excalidraw connect` | `pkb-excalidraw` CLI | Adds an arrow bound at both ends and registers it on both endpoints | `FILE`, `--from <id>`, `--to <id>`, `--label`, `--color`, `--curved`, `--stroke-style` | Writes `FILE`; prints new ID | Y | N | Y | N | N | Update is the endpoints' `boundElements`. [`src/bin/pkb_excalidraw.rs:5298`](src/bin/pkb_excalidraw.rs#L5298) |
| `pkb-excalidraw update-node` | `pkb-excalidraw` CLI | Changes angle, roughness, fill style or preset of a node, leaving geometry and text alone | `FILE`, `--id <id>`, `--angle`, `--roughness`, `--fill-style`, `--preset` | Writes `FILE` | N | N | Y | N | N | [`src/bin/pkb_excalidraw.rs:5107`](src/bin/pkb_excalidraw.rs#L5107) |
| `pkb-excalidraw set-text` | `pkb-excalidraw` CLI | Replaces an element's text, keeping `text`/`originalText` identical and growing the container from its centre | `FILE`, `<id>`, `"<new_text>"` | Writes `FILE` | N | N | Y | N | N | Alias `fit`. [`src/bin/pkb_excalidraw.rs:5349`](src/bin/pkb_excalidraw.rs#L5349) |
| `pkb-excalidraw move-elem` | `pkb-excalidraw` CLI | Moves an element; bound text and connected arrow endpoints follow | `FILE`, `<id>`, `--to X,Y` or `--by DX,DY` | Writes `FILE` | N | N | Y | N | N | [`src/bin/pkb_excalidraw.rs:5371`](src/bin/pkb_excalidraw.rs#L5371) |
| `pkb-excalidraw delete-elem` | `pkb-excalidraw` CLI | Deletes an element and its bound text; connected arrows are unbound, or deleted with `--cascade-arrows` | `FILE`, `<id>`, `--cascade-arrows` | Writes `FILE` | N | N | Y | Y | N | Update is the unbinding of connected arrows. [`src/bin/pkb_excalidraw.rs:5417`](src/bin/pkb_excalidraw.rs#L5417) |
| `pkb-excalidraw update` | `pkb-excalidraw` CLI | Patches arbitrary element properties from a JSON object; text and position changes cascade | `FILE`, `<id>`, `--set '<json>'` | Writes `FILE` | N | N | Y | N | N | [`src/bin/pkb_excalidraw.rs:5974`](src/bin/pkb_excalidraw.rs#L5974) |
| `pkb-excalidraw apply` | `pkb-excalidraw` CLI | Applies a patch with `create`, `update` and `delete` arrays in one atomic write | `FILE`, `<patch.json>` or `-` | Writes `FILE`; prints counts | Y | N | Y | Y | N | [`src/bin/pkb_excalidraw.rs:6058`](src/bin/pkb_excalidraw.rs#L6058) |
| `pkb-excalidraw batch` | `pkb-excalidraw` CLI | Runs an array of mutation operations in one atomic write | `FILE`, `<changes.json>` or `-` | Writes `FILE` | Y | N | Y | Y | N | Operations: the mutation commands in this table plus `apply-theme` and `clear`. [`src/bin/pkb_excalidraw.rs:5439`](src/bin/pkb_excalidraw.rs#L5439) |
| `pkb-excalidraw clear` | `pkb-excalidraw` CLI | Removes every live element, keeping the file wrapper and metadata | `FILE`, `--yes` | Writes `FILE`; prints count removed | N | N | N | Y | N | [`src/bin/pkb_excalidraw.rs:6239`](src/bin/pkb_excalidraw.rs#L6239) |
| `pkb-excalidraw arrange align` | `pkb-excalidraw` CLI | Aligns elements to a shared edge or centreline | `FILE`, `--ids <id,...>`, `--to left\|center\|right\|top\|middle\|bottom` | Writes `FILE` | N | N | Y | N | N | Also `pkb-excalidraw align`. [`src/bin/pkb_excalidraw.rs:5848`](src/bin/pkb_excalidraw.rs#L5848) |
| `pkb-excalidraw arrange distribute` | `pkb-excalidraw` CLI | Spaces three or more elements evenly along an axis | `FILE`, `--ids <id,...>`, `--to horizontal\|vertical` | Writes `FILE` | N | N | Y | N | N | Also `pkb-excalidraw distribute`. [`src/bin/pkb_excalidraw.rs:5870`](src/bin/pkb_excalidraw.rs#L5870) |
| `pkb-excalidraw arrange group` | `pkb-excalidraw` CLI | Adds a new group ID to each element | `FILE`, `--ids <id,...>` | Writes `FILE` | N | N | Y | N | N | Also `pkb-excalidraw group`. [`src/bin/pkb_excalidraw.rs:5892`](src/bin/pkb_excalidraw.rs#L5892) |
| `pkb-excalidraw arrange ungroup` | `pkb-excalidraw` CLI | Dissolves a group, or removes elements from their groups | `FILE`, `--group <id>` or `--ids <id,...>` | Writes `FILE` | N | N | Y | N | N | Also `pkb-excalidraw ungroup`. [`src/bin/pkb_excalidraw.rs:5907`](src/bin/pkb_excalidraw.rs#L5907) |
| `pkb-excalidraw arrange lock` | `pkb-excalidraw` CLI | Sets `locked: true` on elements and their bound text | `FILE`, `--ids <id,...>` | Writes `FILE` | N | N | Y | N | N | Also `pkb-excalidraw lock`. [`src/bin/pkb_excalidraw.rs:5923`](src/bin/pkb_excalidraw.rs#L5923) |
| `pkb-excalidraw arrange unlock` | `pkb-excalidraw` CLI | Sets `locked: false` on elements and their bound text | `FILE`, `--ids <id,...>` | Writes `FILE` | N | N | Y | N | N | Also `pkb-excalidraw unlock`. [`src/bin/pkb_excalidraw.rs:5938`](src/bin/pkb_excalidraw.rs#L5938) |
| `pkb-excalidraw arrange duplicate` | `pkb-excalidraw` CLI | Clones elements and their bound text at an offset with new IDs and indices | `FILE`, `--ids <id,...>`, `--offset DX,DY` (default 20,20) | Writes `FILE`; prints new IDs | Y | N | N | N | N | Also `pkb-excalidraw duplicate`. [`src/bin/pkb_excalidraw.rs:5953`](src/bin/pkb_excalidraw.rs#L5953) |
| `pkb-excalidraw snapshot save` | `pkb-excalidraw` CLI | Saves the live elements as a named snapshot | `FILE`, `save <name>` | Writes `.snapshots_<stem>/<name>.json` beside `FILE` | Y | N | N | N | N | Items here are snapshots; an existing name is overwritten. [`src/bin/pkb_excalidraw.rs:6207`](src/bin/pkb_excalidraw.rs#L6207); [`src/bin/pkb_excalidraw.rs:4750`](src/bin/pkb_excalidraw.rs#L4750) |
| `pkb-excalidraw snapshot list` | `pkb-excalidraw` CLI | One entry per saved snapshot | `FILE`, `list` | JSON array of name, `createdAt`, `elementCount` | N | Y | N | N | Y | [`src/bin/pkb_excalidraw.rs:6217`](src/bin/pkb_excalidraw.rs#L6217); [`src/bin/pkb_excalidraw.rs:4772`](src/bin/pkb_excalidraw.rs#L4772) |
| `pkb-excalidraw snapshot restore` | `pkb-excalidraw` CLI | Replaces the canvas's element list with a snapshot's | `FILE`, `restore <name>` | Writes `FILE` | Y | N | Y | Y | N | Create/Update/Delete: the whole element list is replaced. [`src/bin/pkb_excalidraw.rs:6223`](src/bin/pkb_excalidraw.rs#L6223); [`src/bin/pkb_excalidraw.rs:4803`](src/bin/pkb_excalidraw.rs#L4803) |
| `pkb-excalidraw export` | `pkb-excalidraw` CLI | Re-serialises the canvas as plain Excalidraw JSON or Obsidian `.excalidraw.md` | `FILE`, `--out <path>`, `--format json\|obsidian` | Text to stdout or `<path>` | N | Y | N | N | N | Obsidian format is also chosen when `--out` ends in `.md`. [`src/bin/pkb_excalidraw.rs:6089`](src/bin/pkb_excalidraw.rs#L6089) |
| `pkb-excalidraw import` | `pkb-excalidraw` CLI | Appends elements from a JSON or Obsidian scene with fresh indices, or replaces all elements with `--replace` | `FILE`, `<src.json>`, `<src.md>` or `-`, `--replace` | Writes `FILE`; prints count | Y | N | N | Y | N | Delete applies only with `--replace`. [`src/bin/pkb_excalidraw.rs:6137`](src/bin/pkb_excalidraw.rs#L6137) |
| `pkb-excalidraw screenshot` | `pkb-excalidraw` CLI | Renders the canvas to SVG, or to PNG via `resvg`, `rsvg-convert` or ImageMagick | `FILE`, `--out <path>`, `--format svg\|png`, `--no-background` | SVG on stdout, or image at `<path>` | N | Y | N | N | N | PNG requires `--out`. [`src/bin/pkb_excalidraw.rs:5785`](src/bin/pkb_excalidraw.rs#L5785); [`src/bin/pkb_excalidraw.rs:4565`](src/bin/pkb_excalidraw.rs#L4565) |
| `pkb-excalidraw theme export` | `pkb-excalidraw` CLI | Prints the built-in `retro-terminal` theme | `FILE`, `theme export [out.json]` | Theme JSON to stdout or `out.json` | N | N | N | N | N | Ignores the canvas content, though `FILE` must parse. [`src/bin/pkb_excalidraw.rs:5707`](src/bin/pkb_excalidraw.rs#L5707) |
| `pkb-excalidraw theme apply` | `pkb-excalidraw` CLI | Applies a theme's font, roughness, fill, stroke and role colours to all elements or one element | `FILE`, `theme apply <theme>`, `--all` or `--id <id>` | Writes `FILE` | N | N | Y | N | N | `<theme>` is `default`, `retro-terminal`, `aops-default` or a theme JSON path. [`src/bin/pkb_excalidraw.rs:5721`](src/bin/pkb_excalidraw.rs#L5721) |

## MCP Tools

The `pkb` binary publishes 23 canonical MCP tools over stdio and stateless HTTP/2 (`2026-07-28`, `2025-11-25`, `2025-06-18`, `2025-03-26`, and `2024-11-05`, with `Mcp-Param-*` routing headers and W3C `baggage` / `_session` attribution). All 23 published `inputSchema` definitions enforce `"additionalProperties": false` with Draft 2020-12 typed `outputSchema` responses (`structuredContent`).
It also provides **MCP prompts** to guide AI assistants through common search and navigation patterns.

### Prompts

| Prompt | Description | Guidance |
|--------|-------------|----------|
| `find-task` | Find tasks matching a query with optional status filter | `search` (`type: "task"`) with snippet default, `list_tasks`, then compact `get_task` or `get_task_status` |
| `explore-topic` | Explore knowledge base content and notes on a topic | `search` with compact snippets, then `get_document` |
| `navigate-graph` | Inspect connections, dependencies, and neighbourhood of a node | `get_task` / `get_document` with summary detail |
| `find-by-tag` | Show all documents and tasks associated with a specific tag | `list_documents` and `list_tasks` with `tags` array, then summary `get_document` / `get_task` |
| `task-status` | Fastpath status, readiness, blocker, and assignee check | Ultra-compact `get_task_status` (< 150 bytes) or `get_task(detail: "metadata")` |
| `ready-tasks` | List unblocked tasks ready for work in priority flow order | `list_tasks` with `status: ["ready", "queued"]` |
| `task-dependencies` | Inspect upstream blockers and downstream unblocked tasks | `get_task(detail: "metadata")` inspecting `depends_on`, `blocks`, and `blocked` |

### Tools

The 23 canonical tools published by `tools/list` (`PkbSearchServer::get_published_tools()`):

| Category | Tools |
|----------|-------|
| **Search & Resolution** | `search`, `resolve`, `locate`, `hydrate`, `get_document`, `list_documents` |
| **Tasks** | `get_task`, `get_task_status`, `list_tasks`, `create_task`, `update_task`, `claim_task`, `release_task`, `decompose_task` |
| **Document CRUD** | `create`, `update_body`, `edit_body`, `upsert_section`, `append`, `convert_document`, `delete` |
| **System** | `status`, `feed` |

Retired tools (including `batch_*`, `find_duplicates`, `task_summary`, `get_stats`, `refresh_graph`, `export_graph`, `*_excalidraw`, and `pkb_*`) remain callable via `tools/call` backwards-compatibility shims without appearing in `tools/list`. See `specs/pkb-server-spec.md` for compatibility shim contracts including bounded `export_graph` and `format: "file"`.

### HTTP Routes (`pkb mcp --http`)

| Route | Method / Transport | Purpose |
|-------|--------------------|---------|
| `/mcp` | Stateless HTTP (`POST`/`GET`) | MCP JSON-RPC endpoint (`server/discover`, stateless `initialize`, `tools/*`, `prompts/*`) |
| `/events` | `GET` (SSE, `text/event-stream`) | Live event stream (`?project=&since_seq=` and `Last-Event-ID` fallback) replayed from SQLite WAL (`id: <seq>`, `event: <event_type>`, `data: <JSON>`) |
| `/health` | `GET` (`application/json`) | Readiness and index health probe (`200 OK` when ready, `503` when unhealthy) |

## Architecture

```text
MCP Client <--stdio / HTTP/2 (/mcp, /events, /health)--> pkb (MCP server)
                         |
                   +-----+------+
                   |  Dispatch  |  (23 published tools, ServerHandler trait)
                   +-----+------+
                    +----|----+--------------+
             +------+ +--+-+ +----------+   +-----------+
             |Vector| |Graph| | Document |   | EventFeed |
             |Store | |Store| | CRUD     |   | (WAL+SSE) |
             +--+---+ +--+--+ +----------+   +-----------+
                |         |
          +-----+------+  |
          |  Embedder   |  |  BGE-M3 via ONNX Runtime (1024-dim)
          +-------------+  |
                           |
                     +-----+------+
                     | PKB Files  |  markdown + YAML frontmatter
                     +------------+
```

## Environment Variables

| Variable | Default | Description |
|----------|---------|-------------|
| `ACA_DATA` | `~/brain` | PKB root directory |
| `RUST_LOG` | `info,rmcp=warn` | Log level filter |
| `AOPS_OFFLINE` | `false` | Disable model/runtime auto-download |
| `AOPS_DUMMY_EMBEDDER` | `false` | Use zero-vector dummy embedder (for tests/offline) |
| `AOPS_MODEL_PATH` | (auto) | Override model directory path |
| `AOPS_MODEL_VARIANT` | `auto` | Embedding weights: `auto`, `quantized` (int8), `fp16`, or `fp32` (same as `--model`) |
| `ORT_DYLIB_PATH` | (auto) | Override ONNX Runtime library path |
| `MEM_VERIFIER_URL` | (unset) | Optional webhook URL (e.g. `http://127.0.0.1:8030/adjudicate`) enabling Phase 1 inline Argdown syntax gating (`422`) and Phase 2 release verification on `release_task(status="done")` (async `wait=false` default via `settling`/`202` + `task.done`/`task.remanded` SSE events, or synchronous `wait=true` + `task.released`) |
| `MEM_VERIFIER_TIMEOUT_SECS` | `180` | Positive integer timeout in seconds for Phase 2 release verifier HTTP `POST` calls (zero or invalid values log a warning and fall back to `180s`) |
| `MEM_VERIFIER_FAIL_OPEN` | `false` | When `"true"`, `release_task(status="done")` proceeds without `verdict_id` on verifier transport/HTTP/parse errors (never overrides `REVISE`/`FAIL`) |

- **Release verification (`MEM_VERIFIER_URL`)**: When configured, `release_task(status="done")` first runs an inline Phase 1 Argdown syntax gate (`src/argdown.rs`) on `handback` (falling back to `summary`), rejecting malformed handbacks with `INVALID_PARAMS` (`http_status: 422`) before any HTTP call or disk write. In the default two-phase async mode (`wait=false`), the server transitions the task under `with_path_lock` into server-managed `settling`, persists the handback block, returns `{ ok: true, status: "settling", accepted: true, http_status: 202 }`, and runs webhook verification in the background — cascading `recursive` descendants, stamping immutable `verdict_id` + `done`, and emitting `task.done` on `PASS`/`AMENDED`, or reverting `settling -> in_progress` with critique and emitting `task.remanded` on `REVISE`/`FAIL` or closed errors. Passing `wait=true` (or calling `complete_task` / `update_task(status="done")`) runs verification synchronously before cascades or disk writes and emits `task.released`.

- **Model variants (`--model` / `AOPS_MODEL_VARIANT`)**: On CPU (when CUDA is unavailable) with no ONNX file already cached on disk, `auto` downloads `model_quantized.onnx` (569 MB `int8` + `tokenizer.json`) rather than the 2.27 GB `fp32` bundle (`model.onnx` + `model.onnx_data`); existing cached models are reused, preferring `quantized (int8)` when present. Use `fp16` (`model_fp16.onnx` auto-downloaded from `Xenova/bge-m3`, half the weight footprint of `fp32`) or `fp32` for GPU reindexing (`quantized (int8)` runs ~10x slower under CUDA). All three variants emit compatible 1024-dim vectors in one shared index, and `--model` applies to local embedding commands (`search --local`, `reindex`, `bench-reindex`, `status`, `mcp`) because `pkb search` queries the PKB server by default.

## Acknowledgments

The SIMD-optimized vector distance functions in `src/distance.rs` are adapted from
[shodh-memory](https://github.com/varun29ankuS/shodh-memory) by Varun Ankus,
originally licensed under Apache-2.0. The embedding and vector search architecture
also drew inspiration from shodh-memory's design.

## Contributing

- **Default branch**: `main`. This repository does not use a `dev` branch.
- **Pull requests**: Pull requests merge straight into the default branch (`main`) as soon as their checks are green, with no approval wait. See [CONTRIBUTING.md](CONTRIBUTING.md) for details.

## License

Copyright (C) 2025-2026 Nicolas Suzor

This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version.

See [LICENSE](LICENSE) for the full text.
