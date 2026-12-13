---
id: pkb-type-taxonomy
title: "PKB Type Taxonomy: Unified Node Classification"
type: spec
status: inbox
created: 2026-03-11
updated: 2026-10-20
superseded_partial:
  - "project as actionable type (decision 2026-05-10: project = polecat repo, not a node type)"
tags:
  - pkb
  - type-system
  - graph
  - architecture
---

# PKB Type Taxonomy: Unified Node Classification

The PKB uses a **7-primitive mechanical type system** (`VALID_NODE_TYPES`): every document participates in indexing, size gating, curation immutability, routing, and task/flow computation through one of seven canonical node types, with deterministic load-time normalization collapsing legacy frontmatter aliases.

## Seven Mechanical Primitives

| Primitive | Structural Role & Mechanics | Size / Lifecycle Constraints |
| --- | --- | --- |
| `index` | Map-of-content router traversed first by `locate()` | Knowledge tier; `<= 4,000` B body limit (`INDEX_MAX_BYTES`) |
| `knowledge` | Synthesised evergreen factual notes (canonical truth) | Knowledge tier; `<= 6,000` B body limit (`KNOWLEDGE_MAX_BYTES`); updated via `upsert_section` / `edit_body` |
| `work` | Authored long-form artifacts (`manuscript`, `grant`, `review`, `case`, `spec`, `audit-report`, `template`, `paper`) with optional `genre` | Uncapped size; flagged `immutable: true` against automated consolidation/gardening |
| `contact` | Structured person/organization records (`name`, `kind`, `email`, `org`, `role`, `phone`, `url`, `handle`, `orcid`) | Knowledge tier |
| `task` | Actionable work containers and deliverables (`ACTIONABLE_TYPES = ["task"]`) | Optional `parent` (root-level containers or parented leaves); actionable task statuses |
| `target` | Out-of-tree strategic destination / outcome (`STRATEGIC_TARGET_TYPES = ["target"]`) | Never a structural parent, never parented; carries open-ended finite `worth` |
| `log` | Chronological records (`daily`, `meeting`, `session-log`, `transcript`, `verbatim-log`, `archive`) with optional `genre` | Append-only via `append`; `CorpusTier::Log` (`daily` genre entries within 14 days surface in `hydrate`) |

### Deterministic Load-Time Normalization

`try_normalize_node_type` / `normalize_node_type` deterministically maps legacy frontmatter `type` strings at parse time while retaining the original value in `raw_node_type` (and inferring `work` `genre` via `infer_work_genre`):

- **`index`**: `index`
- **`knowledge`**: `knowledge`, `note`, `notes`, `memory`, `insight`, `observation`, `exploration`, `reference`, `article`, `reading-guide`, `talk`, `prototype`
- **`work`** (`immutable: true`): `work`, `document`, `review`, `review-notes`, `peer-review`, `case`, `spec`, `design`, `audit-report`, `audit`, `template`, `instructions`, `role`, `agent`, `bundle`, `manuscript`, `grant`, `paper` (unrecognized legacy strings also default safely to `work`)
- **`contact`**: `contact`, `person`, `org`, `organization`, `organisation`
- **`task`**: `task`, `pr`, `learn`, `epic`, `bug`, `feature`, `action`, `subproject`, `milestone`, `project`, `subtask`
- **`target`**: `target`, `goal`, `capability`
- **`log`**: `log`, `daily`, `meeting`, `meeting-note`, `meeting-notes`, `session`, `session-log`, `session_log`, `transcript`, `verbatim-log`, `verbatim_log`, `archive`

`project` is an operational routing slug (`project: <slug>` validated against `polecat.yaml`), not a structural node type.

## Targets and Work — Out-of-Tree Linking

- **`target` (`STRATEGIC_TARGET_TYPES = ["target"]`)**: Out-of-tree strategic destination. Accepts optional `severity` (SEV0–SEV4), `consequence`, and `due`. Standing value is priced via open-ended finite `worth` (`n.is_finite()` or verbal anchor words per `specs/pkb-flow-engine.md` R9). Work connects to targets via `contributes_to` / `links`.
- **`task` (`ACTIONABLE_TYPES = ["task"]`)**: Actionable work items. A task with no `parent` acts as a root-level container; a task with children acts as a container; a task without children acts as an executable leaf (`CLAIMABLE_TYPES = ["task"]`). Use `classification` for work subtypes (`bug`, `feature`, `action`, `milestone`, `spike`).

