# mem

mem turns a folder of Markdown notes into a searchable personal knowledge base with task tracking. It is for people who keep notes and tasks as plain files and want an AI assistant, or the command line, to search and update them.

It installs one program, `pkb`, which is both a command-line tool and a server for the Model Context Protocol (MCP), the standard way AI assistants call external tools. Search runs on your own machine using a local embedding model, and by default nothing leaves your disk.

mem is the knowledge-base and task-graph server component of the [academicOps](https://github.com/nicsuzor/academicOps) framework: it owns markdown indexing, search, graph computation, and PKB CRUD over CLI and MCP, while agent workflows, judgment, and external domain integrations stay outside `mem` (see [`specs/pkb-server-spec.md`](specs/pkb-server-spec.md#scope-boundaries)).

## Install and run

```bash
# Pre-built binary (Linux x86_64 or aarch64, macOS Apple Silicon)
curl -fsSL https://raw.githubusercontent.com/nicsuzor/mem/main/install.sh | sh

# Or from source (Rust 1.91 or newer)
cargo install --git https://github.com/nicsuzor/mem.git
```

```bash
export ACA_DATA=~/notes        # the folder of Markdown files (required for local commands)
pkb reindex                    # build the search index; downloads the model on first run
pkb --model fp16 reindex       # faster GPU (CUDA) indexing when a GPU is available
pkb mcp                        # MCP server over standard input and output
pkb mcp --http --port 8026     # MCP server over HTTP on 127.0.0.1
```

To connect an assistant, register the command `pkb mcp` in its MCP settings, or point it at `http://127.0.0.1:8026/mcp`.

The command line covers the same ground, for example `pkb tasks ready`, `pkb new "Write the report"`, and `pkb search "how does authentication work"`. `pkb search` requires a running HTTP server via `PKB_MCP_URL` (e.g. `http://127.0.0.1:8026/mcp`) or `--server <URL>` with no fallback, so the model is loaded only once; pass `--local` to search the local index in-process. Run `pkb --help` for every command.

## Notes and tasks

Each note is a Markdown file. Settings at the top of the file give it an identity and link it to other notes:

```markdown
---
id: write-report
title: Write the report
type: task
status: ready
parent: annual-review
depends_on: [collect-figures]
tags: [writing]
---

Body text, with [[wikilinks]] to other notes.
```

Every setting is optional; a file without any is indexed by its name and content.

mem reads these links to build a graph of how notes relate, and uses it to rank search results and to work out which tasks are ready or blocked. The full rules are in [`specs/pkb-rules.md`](specs/pkb-rules.md), [`specs/work-management.md`](specs/work-management.md), [`specs/flow-rule.md`](specs/flow-rule.md), and [`specs/ranking.md`](specs/ranking.md).

## How the interfaces work

```mermaid
flowchart LR
    assistant["AI assistant or MCP client"]
    cli["pkb search on the command line"]
    watcher["Dashboard or other listener"]
    probe["Health check"]

    subgraph server["pkb mcp"]
        stdio["Standard input and output"]
        mcp["POST /mcp"]
        events["GET / POST /events"]
        health["GET /health"]
        tools["Tools: search, read, write, tasks"]
    end

    files[("Markdown files")]
    index[("Search index and link graph")]
    model["Local embedding model"]
    feed[("Event log in SQLite")]

    assistant --> stdio
    assistant --> mcp
    cli --> mcp
    watcher --> events
    probe --> health
    stdio --> tools
    mcp --> tools
    tools --> files
    tools --> index
    tools --> model
    tools --> feed
    events --> feed
```

| Route | Purpose |
| --- | --- |
| `POST /mcp` | The MCP endpoint. Each request is independent; the server keeps no session. |
| `GET /events` | A live stream (server-sent events) of changes to notes, tasks, and external activity events. Pass `?since_seq=N` or a `Last-Event-ID` header to replay missed events, and `?project=` to filter. |
| `POST /events` | Ingest a generic JSON activity event (`event_type`, `summary`, and optional attribution/reference fields), returning `201 Created` with the persisted record and broadcasting it to `GET /events` subscribers. |
| `GET /health` | Returns `200` when the index and model are ready, `503` otherwise. |

The server accepts MCP revision `2026-07-28`, where a client calls `server/discover` and then sends each request on its own, and the older revisions `2025-11-25`, `2025-06-18`, `2025-03-26`, and `2024-11-05`, where a client starts with `initialize`. Over HTTP, send the revision in the `MCP-Protocol-Version` header. There is no login: the server listens on `127.0.0.1` by default and rejects requests whose `Host` header is not local unless you list other names with `--allowed-hosts`.

The tools published by `tools/list`:

| Group | Tools |
| --- | --- |
| Find and read | `search`, `resolve`, `locate`, `hydrate`, `get_document`, `list_documents` |
| Tasks | `get_task`, `get_task_status`, `list_tasks`, `create_task`, `update_task`, `claim_task`, `release_task`, `decompose_task` |
| Write notes | `create`, `update_body`, `edit_body`, `upsert_section`, `append`, `convert_document`, `delete` |
| System | `export_graph`, `status`, `feed` |

One search request over HTTP:

```mermaid
sequenceDiagram
    participant C as MCP client
    participant S as pkb server
    participant M as Local model
    participant I as Index and graph

    C->>S: POST /mcp tools/call search
    S->>M: Turn the query into a vector
    M-->>S: Vector
    S->>I: Match by meaning and by keyword
    I-->>S: Candidate notes
    S->>S: Rank, using links between notes
    S-->>C: Ranked snippets
```

Details of every tool and response are in [`specs/pkb-server-spec.md`](specs/pkb-server-spec.md); search is described in [`specs/search.md`](specs/search.md).

## Configuration

Key environment variables (full reference in [`specs/pkb-server-spec.md`](specs/pkb-server-spec.md#environment)):

| Variable | Purpose |
| --- | --- |
| `ACA_DATA` | Folder of Markdown files. Required for local commands. |
| `PKB_MCP_URL` | Address of a running HTTP server, used by `pkb search` (unless `--local`). |
| `PKB_MCP_TOOL_PREFIX` | Tool-name prefix for remote CLI calls (default `pkb_`; `""` for unprefixed endpoints). Direct `pkb mcp --http` accepts both `pkb_`-prefixed and unprefixed tool names. |
| `CF_ACCESS_CLIENT_ID` / `CF_ACCESS_CLIENT_SECRET` | Optional Cloudflare Access service-token headers shared by remote CLI and OTLP export. |
| `AOPS_MODEL_VARIANT` | Model precision: `auto` (default), `quantized`, `fp16`, or `fp32` (see [`docs/bge-m3-embeddings.md`](docs/bge-m3-embeddings.md)). |
| `AOPS_MODEL_PATH` | Use a model folder you downloaded yourself. |
| `AOPS_OFFLINE` | `true` stops automatic model and runtime downloads. |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Optional. Where to send OpenTelemetry traces. |
| `RUST_LOG` | Log detail, for example `info` or `debug`. |

## Development

```bash
cargo check
cargo clippy --all-targets -- -D warnings
cargo test --workspace --no-fail-fast
cargo build --release          # or: make build
```

Pull requests go to `main`; see [CONTRIBUTING.md](CONTRIBUTING.md). The `editors/` folder holds editor integrations: `editors/vscode/` (for VS Code and VS Code-based IDEs such as Antigravity IDE) and `editors/claude/` (the Claude Code LSP plugin, installable with `claude plugin marketplace add nicsuzor/mem && claude plugin install mem-lsp@mem`). Specifications live in `specs/`; see [`.agents/INDEX.md`](.agents/INDEX.md) for the full documentation map and [`AGENTS.md`](AGENTS.md) for agent working rules.

## Acknowledgments

The vector distance functions in `src/distance.rs` are adapted from [shodh-memory](https://github.com/varun29ankuS/shodh-memory) by Varun Ankus (Apache-2.0), which also inspired the search design.

## License

Copyright (C) 2025-2026 Nicolas Suzor. Free software under the GNU General Public License, version 3 or later. See [LICENSE](LICENSE).
