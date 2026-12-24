---
name: Capturing and keeping knowledge
description: Standards for writing, updating, consolidating, and placing PKB notes so each subject has one current record.
---

# Capturing and keeping knowledge

Write knowledge for the human reader first so the next reader or agent finds the current answer on first search. The rule is synthesize-not-accrete: one note per subject, saying what is true now, rewritten in place.

## What is worth keeping

Keep facts that still matter after the task ends: system constraints or invariants, findings with verified causes, standing decisions, and domain concepts. How to do something is never a note or task: a procedure for any project is a workflow (`pkb://guides/templates`), and knowledge or procedure for one codebase goes in that repository's docs. Leave out narration (what was tried, logs, diffs, commit hashes), checklist state, and facts another note already holds.

When cleaning mixed records, extract durable domain or user facts into their owning canonical notes before stripping leaked agent instructions, tool recipes, ephemeral host or container paths, or mechanical byte and count quotas.

## Writing a note

- Search first (`search`, `locate`) and extend the owning note; create a `type: knowledge` note (or `log` for dated records such as meetings) only when none exists. Use only the eight types: `knowledge`, `index`, `log`, `contact`, `work` (authored writing, specs), `workflow`, `task`, `target`. A spec (`work`, `genre: spec`) states the current intended design only: no history, proposals or decision narrative.
- Keep each primitive strictly in its role: `type: contact` holds people and organisations (never topic notes), and `type: index` holds clean thematic routing lists of annotated links without third-person dossier prose, raw tables, scope or maintenance boilerplate, telemetry counters, or missing-note tombstones.
- Rewrite the affected section whole instead of adding a contradicting fact with `edit_body` or `append`. Update linked notes affected by the change in the same pass.
- Delete what is no longer true rather than marking it old. Omit changelogs, update notes, appended log, report or verdict sections, and extra frontmatter keys (`sources:`, `consolidated:`, `last_reviewed:`); git keeps history.
- Also omit raw merge dividers (`## Merged from:`), embedded YAML frontmatter inside bodies, consecutive duplicate headings, and coexisting pre- and post-event contradictions. This applies to task bodies too.
- State concrete observations (names, numbers, verified behaviour), woven inline with readable `[[id|phrase]]` wikilinks or `[label](url)` links (never trailing link dumps), reserving footnotes (`[^1]`) for low-level provenance. Keep one subject per note; `knowledge` and `index` bodies cap at 8,000 bytes (split by subject rather than cutting facts).
- Omit expiring detail (line numbers, scratch paths, version strings, timestamps). Tag personal, financial or confidential notes `sensitive` so default `search` and `hydrate` exclude them.

## Putting right what you find

- **Conflicting claims** resolve to the evidence-backed fact (deleting the other), or record an open question if unsettled.
- **Duplicates and renames** merge into the owning note only after verifying zero cross-graph `id` or `alias` collisions; add retired IDs or slugs to the survivor's `alias` list (`update_task` sets `alias` on any note), repoint `parent` and `depends_on` edges (dropping self-links, duplicates, and edges involving `cancelled` tasks), then delete the retired source.
- **False or superseded claims** are corrected or deleted. Mark `status: archived` only on records the user asked to keep or evidence a current note cites; age alone never justifies archiving or deleting.
- Never wrap live `[[wikilinks]]` inside inline code backticks: code spans bypass `pkb lint` link validation and render as code literals rather than navigable links.
- Never silence broken links by stripping brackets into bare or backticked opaque IDs: repoint to the live target, restore a wrongly deleted enduring node from git history when inbound links show enduring value, or rewrite retired ephemeral task references into plain prose.

## Records you keep

- Keep `archive/` files, meeting notes, and notes about real external work even when date-stamped; extract durable facts into topic notes and leave the record intact.
- Authored work (manuscripts, grant applications, reviews, legal cases) is the user's text: edit when asked, never rewrite, merge or condense while tidying.

## Placement

- Pass `dir` on `create` or `convert_document` to place notes in their owning semantic domain directory rather than generic format buckets or ID-prefix folders (`create_task` routes new tasks to `<parent domain>/tasks/`, falling back to `<PKB_DEFAULT_DOMAIN>/tasks/`, an existing `<project>/tasks/`, or `tasks/` without creating ID-prefix folders).
- Set `parent` on notes to a project or `type: index` note (move any note parented under a task and link it from the task instead), and index every unrouted canonical note under its owning `type: index` map; never use unknown `type: moc`.
