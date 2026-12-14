---
id: work-management
title: "Work Management: Tasks MCP"
type: spec
status: ready
tier: data
depends_on: []
tags: [spec, tasks, mcp, data]
---

# Work Management: Tasks MCP

## Giving Effect

- PKB MCP server (Rust, `nicsuzor/mem`) implementing task CRUD and graph operations
- `create_task` - Create task or target
- `claim_task` - Claim a task (`in_progress`) or instantiate a workflow template
- `update_task` - Update non-terminal task fields (tags, assignee, body, intent)
- `release_task` - Release task to terminal/handoff status with required summary
- `list_tasks` - List tasks with filters
- Work claim and session-handover workflows invoking those MCP tools

Tasks MCP is the primary work management system for multi-session tracking, dependencies, and strategic work.

```mermaid
flowchart LR
    subgraph CREATE["Create Work"]
        C1[create_task]
        C2[list_tasks]
    end

    subgraph CLAIM["Claim"]
        E1["claim_task(id)"]
    end

    subgraph EXECUTE["Execute"]
        E2[Work on task]
    end

    subgraph RELEASE["Release"]
        R1["release_task(done)"]
        R2["release_task(partial)"]
        R3["release_task(failed)"]
    end

    C1 --> C2 --> E1 --> E2
    E2 --> R1
    E2 --> R2
    E2 --> R3

    style CREATE fill:#e3f2fd
    style CLAIM fill:#e8f5e9
    style EXECUTE fill:#e8f5e9
    style RELEASE fill:#fff3e0
```

**When to use Tasks MCP**:

- Multi-session work (spans multiple conversations)
- Work with dependencies (blocked by / blocks)
- Strategic planning and tracking
- Discoverable by future sessions

## Core Functions

| Function                              | Purpose                                                              |
| ------------------------------------- | -------------------------------------------------------------------- |
| `create_task(title, ...)`             | Create new task or target                                            |
| `claim_task(id, ...)`                 | Claim task (`in_progress`) or instantiate workflow template          |
| `get_task(id)`                        | Get task details + relationship context                              |
| `update_task(id, ...)`                | Update non-terminal fields (tags, assignee, body, intent)            |
| `release_task(id?, status, summary, ...)` | Release task to terminal/handoff status with summary             |
| `list_tasks(status, ...)`             | List/filter tasks                                                    |
| `decompose_task(parent_id, subtasks)` | Break down task into subtasks                                        |

Retired/legacy compatibility shims (`complete_task`, `task_search`) remain callable via `tools/call` without appearing in `tools/list`.

## User Expectations

- **State Transparency**: Users can always see the exact, real-time status of all work. Canonical statuses are defined in `references/TAXONOMY.md` ("Status Values and Transitions").
- **Justification (The "Why")**: Every task can be anchored in the work hierarchy (`task` `parent` tree plus out-of-tree `contributes_to` links to `target` nodes). Users can trace why a task exists by examining its `parent` and `contributes_to` fields.
- **Actionable Visibility**: Users can query for actionable work and receive a prioritized list of unblocked leaf tasks that are ready for execution.
- **Multi-Session Continuity**: Work state is persisted in markdown files, allowing work started in one session to be safely paused and accurately resumed in another by any agent.
- **Ownership Clarity**: Every task has an explicit `assignee` (`user` for human, `bot` for agent), ensuring no ambiguity about who is responsible for the next step.
- **Dependency Awareness**: The system explicitly tracks blocking relationships. When a task is stalled, the user can identify exactly which dependency or human input is required to proceed.
- **Fail-Fast Diagnostics**: When an execution fails, the task must record a `diagnostic` message. Users expect to understand the reason for failure without manual log analysis.
- **Searchability & Indexing**: All tasks are indexed and searchable by title, tag, or project, ensuring that every work item remains discoverable and no context is lost over time.

## Task Lifecycle

### State Machine

Task statuses, valid transitions, and authority over who may set them are specified exclusively in `references/TAXONOMY.md` ("Status Values and Transitions").

**`inbox → ready` graduation** requires the task to have:

