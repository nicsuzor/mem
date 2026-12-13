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
- [[mcp__pkb__create_task]] - Create task
- [[mcp__pkb__update_task]] - Update task fields (tags, assignee, body; not `priority` — agents may not set it, see below)
- [[mcp__pkb__release_task]] - Release task to handoff status with required summary
- [[mcp__pkb__complete_task]] - Mark task done with completion evidence
- [[mcp__pkb__list_tasks]] - List tasks with filters
- [[commands/pull.md]] - `/pull` command for claiming and executing tasks
- [[commands/dump.md]] - `/dump` command for session handover

Tasks MCP is the primary work management system for multi-session tracking, dependencies, and strategic work.

```mermaid
flowchart LR
    subgraph CREATE["Create Work"]
        C1[create_task]
        C2[list_tasks]
    end

    subgraph CLAIM["Claim"]
        E1["update_task(status=in_progress)"]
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

| Function                                           | Purpose                                                     |
| -------------------------------------------------- | ----------------------------------------------------------- |
| `mcp__pkb__create_task(title, ...)`                | Create new task                                             |
| `mcp__pkb__get_task(id)`                           | Get task details + relationship context                     |
| `mcp__pkb__update_task(id, updates={...})`         | Update non-terminal fields (tags, assignee, body — not `priority`) |
| `mcp__pkb__release_task(id, status, summary, ...)` | Release task to handoff status with summary                 |
| `mcp__pkb__complete_task(id, completion_evidence)` | Mark task done with evidence (legacy path)                  |
| `mcp__pkb__list_tasks(status, ...)`                | List/filter tasks                                           |
| `mcp__pkb__task_search(query)`                     | Semantic search across tasks                                |
| `mcp__pkb__decompose_task(parent_id, subtasks)`    | Break down task into subtasks                               |

## User Expectations

- **State Transparency**: Users can always see the exact, real-time status of all work. Canonical statuses are defined in [[aops-core/skills/remember/references/TAXONOMY.md#status-values-and-transitions]].
- **Justification (The "Why")**: Every task must be anchored in the hierarchy (Goal → Project → Epic → Task). Users can always trace why a task exists by examining its parent field.
- **Actionable Visibility**: Users can query for actionable work and receive a prioritized list of unblocked leaf tasks that are ready for execution.
- **Multi-Session Continuity**: Work state is persisted in markdown files, allowing work started in one session to be safely paused and accurately resumed in another by any agent.
- **Ownership Clarity**: Every task has an explicit `assignee` (`nic` for human, `bot` for agent), ensuring no ambiguity about who is responsible for the next step.
- **Dependency Awareness**: The system explicitly tracks blocking relationships. When a task is stalled, the user can identify exactly which dependency or human input is required to proceed.
- **Fail-Fast Diagnostics**: When an execution fails, the task must record a `diagnostic` message. Users expect to understand the reason for failure without manual log analysis.
- **Searchability & Indexing**: All tasks are indexed and searchable by title, tag, or project, ensuring that every work item remains discoverable and no context is lost over time.

## Task Lifecycle

### State Machine

Task statuses, valid transitions, and authority over who may set them are specified exclusively in `references/TAXONOMY.md` §Status Values and Transitions.

**`inbox → ready` graduation** requires the task to have:

1. Concrete acceptance criteria (non-empty body with AC or checklist)
2. Explicit effort estimate OR explicit `complexity` field
3. No high-uncertainty blockers (blockers must be explicit `depends_on` links, not vague body text)
4. Either leaf (no children) OR decomposed into subtasks where all children are beyond `inbox`

Tasks created via `create_task` default to `inbox`. They graduate to `ready` automatically once decomposition and dependency resolution are complete. The human then promotes `ready → queued` to make them available for agent dispatch; a direct request from the human for the work counts as that promotion.

This gate exists to prevent agents from picking up half-baked tasks before they have been properly planned. See [[specs/orchestrator-boundary.md]] for context.

### Claiming Tasks

Use `update_task` to claim:

```
update_task(id="<task-id>", status="in_progress", assignee="polecat")
```

### Instantiating Templates (`claim_task`)

`claim_task` creates a datestamped instance from a `type: template` node. It is distinct from claiming a regular task via `update_task`.

```
claim_task(id="<template-id>")
```

The instance is created with **`status: in_progress`** — template instances bypass the `inbox → ready` graduation gate because they are pre-planned work with known acceptance criteria encoded in the template.

**Fields inherited from the template:**

| Field           | Notes                                          |
| --------------- | ---------------------------------------------- |
| `title`         | Datestamped copy, e.g. `Daily Review 2026-05-31` |
| `tags`          | Copied verbatim                                |
| `priority`      | Copied if present; no field written when absent (no forced default — #1905) |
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
release_task(id?, project?, status, summary, pr_url?, branch?, blocker?, reason?, issue_url?, release_summary?, body?, recursive?)
```

