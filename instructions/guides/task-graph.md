---
name: Tasks and the task graph
description: Rules for creating, linking, structuring, sizing, and releasing PKB tasks on the task graph.
---

# Tasks and the task graph

Put each ask on the graph once, under the work it belongs to and with its dependencies, so it can be found, ranked and dispatched.

## Before creating a task

- Search open and settled tasks (`search` with `include_done: true`, or `list_tasks`). Extend an existing task or reopen a settled one rather than making a duplicate.
- Call `create_task` only for a concrete deliverable or decision no existing task covers, with a short imperative title.
- Every task and acceptance item must be something someone can do. Never create a task or item that only waits ("await handover", "wait for access"). Note the outside hold as a fact in the body of the task it holds up, and create the action once it can be done. Add a chasing step (ask for access, request a handover) only when the user asked for one. Ordering with `depends_on` is unaffected.
- Parent it under the lasting component or multi-session initiative it helps finish. Put a child under a one-session task only when that task cannot finish without it.
- Keep a single canonical write path per tracker: place personal, academic, and cross-project PKB work here; place software-repository implementation tasks, bugs, and parked backlogs in the owning repository's issue tracker using its native parent-child and blocking edges rather than duplicating issues as PKB tasks. For multi-project work tracked in the PKB, create one child task per project under a shared parent, ordered with `depends_on` (mapped to `needs` links in the graph).

## Links

- **`parent`**: the larger task this helps finish. Group loosely by area with `project`, not `parent`.
- **`depends_on`**: tasks that must be `done` before this one can start (mapped to `needs` links in the graph; `links` entries use `label: needs`).
- **`serves`**: worth to a `type: target`, placed on the lasting component, initiative or standalone deliverable (`links` entry with `label: serves`, `quantum` in `-1.0..=1.0`, `probability` in `0.0..=1.0`) with the reason in its body.
  - A negative `quantum` reverses the edge's effect (equivalent to `effect: harms`, costing the destination or preventing a negative target to avoid); do not combine negative `quantum` with `effect: harms`.
  - Worth flows only through `serves`, `supports`, and `depends_on` (`needs`), not `parent` (`part_of`, `PART_OF_QUANTUM = 0.0`), which is structural grouping only; wire `serves` to the governing `type: target` on the shared container (or directly on a child whose stakes or ship risk differ).
- Put other references in the body as `[[wikilinks]]` under `## Pointers`.
- Don't write the legacy `soft_depends_on` and `contributes_to` keys (use `links`), or the unused `intent` and `stakeholder` fields (the flow maths never reads them); `supports`, `settles`, and `alternative` remain active link labels. `severity` (`0`–`4`, `SEV0`–`SEV4`) belongs only to `type: target`, never `type: task`, and sits outside flow maths (a task's contribution to a target's severity is carried by the edge weight to the target). There is no epic type; a task with children is the container.

## The task body

- Intake sections: **`## Ask`** (verbatim authorizing words with source id), **`## Goal`** (plain restatement, noting ambiguity), optional **`## Next step`** (one short plain sentence replaced in place naming the human-facing immediate unblocking move, never a progress stack or machine status), **`## Context`** (undiscoverable facts or quoted approvals/limits, when needed), **`## Acceptance`** (checkable one-session deliverables), **`## Output`** (expected deliverable when distinct), and **`## Pointers`** (durable or committed paths, never scratch paths).
- Only a workflow composer writes `## Instructions` and `## Appendix: Sources`, citing actual workflow template files. Non-composer surfaces write intake sections only; ordinary notes carry zero workflow authority.
- Workers leave `## Ask`, `## Goal`, and `## Acceptance` as written except for ticking completed acceptance boxes (`- [x]`) (a convention, not a server lock; intake and consolidation still edit them).

## Dates, size and statuses

- Set `due` only for real deadlines, with `deadline_class`: `hard` (real loss or user-stated), `soft` (agreed), else `fake`. Urgency alone never sets a date. `effort` is a duration (`2h`, `1d`).
- New tasks start in `inbox`. Leaf tasks with acceptance items and no unmet `depends_on` are ready automatically; set `ready` or `queued` only intentionally (both require `project`). `claim_task` sets `in_progress`.
- `review` is a prepared decision on an action reserved to the user, with groundwork and a recommendation in the body. It has no assignee: the coordinating agent alone decides whether and when it reaches the user. Never assign a task to the user or word one as needing them; a blocked agent logs a framework fault or fixes the workflow instead.
- `release_task` sets `done`, `review`, `cancelled`, `partial` or `failed` with a `summary` (`reason` required except for `done`). Update the body first so `done` finds ticked acceptance items. `release_task` is synchronous and emits `task.released` (plus `task.ready` for newly unblocked tasks).
- Track events with `feed` (see `pkb://instructions`). Never cancel or delete a task for age alone; returning untouched tasks to `inbox` is not cancelling.
- By convention, open questions needing investigation carry `classification: probe` (waiting work lists them in `depends_on`), and unagreed offers carry `classification: opportunity` in `review`, unassigned, with options in the body.
