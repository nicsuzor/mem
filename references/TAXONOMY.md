---
name: taxonomy
title: Taxonomy — Canonical Definitions
type: reference
category: framework
description: Status values and transitions, edge semantics, and the workflow-template pattern
permalink: taxonomy
tags: [framework, taxonomy, reference]
---

# Taxonomy

This file is the home for **status values and transitions**, **edge semantics and cycle policy**, and the **workflow-template pattern**. `src/graph.rs` embeds it at build time, and a test checks the status table below against `VALID_STATUSES`, so keep that table's heading and shape.

Other facts live elsewhere:

- Node types, aliases, `classification`, size limits: `specs/pkb-type-taxonomy.md`.
- Edge labels, quantum and probability scales: `specs/flow-rule.md` §4.
- Ordering, the ready/blocked predicate, and the computed fields `scope`, `uncertainty`, `leaf`: `specs/ranking.md`.
- Release and `settling` behaviour: `specs/pkb-server-spec.md`.

## Every node is one object

A "project" and a "task" are the same data structure with the same fields. Words like "container" and "leaf" describe a node's place in the tree (has children or not), not a separate type. `project` is a routing slug, not a type.

---

## Edge Semantics and Cycle Policy

The graph is directed. It need not be acyclic: cycles are fine for some edge types and a defect for others.

| Edge type       | Semantics                                      | Cycles       | Example                                                     |
| --------------- | ---------------------------------------------- | ------------ | ----------------------------------------------------------- |
| `Parent`        | Containment: B is part of A                    | Nonsensical  | Self-containment is undefined — never valid                 |
| `DependsOn`     | Hard blocker: B cannot start until A completes | Pathological | A blocks B blocks A — the decomposition is wrong, must fix  |
| `SoftDependsOn` | Enabling: A makes B easier or better           | Healthy      | Writing clarifies methodology, methodology improves writing |
| `Link`          | Reference: A mentions B                        | Irrelevant   | Cross-references carry no ordering                          |
| `Supersedes`    | Replacement: A replaces B                      | Pathological | Mutual replacement is undefined — never valid               |

**Hard cycles** (`DependsOn` and `Parent` edges) are found with Tarjan's strongly connected components. A component with more than one node, or a node with a self-edge, is surfaced as an error for a human to resolve: the work cannot be ordered. **Soft cycles** (`SoftDependsOn`) are counted and reported but are not errors, because mutual reinforcement is normal.

The tree is a spanning tree of the dependency graph: it keeps containment and drops cross-cutting dependencies. Tools should show full dependency chains ("blocked by X, which is blocked by Y"), not just the nearest blocker.

---

## Status Values and Transitions

| Status | Meaning | Who May Set It |
| :--- | :--- | :--- |
| `inbox` | Untriaged intake capture; default initial state with unknown priority, scoping, and readiness. | PKB engine default on task creation (`create_task` / `/q`), or `/reconcile` (demoting stalled/invalidated tasks). |
| `ready` | Decomposed leaf task with all hard blockers (`depends_on`) resolved, ready for reification and dispatch. | PKB engine (computed graduation when leaf + no unmet blockers + AC), or human/planner at creation. |
| `queued` | Explicitly promoted and reified dispatch gate; bound to executor and workflow, awaiting immediate worker execution. | User (by requesting work or promoting via dispatch queue), or the workflow composer during reification when binding a node next to run. Automated workers never set `queued` on un-asked work. |
| `in_progress` | Actively claimed and being executed in an active human or agent session. | Executing worker or agent via `pkb_claim_task` (or `update_task(status="in_progress")`). |
| `settling` | Asynchronous release verification in flight (`release_task` verification); deliverable submitted and awaiting verifier verdict. | Server lifecycle transition when release verification starts; locked against concurrent status changes until settled to `done` or reverted to `in_progress`. |
| `done` | Cleanly completed deliverable meeting all acceptance criteria with verifiable evidence (for a worker task: PR filed; for a task that tracks a PR landing: PR merged). | Executing worker on PR open / deliverable completion via `pkb_release_task` (`/dump`), or `/reconcile` on observed PR merge. |
| `partial` | Legitimately stopped at a scope seam, missing tool, external blocker, or context boundary before all ACs were met. | Executing worker via `pkb_release_task` (`/dump`), with required non-empty `reason` documenting unfinished items. |
| `failed` | Terminal failure or check failure (e.g. QA check or review lens rejected deliverable) that cannot be completed in this task. | Executing worker or QA/verifier via `pkb_release_task` (`/dump`), with required non-empty `reason` documenting failure evidence and root cause. |
| `cancelled` | Explicitly dropped, withdrawn, or superseded; will not be done. | User, or supervisor / `/reconcile` on verified obsolescence / user instruction ("drop X"), with required non-empty `reason`. |
| `review` | Manual human hold applied directly by the user for inspection, sign-off, or approval. | User only (`assignee: user`). Automated agents and workers are strictly prohibited from setting or releasing `review`. |
| `paused` | Intentionally suspended mid-flight with explicit intent to resume later. | User or interactive supervisor during session hold or interruption. |
| `someday` | Parked aspirational idea or backlog item; differs from `inbox` by explicit intentional deferral. | User or planner (`/strategize`). |
| `archived` | Non-actionable historical record or retired knowledge document retained in place, hidden from default search and hydration. | Knowledge base custodian or `/reconcile` under the archive-vs-delete test. (Not used for active task workflows). |

