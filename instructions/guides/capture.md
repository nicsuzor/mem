---
name: Capturing and keeping knowledge
description: Standards for writing, updating, consolidating, and placing PKB notes so each subject has one current record.
---

# Capturing and keeping knowledge

The rule is synthesize-not-accrete: one note per subject, stating what is true now, rewritten in place. Full rules and rationale live in `specs/pkb-rules.md`; this guide is the terse write-time checklist.

## What belongs in the PKB

Keep durable personal and domain knowledge: verified causes, standing personal or academic decisions, domain concepts, mental models, and live open tensions. Keep out narration (logs, diffs, commit hashes, checklist state), facts another note already holds, software-repository documentation or codebase decisions (which belong in that repository's docs or decision records), and procedures (cross-project procedures are `type: workflow` notes per `pkb://guides/templates`; single-repo procedures live in that repo's docs).

When cleaning mixed records, extract durable facts into their canonical notes before stripping leaked agent instructions, tool recipes, ephemeral paths, or mechanical quotas.

## Writing a note

- Search first (`search`, `locate`) and extend the owning note; create `type: knowledge` (or `type: log` for dated records) only when none exists. Use only the eight canonical types: `knowledge`, `index`, `log`, `contact`, `work`, `workflow`, `task`, `target`. A spec (`work`, `genre: spec`) states current intended design only.
- Keep primitives in role: `contact` holds people and organisations; `index` holds annotated routing lists without dossier prose, tables, boilerplate, counters, or tombstones.
- Rewrite affected sections whole instead of appending contradictions; update linked notes in the same pass.
- Delete superseded facts rather than keeping "old/updated" sections, changelogs, merge dividers (`## Merged from:`), embedded frontmatter, duplicate headings, or unsupported frontmatter keys.
- Use concrete facts with inline `[[id|phrase]]` wikilinks or `[label](url)` links (never trailing link dumps), and footnotes (`[^1]`) for low-level provenance. Cap `knowledge` and `index` bodies at 8,000 bytes (split by subject rather than dropping facts).
- Omit expiring detail (line numbers, scratch paths, version strings, timestamps). Tag personal, financial, or confidential notes `sensitive` so default `search` and `hydrate` exclude them.

## Fixing defects

- **Conflicting claims**: resolve to the verified fact and delete the other, or open an `## Open conflict` block if unsettled.
- **Duplicates and renames**: verify zero cross-graph `id`/`alias` collisions first; keep alternative names, but not retired record IDs, in the survivor's `alias` list (`update_task` sets `alias` on any note), repoint every link to a retired ID at the survivor, including `parent` and `depends_on` edges, then delete the retired source.
- **Superseded records**: correct or delete. Set `status: archived` only for records the user asked to keep or evidence cited by a current note — never for age alone.
- **Wikilinks**: never wrap live `[[wikilinks]]` in backticks, and never silence broken links by stripping brackets. Repoint to the live target, restore wrongly deleted enduring nodes from git history, or rewrite retired ephemeral task references as plain prose.

## Records to leave intact

- Preserve `archive/` files, meeting notes, and records of external work; extract durable facts into topic notes without deleting the record.
- Authored `work` (manuscripts, grants, reviews, legal cases) is edited only when asked — never rewritten, merged, or condensed during tidying.

## Placement

- Pass `dir` on `create` or `convert_document` to place notes in their owning domain directory rather than generic format or ID-prefix folders (`create_task` routes new tasks to `<parent domain>/tasks/`, falling back to `<PKB_DEFAULT_DOMAIN>/tasks/`, an existing `<project>/tasks/`, or `tasks/` without creating ID-prefix folders).
- Set `parent` to a project or `type: index` note (never a task; link from the task instead), and list unrouted canonical notes under their owning `type: index` map. Never use unknown `type: moc`.
