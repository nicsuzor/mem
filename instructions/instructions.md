---
name: PKB Instructions
description: Core rules for reading, writing, searching, and updating notes, tasks, and links in the personal knowledge base (PKB).
---

Personal knowledge base (PKB): notes, tasks and the links between them for personal and academic knowledge, workflows, and PKB-tracked tasks — not local files or client memory (software-repository docs, decisions, and implementation tasks live in the owning repository and its issue tracker).

- **Find before you write.** Locate records with `search` (compact `detail` like `snippet` or `ids`), `resolve`, `locate`, `list_documents` or `list_tasks` (`search` with `mode: "literal"` finds exact strings or regex with a true `total`; plain `search` is semantic and its `total` is the candidate-pool size), then read whole records with `get_document`, `get_task` or `hydrate`; a snippet is a fragment, so open a likely record before relying on it or ruling it out. `get_document` and `get_task` omit unbounded fan-in arrays (`links_in`, `children`, `subtasks`, `blocks`, `soft_blocks`, `contributed_by`) by default and return exact `*_count` integers instead; pass `include_fan_in: true` or explicit `fields` to include them, or page through children with `list_tasks(parent=...)` / `list_documents(parent=...)`. Extend an existing note or task instead of making a second one.
- **One current note per subject.** Rewrite the affected section (`upsert_section`, or `update_body` with body only, no frontmatter) rather than adding new facts beside old ones. Ordinary notes carry no workflow authority.
- **Write the destination first.** When moving content, write the destination before editing or deleting the source.
- **Link inline** with `[[wikilinks]]`, not in a trailing list. File notes under a project or `type: index` note via `parent`; notes cannot be parented under tasks.
- **A write that returns no error has landed.** Don't read it back to check.
- **Tasks**: `create_task`, `claim_task`, `update_task`, `decompose_task`, `release_task`. `parent` is the larger task this helps finish; `depends_on` lists tasks that must be `done` first (mapped to `needs` links in the graph). Intake-only rule: see `pkb://guides/task-graph`. Releasing as `done` requires every `## Acceptance` item ticked (`- [x]`). `release_task` is synchronous and emits `task.released` (plus `task.ready` for newly unblocked tasks).
- **Feed**: `feed(project, task_id, since_seq, limit)` reads events or posts via `post_comment`. Omit `since_seq` for the newest `limit` events (chronological order); pass `since_seq` for `seq > since_seq`. Every response includes `latest_seq` (current head). Read `feed` with `since_seq` on turns and check-ins rather than polling in loops.

Read the matching guide with `get_document` and its `pkb://` id before the work it covers:
- Guides: `pkb://guides/capture` (writing and keeping notes), `pkb://guides/search` (search, literal mode, hydrate, freshness, privacy), `pkb://guides/task-graph` (tasks, links, statuses), `pkb://guides/templates` (workflow templates)
