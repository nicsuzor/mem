---
id: pkb-type-taxonomy
title: "PKB Type Taxonomy: Unified Node Classification"
type: spec
status: approved
created: 2026-03-11
updated: 2026-10-20
tags:
  - pkb
  - type-system
  - graph
  - architecture
---

# PKB Type Taxonomy: Unified Node Classification

The PKB uses a **7-primitive mechanical type system** (`VALID_NODE_TYPES`): every document participates in indexing, size gating, consolidation, routing, and task/flow computation through one of seven canonical node types, with deterministic load-time normalization collapsing legacy frontmatter aliases.

## Seven Mechanical Primitives

| Primitive | Structural Role & Mechanics | Size / Lifecycle Constraints |
| --- | --- | --- |
| `index` | Map-of-content router traversed first by `locate()` | Knowledge tier; `<= 8,000` B body limit (`INDEX_MAX_BYTES`) |
| `knowledge` | Synthesised evergreen factual notes (canonical truth) | Knowledge tier; `<= 8,000` B body limit (`KNOWLEDGE_MAX_BYTES`); updated via `upsert_section` / `edit_body` |
| `work` | Authored long-form artifacts (`manuscript`, `grant`, `review`, `case`, `spec`, `audit-report`, `template`, `paper`) with optional `genre` | Uncapped size. Automatic consolidation and merging leave `work` notes alone: they are never merged into another note, and links inside them are not rewritten when other notes merge, so authored writing is not rewritten by tidying. Ordinary edits are unaffected. Decided by type alone. |
| `contact` | Structured person/organization records (`name`, `kind`, `email`, `org`, `role`, `phone`, `url`, `handle`, `orcid`) | Knowledge tier |
| `task` | Actionable work containers and deliverables (`ACTIONABLE_TYPES = ["task"]`) | Optional `parent` (root-level containers or parented leaves); actionable task statuses |
| `target` | Out-of-tree strategic destination / outcome (`STRATEGIC_TARGET_TYPES = ["target"]`) | Never a structural parent, never parented; carries open-ended finite `worth` |
| `log` | Chronological records (`daily`, `meeting`, `session-log`, `transcript`, `verbatim-log`, `archive`) with optional `genre` | Append-only via `append`; `CorpusTier::Log` (`daily` genre entries within 14 days surface in `hydrate`) |

Behavioural rules, operational constraints, and standing doctrine about agent or PKB behaviour live exclusively in specifications, agent definitions, or axioms (`specs/pkb-rules.md`), never in `knowledge` (or legacy `memory`/`note`) documents.

### Deterministic Load-Time Normalization

`try_normalize_node_type` / `normalize_node_type` deterministically maps legacy frontmatter `type` strings at parse time while retaining the original value in `raw_node_type` (and inferring `work` `genre` via `infer_work_genre`):

- **`index`**: `index`
- **`knowledge`**: `knowledge`, `note`, `notes`, `memory`, `insight`, `observation`, `exploration`, `reference`, `article`, `reading-guide`, `talk`, `prototype`
- **`work`**: `work`, `document`, `review`, `review-notes`, `peer-review`, `case`, `spec`, `design`, `audit-report`, `audit`, `template`, `instructions`, `role`, `agent`, `bundle`, `manuscript`, `grant`, `paper` (unrecognized legacy strings also default safely to `work`)
- **`contact`**: `contact`, `person`, `org`, `organization`, `organisation`
- **`task`**: `task`, `pr`, `learn`, `epic`, `bug`, `feature`, `action`, `subproject`, `milestone`, `project`, `subtask`
- **`target`**: `target`, `goal`, `capability`
- **`log`**: `log`, `daily`, `meeting`, `meeting-note`, `meeting-notes`, `session`, `session-log`, `session_log`, `transcript`, `verbatim-log`, `verbatim_log`, `archive`

`project` is an operational routing slug (`project: <slug>` validated against the configured project registry), not a structural node type.

## Targets and Work — Out-of-Tree Linking

