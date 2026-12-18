---
name: taxonomy
title: Taxonomy — Canonical Definitions
type: reference
category: framework
description: Single source of truth for all framework concepts and their relationships
permalink: taxonomy
tags: [framework, taxonomy, canonical, reference]
---

# Taxonomy: Canonical Definitions

This document is the **single authoritative source** for all framework concepts. Every other document in the framework MUST use these terms consistently. When in doubt, this document wins.

---

## Core Principle: All Nodes Are One Object

Every node in the PKB is the same fundamental data structure. There is no structural difference between a "project" and a "task" at the data level — both are graph nodes with the same fields and computed properties.

**Labels** ("epic", "leaf task", etc.) are **views on computed property ranges**, not separate structural node types (`type: task` covers both containers and leaves, while `project` is an operational routing slug). A node is called an "epic" when its scope and uncertainty fall in the container range — not because it happens to live at depth 3.

This matters because work decomposition is self-similar: decomposing a project looks exactly like decomposing a task. The stopping condition is residual uncertainty, which is a property of the node, not a function of its depth.

---

## The Compression Model

The task graph has intrinsic complexity — the full specification of all work, dependencies, and context. The hierarchy's job is to **compress** this into something that fits through the bottleneck of human working memory.

A flat todo list is a fixed-rate code: it treats every item as having the same complexity. The hierarchy is a **variable-rate code** that allocates more structure to high-complexity work and less to simple work.

Each level resolves a different kind of uncertainty:

| Level   | Uncertainty resolved         | Remaining uncertainty          |
| ------- | ---------------------------- | ------------------------------ |
| Target  | What success looks like      | Which bodies of work to pursue |
| Task    | What to execute / decompose  | Ready to act or sub-decompose  |

**Compression principle**: Each level must be self-contained. Understanding a node should not require holding its grandparent's context in working memory. If it does, the decomposition has failed — information is leaking across compression boundaries.

---

## Core Computed Properties

Every node carries core computed properties that drive both label assignment and tooling:

### scope

**What it measures**: Subtree size — the total count of descendants.

**How computed**: Recursive count of all children, grandchildren, etc., via Parent edges (with a cycle guard for invalid Parent cycles).

**What it tells you**: How much work lives under this node. High scope = strategic container. Low scope = leaf-level work.

### uncertainty

**What it measures**: Residual ambiguity — how much is still unknown about what exactly needs to be done. Range: `0.0` (fully specified) to `1.0` (vague).

**How computed**: Composite signal from:

- `has_children`: having children *raises* uncertainty by a flat `+0.15` — an undecomposed node's scope is not yet resolved, so the parent of a subtree is treated as less specified than a leaf, not more. (Decomposition lowers the uncertainty of the resulting *leaves*; it does not lower the parent's.)
- `has_acceptance_criteria`: explicit success criteria reduce uncertainty
- `dep_resolution_ratio`: fraction of dependencies that are resolved
- `body_length`: fuller description signals more specified intent
- explicit confidence override: author can pin uncertainty directly

**What it tells you**: Whether a node is ready to act on. Low uncertainty = can execute. High uncertainty = needs more thinking or decomposition.

### depth and leaf

- **depth**: Distance from root (parent chain walk). Advisory — does not determine label.
- **leaf**: Boolean. True exactly when the node has no children (`node.leaf = node.children.is_empty()`). Uncertainty is **not** consulted and cannot be: `leaf` is assigned in `compute_inverses`, which runs before `compute_uncertainty`. A structural indicator of decomposition completeness — not sufficient for execution readiness (which also requires resolved DependsOn edges).

### Ranking

Ranking is not one of these properties. The flow engine ranks work by its figures `gain`, `loss_averted` and `decision_value`, computed from `links` and target `worth` (`specs/flow-rule.md`, `specs/pkb-flow-engine.md`); the display order is `display_cmp` (`specs/ranking.md`, "Display comparator"). `scope`, `uncertainty`, `depth` and `leaf` are diagnostics and display fields; none of them enters the flow computation or `display_cmp`.

