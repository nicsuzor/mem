---
id: mutation-neighborhood
title: "Mutation Neighborhood: graph context in task-release responses"
type: spec
status: ready
tier: data
depends_on: [work-management]
tags: [spec, tasks, mcp, graph, ux, tokens]
---

# Mutation Neighborhood: graph context in task-release responses

## Giving Effect

- PKB MCP server (Rust, `nicsuzor/mem`): `build_mutation_neighborhood` in `src/mcp_server/handlers_task_lifecycle.rs`, used by `release_task`.
- Uses existing graph helpers: `GraphStore::get_node`, `is_blocked`, `resolve`; `graph::is_completed`, `graph::is_closed_for_hierarchy`.

## Purpose

An agent that releases a task is mid-curation: the next useful action is almost always on a neighbour. Close the parent now that its last child is done, pick up a sibling, or start a task this one just unblocked.

`release_task` returns a compact **neighborhood** alongside its confirmation: the smallest slice of the local graph an agent needs to curate related tasks in the same turn. It saves the follow-up `get_task` call. `get_task` remains the surface for full relationship context; the neighborhood is a nudge, not a dump.

Only `release_task` returns it (the dispatch-only `complete_task` shim calls the same function). `create_task`, `update_task` and the read tools do not.

## Response shape

The result is a JSON envelope (`ok`, `id`, `status`, `message`, `neighborhood`). The neighborhood is computed after the write and graph patch, so it reflects the just-applied release. Every field in it is omitted when empty, and **when the whole neighborhood would be empty (a leaf task with no parent and no dependents), the `neighborhood` key is omitted rather than sent as `null`**. This is deliberate: clients that validate replies against the cached output schema (the MCP portal) reject a `null` where the schema says object (`drop_null_neighborhood`). Callers must treat a missing `neighborhood` as "nothing to report".

```json
{
  "ok": true,
  "id": "item-1a2b3c4d",
  "status": "done",
  "message": "Released task: Implement graph status response → done (`item-1a2b3c4d`)",
  "neighborhood": {
    "parent": {
      "id": "epic-45",
      "title": "Enhance PKB MCP",
      "status": "in_progress",
      "siblings_open": 0
    },
    "children": { "closed_by_cascade": 3 },
    "unblocked": [
      { "id": "task-126", "title": "Deploy new MCP server" }
    ]
  }
}
```

### Fields

- **`parent`** — `{id, title, status}` of the parent, plus:
  - `siblings_open` — how many of the parent's other children are still open (closed means `graph::is_closed_for_hierarchy`: `done`, `cancelled`, `archived`). `0` means this was the last open child, so consider closing the parent. The agent derives this itself; no hint text is sent.
  - `siblings_sample` — up to 3 open siblings as `{id, title, status}`. Omitted when `siblings_open` is `0`. Closed siblings are never listed.

  Omitted when the task has no parent.
- **`children`** — present only when it adds something the release did not already imply:
  - `closed_by_cascade` — descendants closed by `recursive=true`, which shows the reach of a cascade.
  - `open` — children still open. Possible only when releasing to a non-closing status, so it flags descendants left behind.
- **`unblocked`** — tasks that depend on this one and are no longer blocked and not completed, as `{id, title}`, capped at 5. This is the highest-value "what next" field. It is empty when the release status does not clear the dependency (a released-but-not-done task still blocks its dependents). It is membership against the blocked set, not the claimable `ready` queue, so it includes dependents at any active status.

## Size

The neighborhood replaces a round trip, so it stays far smaller than one. Counts stand in for lists, and the only lists are capped (3 siblings, 5 unblocked). Titles are cut to 80 characters on a UTF-8 boundary. The caps are fixed, with no flags, so callers can rely on a bounded payload. Past 5 unblocked tasks the count is rarely actionable in one turn, so the cut is silent.

## Non-goals

- No multi-hop traversal, metrics or backlinks; use `get_task` or `search` for those.
- No derived prose such as hint strings or rendered trees.
