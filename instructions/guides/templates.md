# Workflow templates

A workflow template is a note that holds the steps of a recurring job. You don't work a template itself: claiming it makes a task from it.

- A template is `type: work` with `genre: template` (`type: template` means the same). The server files it under `workflows/`, or `<project>/workflows/` when it has a `project`.
- Its fields: `id` (short and stable, such as `daily`), `parent` (where its tasks are filed), `project` (omit for a template that applies everywhere), and `alias` (ids of retired templates folded into it).

## Using a template

`claim_task` with the template's id creates a new task from it, in `in_progress`, with a `template_id` pointing back. The task copies the template's body, tags, `project`, `parent`, `assignee`, and its `depends_on` and `serves` links; its id is the template's title plus a timestamp and host. Work and release that task as usual. The template is not changed.

## Managing templates

- **Find**: `list_documents` with `type: work`, keeping those with `genre: template` that aren't `cancelled`. Read one by `id` or `alias` with `get_document`.
- **Create**: search for an existing template first. Use `create` with `type: "work"`, `genre: "template"`, a short `slug`, `parent`, and `project` if it is scoped to one. For each stage, say what it takes in, what it does and when it is finished.
- **Edit**: `update_body` or `upsert_section`, passing the body only.
- **Retire**: check that no open task depends on it, add its id to the replacing template's `alias`, then `delete` it.
