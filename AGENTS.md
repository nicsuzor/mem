# mem — Agent Instructions

Semantic search plus a knowledge graph over markdown files with YAML frontmatter, served by `pkb` (CLI, MCP server, and LSP server). Component of the [academicOps](https://github.com/nicsuzor/academicOps) framework — see `README.md` for how it works and `specs/pkb-server-spec.md` for scope boundaries.

## Read Only What You Need

- **Specs (SSoT)**: Read `specs/` before changing behaviour. Specs state approved current state only — update the spec in the same PR as the code change, with no dated logs or change memos beside it.
  - Tools, release behaviour, HTTP routes, environment, scope boundaries: `specs/pkb-server-spec.md`
  - Node types, routing, size limits: `specs/pkb-type-taxonomy.md`
  - Status values and transitions: `references/TAXONOMY.md`
  - Parameter and output schemas: `src/mcp_server/schemas.rs`
- **Documentation map**: `.agents/INDEX.md` lists every spec, reference, and technical note (including `docs/internals.md` for lock ordering, vector cache format, and container test limits).

## Working Rules

- Stop and report if a documented path is missing, a tool fails as documented, or instructions conflict. Never invent workarounds or run speculative searches.
- Keep `src/mcp_server/mod.rs` (tool dispatch) and `src/mcp_server/schemas.rs` (published schemas) in sync.
- **Graph writes**: Single-document writes patch the in-memory graph immediately (`rebuild_graph_for_pkb_document`); derived flow/similarity metrics and embeddings catch up asynchronously. The graph rebuilds from disk at startup; only the vector store and `.events.db` persist.
- **Tags**: `pkb::extract_tags` reads frontmatter `tags` only — body `#tokens` are never tags.
- **String slicing (Rust)**: Always use `str.floor_char_boundary(n)` before byte-slicing for display.
- **Public repository**: Never include private names, hosts, or PKB/task/session IDs in commits, branches, PRs, comments, or docs.

## Build, Test, and Merge

```bash
cargo check
cargo clippy --all-targets -- -D warnings
cargo test --workspace --no-fail-fast
./scripts/inventory.py --lint
cargo build --release     # install locally with: cargo install --path .
```

Requires Rust >= 1.91 (`zig` 0.13 + `cargo-zigbuild` for `make apple`). Inside memory/PID-constrained containers, bound parallelism per `docs/internals.md`.

Default branch is `main` (no `dev` branch); see `CONTRIBUTING.md` for branch and merge policy.
