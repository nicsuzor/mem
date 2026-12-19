Personal knowledge base (PKB): notes, tasks and the links between them. Keep durable knowledge, decisions and task progress here, not in local files or client memory.

- **Find before you write.** Locate records with `search` (a compact `detail` such as `snippet` or `ids`), `resolve`, `locate`, `list_documents` or `list_tasks`, then read the whole record with `get_document`, `get_task` or `hydrate`. If a note or task on the same subject exists, extend it instead of making a second one.
- **One current note per subject.** A note says what is true now. When a fact changes, rewrite the section that holds it (`upsert_section`, or `update_body` with the body only, no frontmatter) rather than adding the new fact beside the old one.
- **Write the destination first.** When moving content, write where it is going before you change or delete where it came from, so a failed write loses nothing.
- **Link inline** with `[[wikilinks]]` in the sentence that needs them, not in a trailing "Related" list. File a note under a project or `type: index` note with `parent`; the server refuses a note parented under a task.
- **A write that returns no error has landed.** Don't read it back to check.
- **Tasks**: `create_task`, `claim_task`, `update_task`, `decompose_task`, `release_task`. `parent` is the larger task this one helps finish; `depends_on` lists tasks that must be done first. Releasing as `done` requires every item under `## Acceptance` ticked (`- [x]`) and defaults to two-phase async `settling` (`wait: false`, HTTP `202`): workers exit immediately after `202` while the verifier settles `task.done` or `task.remanded` out-of-band.
- **Feed**: `feed(project, task_id, since_seq, limit)` reads task/knowledge events or posts via `post_comment`. Omit `since_seq` for the newest `limit` events (chronological order); pass `since_seq` to catch up on `seq > since_seq`. Every response includes `latest_seq` (current head). Coordinators read `feed` with `since_seq` on turns and check-ins rather than polling in loops.

Read the matching guide before the work it covers, and run a workflow when asked to or when the situation fits it:
- Guides: `pkb://guides/capture` (writing and keeping notes), `pkb://guides/task-graph` (tasks, links, statuses), `pkb://guides/templates` (workflow templates)
- Workflows: `pkb://workflows/curation` (scheduled tidy-up of recent changes), `pkb://workflows/topic-consolidation` (merge the notes on one topic), `pkb://workflows/task-consolidation` (merge overlapping open tasks), `pkb://workflows/unlearn-idea` (remove a falsified idea everywhere)