Linkage (out-of-tree, via `contributes_to` or consolidated `links`): `task -> target`. Edge strength evaluates as $\text{strength} = \text{quantum} \times \text{probability}$ (`specs/pkb-flow-engine.md` §3.1 R4).

## Problem

The PKB type system has diverged across four layers, creating invisible work items, inconsistent filtering, and semantic confusion.

### Current state: four definitions, no agreement

| Layer              | Location             | Types treated as "actionable"                                                 |
| ------------------ | -------------------- | ----------------------------------------------------------------------------- |
| `VALID_NODE_TYPES` | `graph.rs:273`       | 24 types (validation only, no filtering)                                      |
| `ACTIONABLE_TYPES` | `graph_store.rs:83`  | task, bug, feature, project, goal, epic, learn, subproject                    |
| MCP `task_search`  | `mcp_server.rs:215`  | **task, project, goal** (hardcoded)                                           |
| MCP `list_tasks`   | `mcp_server.rs:1826` | Everything with an `id` field (`all_tasks()`)                                 |
| `is_treemap_type`  | `layout.rs:608`      | task, project, epic, goal, bug, action, subproject, feature, learn, milestone |
| Python `TaskType`  | `task_model.py:55`   | goal, project, epic, task, action, bug, feature, learn                        |

### Impact

**352 real work items are invisible to `task_search`:**

| Type      | Count | In `ACTIONABLE_TYPES` | In MCP `task_search` |
| --------- | ----- | --------------------- | -------------------- |
| `bug`     | 127   | yes                   | **no**               |
| `epic`    | 97    | yes                   | **no**               |
| `feature` | 52    | yes                   | **no**               |
| `action`  | 45    | yes                   | **no**               |
| `learn`   | 31    | yes                   | **no**               |

Meanwhile, `list_tasks` returns **everything with an `id` field** — including notes, contacts, and knowledge entries — because `all_tasks()` checks `task_id.is_some()` and `task_id` is populated from the `id` frontmatter field on every document.

### Root cause

The `type` field conflates two things:

1. **Graph role** — how the node participates in hierarchy, filtering, and task operations
2. **Content classification** — what the work item is about (bug vs feature vs action)

`bug`, `feature`, and `action` are classifications of work, not structural graph roles. A bug is a task. A feature is a task. An action is a task. They all behave identically in the graph — they have parents, statuses, dependencies, and appear in ready queues. The only type with genuinely different behaviour is `learn`, which is excluded from `ready_tasks()`.

## Design

### Principle: type encodes graph behaviour, not content

The `type` field answers: **"How does this node participate in the graph?"** — not "what is this about?" Content classification moves to a separate `classification` field and/or tags.

### Canonical type taxonomy

Three categories, exhaustive and mutually exclusive:

#### Category 1: Actionable (work items)

These appear in task operations (`list_tasks`, `task_search`, ready/blocked queues, task trees, treemap layouts).

| Type    | Graph role             | Parent requirement                                         |
| ------- | ---------------------- | ---------------------------------------------------------- |
| `task`  | Discrete deliverable or container | Optional (root-level allowed for containers/standalones; child of task) |
| `learn` | Observational tracking | Optional or child of task (excluded from `ready_tasks()`)   |
| `pr`    | PR tracking deliverable| Optional or child of task                                   |

**`epic` is collapsed into `task`.** All containers and groupings are represented as `task` nodes. A task without a `parent` acts as a root-level container or standalone task; a task with children acts as a container; a task with no children acts as an executable leaf.

**`target` is out of the work tree.** Target nodes (type: `target`) represent strategic destinations and milestones. They have no children and never serve as a parent in the work tree. Work links to targets via `contributes_to` metadata.

**Removed from actionable types:**
- `project` — no longer a node type; refers to a polecat repo routing slug.
- `epic` — collapsed into `task`.

**Removed from type, moved to `classification`:** `bug`, `feature`, `action`, `subproject`, `milestone`.

- `bug` → `type: task, classification: bug`
- `feature` → `type: task, classification: feature`
- `action` → `type: task, classification: action`
- `subproject` → `type: task`
- `milestone` → `type: task, classification: milestone`

