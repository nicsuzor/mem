---
name: Workflow templates
description: Schema and lifecycle for finding, using, creating, editing, and retiring PKB workflow templates.
---

# Workflow templates

A workflow template holds the steps of a recurring job. Project workflows live as workflow files in their project repositories; shared PKB templates are `type: work` with `genre: template` (`type: template` normalizes the same) and file under `workflows/` or `<project>/workflows/`.

- **Fields**: `id` (short and stable), `parent` (where tasks are filed), `project` (omit when cross-project), and `alias` (ids of retired templates folded into it).
- **Use**: call `claim_task(id="<template-id>")` (or read with `get_document` first). The server creates a datestamped `type: task` instance (`status: in_progress`, `template_id` back-reference) and leaves the template untouched.
- **Find**: `list_documents` with `genre: "template"` (or `type: "template"` / `"workflow"`), optional `project`. The listing includes `cancelled` templates; skip them.
- **Create**: search first, then call `create` with `type: "work"`, `genre: "template"`, a short `slug`, `parent`, and optional `project`. State each stage's inputs, steps and completion condition.
- **Edit**: `update_body` or `upsert_section`, passing the body only.
- **Retire**: confirm no open task needs it, add its id to the replacement template's `alias`, then `delete` it.
