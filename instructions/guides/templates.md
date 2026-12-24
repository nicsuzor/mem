---
name: Workflow templates
description: Schema and lifecycle for finding, using, creating, editing, and retiring PKB workflow templates.
---

# Workflow templates

A workflow holds the steps of a recurring job. Workflows, project-specific ones included, live in the PKB as `type: workflow` (legacy `type: template` and `type: work` with `genre: template` normalize to `workflow`) and file under `workflows/` or `<project>/workflows/`.

- **Fields**: `id` (short and stable), `parent` (where tasks are filed), `project` (omit when cross-project), and `alias` (ids of retired workflows folded into it).
- **Use**: call `claim_task(id="<workflow-id>")` (or read with `get_document` first). The server creates a datestamped `type: task` instance (`status: in_progress`, `template_id` back-reference) and leaves the workflow untouched.
- **Find**: `list_documents` with `type: "workflow"` (legacy `type: "template"` or `genre: "template"` also match), optional `project`. The listing includes `cancelled` workflows; skip them.
- **Create**: search first, then call `create` with `type: "workflow"`, a short `slug`, `parent`, and optional `project`. State each stage's inputs, steps and completion condition.
- **Edit**: `update_body` or `upsert_section`, passing the body only.
- **Retire**: confirm no open task needs it, add its id to the replacement template's `alias`, then `delete` it.