| Target Status | summary  | pr_url    | blocker   | reason    |
| ------------- | -------- | --------- | --------- | --------- |
| `done`        | REQUIRED | optional  | -         | -         |
| `review`      | REQUIRED | optional  | -         | REQUIRED  |
| `cancelled`   | REQUIRED | -         | -         | REQUIRED  |
| `partial`     | REQUIRED | optional  | -         | REQUIRED  |
| `failed`      | REQUIRED | -         | -         | REQUIRED  |

`release_task` appends a timestamped evidence block to the task body, sets `released_at` in frontmatter, clears `handled_at`/`handled_by` (and clears stale `reason`/`blocker` on `done`), records `pr_url`/`branch`/`issue_url`/`release_summary` if provided, and emits a `task.released` event (followed by any unblocked `task.ready` events) to the event feed.

**Release verification (`MEM_VERIFIER_URL`, `status: "done"`)**:

When `MEM_VERIFIER_URL` is configured and non-empty, `release_task` with `status: "done"` runs a synchronous verification webhook call (HTTP `POST`, 30s timeout) after local validation checks (unticked acceptance criteria items, open children unless `recursive=true`) and before any descendant cascade or disk write:

- **Request payload**: `{ task_id, ask, acceptance, standard_of_proof, summary, artifacts }`, where `ask` comes from `## Goal` (falling back to title + body), `acceptance` comes from `## Acceptance` or `## Acceptance Criteria`, `standard_of_proof` comes from frontmatter (defaulting to `"operational"`), and `artifacts` deduplicates non-empty `pr_url`, `branch`, and `issue_url` values from arguments and frontmatter.
- **Response contract**: `{ verdict, verdict_id, findings, latency_ms }` (direct JSON object or JSON-RPC `result` envelope).
- **`PASS` / `AMENDED`**: requires a non-empty `verdict_id`. Stamps `verdict_id` immutably into task frontmatter (returning `INVALID_PARAMS` if the task already carries a different `verdict_id`; `update_task` also rejects any attempt to modify or clear `verdict_id`) and returns `"verdict_id"` in the structured tool response alongside the `task.released` event.
- **`REVISE` / `FAIL`**: always rejects with `INVALID_PARAMS` and actionable `findings`, leaving the task status unchanged (e.g. `in_progress`) with no cascade or file mutation.
- **Fail-closed vs `MEM_VERIFIER_FAIL_OPEN`**: verifier transport, HTTP, or parse errors fail closed with `INTERNAL_ERROR` (keeping the task in `in_progress`) unless `MEM_VERIFIER_FAIL_OPEN` is `"true"` (case-insensitive), which logs a warning and proceeds without stamping a `verdict_id`. `MEM_VERIFIER_FAIL_OPEN` never overrides an explicit `REVISE` or `FAIL` verdict.

**Hard errors**: missing summary, unknown status, task already terminal (done/cancelled/failed), unticked acceptance items on `done`, missing `reason` on handback/failure statuses, conflicting existing `verdict_id`, or verifier rejection/closed failure.

