# Workflow templates

A workflow template holds the steps of a recurring job. Project workflows live as workflow files in their project repositories; shared PKB templates are `type: work` with `genre: template` (`type: template` normalizes the same) and file under `workflows/` or `<project>/workflows/`.

- **Fields**: `id` (short and stable), `parent` (where tasks are filed), `project` (omit when cross-project), and `alias` (ids of retired templates folded into it).
- **Use**: read a template by `id` or `alias` with `get_document`, then create work with `create_task` referencing it rather than editing the template.
- **Find**: `list_documents` with `genre: "template"` (or `type: "template"` / `"workflow"`), optional `project`, excluding `cancelled`.
- **Create**: search first, then call `create` with `type: "work"`, `genre: "template"`, a short `slug`, `parent`, and optional `project`. State each stage's inputs, steps and completion condition.
- **Edit**: `update_body` or `upsert_section`, passing the body only.
- **Retire**: confirm no open task needs it, add its id to the replacement template's `alias`, then `delete` it.