**`learn` stays as its own type** because it has distinct graph behaviour: excluded from `ready_tasks()` (not actionable work, but tracked observational items).

#### Category 2: Reference (knowledge items)

These never appear in task operations. They are knowledge artifacts, not work to be done.

| Type        | Content                                                                          |
| ----------- | -------------------------------------------------------------------------------- |
| `target`    | Strategic destination / outcome milestone (linked via `contributes_to` on tasks) |
| `note`      | General knowledge, observations, insights                                        |
| `memory`    | Agent/system memories (episodic or persistent agent observations; never behavioural rules or standing decisions, which live in specs or axioms) |
| `contact`   | People                                                                           |
| `document`  | Generic documents                                                                |
| `reference` | External reference material                                                      |
| `review`    | Review notes, reading notes                                                      |
| `case`      | Case studies, legal cases                                                        |
| `spec`      | Specifications                                                                   |
| `knowledge` | Synthesised knowledge articles                                                   |

**Collapsed strategic types:**
- `goal` → collapsed into `target` (accepts empty `severity`, `consequence`, `due`).
- `capability` → PR #637 wound back and closed unmerged; type completely removed and read-coerced to `target`.

**Alias resolution** (linter auto-fixes):

- `observation`, `insight`, `exploration` → `note`
- `article`, `reading-guide`, `talk` → `reference`
- `review-notes`, `peer-review` → `review`
- `instructions`, `role`, `agent`, `bundle` → `document`
- `audit` → `audit-report`
- `design` → `spec`

#### Category 3: Structural (infrastructure)

Navigation and logging infrastructure. Never in task operations.

| Type           | Content              |
| -------------- | -------------------- |
| `index`        | Map of Content files |
| `daily`        | Daily notes          |
| `session-log`  | Session transcripts  |
| `audit-report` | Audit output         |

### Comprehensive Audit of Types Differing Only by Filled Fields

Per task `mem_5c476567`, every node type in `VALID_NODE_TYPES` has been audited to determine whether types differing only by filled/unfilled fields should be collapsed or kept:

1. **`goal` and `capability` vs. `target` — Collapsed into `target`**:
   - *Previous state*: `goal` differed from `target` by lacking `severity`, `consequence`, and `due`. `capability` was proposed in PR #637 as another variant.
   - *Action*: Collapsed into `target`. PR #637 wound back and closed unmerged.
   - *Rule*: `target` nodes now permit `severity`, `consequence`, and `due` to be empty. An aspirational or identity-level target omits these fields; a quantifiable operational target includes them.
2. **`epic` vs. `task` — Collapsed into `task`**:
   - *Previous state*: `epic` differed from `task` primarily by being parentless (root container) or possessing children.
   - *Action*: Collapsed into `task`.
   - *Rule*: `task` nodes now permit empty `parent`. Container vs. leaf status is derived from children (`!children.is_empty()`) or tree depth, eliminating the need for a separate type.
3. **`learn` vs. `task` — Kept Distinct (Explicit Justification)**:
   - *Justification*: `learn` has distinct, load-bearing algorithmic behaviour in the graph engine: it is explicitly excluded from `ready_tasks()` (`CLAIMABLE_TYPES = ["task"]`). It represents observational inquiry rather than an executable deliverable.
4. **`pr` vs. `task` — Kept Distinct (Explicit Justification)**:
   - *Justification*: `pr` nodes represent external GitHub pull requests with dedicated lifecycle sync semantics (branch tracking, merge reconciliation, external review gates).
5. **Reference Types (`note`, `memory`, `contact`, `document`, `reference`, `review`, `case`, `spec`, `knowledge`) — Kept Distinct (Explicit Justification)**:
   - *Justification*: These types do not differ merely by empty optional fields. They represent distinct domain ontologies, semantic indexing schemas, and external entity bindings across the PKB.
   - *Scope of `memory`*: Holds agent/system memories and episodic observations. `memory` does **not** admit decisions or constraints that are rules: behavioural rules, operational constraints, and standing doctrine about agent or PKB behaviour live in specs, agent definitions, or axioms (`specs/pkb-rules.md` §1.4), never in `memory` or `note` documents.
6. **Structural Types (`index`, `daily`, `session-log`, `audit-report`) — Kept Distinct (Explicit Justification)**:
   - *Justification*: These represent infrastructure files with dedicated maintenance lifecycles and automated rollups (e.g. daily note loggers, audit tooling).

