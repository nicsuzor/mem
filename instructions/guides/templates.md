# PKB Workflow Templates Guide

Manage, inspect, author, edit, retire, and instantiate composable workflow templates stored in the PKB.

## Template Schema & Storage

A workflow template holds the canonical body and metadata for a recurring workflow. Templates are **never** worked or completed directly—they are instantiated into task records.

- **Node representation**: `type: work` with `genre: template` (legacy `type: template` nodes are also recognized).
- **Key fields**:
  - `id`: Short, stable slug (e.g. `daily`, `curation`, `retrospective`).
  - `type`: `work` (with `genre: template`) or legacy `template`.
  - `parent`: Container node where spawned instances are parented.
  - `project`: Optional project scope; omit or leave `null` for global/universal PKB templates.
  - `alias`: Superseded slugs folded onto a surviving template so old identifiers resolve cleanly.
  - `template_id`: Added automatically on spawned instances to reference the source template.
- **File placement**: Templates live under `workflows/<id>.md` (or `<project>/workflows/<id>.md` when scoped to a `project`).

## Resolution Tiers & Precedence

When resolving a template by slug, higher tiers shadow lower tiers completely rather than merging text across tiers:

1. **Workspace-local overrides** (`.agents/templates/<slug>.md` when present in a repository).
2. **Project-scoped PKB templates** (`project: "<project>"`; matching `<project>-<slug>` or `<slug>`).
3. **Global PKB templates** (`project: null`).
4. **Built-in / server defaults** (such as `pkb://workflows/*` resources).

## Instantiation

Call `claim_task(id="<template-id>")` to spawn a fresh task instance. The server creates a datestamped `type: task` copy (`<slug>-<YYYYMMDD>-<HHMMSS>-<host>`) with `status: in_progress` and a `template_id` back-reference, inheriting the template's body, tags, `project`, `parent`, and (when present) `intent`, `consequence`, `contributes_to`, `depends_on`, `goal_type`, and `assignee`. Work and release the spawned instance normally via `update_task` / `release_task` while leaving the template untouched.

## CRUD & Lifecycle Operations

- **List**: Query template nodes via `list_documents` / `search` (`type: "work"` or `type: "template"`), excluding datestamped instances (`-*-\d{8}-*`) and `status: cancelled`. Verify each template has a concise description opening with its execution role (`Worker:`, `Review:`, `Planning:`, or general usage).
- **View**: Resolve by `id` or `alias` in tier precedence order before loading the full body with `get_document`.
- **Create**: Search existing coverage first to avoid duplicates. Use `create` with `type: "work"`, `genre: "template"`, short `slug`, `parent`, optional `project`, and clear stage contracts, obligations, and exit criteria without hardcoding neighbor workflow names.
- **Edit**: Update the template body in place via `update_body` or `upsert_section`—pass only the markdown body below the closing `---` to avoid duplicating frontmatter.
- **Retire**: Confirm no active governing tasks depend on the template, fold its slug into the superseding template's `alias` list, and remove the retired node with `delete`.
