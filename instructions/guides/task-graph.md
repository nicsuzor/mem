# PKB Task Graph & CRUD Guide

Situate asks and work on the PKB task graph cleanly: parented, dependency-linked, and valued at intake without duplicating existing nodes.

## Search Before Minting

1. Search open and closed tasks (`search` with `include_done: true`, or `list_tasks`) plus related targets before creating any new task.
2. **Consolidate or resume**: Extend an open or `in_progress` task covering the same deliverable or repository scope instead of creating a duplicate.
3. **Reopen or close**: Reopen a closed task needing follow-up, or mark delivered work `done` (via `release_task`) rather than leaving tracking tasks open.
4. **Mint a new task (`create_task`)**: Use `type: "task"` (never `type: "epic"`) with a required `slug` (<= 30 chars) and concise verb-led imperative `title`. Never mint a task that adds no concrete deliverable or decision beyond existing nodes.
   - Parent session-sized tasks and follow-on work under their governing enduring component parent or multi-session initiative (`parent: <parent_id>`). Parent a child task under a session-scoped task only when the parent cannot complete without it in the same session.
   - Never parent notes or non-task nodes under a task; link them via `[[wikilink]]` or `source` instead.
   - Multi-repository asks: create one repo-scoped task (`project` set per repo) under the shared governing parent, sequencing repositories via `needs` (`depends_on`).

## Edge Taxonomy (`parent`, `needs`, `serves`)

- **`parent`**: Containment edge pointing to the governing component or initiative (must remain acyclic).
- **`needs`** (`depends_on` in tool parameters): Boolean execution prerequisite from dependent task to prerequisite task (must remain acyclic; carries no `quantum` or `probability`).
- **`serves`** (`contributes_to` / weighted link): Points strictly to priced `type: target` nodes (never task-to-task), authored exclusively on Strategic Value Carriers (enduring component parents, multi-session initiatives, or freestanding major external deliverables). Price holistically (`quantum`, `probability`, `effect: helps|harms`, `justification`, `set_by: agent-proposed`). Leaf/child tasks carry zero `serves` edges and inherit worth through `parent` or `needs`.
- **Body wikilinks**: Record contextual references exclusively as inline `[[wikilink]]`s under `## Context` or `## Pointers`—never duplicate contextual links as formal frontmatter dependency edges.

## Prohibited & Deprecated Fields

Never write deprecated or unsupported fields or edge types: `intent`, `severity`, `stakeholder`, target `worth` overrides, `set_by: user`, `supports`, `soft_depends_on`, `supersedes`, stored `alternative`/`settles` edges, `type: epic`, or leaf `serves` edges.

## Task Body, `## Ask` Immutability, & Lifecycle

- **`## Ask` immutability**: Preserve exact user words (and source/message identifier when applicable) inside `## Ask` as the immutable referent. Restate terse asks faithfully in `## Goal` without inventing certainty over unresolved ambiguity; preserve explicit relayed approvals verbatim in `## Ask`.
- **Bounded scope**: Bound `## Goal`, checklist items, and `## Acceptance` strictly to deliverables the worker completes and verifies in one session before releasing `done` (excluding post-exit external steps unless that stage is the authorized scope). Reference only durable or committed paths—never ephemeral scratch paths.
- **Dates & effort**: Record dates as `due` with `deadline_class` (`fake` default, `soft` if accepted, `hard` if explicitly hard or real-loss; never set from urgency alone). Record duration in `effort` and size in `complexity`.
- **Status lifecycle**:
  - `inbox`: Default initial status on creation.
  - `ready`: Decomposed leaf task with all `needs` prerequisites complete.
  - `queued`: Explicitly promoted and ready for execution.
  - `in_progress`: Claimed via `claim_task`.
  - `review`: Held for explicit human sign-off (`assignee: user`) after groundwork and a reasoned recommendation are recorded.
  - `done` / `cancelled` / `partial` / `failed`: Terminal or handoff states set via `release_task` (with `summary` / `completion_evidence`; `done` requires every acceptance checklist item ticked `- [x]` in the body). Write task body updates before status updates, one task at a time.

## Intake Routing & CRUD Operations

- **Duplicates & scraps**: Fold duplicate requirements into the surviving task (`update_body` / `update_task`) before deleting redundant scraps (`delete`).
- **In-place conversion**: Convert an existing note into a task via `convert_document(id=..., type="task", status=...)` followed by `update_task` / `update_body`.
- **Decomposition**: Split a parent task into dependency-ordered subtasks using `decompose_task`.
- **Unknowns & opportunities**: Model unresolved empirical questions as `classification: probe` (`needs: [<probe-id>]`), and unagreed offers as `classification: opportunity` (`status: "review"`, `assignee: "user"`, `deadline_class: "fake"` unless accepted) with options summarized in one body.