1. Concrete acceptance criteria (non-empty body with AC or checklist)
2. Explicit effort estimate OR explicit `complexity` field
3. No high-uncertainty blockers (blockers must be explicit `depends_on` links, not vague body text)
4. Either leaf (no children) OR decomposed into subtasks where all children are beyond `inbox`

Tasks created via `create_task` default to `inbox`. They graduate to `ready` automatically once decomposition and dependency resolution are complete. The human then promotes `ready → queued` to make them available for agent dispatch; a direct request from the human for the work counts as that promotion.

This gate exists to prevent agents from picking up half-baked tasks before they have been properly planned. See [[specs/orchestrator-boundary.md]] for context.

### Claiming Tasks

Use `claim_task` to claim:

```
claim_task(id="<task-id>", assignee="worker-1")
```

### Instantiating Templates (`claim_task`)

`claim_task` also creates a datestamped instance when called with a `type: work, genre: template` node ID, rather than mutating the template itself.

```
claim_task(id="<template-id>")
```

The instance is created with **`status: in_progress`** — template instances bypass the `inbox → ready` graduation gate because they are pre-planned work with known acceptance criteria encoded in the template.

**Fields inherited from the template:**

| Field           | Notes                                          |
| --------------- | ---------------------------------------------- |
| `title`         | Datestamped copy, e.g. `Daily Review 2026-05-31` |
| `tags`          | Copied verbatim                                |
| `priority`      | Copied if present; omitted when absent (no forced default) |
| `project`       | Copied if present                              |
| `parent`        | Copied if present                              |
| `consequence`   | Copied if present                              |
| `contributes_to`| Copied; edge targets resolved at instantiation |
| `depends_on`    | Copied; supports array or single-string format |
| `goal_type`     | Copied if present                              |
| `severity`      | Copied if present                              |
| `stakeholder`   | Copied if present                              |
| `assignee`      | Copied if present                              |

A `template_id` back-reference is written to the instance frontmatter. The tool returns the new instance via `get_task`.

### Releasing Tasks

Use `release_task` for all terminal/handoff transitions. Flat parameters — no nested objects:

```
release_task(id?, project?, status, summary, handback?, wait?, pr_url?, branch?, blocker?, reason?, issue_url?, release_summary?, body?, recursive?)
```

| Target Status | summary  | pr_url    | blocker   | reason    |
| ------------- | -------- | --------- | --------- | --------- |
| `done`        | REQUIRED | optional  | -         | -         |
| `review`      | REQUIRED | optional  | -         | REQUIRED  |
| `cancelled`   | REQUIRED | -         | -         | REQUIRED  |
| `partial`     | REQUIRED | optional  | -         | REQUIRED  |
| `failed`      | REQUIRED | -         | -         | REQUIRED  |

`release_task` appends a timestamped evidence block to the task body, sets `released_at` in frontmatter, clears `handled_at`/`handled_by` (and clears stale `reason`/`blocker` on `done`), records `pr_url`/`branch`/`issue_url`/`release_summary` if provided, and emits a `task.released` event (or `task.done` / `task.remanded` via two-phase `settling`, followed by any unblocked `task.ready` events) to the event feed.

**Release verification (`MEM_VERIFIER_URL`, `status: "done"`)**:

When `MEM_VERIFIER_URL` is configured and non-empty, `release_task` with `status: "done"` runs two-phase verification after local validation checks (unticked acceptance criteria items, open children unless `recursive=true`, task not already `settling`):