### The `classification` field

Optional frontmatter field for content classification of work items. Free-form string, but common values:

- `bug` — defect to fix
- `feature` — new functionality
- `action` — single work session
- `milestone` — checkpoint
- `spike` — time-boxed exploration
- `decision` — requires a choice
- `review` — review task (distinct from `type: review` which is review _notes_)

This field is for display and filtering only. It has no effect on graph behaviour.

### The `contributes_to` edge

Optional frontmatter field on **task** and **learn** nodes (or consolidated `links:` list per `specs/pkb-flow-engine.md` §3.1 R4). Each entry is an **edge object** declaring the contribution quantum ("how much") and epistemic probability ("how likely") with which this work advances a target.

```yaml
---
type: task
contributes_to:
  - to: targ_abc123
    quantum: most
    probability: expected
    justification: "contractual obligation to mark by 28 Apr"

  # Direct float variant (or unified links list entry):
  - to: targ_xyz789
    quantum: 0.6
    probability: 0.85
    justification: "direct technical dependency"
---
```

**Canonical fields**:
- `to` / `target`: Target node ID.
- `quantum`: Contribution quantum `0.0..=1.0` or a verbal anchor from `specs/flow-rule.md` §5.4 (`all`, `most`, `a good part`, `some`, `a little`, `none`). Omitted quantum defaults to the label's default (`serves`: `0.0`).
- `probability`: Epistemic probability `0.0..=1.0` or a verbal anchor from `specs/flow-rule.md` §5.5 (`certain`, `probable`, `expected`, `fifty-fifty`, `uncertain`, `improbable`, `impossible`). Omitted probability defaults to `1.00`.
- `justification` / `why`: Rationale sentence.
- `set_by`: Provenance marker (`nic` | `agent-proposed` | `migrated` | `unattributed`; defaults to `unattributed`). A link reads as `nic` only if set by Nic on the dashboard or committed by Nic in git (ruling 2026-11-02, Telegram msg 834, 837; `specs/pkb-flow-engine.md` R27). Omitted `set_by` reads as `unattributed`. Provenance only; links count in flow at stated quantum and probability regardless of provenance.

**Edge strength:**
Strength is the product of contribution quantum and probability:
$$\text{strength} = \text{quantum} \times \text{probability}$$

**Quantum scale (`specs/flow-rule.md` §5.4):**
The question asked is: *"If this were never done and everything else were, how much of the thing it points at would be lost?"*

| Word | Quantum | Meaning |
|------|---------|---------|
| all | 1.00 | It fails without this |
| most | 0.60 | Most of its value goes |
| a good part | 0.30 | A substantial part goes |
| some | 0.10 | A noticeable part goes |
| a little | 0.03 | It is slightly worse |
| none | 0.00 | Default (moves no worth) |
| *Direct Float* | `0.0..=1.0` | Explicit numeric quantum |

**Probability scale (`specs/flow-rule.md` §5.5):**
The probability is the chance the work delivers its stated quantum. Reuses the Renooij–Witteman words:

| Term | Anchor | Meaning |
|------|--------|---------|
| impossible | 0.00 | Cannot affect the target |
| improbable | 0.15 | Unlikely to deliver |
| uncertain | 0.25 | Might deliver |
| fifty-fifty | 0.50 | Moderate chance |
| expected | 0.75 | Likely to deliver |
| probable | 0.85 | Strongly likely to deliver |
| certain | 1.00 | Assured delivery (default) |
| *Direct Float* | `0.0..=1.0` | Explicit numeric probability |

### Edge Weight: Contribution Quantum and Probability Analysis

A key question settled in this specification is the parameterisation of `contributes_to` edges. Earlier drafts considered a single float `multiplier` ($x$) scaling a single weight.

**Verdict: Every link carries both contribution quantum and probability.** (Settled by Nic, tg 196; aligns with `specs/pkb-flow-engine.md` §3.1 R4 and `specs/flow-rule.md` §5.1).

The decision is grounded in four concrete reasons:

1. **Separation of Epistemic Uncertainty from Structural Magnitude**:
   A single multiplier or scalar conflates two fundamentally orthogonal questions that human elicitation answers separately:
   - "How much of the target's value is lost if this work is omitted?" (contribution quantum $q \in [0.0, 1.0]$)
   - "How likely is it that the work delivers that contribution?" (epistemic probability $p \in [0.0, 1.0]$)
   While edge strength in the flow calculation evaluates as the product $\text{strength} = q \times p$ (`flow-rule.md` §5.1), eliciting them as separate parameters avoids ambiguity and matches cognitive judgment.
2. **Alignment with Flow Engine and Graph Architecture**:
   `specs/pkb-flow-engine.md` §3.1 R4 and `specs/flow-rule.md` §5 establish the unified edge model where every link carries both `quantum` and `probability`. The taxonomy spec conforms to this engine definition.
3. **Clean Elicitation via Distinct Verbal Ladders**:
   Separating the terms allows each to draw from its own validated verbal anchor scale:
   - Quantum uses the 5-point proportion scale (`all` 1.0, `most` 0.60, `a good part` 0.30, `some` 0.10, `a little` 0.03, `none` 0.00; `flow-rule.md` §5.4).
   - Probability uses the Renooij–Witteman 7-point uncertainty scale (`certain` 1.00, `probable` 0.85, `expected` 0.75, `fifty-fifty` 0.50, `uncertain` 0.25, `improbable` 0.15, `impossible` 0.00; `flow-rule.md` §5.5).
4. **Retirement of the Float Multiplier**:
   The ad-hoc float multiplier ($x$) is deprecated and retired (`specs/flow-rule.md` line 611; `specs/graph-lint.md` line 237). Legacy edges specifying `multiplier` / `x` are mapped during migration to the `serves` quantum (`specs/pkb-flow-engine.md` R7), with edge parameters standardizing on explicit `quantum` and `probability`.

```
Epics/tasks link to targets via contributes_to: [id1, id2] frontmatter field
```

### Canonical Constant: `ACTIONABLE_TYPES`

All layers use the shared constants from `src/graph.rs`:

```rust
pub const VALID_NODE_TYPES: &[&str] = &[
    "index", "knowledge", "work", "contact", "task", "target", "log",
];
pub const ACTIONABLE_TYPES: &[&str] = &["task"];
pub const CLAIMABLE_TYPES: &[&str] = &["task"];
pub const STRATEGIC_TARGET_TYPES: &[&str] = &["target"];
```

### `all_tasks()` must filter by type

Currently:

```rust
pub fn all_tasks(&self) -> Vec<&GraphNode> {
    self.nodes.values()
        .filter(|n| n.task_id.is_some())  // Too broad — includes notes, contacts
        .collect();
```

After:

```rust
pub fn all_tasks(&self) -> Vec<&GraphNode> {
    self.nodes.values()
        .filter(|n| {
            n.task_id.is_some()
                && n.node_type.as_deref()
                    .map(|t| ACTIONABLE_TYPES.contains(&t))
                    .unwrap_or(false)  // Untyped nodes with task_id: exclude for safety; migrate via Phase 2
        })
        .collect();
```

## Migration

### Phase 1: Code changes (mem repo)

1. Update `ACTIONABLE_TYPES` to the 3-type list: `epic, task, learn`
2. Fix `task_search` to use `ACTIONABLE_TYPES.contains()` instead of hardcoded filter
3. Fix `all_tasks()` to filter by `ACTIONABLE_TYPES`
4. Fix `is_treemap_type()` to use `ACTIONABLE_TYPES`
5. Update Python `TaskType` enum to match
6. Add `classification` field to `GraphNode` struct (optional string, read from frontmatter)
7. Add `goals` field to `GraphNode` struct (optional `Vec<String>`, read from frontmatter)

### Phase 2: Data migration (PKB)

Reclassify existing non-canonical types to `type: task` + `classification`:

| Current            | Count | Migration                                                                                          |
| ------------------ | ----- | -------------------------------------------------------------------------------------------------- |
| `type: bug`        | 127   | → `type: task, classification: bug`                                                                |
| `type: feature`    | 52    | → `type: task, classification: feature`                                                            |
| `type: action`     | 45    | → `type: task, classification: action`                                                             |
| `type: subproject` | ~0    | → `type: epic` (sub-epic with epic parent)                                                         |
| `type: milestone`  | ~0    | → `type: epic, classification: milestone`                                                          |
| `type: project`    | ~30   | → `type: epic` (root-level by default; per-node review per [[areas-not-projects]] migration heuristic) |