- **`target` (`STRATEGIC_TARGET_TYPES = ["target"]`)**: Out-of-tree strategic destination. Accepts optional `severity` (SEV0–SEV4), `consequence`, and `due`. Standing value is priced via open-ended finite `worth` (`n.is_finite()` or verbal anchor words per `specs/pkb-flow-engine.md` requirement R9). Work connects to targets via `contributes_to` / `links`.
- **`task` (`ACTIONABLE_TYPES = ["task"]`)**: Actionable work items. A task with no `parent` acts as a root-level container; a task with children acts as a container; a task without children acts as an executable leaf (`CLAIMABLE_TYPES = ["task"]`). Use `classification` for work subtypes (`bug`, `feature`, `action`, `milestone`, `spike`).

Linkage (out-of-tree, via `contributes_to` or consolidated `links`): `task -> target`. Edge strength evaluates as $\text{strength} = \text{quantum} \times \text{probability}$ (`specs/pkb-flow-engine.md` "Stored schema / Links", requirement R4).

## The `classification` Field

Optional frontmatter field for content classification of work items (`type: task`). Free-form string, with common values:

- `bug` — defect to fix
- `feature` — new functionality
- `action` — single work session
- `milestone` — checkpoint
- `spike` — time-boxed exploration
- `decision` — requires a choice
- `review` — review task (distinct from `type: work, genre: review` for review notes)

This field is for display and filtering only and has no effect on graph behaviour.

## The `contributes_to` and `links` Edge Model

Optional frontmatter field on `task` nodes (or consolidated `links:` list per `specs/pkb-flow-engine.md` "Stored schema / Links", requirement R4). Each entry is an **edge object** declaring the contribution quantum ("how much") and epistemic probability ("how likely") with which this work advances a target:

```yaml
---
type: task
contributes_to:
  - to: target-001
    quantum: most
    probability: expected
    justification: "contractual obligation to deliver milestone on schedule"

  # Direct float variant (or unified links list entry):
  - to: target-002
    quantum: 0.6
    probability: 0.85
    justification: "direct technical dependency"
---
```

**Canonical fields**:
- `to` / `target`: Target node ID.
- `quantum`: Contribution quantum `0.0..=1.0` or a verbal anchor from `specs/flow-rule.md` ("Quantum scale": `all`, `most`, `a good part`, `some`, `a little`, `none`). Omitted quantum defaults to the label's default (`serves`: `0.0`).
- `probability`: Epistemic probability `0.0..=1.0` or a verbal anchor from `specs/flow-rule.md` ("Probability scale": `certain`, `probable`, `expected`, `fifty-fifty`, `uncertain`, `improbable`, `impossible`). Omitted probability defaults to `1.00`.
- `justification` / `why`: Rationale sentence.
- `set_by`: Provenance marker (owner attribution, `agent-proposed`, `migrated`, or `unattributed`; defaults to `unattributed`). Provenance only; links count in flow at stated quantum and probability regardless of provenance.

**Edge strength**: $\text{strength} = \text{quantum} \times \text{probability}$.

**Quantum scale** (*"If this were never done and everything else were, how much of the thing it points at would be lost?"*):

| Word | Quantum | Meaning |
| --- | --- | --- |
| `all` | `1.00` | It fails without this |
| `most` | `0.60` | Most of its value goes |
| `a good part` | `0.30` | A substantial part goes |
| `some` | `0.10` | A noticeable part goes |
| `a little` | `0.03` | It is slightly worse |
| `none` | `0.00` | Default (moves no worth) |
| Direct float | `0.0..=1.0` | Explicit numeric quantum |

**Probability scale** (chance the work delivers its stated quantum):

| Term | Anchor | Meaning |
| --- | --- | --- |
| `impossible` | `0.00` | Cannot affect the target |
| `improbable` | `0.15` | Unlikely to deliver |
| `uncertain` | `0.25` | Might deliver |
| `fifty-fifty` | `0.50` | Moderate chance |
| `expected` | `0.75` | Likely to deliver |
| `probable` | `0.85` | Strongly likely to deliver |
| `certain` | `1.00` | Assured delivery (default) |
| Direct float | `0.0..=1.0` | Explicit numeric probability |

## Canonical Type Constants

All graph, validation, and search layers read the shared constants in `src/graph.rs`:

```rust
pub const VALID_NODE_TYPES: &[&str] = &[
    "index", "knowledge", "work", "contact", "task", "target", "log",
];
pub const ACTIONABLE_TYPES: &[&str] = &["task"];
pub const CLAIMABLE_TYPES: &[&str] = &["task"];
pub const STRATEGIC_TARGET_TYPES: &[&str] = &["target"];
```
