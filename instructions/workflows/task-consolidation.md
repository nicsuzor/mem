# Task consolidation

Reduce a set of open tasks with overlaps, conflicts or stale requests to the fewest clean tasks that still carry every live requirement. Not for extracting knowledge from settled tasks (use `pkb://workflows/topic-consolidation`) or for starting work. Tasks follow `pkb://guides/task-graph`.

Consolidation means culling, merging and settling conflicts. Re-parenting, adding links or creating parents over tasks you didn't otherwise change is placement; report it separately.

Run it when the user asks, when intake or upkeep meets overlapping tasks (then take the whole area), or when overlaps stop work from being dispatched cleanly.

## Steps

1. **Read everything first.** Take the whole scope: every open status, unparented tasks included, following overlaps outward. Read each task in full (`get_task`) and note its ask, quoted, before deciding anything.
2. **Map issue areas** by the problem solved or the artifact changed, never by current parent.
3. **Cull.** Release delivered work as `done` with evidence. Delete, after moving anything still live to a better home, a task that is withdrawn or overtaken, is not really a task (a note: move its knowledge to the note that owns it), or can be one line on a broader task. Age alone never makes a task stale. Trim stale parts from live tasks.
4. **Settle conflicts** from the user's words and sources of record. Where a conflict can't be settled, keep both tasks, record the open question, and finish the rest.
5. **Merge overlaps** within an area unless a reason below keeps them apart. Different asks, sessions, assignees or parents are not such reasons.
6. **Write each survivor** as one current statement: every live source's ask quoted in `## Ask`, one goal, the scope, an acceptance list, and pointers. Every requirement unique to one source is either carried or dropped for a stated reason; no pasted bodies or appendices. Carry the user's own settings, such as assignee, onto the survivor, and report any you couldn't.
7. **Retire the sources** once the survivor is written: change each task that `depends_on` a source to depend on the survivor instead, drop self-dependencies and duplicate links, add the source's id to the survivor's `alias`, then `delete` the source.
8. **Place what remains**: one named parent per area, created only if it would hold two or more tasks; `serves` on that parent only; real execution order in `depends_on`.
9. **Re-check**: list the scope again (`list_tasks`) and test every remaining pair in each area against the reasons below.

## Reasons to keep two tasks apart

- They change different repositories.
- One is `in_progress`: leave it alone and cut the overlap from the others.
- A real external hold blocks combining them.
- Together they would be more than one worker session.
- Their requirements conflict and the conflict can't yet be settled.
- The user asked for them to stay separate.

## Ask-tracking tasks

An ask-tracking task follows one of the user's long-running problems across threads, while other tasks do the work. Merge ask-tracking tasks with each other, one level up (one per problem), listing fixed items above open ones and keeping asks quoted, and have them `depends_on` the tasks doing the work. Don't merge one into a working task or parent it under one, or the record of the ask closes when that piece of work does.

## Output

Every task in scope ends with exactly one outcome. Report per area what remains, what was culled or merged, unsettled conflicts and pairs kept apart with the reason, then placement changes and open questions.
