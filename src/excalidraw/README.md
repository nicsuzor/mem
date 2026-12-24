# Excalidraw in `mem`

`mem` integrates with [Excalidraw](https://excalidraw.com) on two separate surfaces:

| Surface | Entry point | Touches PKB? |
| --- | --- | --- |
| **Graph canvas** (`src/excalidraw/`) | `pkb excalidraw export\|diff\|sync`, `pkb graph --format excalidraw` | Yes — exports graph neighbourhoods as V2 scenes and reconciles structural edits back into frontmatter |
| **File tooling** (`src/bin/pkb_excalidraw.rs`) | `pkb-excalidraw` companion binary | No — operates on a single `.excalidraw`, `.excalidraw.md`, or `.excalidrawlib` file |

Canvases are never stored by the server and never indexed as graph nodes (the PKB walker reads `*.md` only).

## Module Layout

| File | Responsibility |
| --- | --- |
| `schema.rs` | Typed Excalidraw V2 AST, `PkbCustomData`, card sizing (sized by `max(gain, |loss_averted|)`), colour tables, and theme preset overrides (`EXCALIDRAW_THEME_PATH`) |
| `layout.rs` | Ego-network extraction, layered DAG layout, card/bound-text generation, parent frames, and two-bound arrows |
| `reader.rs` | Multi-pass canvas deserialiser recovering node IDs and edge types from `customData` or text |
| `validate.rs` | Shape and structural validation gates enforced before `diff` and `sync` |
| `diff.rs` | 3-way reconciliation of base snapshot, live graph, and edited canvas into `GraphDiff` |
| `merge.rs` | Cycle validation, live-graph merge preserving hand-placed coordinates, and atomic frontmatter sync |
| `files.rs` | Path-validated listing, reading, and atomic writing of raw `.excalidraw` files under the PKB root |
| `mod.rs` | High-level entry points (`export_ego_network`, `export_subgraph`, `parse_canvas`, `parse_base_snapshot`, `diff_canvas`, `sync_canvas`, `merge_canvas_with_live`) |

Tests live in `tests/excalidraw_e2e_test.rs` (engine) and `tests/pkb_excalidraw_test.rs` (companion binary).

## CLI Integration

- **Graph CLI**: Run `pkb excalidraw --help` or `pkb graph --help` for current flags. Exporting onto an existing valid canvas merges live graph state while preserving element positions. `sync` is additive by default (never deletes files; removes `depends_on` entries only with `--sync-edge-removals`).
- **Companion binary**: `pkb-excalidraw` ships alongside `pkb` and requires no `ACA_DATA` or PKB checkout. See [`specs/excalidraw-tooling.md`](../../specs/excalidraw-tooling.md) for invariants and `pkb-excalidraw --help` (or `pkb-excalidraw help <command>`) for authoritative commands, flags, batch schema, and themes.

## Authoring Contracts

These canvas metadata and recognition rules are implemented in `schema.rs`, `reader.rs`, `diff.rs`, and `merge.rs` and are not listed in `--help`:

- **`customData.pkb` metadata** (`PkbCustomData`): Node fields use camelCase keys (with snake_case aliases accepted on read): `nodeId`, `title` (alias `label`), `nodeType`, `status`, `intent` (alias `priority`), `parent`, `tags`, and `isPkbManaged`. Edge fields use `edgeType`, `sourceId`, `targetId`, and `weight`, plus `syncHash`.
- **Card recognition & defaults**: `rectangle`, `diamond`, and `ellipse` elements are parsed as PKB cards when they carry `customData.pkb.nodeId` or bound text; unbound shapes without `customData.pkb.nodeId` are preserved as user annotations. Bound text parses an optional leading `[STATUS · P1]` header and `#tag` lines while skipping marker lines (such as `[START · LSL · WORK · 1h]`). Node IDs resolve from `customData.pkb.nodeId`, then from bound text (`<prefix>_<8hex>` or `<prefix>[-_]<4..16 alnum>` for `task`, `epic`, `mem`, `target`, `goal`, `targ`, `kb`, `note`, `ins`, `obs`), and during diff/merge from `element.id` if it matches a live node. Frames resolve IDs from `customData.pkb.nodeId` or frame names containing `epic`, `area`, `project`, `targ`, `target`, or `goal` prefixes. When `nodeType` is absent, `diamond` maps to `target`, `ellipse` to `area`, and `rectangle` to `task`. Shapes with no recoverable ID (including copy-pasted duplicates detected in Pass 5, whose ID is cleared to avoid clobbering existing nodes) are treated as new nodes defaulting to `type: task` and `status: inbox`.
- **Arrow recognition**: Only `arrow`/`line` elements with both `startBinding` and `endBinding` attached to parsed cards become edges; unbound arrows stay in `annotations`. A start-only arrowhead reverses direction and dual arrowheads set `bidirectional`. Edge types resolve from `customData.pkb.edgeType` first, then case-insensitive label prefixes (`dep:`/`depends:`/`depends_on:`, `soft:`/`soft_dep:`, `parent:`/`child:`, `contrib:`/`contributes:`/`weight:`, `close:`/`closes:`, `super:`/`supersedes:`, `sim:`/`similar:`). Unlabelled or unrecognised arrows safely default to non-blocking `EdgeType::Link`.

## Validation & Sync Invariants

- Every canvas passed to `diff` or `sync` (and every non-snapshot `base`) goes through `parse_canvas`, enforcing shape (`type: "excalidraw"`, `elements` array) and structural integrity (unique IDs, two-bound or unbound arrows, valid `containerId`/`boundElements` pairs).
- `sync` creates new files for `added_nodes` (`create_task` for tasks with a non-empty `parent`, else `create_document`) and updates `title`, `status`, `intent`, `parent`, and `tags` on `updated_nodes`. For `added_edges`, it writes source-node frontmatter only for `depends_on`, `soft_depends_on`, and `parent` (with cycle checks on `depends_on` and `parent`); other edge types (`contributes_to`, `closes`, `supersedes`, `similar_to`, `link`) emit warnings and are not synced. With `--sync-edge-removals`, only `depends_on` removals are written. Files are never deleted for `removed_from_canvas`.
- **Limitation**: `retargeted_edges` are computed and reported in `GraphDiff` (`src/excalidraw/diff.rs`), but `sync_diff_to_disk` does not auto-apply them to frontmatter.
- Scene files are ignored by the markdown walker, so `.excalidraw` files and their `base.json` snapshots can live beside notes or in a separate directory.
