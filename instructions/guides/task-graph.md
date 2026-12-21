# Tasks and the task graph

Put each ask on the graph once, under the work it belongs to and with its dependencies, so it can be found, ranked and dispatched.

## Before creating a task

- Search open and settled tasks (`search` with `include_done: true`, so settled ones rank normally, or `list_tasks`). Extend an open task that covers the same deliverable, or reopen a settled one, rather than making another.
- Create a task (`create_task`) only for a concrete deliverable or decision no existing task covers, with a short imperative title.
- Parent it under the larger task it helps finish: the lasting component or multi-session initiative it belongs to. Put a child under a one-session task only when that task can't finish without it.
- For work across several repositories, make one task per repository (`project` set to each) under a shared parent, ordered with `depends_on`.

## Links

- **`parent`**: the larger task this one helps finish. Group loosely by area with `project`, not `parent`.
- **`depends_on`**: tasks that must be `done` before this one can start.
- **`serves`**: what the work is worth to a `type: target`. Put it on the lasting component, the initiative, or a standalone major deliverable, priced as a whole (a `links` entry with `label: serves`, `quantum`, `probability` and `set_by: agent-proposed`) with the reason in its body. Child tasks carry none: they take their worth through `parent` and `depends_on`, and a `serves` link on each child counts the same worth twice.
- Anything else a task relates to goes in its body as a `[[wikilink]]` under `## Pointers`, not as a link in frontmatter.
- Leave out the retired `supports`, `soft_depends_on`, `settles` and `alternative` links (use a `[[wikilink]]` or `depends_on`), and the `intent`, `severity` and `stakeholder` fields: the ranking doesn't read them. There is no epic type; a task with children is the larger task.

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
- `review` means a prepared decision on an action reserved to the user, with the groundwork and a recommendation written in the body. It has no assignee: Ida alone decides whether and when it reaches the user. Never assign a task to the user or word one as needing them; a blocked agent logs a framework fault or fixes the workflow instead.
- `release_task` sets `done`, `review`, `cancelled`, `partial` or `failed`, with a `summary`; give a `reason` for anything but `done`. Update the body first, since `done` is checked against the ticked items in it. With verification on, `done` defaults to two-phase async `settling` (`wait: false`, HTTP `202`): exit immediately after `202` while the verifier settles `task.done` or `task.remanded` out-of-band.
- Track lifecycle events with `feed(since_seq, project, task_id)` (or post via `post_comment`). Omitting `since_seq` returns the newest `limit` events in chronological order; passing `since_seq` catches up on `seq > since_seq`. Every response includes `latest_seq` (current head). Read `feed` with `since_seq` on turns and check-ins rather than polling in loops.
- Age alone is never a reason to cancel or delete a task. Sending an old, untouched task back to `inbox` for re-triage is not cancelling it.

## Conventions

By convention, an open question that needs investigation is a task with `classification: probe`, which the waiting work lists in `depends_on`; an offer not yet agreed is a task with `classification: opportunity`, in `review`, unassigned, with the options in its body.
