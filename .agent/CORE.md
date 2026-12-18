# mem — Developer Reference

## Specifications (SSoT)

Check `specs/` first for design intent, feature behaviour and architecture. Specs describe the approved current state only, so write changes into the spec itself. Do not add change memos or ADRs that narrate how things changed: they go stale beside the spec and agents read them as current.

Tool catalogue, retired tools, `release_task` and verifier behaviour, size limits and node types each have one home. Read them there rather than from this file: `specs/pkb-server-spec.md` (tools, release, HTTP routes, environment), `specs/pkb-type-taxonomy.md` (node types, size limits), and the schemas in `src/mcp_server/schemas.rs` (parameters).

## Working rules

- To find repo locations, read `.agents/INDEX.md` in the relevant repo. If it is missing or stale, fall back to the repo's README and layout rather than halting.
- If you cannot do what was asked, stop and report. Do not search broadly or invent workarounds. A documented path that does not exist, a tool that does not work as documented, or conflicting instructions are all reasons to stop and say so.

## Overview

Semantic search plus a knowledge graph, served over MCP and a CLI, for a personal knowledge base (PKB) of markdown files with YAML frontmatter. Rust. Everything under `src/` is one crate; the `pkb` binary is both the CLI and the MCP server (`pkb mcp`). See `src/` for the layout.

## Key Patterns

### Tool dispatch
`src/mcp_server/mod.rs` maps tool names to handlers in `src/mcp_server/handlers_*.rs`. Published tool definitions live in `src/mcp_server/schemas.rs`. A tool needs both, and the two must stay in sync.

### Graph updates after a write
A single-document write patches the in-memory graph immediately (`rebuild_graph_for_pkb_document`), so reads right after see the new `status`, `parent` and ready/blocked membership. Derived figures (flow values, display order, similarity edges) catch up when a coalesced background rebuild lands, and body search catches up when the deferred re-embed finishes. The graph is rebuilt from the files at startup; only the vector store and event feed persist.

### Flexible ID resolution
`GraphStore::resolve(query)` tries an exact ID, then a case-insensitive map of ID, task ID, filename stem, title and permalink.

### Tags come from frontmatter only
`pkb::extract_tags` reads only the frontmatter `tags` field. Body `#tokens` (issue refs, numbered items, pasted transcripts) are never tags.

### String safety (Rust)
Use `str.floor_char_boundary(n)` before byte-slicing a string for display. A direct `&str[..n]` panics on multi-byte UTF-8.

## Build & Install

```bash
cargo install --path .    # install pkb binary to ~/.cargo/bin
make            # native Linux x86_64 (release build only, no install)
make apple      # cross-compile to aarch64-apple-darwin (requires zig 0.13 + cargo-zigbuild)
make release    # bump patch, build both, install, tag, push
```

Install locally with `cargo install --path .`; do not copy binaries into `/usr/local/bin` by hand. Requires Rust >= 1.91, and zig 0.13 for cross-compile.

## Branch and Merge Policy

The default branch is `main`; there is no `dev` branch. For now, pull requests merge straight into `main` once checks are green, with no approval wait.
