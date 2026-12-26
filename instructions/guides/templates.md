---
name: Workflow templates
description: Schema and lifecycle for finding, using, creating, editing, and retiring PKB workflow templates.
---

# Workflow templates

A workflow holds the steps of a recurring job. Workflows, project-specific ones included, live in the PKB as `type: workflow` (legacy `type: template` and `type: work` with `genre: template` normalize to `workflow`) and file under `workflows/` or `<project>/workflows/`.

- **Fields**: `id` (short and stable), `parent` (where tasks are filed), `project` (omit when cross-project), and `alias` (alternative lookup names, not record ids).
- **Use**: workflows are read with `get_document(id="<workflow-id>")` and left untouched. To apply one to work, place a task with `create_task` using intake sections (`pkb://guides/task-graph`) and have a workflow composer assemble `## Instructions` and `## Appendix: Sources` onto that task body — non-composer surfaces do not copy workflow prose into task bodies. (`claim_task` only claims `type: task` nodes in place.)
- **Find**: `list_documents` with `type: "workflow"` (legacy `type: "template"` or `genre: "template"` also match), optional `project`. The listing includes `cancelled` workflows; skip them.
- **Create**: search first, then call `create` with `type: "workflow"`, a short `slug`, `parent`, and optional `project`. State each stage's inputs, steps and completion condition.
- **Edit**: `update_body` or `upsert_section`, passing the body only.
- **Retire**: confirm no open task needs it, point every link to its id at the replacement template, then `delete` it.
