---
id: pkb-type-taxonomy
title: "PKB Type Taxonomy: Unified Node Classification"
type: spec
status: approved
created: 2026-03-11
updated: 2026-12-18
tags:
  - pkb
  - type-system
  - graph
  - architecture
---

# PKB Type Taxonomy

Every document has one of eight canonical node types (`VALID_NODE_TYPES` in `src/graph.rs`). The type decides indexing, size limits, whether automatic consolidation may touch the note, and how it takes part in task and flow computation.

## The eight types

| Primitive | Structural Role & Mechanics | Size / Lifecycle Constraints |
| --- | --- | --- |
| `index` | Map-of-content router traversed first by `locate()` | Knowledge tier; `<= 8,000` B body limit (`INDEX_MAX_BYTES`) |
| `knowledge` | Synthesised evergreen factual notes (canonical truth) | Knowledge tier; `<= 8,000` B body limit (`KNOWLEDGE_MAX_BYTES`); updated via `upsert_section` / `edit_body` |
| `work` | Authored long-form artifacts (`manuscript`, `grant`, `review`, `case`, `spec`, `audit-report`, `paper`) with optional `genre` | Uncapped size. Automatic consolidation and merging leave `work` notes alone: they are never merged into another note, and links inside them are not rewritten when other notes merge, so authored writing is not rewritten by tidying. Ordinary edits are unaffected. Decided by type alone. |
| `workflow` | Reusable operational workflows; read one with `get_document` and create a `task` from it with `create_task` | Knowledge tier; uncapped size. Filed as `<snake_case id>.md` in `workflows/` or `<project>/workflows/`. Never directly worked or completed. Automatic consolidation and merging leave `workflow` notes alone: they are never merged into another note, and links inside them are not rewritten when other notes merge. Ordinary edits are unaffected. |
| `contact` | Person/organization records routed to `contacts/`; legacy contact PII keys (`name`, `kind`, `email`, `org`, `organization`, `organisation`, `affiliation`, `phone`, `url`, `handle`, `orcid`, `contact`) belong in the markdown body, not YAML frontmatter | Knowledge tier |
| `task` | Actionable work containers and deliverables (`ACTIONABLE_TYPES = ["task"]`) | Optional `parent` (root-level containers or parented leaves); actionable task statuses |
| `target` | Out-of-tree strategic destination / outcome (`STRATEGIC_TARGET_TYPES = ["target"]`) | Never a structural parent, never parented; carries open-ended finite `worth` |
| `log` | Chronological records (`daily`, `meeting`, `session-log`, `transcript`, `verbatim-log`, `archive`) with optional `genre` | Append-only via `append`; `CorpusTier::Log` (`daily` genre entries within 14 days surface in `hydrate`) |

The 8,000 B body limits on `index` and `knowledge` are checked on every write (`document_crud.rs`) and by lint (`src/lint.rs`). They keep these notes small enough to read whole.

Legacy contact PII keys (`name`, `kind`, `email`, `org`, `organization`, `organisation`, `affiliation`, `phone`, `url`, `handle`, `orcid`, `contact`) are stripped from `get_document` and `get_task` frontmatter serialization and omitted from `GraphNode` and `export_graph`; they are also not accepted on `create` or `update_task`. Top-level `role` remains supported for event-feed attribution where set.

Behavioural rules, operational constraints, and standing doctrine about agent or PKB behaviour live exclusively in specifications, agent definitions, or axioms (`specs/pkb-rules.md`), never in `knowledge` (or legacy `memory`/`note`) documents.

## Legacy type names

Older frontmatter `type` values are mapped to a canonical type when the file is loaded (`try_normalize_node_type` and `normalize_node_type_with_genre` in `src/graph.rs`, which holds the full list). The original string is kept in `raw_node_type`. A `type` string the function does not recognise becomes `work`, so old files still load and are not rejected for size (comment on `normalize_node_type`).

Legacy `type: template` and `type: work` with `genre: template` both normalize to `workflow` on load.

`project` is a routing slug (`project: <slug>`, validated for syntax only), not a node type. As a `type` value it maps to `task`.

## Targets and tasks

- **`target`** is an out-of-tree strategic destination. It may carry `severity` (`0`–`4`, `SEV0`–`SEV4`, target-only and outside flow maths), `consequence` and `due`. Its standing value is its `worth` (`specs/flow-rule.md` §4.6; `specs/pkb-flow-engine.md` R9). Work reaches a target through a `serves` link (`links`), never through `parent`.
- **`task`** is an actionable item. A task with no `parent` is a root; a task with children is a container; a task without children is a leaf and can be claimed (`CLAIMABLE_TYPES`). Tasks never carry `severity` because a task's contribution to a target's severity is carried by the edge weight to that target.

The edge model (labels, the quantum and probability scales) is specified in `specs/flow-rule.md` §4. Storage is in `specs/pkb-flow-engine.md`.

## `classification`

An optional free-form string on a task that says what kind of work it is. It is for display and filtering only and does not change graph behaviour or ranking. Common values include `bug`, `feature`, `spike` (time-boxed investigation), `chore`, `refactor`, `docs`, `action`, `milestone`, `decision`, `probe` (an open question other work `depends_on`) and `opportunity` (an offer not yet agreed). Projects may add their own. A `review` classification marks a review task, which is different from a `work` note with `genre: review`.
