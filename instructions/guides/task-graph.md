# Tasks and the task graph

Put each ask on the graph once, under the work it belongs to and with its dependencies, so it can be found, ranked and dispatched.

## Before creating a task

- Search open and settled tasks (`search` with `include_done: true`, or `list_tasks`). Extend an existing task or reopen a settled one rather than making a duplicate.
- Call `create_task` only for a concrete deliverable or decision no existing task covers, with a short imperative title.
- Parent it under the lasting component or multi-session initiative it helps finish. Put a child under a one-session task only when that task cannot finish without it.
- For work across several repositories, create one task per repository (`project` set to each) under a shared parent, ordered with `depends_on` (mapped to `needs` links in the graph).

## Links

- **`parent`**: the larger task this helps finish. Group loosely by area with `project`, not `parent`.
- **`depends_on`**: tasks that must be `done` before this one can start (mapped to `needs` links in the graph; `links` entries use `label: needs`).
- **`serves`**: worth to a `type: target`, placed on the lasting component, initiative or standalone deliverable (`links` entry with `label: serves`, `quantum`, `probability`, `set_by: agent-proposed`) with the reason in its body. Child tasks carry none, inheriting worth through `parent` and `depends_on`.
- Put other references in the body as `[[wikilinks]]` under `## Pointers`.
- Omit retired `supports`, `soft_depends_on`, `settles`, `alternative` links and unused `intent`, `severity`, `stakeholder` fields. There is no epic type; a task with children is the container.

## The task body

- Intake sections: **`## Ask`** (verbatim authorizing words with source id), **`## Goal`** (plain restatement, noting ambiguity), **`## Acceptance`** (checkable one-session deliverables), **`## Output`** (expected deliverable when distinct), and **`## Pointers`** (durable or committed paths, never scratch paths).
- Only a workflow composer writes `## Instructions` and `## Appendix: Sources`, citing actual workflow template files. Non-composer surfaces write intake sections only; ordinary notes carry zero workflow authority.
- Workers leave `## Ask` and `## Acceptance` as written (a convention, not a server lock; intake and consolidation still edit them).

Nothing else. How to do the work comes from the workflow, not the task. No log, progress, report, verdict or handback sections and no "update" notes: when the work changes, rewrite the section in place. Set only the fields the task tools take.

## Dates and size

- Set `due` only for a real deadline, with `deadline_class`: `hard` if missing it causes real loss or the user says it is hard, `soft` if the date is agreed, otherwise `fake` (the default). Urgency alone never sets a date.
- `effort` is a duration (`2h`, `1d`); `complexity` is a size (S/M/L).

## Statuses

- A new task starts in `inbox`. The server treats a leaf task with acceptance items and no unmet dependencies as ready by itself, so set `ready` or `queued` only on purpose; both need a `project`. `claim_task` sets `in_progress`.
- `review` means waiting on the user, with the groundwork and a recommendation written in the body.
- `release_task` sets `done`, `review`, `cancelled`, `partial` or `failed`, with a `summary`; give a `reason` for anything but `done`. Tick the acceptance items in the body first, since `done` is checked against them.
- Age alone is never a reason to cancel or delete a task. Sending an old, untouched task back to `inbox` for re-triage is not cancelling it.

## Conventions

By convention, an open question that needs investigation is a task with `classification: probe`, which the waiting work lists in `depends_on`; an offer not yet agreed is a task with `classification: opportunity`, in `review`, assigned to the user, with the options in its body.