---

## Labels as Property Ranges

These ranges map conventional labels to computed property values. They are **guidelines for navigation, not enforcement gates**. Tooling uses these to present a sensible default view; the properties drive actual scheduling.

| Label       | Scope | Uncertainty | Typical behaviour                                     |
| ----------- | ----- | ----------- | ----------------------------------------------------- |
| **target**  | varies| < 0.5       | Strategic destination/milestone (out-of-tree; subsumes former goal/capability) |
| **task**    | 0–20+ | < 0.5       | Actionable work container or discrete deliverable (subsumes former epic) |

A node with high scope and child tasks acts as a container; a leaf task is ready to act. The label is a human-facing shorthand; the properties are authoritative.

---

## Primary Node Types

The primary canonical node types in the PKB (`VALID_NODE_TYPES` in `src/graph.rs`), into which legacy frontmatter aliases normalize deterministically at load time:

| Type         | Description |
| ------------ | ----------- |
| **index**    | Bounded (`<= 8,000` B) map-of-content router traversed first by `locate()` |
| **knowledge**| Bounded (`<= 8,000` B) evergreen factual knowledge (absorbs legacy `note`, `memory`, `insight`, `observation`, `exploration`, `reference`, `article`, `reading-guide`, `talk`, `prototype`) |
| **work**     | Uncapped authored long-form documents (`manuscript`, `grant`, `review`, `case`, `spec`, `audit-report`, `paper`, `template` via optional `genre`); left out of automatic consolidation (`specs/pkb-type-taxonomy.md`) |
| **contact**  | Structured person/organisation records (`name`, `kind`, `email`, `org`, `role`, `phone`, `url`, `handle`, `orcid`) |
| **task**     | Actionable work item or container (`ACTIONABLE_TYPES = ["task"]`, `CLAIMABLE_TYPES = ["task"]`). Absorbs legacy `epic`, `pr`, `learn`, `bug`, `feature`, `action`, `subproject`, `milestone`, `project`. Accepts optional `parent` (root-level tasks permitted without parent) |
| **target**   | Strategic destination or milestone (`STRATEGIC_TARGET_TYPES = ["target"]`). Out of the work tree — never a parent, never parented. Subsumes `goal` and `capability`. Carries open-ended finite `worth` (`n.is_finite()`) |
| **log**      | Chronological append-only records (`daily`, `meeting`, `session-log`, `transcript`, `verbatim-log`, `archive` via optional `genre`). Only `log` supports public `append` |

> **Note on `project` and `epic`**: "Project" is an operational routing field (`project: <slug>`), not a node type. `epic` is collapsed into `task`. Actionable work items belong to `ACTIONABLE_TYPES` (`["task"]`).

The `classification` field carries additional semantic subtypes (bug, feature, spike, chore, etc.) without multiplying top-level types.

### `classification` (semantic subtype)

`classification` is an **optional secondary label** that records *what kind of work* a node is, orthogonally to its `type` (which records *where it sits in the compression hierarchy*). A node may carry both — e.g. a `type: task` with `classification: bug`.

| Value      | Meaning                                                                 |
| ---------- | ----------------------------------------------------------------------- |
| `bug`      | Corrective work — restore intended behaviour                            |
| `feature`  | New capability or user-facing addition                                  |
| `spike`    | Time-boxed investigation to resolve uncertainty; resolves by decomposing into follow-ups |
| `chore`    | Maintenance, dependency bumps, housekeeping — no behaviour change        |
| `refactor` | Internal restructuring with no behaviour change                          |
| `docs`     | Documentation-only work                                                  |

The list is **open** — projects may add domain-specific values. `classification` never changes a node's computed properties or its place in the hierarchy; it exists for filtering and reporting only. Ranking does not consume it. Keeping subtypes in a single field avoids multiplying top-level `type` values.