This can be done via `pkb lint --fix` after updating the linter's type alias resolution.

### Phase 3: Linter enforcement

Add lint rule: if `type` is not in `VALID_NODE_TYPES` (the reduced canonical set), emit error.

Update `resolve_type_alias` to handle the retired actionable types:

```rust
fn resolve_type_alias(t: &str) -> (&'static str, Option<&'static str>) {
    // Returns (canonical_type, optional_classification)
    match t {
        "bug" => ("task", Some("bug")),
        "feature" => ("task", Some("feature")),
        "action" => ("task", Some("action")),
        "subproject" => ("epic", None),
        "milestone" => ("epic", Some("milestone")),
        "project" => ("epic", None),    // 2026-05-10: project no longer a node type
        "goal" => ("goal", None),
        "target" => ("target", None),
        // ... existing reference aliases unchanged
    }
}
```

## User Expectations

### Work Item Management

- **Unified Visibility**: Users expect `task_search` and `list_tasks` to return ALL work items, including bugs, features, and learning tracks, without needing to guess which specific type a work item was filed under.
- **Clean Task Lists**: Users expect task management tools to show only work to be done, never cluttering results with research notes, meeting transcripts, or contact information.
- **Hierarchical Clarity**: With Action/Bug/Feature absorbed into Task and Project removed from the tree, the canonical structure is `EPIC → EPIC|TASK → …`. Targets sit alongside the tree and connect via `contributes_to` metadata. `classification` (e.g., `action`) provides the granularity for session-sized work.

### Knowledge Organization

- **Canonical Consistency**: Users expect the system to automatically suggest or fix non-canonical types (e.g., `insight` -> `note`) to keep the knowledge base organized and searchable.
- **Clear Boundaries**: Users expect a sharp distinction between _reference_ material (knowledge artifacts) and _actionable_ material (work to be done), ensuring that a research note never accidentally appears as a blocked task.

### Implementation Status (Audit Assessment)

- **What Works**: Basic hierarchical task graph and searching for the core `task` and `epic` types. The foundational infrastructure for `ACTIONABLE_TYPES` exists in the Rust layer. (Pre-2026-05-10 the set included `project`.)
- **Missing**:
  - **Cross-Layer Sync**: Python `TaskType` and Rust `ACTIONABLE_TYPES` are out of sync; the Python side still maintains retired types as top-level enums.
  - **Visibility Gaps**: Many work items (`bug`, `feature`, `action`) are currently invisible to search or buried in noise because they aren't yet unified under the `ACTIONABLE_TYPES` constant in all search/list operations.
  - **Metadata Standardization**: The `classification` field is not yet universally parsed or displayed across the dashboard, TUI, and CLI.
- **Aspirational**: Full automated migration of existing data using `pkb lint --fix` and a unified single-source-of-truth for types across the entire Rust/Python stack.

## Acceptance criteria

1. `task_search("anything")` returns results with type `epic`, `task`, `learn` (and legacy `bug`, `feature`, `action` resolved via aliases) — not just the historical `task|project|goal` set
2. `list_tasks()` does NOT return notes, contacts, or knowledge entries
3. All five layers use the same `ACTIONABLE_TYPES` constant (no hardcoded filters)
4. Existing `type: bug` files still work correctly (either via migration or alias resolution at query time)
5. `ready_tasks()` still excludes `learn` type
6. TUI task tree and treemap show all actionable types
7. No regressions in existing tests

## Risks

- **Data migration blast radius**: 224 files changed (bug + feature + action). Mitigated by: linter `--fix` with dry-run, git diff review before commit.
- **Downstream consumers**: Dashboard, TUI, and CLI may filter on specific type strings. Mitigated by: Phase 1 code changes use the constant, not string literals.
- **Semantic loss**: If `type: bug` becomes `type: task`, agents lose the ability to filter by type alone. Mitigated by: `classification` field preserves the distinction; `list_tasks` could gain a `classification` filter parameter.

## Out of scope

- Reclassifying the 55 `knowledge` items (they may be correctly typed)
- Reclassifying the 52 `review` items (need human judgment: are they review tasks or review notes?)
- Adding `classification` as a filter parameter to MCP tools (nice-to-have, separate PR)
