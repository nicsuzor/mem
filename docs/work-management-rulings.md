# Work Management Rulings: `partial` Status and Task Children

These rulings govern task completion checks when child tasks remain open (see also [`specs/work-management.md`](../specs/work-management.md)).

## `done` Release Blocked by Open Child Tasks (`partial` Fallback)

When a caller attempts to mark a task `done` (via `release_task` or `update_task`) while one or more child tasks are still open, the server does not reject the entire write:

1. It persists all other fields sent by the caller (reason, summary, evidence, body edits, and metadata updates).
2. It sets the task's status to `partial` instead of `done`.
3. It returns a message instructing the caller to check and complete the outstanding child tasks before marking the parent `done`, listing each open child by ID and short title.

**Rationale:** Rejecting the entire completion write discards the caller's handback summary and evidence if the caller does not retry.

Note: The 500-character limit on `reason` remains a separate hard validation refusal.

## Non-Task Children Invariant

A task's children represent its direct, discrete steps (tasks), so every open child counts as outstanding work. The completion check is never weakened to ignore non-task children; instead, the server refuses to create a non-task node parented under a task.