### Workflow `template` pattern (`type: work, genre: template`)

A workflow template (`type: work, genre: template`, or legacy `type: template`) holds the canonical body and metadata for a recurring workflow (daily standup, retrospective, issue sweep, etc.). Templates are **never** directly worked or completed — they are instantiated.

**To create an instance**: call `claim_task(id="<template-id>")`. The server creates a datestamped copy named `<slug>-<YYYYMMDD>-<HHMMSS>-<host>.md` and returns it as a normal `type: task`. The instance inherits the template body, tags, priority, project, and parent; it gets its own `id`, `status: inbox`, and a `template_id` back-reference.

**Key fields on workflow template nodes:**

| Field         | Description                                                                             |
| ------------- | --------------------------------------------------------------------------------------- |
| `id`          | Short human-readable slug (e.g. `daily`, `reflect`, `handover`)                        |
| `type`        | `work`                                                                                  |
| `genre`       | `template`                                                                              |
| `parent`      | The parent container all instances will be parented under                               |
| `project`     | Project identifier — inherited by each instance                                         |
| `template_id` | (On instances only) Back-reference to the template that spawned this instance           |

**Placement**: a template is filed as `<snake_case id>.md` (id only, no title) in `workflows/`, or in `<project>/workflows/` when it has a `project`. `create` and `convert_document` route `type: work, genre: template` there by default.

**Pattern for recurring workflows**:

1. Create a workflow template node with `type: work, genre: template` and a short, stable ID.
2. On each invocation, call `claim_task(id="<template-id>")` to get a fresh instance.
3. Work and release the instance normally; the template is untouched.
4. The parent node becomes a registry of all instances via its `children` edges.

## Targets and Work — Out-of-Tree Linking

See `specs/pkb-type-taxonomy.md` ("Targets and Work — Out-of-Tree Linking") for the authoritative definition. Summary: `target` is the out-of-tree strategic destination connected to work via `contributes_to` / `links` (subsuming legacy `goal` and `capability`); `task` is the actionable work primitive (`ACTIONABLE_TYPES = ["task"]`, subsuming legacy `epic`, `learn`, `pr`, `bug`, `feature`, `action`). Severity lives only on targets (`type: target`).

---

## Edge Semantics and Cycle Policy

The graph is **directed but not required to be acyclic**. Cycles are a feature for some edge types and a pathology for others.

| Edge type       | Semantics                                      | Cycles       | Example                                                     |
| --------------- | ---------------------------------------------- | ------------ | ----------------------------------------------------------- |
| `Parent`        | Containment: B is part of A                    | Nonsensical  | Self-containment is undefined — never valid                 |
| `DependsOn`     | Hard blocker: B cannot start until A completes | Pathological | A blocks B blocks A — decomposition failure, must fix       |
| `SoftDependsOn` | Enabling: A makes B easier or better           | Healthy      | Writing clarifies methodology, methodology improves writing |
| `Link`          | Reference: A mentions B                        | Irrelevant   | Cross-references carry no ordering — always fine            |
| `Supersedes`    | Replacement: A replaces B                      | Pathological | Mutual replacement is undefined — never valid               |

### Cycle detection policy

**Hard cycles** (DependsOn + Parent edges): Detected via Tarjan's SCC. Any strongly connected component with more than one node, or any single-node SCC that has a self-edge, is a decomposition failure requiring human review. These are surfaced as errors.

**Soft cycles** (SoftDependsOn edges): Counted and reported but not flagged as errors. Mutual reinforcement is a normal property of academic work — writing clarifies thinking, thinking improves writing.

### Dependencies as mutual information

When two tasks have high mutual information — knowing A's state tells you about B's state — they belong in the same container (epic). When tasks are independent, they can live in different containers.

The tree hierarchy is a **spanning tree** of the underlying dependency graph. It captures containment but drops cross-cutting dependency edges. Tooling must surface full dependency chains ("blocked by X, which is blocked by Y"), not just immediate blockers.

