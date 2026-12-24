# Available Documentation

`mem` is the knowledge-base and task-graph server component of [academicOps](https://github.com/nicsuzor/academicOps); start with `README.md` for how it works and `specs/pkb-server-spec.md` for scope boundaries.

- **`README.md`**: Project overview — local semantic search + knowledge graph MCP server for a markdown PKB; features, install, usage
- **`CONTRIBUTING.md`**: Contributor guidelines and branch & merge policy
- **`AGENTS.md`**: Repo agent instructions — specs-first rule, working rules, key invariants, build/test commands, branch & merge policy (`CLAUDE.md` and `GEMINI.md` import it)
- **`CHANGELOG.md`**: Release history (release-please managed)
- **`INVENTORY.md`**: CI-checked `FactSource` emitter table (`scripts/inventory.py --lint`; currently empty)
- **`docs/bge-m3-embeddings.md`**: BGE-M3 embedding precision variants (`fp16`, `quantized`, `fp32`), auto-download repos, pool sizing, and `models.toml` integrity
- **`docs/internals.md`**: Lock ordering, exclusive `pkb_vectors.lock`, `Sq8Vector` cache format, build dependencies, and container test limits
- **`instructions/`**: Compiled MCP instructions (`instructions/instructions.md`) and runtime guides (`instructions/guides/`: `capture.md`, `search.md`, `task-graph.md`, `templates.md`)
- **`references/TAXONOMY.md`**: Canonical definitions for PKB/work-management concepts, statuses, and transitions
- **`specs/`**: Specifications (SSoT) — approved current-state design intent
  - **`specs/pkb-server-spec.md`**: PKB MCP server specification (tools, release behaviour, HTTP routes, environment variables, scope boundaries)
  - **`specs/pkb-type-taxonomy.md`**: Document/node type taxonomy
  - **`specs/pkb-rules.md`**: PKB rules (SSoT) — what the PKB holds, writing/linking nodes, graph hygiene, write/read discipline, task lifecycle, prioritisation doctrine, rule placement
  - **`specs/ranking.md`**: Ranking — build pipeline, ready/blocked/roots predicates, the `display_cmp` comparator, derived display fields, graph-metrics doctrine
  - **`specs/flow-rule.md`**: Flow rule and edge model
  - **`specs/pkb-flow-engine.md`**: Stored schema, failure semantics, and tool outputs for the flow engine
  - **`specs/graph-lint.md`**: `flow-*` graph linter rules (`src/lint.rs`)
  - **`specs/search.md`**: Hybrid retrieval, fusion, reranking, priors, `resolve`, `hydrate`, `locate`, and telemetry
  - **`specs/work-management.md`**: Task and work-management lifecycle
  - **`specs/caller-session.md`**: Caller session attribution
  - **`specs/mutation-neighborhood.md`**: Neighbourhood returned on `release_task`
  - **`specs/excalidraw-tooling.md`**: Excalidraw companion binary specification (`src/bin/pkb_excalidraw.rs`)
- **`src/excalidraw/README.md`**: Module overview for Excalidraw canvas export/diff/sync
- **`containers/pkb/`**: Container runtime scripts (`entrypoint.sh`, `git-sync-loop.sh`, `git-sync.sh`) for the PKB MCP server image and `pkb-sync` sidecar
- **`editors/`**: Editor integrations (`editors/vscode/` VS Code extension and `editors/claude/` Claude Code LSP plugin)
- **`src/`**: Rust source — CLI, MCP server, graph store, vector store, embeddings, document CRUD, metrics
- **`tests/`**: Test suite
- **`examples/`**: Usage examples and templates (`examples/templates/daily.md`, Rust evaluation/probe examples)
