---
name: Workflow templates
description: Schema and lifecycle for finding, using, creating, editing, and retiring PKB workflow templates.
---

# Workflow templates

A workflow holds the steps of a recurring job. Workflows, project-specific ones included, live in the PKB as `type: workflow` (legacy `type: template` and `type: work` with `genre: template` normalize to `workflow`) and file under `workflows/` or `<project>/workflows/`.

- **Fields**: `id` (short and stable), `parent` (where tasks are filed), `project` (omit when cross-project), and `alias` (alternative lookup names, not record ids).
- **Use**: read the workflow with `get_document(id="<workflow-id>")` and create a new task with `create_task`, copying the relevant body, tags, `project`, `parent`, `assignee`, and `depends_on` / `serves` links. Work and release that task as usual; the workflow is left untouched. (`claim_task` only claims `type: task` nodes in place.)
- **Find**: `list_documents` with `type: "workflow"` (legacy `type: "template"` or `genre: "template"` also match), optional `project`. The listing includes `cancelled` workflows; skip them.
- **Create**: search first, then call `create` with `type: "workflow"`, a short `slug`, `parent`, and optional `project`. State each stage's inputs, steps and completion condition.
- **Edit**: `update_body` or `upsert_section`, passing the body only.
- **Retire**: confirm no open task needs it, point every link to its id at the replacement template, then `delete` it.