---

## Status Values and Transitions

| Status | Meaning | Who May Set It |
| :--- | :--- | :--- |
| `inbox` | Untriaged intake capture; default initial state with unknown priority, scoping, and readiness. | PKB engine default on task creation (`create_task` / `/q`), or `/reconcile` (demoting stalled/invalidated tasks). |
| `ready` | Decomposed leaf task with all hard blockers (`depends_on`) resolved, ready for reification and dispatch. | PKB engine (computed graduation when leaf + no unmet blockers + AC), or human/planner at creation. |
| `queued` | Explicitly promoted and reified dispatch gate; bound to executor and workflow, awaiting immediate worker execution. | User (by requesting work or promoting via dispatch queue), or the workflow composer during reification when binding a node next to run. Automated workers never set `queued` on un-asked work. |
| `in_progress` | Actively claimed and being executed in an active human or agent session. | Executing worker or agent via `pkb_claim_task` (or `update_task(status="in_progress")`). |
| `settling` | Asynchronous release verification in flight (`release_task` verification); deliverable submitted and awaiting verifier verdict. | Server lifecycle transition when release verification starts; locked against concurrent status changes until settled to `done` or reverted to `in_progress`. |
| `done` | Cleanly completed deliverable meeting all acceptance criteria with verifiable evidence (at worker level: PR filed; at epic/PR-tracking level: PR merged). | Executing worker on PR open / deliverable completion via `pkb_release_task` (`/dump`), or `/reconcile` on observed PR merge. |
| `partial` | Legitimately stopped at a scope seam, missing tool, external blocker, or context boundary before all ACs were met. | Executing worker via `pkb_release_task` (`/dump`), with required non-empty `reason` documenting unfinished items. |
| `failed` | Terminal failure or check failure (e.g. QA check or review lens rejected deliverable) that cannot be completed in this task. | Executing worker or QA/verifier via `pkb_release_task` (`/dump`), with required non-empty `reason` documenting failure evidence and root cause. |
| `cancelled` | Explicitly dropped, withdrawn, or superseded; will not be done. | User, or supervisor / `/reconcile` on verified obsolescence / user instruction ("drop X"), with required non-empty `reason`. |
| `review` | Manual human hold applied directly by the user for inspection, sign-off, or approval. | User only (`assignee: user`). Automated agents and workers are strictly prohibited from setting or releasing `review`. |
| `paused` | Intentionally suspended mid-flight with explicit intent to resume later. | User or interactive supervisor during session hold or interruption. |
| `someday` | Parked aspirational idea or backlog item; differs from `inbox` by explicit intentional deferral. | User or planner (`/strategize`). |
| `archived` | Non-actionable historical record or retired knowledge document retained in place, hidden from default search and hydration. | Knowledge base custodian or `/reconcile` under the archive-vs-delete test. (Not used for active task workflows). |

### Computed and Deprecated States (Not Stored Task Statuses)

- **`blocked`**: A computed graph condition (`is_blocked: true`), never a stored status. Expressed exclusively via `depends_on` edge to an uncompleted prerequisite task.
- **`merge_ready`**: Deprecated/invalid legacy token, not in use. Replaced by the release-as-done lifecycle.

### Disambiguating `done` Semantics: Worker Deliverable vs Reconcile PR Merge

To permanently prevent ambiguity where a PR is open without merge and agents might question whether status should be `done` or `review`:
1. **Worker Implementation Tasks**: The worker's deliverable is the opening of the pull request, local test passing, and recording `pr_url` and branch on the task record. Under `task-contract.md`, the worker releases `done` upon PR creation. This immediately satisfies `needs` dependencies on the graph, unblocking downstream QA and review tasks to run autonomously without waiting for human merge.
2. **PR-Tracking Tasks and Parent Epics**: Where a task or epic represents the landing of the PR into the target base branch, the deliverable is the merged commit. `/reconcile` monitors open PRs and transitions the tracking task or parent epic to `done` upon observing the merged PR on GitHub. Reconcile never reverts an open-PR worker task to `review`.

