# Available Documentation

- **`README.md`**: Project overview — local semantic search + knowledge graph MCP server for a markdown PKB; features, install, usage
- **`CONTRIBUTING.md`**: Contributor guidelines and branch & merge policy
- **`CLAUDE.md`**: Repo entry point — imports `.agent/CORE.md`
- **`.agent/CORE.md`**: Developer & agent reference — specs-first rule, path discovery, fail-fast/HALT rules, architecture, MCP tool catalogue, key patterns, build & install, branch & merge policy
- **`CHANGELOG.md`**: Release history (release-please managed)
- **`INVENTORY.md`**: Inventory of repo components
- **`references/TAXONOMY.md`**: Canonical definitions for PKB/work-management concepts
- **`specs/`**: Specifications (SSoT) — approved current-state design intent
- **`specs/excalidraw-tooling.md`**: Excalidraw tooling specification (`src/bin/pkb_excalidraw.rs`)
- **`specs/pkb-server-spec.md`**: PKB MCP server specification
- **`specs/pkb-type-taxonomy.md`**: Document/node type taxonomy
- **`specs/pkb-rules.md`**: PKB rules (SSoT) — what the PKB holds, writing/linking nodes, graph hygiene, write/read discipline, task lifecycle, prioritisation doctrine, rule placement, agent conduct around the PKB
- **`specs/ranking.md`**: Ranking — build pipeline, ready/blocked/roots predicates, the `display_cmp` comparator, derived display fields, graph-metrics doctrine (the flow rule itself is `specs/flow-rule.md` and `specs/pkb-flow-engine.md`)
- **`specs/work-management.md`**: Task and work-management model
- **`specs/mutation-neighborhood.md`**, **`specs/typed-facts.md`**, **`specs/search.md`**, **`specs/graph-lint.md`**, **`specs/flow-rule.md`**, **`specs/pkb-flow-engine.md`**, **`specs/caller-session.md`**: Additional specs
- **`src/`**: Rust source — CLI, MCP server, graph store, vector store, embeddings, document CRUD, metrics
- **`tests/`**: Test suite
- **`examples/`**: Usage examples and templates
