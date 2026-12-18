# Task Consolidation

Consolidate a scope of open tasks holding overlaps, conflicts, or stale requests down to one minimal set of clean tasks per issue area, carrying every live requirement (execution and ask-tracking alike). Not for settled task knowledge extraction, prose note conflicts, or starting workers.

Only culling, merging, or settling conflicts counts as consolidation (reparenting, adding edges, or minting parents over untouched tasks is placement and should be reported separately).

## Entry Triggers

- User requests consolidation; intake or upkeep meets overlapping tasks (run over the whole issue area); an initiative cannot dispatch cleanly due to overlaps.

## Steps

1. Take the whole scope (all open statuses, unparented included, following overlaps). Read every task body in full (`get_task`) and enter it in the **Ledger** before deciding anything.
2. Map issue areas by problem solved or artifact changed (never by current parent).
3. Cull stale requests (delivered -> `done` with evidence via `release_task`; withdrawn, overtaken, or lost premise -> `cancelled` with reason; age alone is never staleness; trim stale parts from live tasks).
4. Settle conflicts from user words and sources of record; record unsettled conflicts as open questions, keep both tasks, and finish the rest.
5. Merge overlaps within an area unless a **Standing apart** reason holds (differing asks, sessions, assignees, or parents are not valid reasons to keep apart).
6. Write each survivor clean as one current statement (`update_body` / `update_task`: each live source's ask verbatim in `## Ask`, one goal, scope, acceptance list, and pointers; no concatenated bodies or appendices; disposition every unique requirement).
7. Retire sources after the canonical write succeeds: move inbound dependencies (`depends_on`) and links, drop self-dependencies and duplicates, and cancel sources naming the canonical survivor.
8. Place what remains: one named parent per area (mint a parent only over >= 2 surviving tasks); `serves` on the parent to `type: target` nodes (none on child tasks); real execution ordering in `needs` (`depends_on`).
9. Re-list scope (`list_tasks`) and test every remaining pair in each area against **Standing apart**.

## Ledger

Record one row per task on the opening list as read: ID, kind, bytes read, `modified`, quoted ask line; issue area, disposition, quoted evidence; before/after inbound and outbound dependency edges. Any row without a direct quote marks the run `partial`.

## Standing Apart

Only valid reasons to keep two tasks apart in one area:
- **Repository**: Targets different repositories.
- **Live work**: One task is `in_progress` (leave it alone; cut overlap from others).
- **Real hold**: An active external hold blocks consolidation.
- **Size**: Combined scope exceeds one worker session.
- **Unsettled conflict**: Conflicting requirements cannot yet be resolved from primary sources.
- **Explicit user separation**: The user explicitly requested keeping them separate.

Carry hand-set user assignees and non-default rankings onto the canonical task; list any attributes not carried.

## Ask-Tracking Tasks

Merge ask-tracking tasks one level higher (one per long-running problem across threads or surfaces), folding fixed items above open ones, keeping asks verbatim, and pointing to executing tasks with `needs` (`depends_on`). Never merge ask-tracking tasks with, or parent them under, executing tasks.

## Exit Conditions & Checking

Every opening task has a complete ledger row and disposition (`opening + minted - merged - culled = closing`). Verify the live graph, quotes, edges, and zero unlisted overlaps, then report counts, per-area `Now / Culled / Merged / Conflicts / Standing apart`, placement changes, and open questions.