**Default is `inbox`**: Every new node starts as `inbox` regardless of how it was created.

**`ready` means decomposed**: A task graduates to `ready` once it has been decomposed into leaf tasks and all upstream `DependsOn` edges are resolved. Ready signals that the work is well-understood and unblocked — not that an agent should pick it up immediately.

**`queued` is a human gate**: The user promotes tasks from `ready` to `queued` to make them available for agent dispatch. A direct request from the user for a piece of work is that promotion: the task created for it (e.g. by a user-invoked `/q` or `/dispatch`) may be written straight to `queued`. Agents must not write `queued` on work the user did not ask for — tasks an agent originates stay at `inbox`/`ready` until the user promotes them. This preserves human control over what agents work on next. Agents pull only from `queued`.

**Propagation**: Completion of a node should trigger readiness re-evaluation of all nodes that depend on it. The system surfaces dependency chains so that cascading unblocks are visible.

### "Complete" vs. "Successful"

In `mem`, "complete" means no longer actionable and not waiting on anything, not "successful". Every tool and calculation treats a `cancelled` task as complete: a dependent is not blocked by it, and no readiness, ranking, flow or listing path counts it as failed or pending. Both `done` (completed with deliverable) and `cancelled` (withdrawn or abandoned) represent terminal, complete states that unblock downstream dependencies.

### Actionable vs. Ready

Framework reporting distinguishes between the **broad view** of all open work and the **narrow view** of what can be started right now:

- **Actionable**: Any task that is not in a terminal state (`done`, `cancelled`, `failed`, `someday`). This encompasses the entire working set: `inbox`, `ready`, `queued`, `in_progress`, `settling`, `review`, and `paused`. Most high-level dashboards (like the `/daily` note) report actionable counts.
- **Ready**: A subset of actionable work. Strictly limited to leaf tasks that are fully decomposed and have zero unmet dependencies. Tasks in `in_progress` or `review` are actionable but are **not** ready (as they are already claimed or awaiting feedback). Execution-oriented views (like `pkb tasks ready`) focus on this narrow subset.

---

## The Orchestration Layer

Separate from the task hierarchy, the orchestration layer describes how work is executed:

```
WORKFLOW (composable step arrangement for achieving an epic)
  └─ STEP (one unit of work within a workflow)
      └─ SKILL (fungible instructions for HOW to execute a step)
          └─ PROCEDURE (skill-internal instructions, not fungible)
```

Workflows define WHAT to do and in WHAT order. Skills define HOW to do a single step. Skills are fungible — you can swap one for another that does the same thing. Procedures are skill-internal details that only make sense within that skill.

### Workflow

A **composable arrangement of steps** that describes how to achieve an epic. Answers "WHAT do we do and in WHAT order?" — not "HOW do we do each step."

Workflows are the Bazaar's quality guarantee. By defining required steps (including verification), workflows ensure that work is good enough regardless of which agent performs it.

**Anti-pattern**: A workflow that contains detailed HOW-TO instructions. That's a skill.

**Anti-pattern**: A workflow embedded inside a skill file. A skill never contains a workflow.

### Step

One unit within a workflow. Has a clear purpose, an expected output, and may specify which skill is needed to execute it.

### Skill

Instructions to an individual agent about **HOW to achieve a workflow step**. Domain expertise packaged as a document: what tools to use, what quality criteria to meet, what patterns to follow.

**Skills are fungible.** A workflow step like "check my email" can be satisfied by any email skill (Outlook, Gmail, etc.). This is what enables the Bazaar model.

### Procedure

A **skill-internal instruction** describing HOW a specific skill accomplishes a task. Tightly coupled to its skill — meaningless outside of it.

**Location**: `skills/{name}/procedures/*.md`