**Soft warnings**: context-specific fields missing (logged in response, tool still succeeds).

### Why `release_task` Instead of `update_task`

`update_task` historically required a nested `updates={...}` JSON object, which agents frequently serialized as a string instead of an object, dropped fields on retry, or forgot entirely. While it now supports flat parameters for convenience, `release_task` remains preferred for terminal transitions because it uses flat string parameters and always requires a summary, making it harder to lose information than to capture it.

`update_task` remains for non-terminal field changes (tags, assignee, body). It soft-hints toward `release_task` when a terminal status is detected. It accepts a caller-supplied `intent`/`priority` under Nic's standing delegation to agents (2026-09-10: "allow agents to set intent on my behalf") — see `specs/pkb-rules.md` §6.3. A band must reflect Nic's strategic context read across the graph, never the agent's own impression of its work, and must never be inherited or copied from a parent/sibling task.

### Statuses

Task statuses are canonical — see `references/TAXONOMY.md` §Status Values and Transitions. The work-management subsystem uses the canonical set without extensions.

## Multi-Project Organization

Tasks are organized by `project` field:

| Project   | Use For               |
| --------- | --------------------- |
| `aops`    | Framework tasks       |
| `writing` | Writing project tasks |
| (custom)  | Other projects        |

**Create with project**:

```python
mcp__pkb__create_task(
    title="Task title",
    type="task",
    project="aops",
)
```

`priority` (aka `intent`) defaults to P4 when left unset. Agents may set a non-default band on `create_task`, `create`, `update_task`, `batch_update`, and `decompose_task` under Nic's standing delegation (2026-09-10: "allow agents to set intent on my behalf") — see `specs/pkb-rules.md` §6.3. A band must be read from Nic's strategic context across the graph, never the agent's own impression of the work's importance, and must never be inherited from a parent or copied across siblings. Leave it unset where no band is warranted; that is curation-by-absence, not a gap to fill.

## Dependencies

Tasks can depend on other tasks:

```python
# Create dependent task
mcp__pkb__create_task(
    title="Implement feature",
    depends_on=["task-id-of-prerequisite"]
)

# Check what's blocked
mcp__pkb__get_blocked_tasks()
```

## Graph Insertion Responsibility

**The creating agent is responsible for inserting tasks onto the work graph.**

Every task must be connected to the hierarchy:

```
task → epic → chain → project → strategic priority
```

When creating a task, the agent MUST:

1. **Identify the parent epic** - Search for existing epics in the project
2. **Link the task** - Use `depends_on` or wikilinks to connect to parent
3. **Create intermediates if needed** - If no suitable epic exists, create one that links to a project

**Why this matters:**

- Disconnected tasks become invisible to prioritization
- Orphaned work cannot be sequenced for delivery
- The task graph visualization reveals structural gaps

**Anti-pattern:** Creating standalone tasks without graph connections. If a task has no parent, it's not properly inserted.

```python
# WRONG: Orphaned task
mcp__pkb__create_task(
    title="Fix login bug",
    project="webapp"
)

# RIGHT: Connected to parent epic
mcp__pkb__create_task(
    title="Fix login bug",
    project="webapp",
    depends_on=["webapp-auth-epic"]  # Links to parent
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
| `nic`    | Human tasks - requires judgment, external context |
| `bot`    | Agent tasks - automatable work                    |
| (unset)  | Available to anyone (legacy compatibility)        |

**Creating assigned tasks**:

```python
mcp__pkb__create_task(
    title="Review proposal",
    assignee="nic"  # Human task
)
```

**Listing tasks by assignee**:

```python
# Bot tasks
mcp__pkb__list_tasks(project="aops", assignee="bot")

# Human tasks
mcp__pkb__list_tasks(project="aops", assignee="nic")
```

## Task Storage

Tasks are stored as markdown files in `data/tasks/`:

- `data/tasks/inbox/` - New tasks
- `data/tasks/index.json` - Task index for fast queries
