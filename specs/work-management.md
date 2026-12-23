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
| `claim_task` | Claim a task (`in_progress`), or instantiate a workflow template |
| `get_task` | Task details and relationship context |
| `update_task` | Non-terminal field changes (tags, assignee, body, intent) |
| `release_task` | Hand back or close a task, with a required summary |
| `list_tasks` | List and filter tasks |
| `decompose_task` | Break a task into subtasks |

`complete_task` and `task_search` are legacy shims: still dispatched by `tools/call`, not the way to work.

## Lifecycle

Statuses, valid transitions, who may set them and the `inbox → ready → queued` graduation are in `references/TAXONOMY.md` ("Status Values and Transitions"). New tasks default to `inbox`. The gate exists so agents do not pick up half-planned work.

Every task has an `assignee`: `user` only for the user's own work (something only they can do, recorded by them or for them, never by an agent that wants their input), `bot` for automatable work; unset means anyone (legacy). Every task can be traced to why it exists through its `parent` and `contributes_to` fields.

### Claiming

`claim_task(id)` moves a task to `in_progress` for the claimant.

Called on a `type: work, genre: template` node, it instead creates a datestamped instance with `status: in_progress` and leaves the template untouched. Templates are pre-planned work with known acceptance criteria, so instances skip the `inbox → ready` gate. The instance copies the template's title (datestamped), tags, priority, project, parent, consequence, `contributes_to`, `depends_on`, `soft_depends_on`, `goal_type`, stakeholder and assignee where present, and records `template_id`. `severity` (`0`–`4`, `SEV0`–`SEV4`) belongs only to `type: target` and sits outside flow maths, so it is never copied onto `type: task` instances (a task's contribution to a target's severity is carried by the edge weight to the target).

### Releasing

`release_task` is the way to make every terminal or handoff transition (`done`, `review`, `cancelled`, `partial`, `failed`). It takes flat parameters and always requires a `summary`, so information is harder to lose than to capture. (`update_task` once required a nested `updates` object that agents often serialised as a string or dropped on retry.) `update_task` is for non-terminal field changes and hints toward `release_task` when it sees a terminal status.

`reason` is also required for every status except `done`. `release_task` sets `released_at` and emits the release events, including `task.ready` for newly unblocked dependents, without appending blocks to the task body.

Local checks that fail a `done` release before the verifier runs: unticked acceptance items, open child tasks (unless `recursive=true`), a task already terminal or `settling` on disk, unwritable/malformed frontmatter, `settling` or unwritable recursive descendants, and invalid scalar lengths. `settling` is server-managed: never write it by hand.

Release verification is optional (`MEM_VERIFIER_URL`); the full wire contract and failure rules live in `specs/pkb-server-spec.md`. What an agent needs to know:

- With a verifier configured, `done` defaults to a two-phase release (`settling`, then `done` or remanded to `in_progress`), so a failed check or write never strands a task. While a release is being verified the task rejects other mutations; this is not a general lock.
- Objections, input rejections, and incomplete checks (a lens timeout or provider error) are never accepted as `done`, even with `MEM_VERIFIER_FAIL_OPEN`; the task stays or returns to `in_progress`.
- A clean check stamps the returned reference ID into frontmatter `verdict_id`. While a task stays `done` or `settling`, `verdict_id` cannot be overwritten. When a `done` task is reopened to a non-`done` status (or a legacy already-reopened task transitions status), its prior `verdict_id` is retired into `verdict_history` (oldest-first, deduplicated). Both `verdict_id` and `verdict_history` are server-managed: `update_task`, `batch_update`, `update_body` and `edit_body` reject manual edits.
- Deterministic (non-agent, mechanical) callers bypass the external claim checker and settle `done` directly without `settling` or `verdict_id` (details in `specs/pkb-server-spec.md`).

### Intent

`priority` / `intent` defaults to P4 when unset. Agents may set a band under standing user delegation, subject to the rules in `specs/pkb-rules.md` §6.3.

## Placing a new task

The creating agent places the task on the graph: a `parent` task or `contributes_to` target, plus `depends_on` where sequencing matters (rules in `specs/pkb-rules.md` §2.6). A root-level container or target needs no parent; a subtask left floating is invisible to prioritisation.

## Task bodies

A body holds context, rationale and acceptance criteria. Acceptance criteria, once set, are kept as written so delivery can be checked against the ask.

Do not copy the subtask list into the body. Progress is tracked by the subtask graph, and a duplicate checklist of children diverges from it: finished subtasks leave the body saying nothing has been done. When decomposing, replace a copied list of work items with a reference to the children. An acceptance checklist is a different thing and stays.

Pass body content as the `body` parameter of `create_task`, not as a frontmatter key.

## Storage

Tasks are markdown files with YAML frontmatter under `<pkb_root>/tasks/`, with project subdirectories. The graph index is built from disk at startup.