**Test**: Could a different skill achieve the same outcome by following these instructions? If yes → workflow. If no → procedure.

---

## Key Principles

### 1. Labels emerge from properties, not position

A node is an "epic" because its scope and uncertainty fall in the epic range, not because it lives at depth 3. Labels are navigation aids; properties drive scheduling and tooling.

### 2. Decompose until uncertainty is low enough to act

The stopping condition for decomposition is residual uncertainty, not depth. Stop when a node has clear acceptance criteria, resolved dependencies, and a body specific enough to execute in one session.

### 3. Hard dependency cycles are decomposition failures

If A blocks B and B blocks A, the decomposition is wrong. Restructure — either merge them, or identify a dependency direction. Soft dependency cycles (mutual reinforcement) are healthy and expected.

### 4. Ready means all blockers resolved

A task is ready when every one of its DependsOn edges points to a completed node (where "complete" means no longer actionable and not waiting on anything, including `done` and `cancelled`), it is not transitively downstream of anything blocked, it is a leaf, its status is `ready`/`queued` (or `inbox` with acceptance criteria), and its type is claimable. "Leaf" alone is not sufficient. Uncertainty is **not** part of the predicate — `classify_tasks` never consults it.

### 5. The hierarchy provides context

Each level answers "why?" in terms of its parent. A task's purpose is explained by its epic or parent container; work traces to milestones/targets and strategic goals via `contributes_to`. If you can't trace this chain, something is misplaced.

### 6. Workflows orchestrate; skills execute; skills are fungible

Workflows define WHAT steps to take and in WHAT order. Skills define HOW to execute a step. A skill NEVER contains a workflow — it may contain procedures (skill-internal HOW-TO), but not orchestration. This separation is what makes the Bazaar model work.

---

## Quick Reference

### Is this a...?

| Question                                                              | Answer                                   |
| --------------------------------------------------------------------- | ---------------------------------------- |
| Strategic outcome or measurable milestone (`worth`, `severity`)?      | **Target** (`type: target`)              |
| Actionable container (`scope` 3–20) or single-session deliverable?    | **Task** (`type: task`)                  |
| Bounded evergreen factual reference note (`<= 8,000` B)?              | **Knowledge** (`type: knowledge`)        |
| Bounded map-of-content navigation router (`<= 8,000` B)?              | **Index** (`type: index`)                |
| Long-form authored artifact (paper, spec, grant, manuscript, review)? | **Work** (`type: work`)                  |
| Person or organisation directory record?                              | **Contact** (`type: contact`)            |
| Chronological append-only daily/meeting/session record?               | **Log** (`type: log`)                    |
| Recurring workflow template (`genre: template`)?                      | **Work** (`type: work, genre: template`) |
| Instructions for HOW to do one step?                                  | **Skill** (plugin instruction asset)     |

### Status lifecycle

```
inbox → ready → queued → in_progress → done
                                     ↘ partial
                                     ↘ failed
                                     ↘ cancelled
```

- `inbox` is the default for all new nodes
- `ready` is set automatically when decomposition is complete and dependencies are resolved
- `queued` is set **by the user** — by hand, or by directly requesting the work — the human gate before agent dispatch; agents never write `queued` on unrequested work
- Agents pull only from `queued`

### Edge type guide

| Relationship                     | Use             |
| -------------------------------- | --------------- |
| B is part of A (containment)     | `Parent`        |
| B cannot start until A completes | `DependsOn`     |
| A makes B easier/better          | `SoftDependsOn` |
| A mentions or references B       | `Link`          |
| A replaces B                     | `Supersedes`    |

---

## Document Authority

This document supersedes any conflicting definitions in other framework files. If another document defines these terms differently, that document should be updated to reference this one.

**Referenced by**: framework skill definitions and PKB workflow documentation

**Supersedes**: Fixed-depth waterfall definitions (Goal→Project→Epic→Task as structural types at fixed depths).