### Computed and Deprecated States (Not Stored Task Statuses)

- **`blocked`**: a computed condition (`is_blocked: true`), never stored. It means a `depends_on` edge points at an incomplete task.
- **`merge_ready`**: an invalid legacy token. Release-as-done replaced it.

### `done`: worker deliverable versus PR merge

- A **worker implementation task** is delivered when the pull request is open, local tests pass, and `pr_url` and the branch are recorded on the task. The worker releases it `done` at that point, which unblocks downstream QA and review tasks without waiting for a human merge.
- A **task that tracks a PR landing** is delivered by the merged commit. `/reconcile` moves it to `done` when it sees the merge. It never moves an open-PR worker task to `review`.

### Rules

- **Default is `inbox`.** Every new node starts there, however it was created.
- **`ready` is computed.** An `inbox` leaf with acceptance criteria and no unmet `depends_on` counts as ready (`is_ready_status` in `src/graph_store.rs`; the predicate is in `specs/ranking.md`). `ready` says the work is understood and unblocked, not that an agent should take it now.
- **`queued` is a human gate.** Agents pull only from `queued`, so the user decides what agents work on next. A direct user request is that promotion: the task made for it (for example by `/q` or `/dispatch`) may be written straight to `queued`. Agents must not write `queued` on work the user did not ask for; tasks an agent originates stay at `inbox` or `ready` until the user promotes them.
- **Completion propagates.** When a node completes, the nodes that depend on it are re-evaluated.

### "Complete" versus "successful"

"Complete" means no longer actionable and not waiting on anything. It does not mean successful. A `cancelled` task is complete: a dependent is not blocked by it, and no readiness, ranking, flow or listing path counts it as pending or failed.

### Terminal versus active

The code defines these in `src/graph.rs`:

- **Terminal** (`COMPLETED_STATUSES`): `done`, `cancelled`, `failed`, `archived`.
- **Active** (`ACTIVE_STATUSES`): everything else, including `someday` and `partial`. Neither is terminal, so both stay in the open working set that dashboards count.
- **Ready** is narrower: leaf tasks with no unmet dependencies (`specs/ranking.md`). Tasks `in_progress` or in `review` are active but not ready.

---

## Workflow `template` pattern (`type: work, genre: template`)

A workflow template (`type: work, genre: template`, or legacy `type: template`) holds the canonical body and metadata for a recurring workflow (daily standup, retrospective, issue sweep, etc.). Templates are **never** directly worked or completed — they are instantiated.

**To create an instance**: call `claim_task(id="<template-id>")`. The server creates a datestamped copy named `<slug>-<YYYYMMDD>-<HHMMSS>-<host>.md` and returns it as a normal `type: task`. The instance inherits the template body, tags, priority, project, and parent; it gets its own `id`, `status: inbox`, and a `template_id` back-reference.

**Placement**: a template is filed as `<snake_case id>.md` (id only, no title) in `workflows/`, or in `<project>/workflows/` when it has a `project`. `create` and `convert_document` route `type: work, genre: template` there by default.

The template stays untouched; each instance is worked and released normally, and the template's `parent` collects the instances as children. The template's `id` should be a short, stable slug (for example `daily`).

---

## The Orchestration Layer

Separate from the task hierarchy, the orchestration layer describes how work is executed:

```
WORKFLOW (composable step arrangement for achieving an objective)
  └─ STEP (one unit of work within a workflow)
      └─ SKILL (fungible instructions for HOW to execute a step)
          └─ PROCEDURE (skill-internal instructions, not fungible)
```

Workflows define WHAT to do and in WHAT order. Skills define HOW to do a single step. Skills are fungible — you can swap one for another that does the same thing. Procedures are skill-internal details that only make sense within that skill.

### Workflow

A **composable arrangement of steps** that describes how to achieve an objective. Answers "WHAT do we do and in WHAT order?" — not "HOW do we do each step."

By defining required steps (including verification), workflows ensure that work is good enough regardless of which agent performs it.

**Anti-pattern**: A workflow that contains detailed HOW-TO instructions. That's a skill.

**Anti-pattern**: A workflow embedded inside a skill file. A skill never contains a workflow.

### Step

One unit within a workflow. Has a clear purpose, an expected output, and may specify which skill is needed to execute it.

### Skill

Instructions to an individual agent about **HOW to achieve a workflow step**. Domain expertise packaged as a document: what tools to use, what quality criteria to meet, what patterns to follow.

**Skills are fungible.** A workflow step like "check my email" can be satisfied by any email skill (Outlook, Gmail, etc.).

### Procedure

A **skill-internal instruction** describing HOW a specific skill accomplishes a task. Tightly coupled to its skill — meaningless outside of it.

**Location**: `skills/{name}/procedures/*.md`

**Test**: Could a different skill achieve the same outcome by following these instructions? If yes → workflow. If no → procedure.

---
