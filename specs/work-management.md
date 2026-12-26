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

Tasks are how the PKB tracks multi-session work, dependencies and strategic work, discoverable by any later session. The tools live in the PKB MCP server (`nicsuzor/mem`); the tool catalogue and parameters are in `specs/pkb-server-spec.md` and `src/mcp_server/schemas.rs`. This spec holds the task-lifecycle rules around them.

| Tool | Purpose |
| --- | --- |
| `create_task` | Create a task or target |
| `claim_task` | Claim a task (`in_progress`) |
| `get_task` | Task details and relationship context |
| `update_task` | Non-terminal field changes (tags, assignee, body, intent, `handled_at`, `handled_by`, `verdict_id`) |
| `release_task` | Synchronously hand back or close a task, with a required summary |
| `list_tasks` | List and filter tasks |
| `decompose_task` | Break a task into subtasks |

## Lifecycle

Statuses, valid transitions, who may set them and the `inbox → ready → queued` graduation are in `references/TAXONOMY.md` ("Status Values and Transitions"). New tasks default to `inbox`. The gate exists so agents do not pick up half-planned work.

Every task has an `assignee`: `user` only for the user's own work (something only they can do, recorded by them or for them, never by an agent that wants their input), `bot` for automatable work; unset means anyone (legacy). Every task can be traced to why it exists through its `parent` and `links` (`serves`) fields.

### Claiming

`claim_task(id)` moves a `type: task` node to `in_progress` for the claimant. A `type: workflow` note (or legacy `type: template` / `type: work, genre: template`) is read with `get_document` and never claimed directly; to apply a workflow, place a `type: task` with `create_task` (intake sections only) and have a workflow composer compose `## Instructions` and `## Appendix: Sources` onto it (see `instructions/guides/task-graph.md` and `instructions/guides/templates.md`). Target-only `severity` is never copied onto `type: task` instances (see `specs/pkb-rules.md` §6).

### Releasing

`release_task` is the way to make every terminal or handoff transition (`done`, `review`, `cancelled`, `partial`, `failed`). It takes flat parameters and always requires a `summary`, so information is harder to lose than to capture. `update_task` is for field changes and hints toward `release_task` when it sees a terminal status.

`reason` is also required for every status except `done`. `release_task` is always synchronous: it validates local checks (valid status, non-empty `summary`, unticked acceptance items for `done`, open child tasks unless `recursive=true`, task not already terminal on disk, writable frontmatter, and scalar length limits), sets `released_at`, clears `handled_at` and `handled_by` (and a stale `reason` or `blocker` for `done`), and emits `task.released` plus `task.ready` for newly unblocked dependents, without appending blocks to the task body.

`verdict_id`, `handled_at`, `handled_by` and `reason` are ordinary nullable frontmatter fields editable via `update_task`. External release verification, if used, is orchestrated outside `mem`.

### Intent

`priority` / `intent` defaults to P4 when unset. Agents may set a band under standing user delegation, subject to the rules in `specs/pkb-rules.md` §6.

## Placing a new task

The creating agent places the task on the graph: a `parent` task or `links` (`serves`) target, plus `depends_on` where sequencing matters (rules in `specs/pkb-rules.md` §2.6). A root-level container or target needs no parent; a subtask left floating is invisible to prioritisation.

## Task bodies

A body holds context, rationale and acceptance criteria. Acceptance criteria, once set, are kept as written so delivery can be checked against the ask.

Do not copy the subtask list into the body. Progress is tracked by the subtask graph, and a duplicate checklist of children diverges from it: finished subtasks leave the body saying nothing has been done. When decomposing, replace a copied list of work items with a reference to the children. An acceptance checklist is a different thing and stays.

Pass body content as the `body` parameter of `create_task`, not as a frontmatter key.

## Storage

Tasks are markdown files with YAML frontmatter; file routing is specified in [`specs/pkb-server-spec.md`](pkb-server-spec.md#writes). The graph index is built from disk at startup.