- **Phase 1 — Inline Argdown format gate (`src/argdown.rs`)**: Sub-millisecond technical check on non-empty `handback` (falling back to `summary`) before any webhook call or disk write. Malformed or unstructured prose fails with `INVALID_PARAMS` and structured `{ code, line, column, message, remediation, elapsed_us, http_status: 422, status: 422 }`.
- **Phase 2 — Webhook verification (`src/verifier.rs`)**: Posts `{ task_id, ask, acceptance, standard_of_proof, summary, artifacts, claims, provider_override }` (HTTP `POST`, timeout `MEM_VERIFIER_TIMEOUT_SECS` defaulting to `180s`; invalid/zero values warn and fall back to `180s`), where `ask` comes from `## Goal` / `## Ask` (falling back to title + body), `acceptance` comes from `## Acceptance` or `## Acceptance Criteria`, `standard_of_proof` comes from frontmatter (defaulting to `"operational"`), `claims` carries the Phase 1 Argdown block, and `artifacts` deduplicates non-empty `pr_url`, `branch`, and `issue_url` values from arguments and frontmatter.
- **Async `wait: false` (default) vs sync `wait: true`**: With `wait: false` (default), `release_task` atomically transitions the task under `with_path_lock` to server-managed `settling`, persists the `## Handback (settling)` block, spawns detached verification, and returns `{ ok: true, status: "settling", accepted: true, http_status: 202, ... }`. While `settling`, external mutations (`claim_task`, `release_task`, `complete_task`, `update_task`, `update_body`, `edit_body`, `upsert_section`, `delete`, `convert_document`, `batch_update`, `batch_archive`) are rejected, and manual writes of `status: "settling"` (`create_task`, `create`, `update_task`, `batch_update`, `convert_document`, `preserve_frontmatter=false` body writes) are prohibited. On `wait: true` (and `complete_task` / `update_task(status="done")`), verification runs synchronously before cascades or disk writes and emits `task.released`.
- **Response contract**: `{ verdict, verdict_id, findings, latency_ms }` (direct JSON object or JSON-RPC `result` envelope).
- **`PASS` / `AMENDED`**: requires a non-empty `verdict_id`. Stamps `verdict_id` immutably into task frontmatter (rejecting conflicting pre-existing values; `update_task`, `update_body`, and `edit_body` reject `verdict_id` modifications), persists non-empty `AMENDED` `findings` as `Verifier Amendments (AMENDED): ...` in the release block (both `wait=false` and `wait=true`), closes `recursive` descendants before emitting `task.done` (`wait=false`) or `task.released` (`wait=true`), and emits `task.ready` for newly unblocked dependents.
- **`REVISE` / `FAIL`**: rejects (`INVALID_PARAMS` on `wait=true` keeping task `in_progress` untouched) or remands (`wait=false`: reverts `settling -> in_progress`, records critique on `reason` and `## Verifier Critique`, leaves `verdict_id` unstamped, and emits `task.remanded`). Any cascade or disk persistence error during `wait=false` settlement likewise reverts parent `settling -> in_progress` and emits `task.remanded` rather than stranding the task in `settling`.
- **Fail-closed vs `MEM_VERIFIER_FAIL_OPEN`**: verifier transport, HTTP, or parse errors fail closed (`INTERNAL_ERROR` on `wait=true`, or remand `settling -> in_progress` + `task.remanded` on `wait=false`) unless `MEM_VERIFIER_FAIL_OPEN` is `"true"` (case-insensitive), which logs a warning and proceeds to `done` without stamping a `verdict_id`. `MEM_VERIFIER_FAIL_OPEN` never overrides an explicit `REVISE` or `FAIL` verdict.

**Hard errors**: missing summary, unknown status, manual `status: "settling"`, task already terminal (done/cancelled/failed) or `settling`, unticked acceptance items on `done`, missing `reason` on handback/failure statuses, Phase 1 Argdown format rejection (`422`), conflicting existing `verdict_id`, or verifier rejection/closed failure.

**Soft warnings**: context-specific fields missing (logged in response, tool still succeeds).

### Why `release_task` Instead of `update_task`

`update_task` historically required a nested `updates={...}` JSON object, which agents frequently serialized as a string instead of an object, dropped fields on retry, or forgot entirely. While it now supports flat parameters for convenience, `release_task` remains preferred for terminal transitions because it uses flat string parameters and always requires a summary, making it harder to lose information than to capture it.

`update_task` remains for non-terminal field changes (tags, assignee, body). It soft-hints toward `release_task` when a terminal status is detected. It accepts a caller-supplied `intent`/`priority` under standing user delegation to agents — see `specs/pkb-rules.md` ("Intent"). A band must reflect the user's strategic context read across the graph, never the agent's own impression of its work, and must never be inherited or copied from a parent/sibling task.

