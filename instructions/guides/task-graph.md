# Tasks and the task graph

Put each ask on the graph once, under the work it belongs to and with its dependencies, so it can be found, ranked and dispatched.

## Before creating a task

- Search open and settled tasks (`search` with `include_done: true`, so settled ones rank normally, or `list_tasks`). Extend an open task that covers the same deliverable, or reopen a settled one, rather than making another.
- Create a task (`create_task`) only for a concrete deliverable or decision no existing task covers, with a short imperative title.
- Parent it under the larger task it helps finish: the lasting component or multi-session initiative it belongs to. Put a child under a one-session task only when that task can't finish without it.
- For work across several repositories, make one task per repository (`project` set to each) under a shared parent, ordered with `depends_on`.

## Links

- **`parent`**: the larger task this helps finish. Group loosely by area with `project`, not `parent`.
- **`depends_on`**: tasks that must be `done` before this one can start (mapped to `needs` links in the graph; `links` entries use `label: needs`).
- **`serves`**: worth to a `type: target`, placed on the lasting component, initiative or standalone deliverable (`links` entry with `label: serves`, `quantum`, `probability`) with the reason in its body. Worth flows only through `serves` and `depends_on` (`needs`), not `parent` (`part_of`, `PART_OF_QUANTUM = 0.0`), which is structural grouping only.
- Put other references in the body as `[[wikilinks]]` under `## Pointers`.
- Omit retired `supports`, `soft_depends_on`, `settles`, `alternative` links and unused `intent`, `stakeholder` fields. `severity` (`0`–`4`, `SEV0`–`SEV4`) belongs only to `type: target`, never `type: task`, and sits outside flow maths (a task's contribution to a target's severity is carried by the edge weight to the target). There is no epic type; a task with children is the container.

## The task body

- **`## Ask`**: the user's words that authorise the task, quoted exactly, with the message or source id. Add later user words or relayed approvals as further quotes.
- **`## Goal`**: the ask restated plainly. Where the ask is ambiguous, say so rather than inventing certainty.
- **`## Acceptance`**: checkable items, each a deliverable the worker can complete and verify in one session.
- **`## Pointers`**: links to context. Use durable or committed paths, never scratch paths.

The worker doing a task leaves its `## Ask` and `## Acceptance` as written, because they are what the delivered work is checked against. This is a convention for that worker, not a lock on the note: the user, intake and consolidation still edit them, and the server doesn't enforce it.

## Dates and size

- Set `due` only for a real deadline, with `deadline_class`: `hard` if missing it causes real loss or the user says it is hard, `soft` if the date is agreed, otherwise `fake` (the default). Urgency alone never sets a date.
- `effort` is a duration (`2h`, `1d`); `complexity` is a size (S/M/L).

## Statuses

- A new task starts in `inbox`. The server treats a leaf task with acceptance items and no unmet dependencies as ready by itself, so set `ready` or `queued` only on purpose; both need a `project`. `claim_task` sets `in_progress`.
- `review` means waiting on the user, with the groundwork and a recommendation written in the body.
- `release_task` sets `done`, `review`, `cancelled`, `partial` or `failed`, with a `summary`; give a `reason` for anything but `done`. Update the body first, since `done` is checked against the ticked items in it. `release_task` is synchronous and emits `task.released` (plus `task.ready` for newly unblocked tasks).
- Track lifecycle events with `feed(since_seq, project, task_id)` (or post via `post_comment`). Omitting `since_seq` returns the newest `limit` events in chronological order; passing `since_seq` catches up on `seq > since_seq`. Every response includes `latest_seq` (current head). Read `feed` with `since_seq` on turns and check-ins rather than polling in loops.
- Age alone is never a reason to cancel or delete a task. Sending an old, untouched task back to `inbox` for re-triage is not cancelling it.

## Conventions

By convention, an open question that needs investigation is a task with `classification: probe`, which the waiting work lists in `depends_on`; an offer not yet agreed is a task with `classification: opportunity`, in `review`, assigned to the user, with the options in its body.