### Statuses

Task statuses are canonical — see `references/TAXONOMY.md` ("Status Values and Transitions"). The work-management subsystem uses the canonical set without extensions.

## Multi-Project Organization

Tasks are organized by `project` field:

| Project     | Use For               |
| ----------- | --------------------- |
| `project-a` | Framework tasks       |
| `writing`   | Writing project tasks |
| (custom)    | Other projects        |

**Create with project**:

```python
create_task(
    title="Task title",
    type="task",
    project="project-a",
)
```

`priority` (aka `intent`) defaults to P4 when left unset. Agents may set a non-default band on `create_task`, `create`, `update_task`, `batch_update`, and `decompose_task` under standing user delegation — see `specs/pkb-rules.md` ("Intent"). A band must be read from the user's strategic context across the graph, never the agent's own impression of the work's importance, and must never be inherited from a parent or copied across siblings. Leave it unset where no band is warranted; that is curation-by-absence, not a gap to fill.

## Dependencies

Tasks can depend on other tasks:

```python
# Create dependent task
create_task(
    title="Implement feature",
    depends_on=["task-id-of-prerequisite"]
)

# Check what's blocked
list_tasks(status="blocked")
```

## Graph Insertion Responsibility

**The creating agent is responsible for inserting subtasks onto the work graph.**

Tasks form a hierarchy of `task` nodes anchored by `parent`, optionally linked out-of-tree to `target` nodes via `contributes_to` and sequenced via `depends_on`:

```
subtask --(parent)--> container task --(contributes_to)--> target
```

When creating a non-root task, the agent SHOULD:

1. **Identify the parent task or target** - Search for existing container tasks or `target` nodes in the project
2. **Link the task** - Use `parent`, `contributes_to`, or `depends_on` to connect it
3. **Create intermediates if needed** - Root-level `task` containers and `target` nodes are valid without parents; subtasks should connect rather than float orphaned

**Why this matters:**

- Disconnected subtasks become invisible to prioritization
- Orphaned work cannot be sequenced for delivery
- The task graph reveals structural gaps

**Anti-pattern:** Creating standalone subtasks without graph connections when an active parent container or `target` exists.

```python
# WRONG: Orphaned subtask
create_task(
    title="Fix login bug",
    project="webapp"
)

# RIGHT: Connected to parent task and/or target
create_task(
    title="Fix login bug",
    project="webapp",
    parent="webapp-auth",
    depends_on=["webapp-auth-spec"]
)
```

## Body Content Coherence

Task bodies should contain context, acceptance criteria, and rationale — not checklists that duplicate the subtask graph.

**Anti-pattern: Parallel tracking**

When a task body contains `- [ ]` checklist items AND has subtasks tracking the same work, the two inevitably diverge. Completed subtasks don't update the body checklist, creating false "no progress" signals.

**Rules:**

1. Don't put `- [ ]` checklists in task bodies if the items will be tracked as subtasks
2. When decomposing a task, replace any source checklist with a reference to children (e.g., "Decomposed into N subtasks — see children")
3. The `body` parameter in `create_task` is for markdown body content, not frontmatter — don't pass `body` as a frontmatter key
4. The subtask graph is the single source of truth for progress tracking

## Task Assignment

Tasks can be assigned to a specific actor:

| Assignee | Meaning                                           |
| -------- | ------------------------------------------------- |
| `user`   | Human tasks - requires judgment, external context |
| `bot`    | Agent tasks - automatable work                    |
| (unset)  | Available to anyone (legacy compatibility)        |

**Creating assigned tasks**:

```python
create_task(
    title="Review proposal",
    assignee="user"  # Human task
)
```

**Listing tasks by assignee**:

```python
# Bot tasks
list_tasks(project="project-a", assignee="bot")

# Human tasks
list_tasks(project="project-a", assignee="user")
```

## Task Storage

Tasks are stored as markdown files with YAML frontmatter under `<pkb_root>/tasks/`:

- `<pkb_root>/tasks/` - Task markdown files (`<id>_<slug>.md` and project subdirectories)
- In-memory graph index built from disk at startup (no separate `index.json` cache)
