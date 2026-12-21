# Capturing and keeping knowledge

Write knowledge so the next agent finds the current answer on its first search. The rule is synthesize-not-accrete: one note per subject, saying what is true now, rewritten in place.

## What is worth keeping

Keep facts that still matter after the task ends: system constraints or invariants, findings with verified causes, standing decisions, and domain concepts. Task or project procedures belong in project repository workflow files or `genre: template` records, never ordinary knowledge notes. Leave out narration (what was tried, logs, diffs, commit hashes), checklist state, and facts another note already holds.

## Writing a note

- Search first (`search`, `locate`) and extend the owning note; create a `type: knowledge` note (or `log` for dated records such as meetings) only when none exists.
- Rewrite the affected section whole instead of adding a contradicting fact with `edit_body` or `append`. Update linked notes affected by the change in the same pass.
- Delete what is no longer true rather than marking it old. Omit changelogs, dated update blocks, and provenance fields (`sources:`, `consolidated:`, `last_reviewed:`); git keeps history.
- State concrete observations (names, numbers, verified behaviour), cited inline with `[[wikilinks]]` or `source`. Keep one subject per note; `knowledge` and `index` bodies cap at 8,000 bytes (split by subject rather than cutting facts).
- Omit expiring detail (line numbers, scratch paths, version strings, timestamps). Tag personal, financial or confidential notes `sensitive` so default `search` and `hydrate` exclude them.

## Putting right what you find

- **Conflicting**: keep the evidence-backed fact and delete the other, or record an open question if unsettled.
- **Duplicate**: merge into the owning note, add the old id to the survivor's `alias` list (`update_task` sets `alias` on any note), then delete it.
- **False or superseded**: correct or delete it. Mark `status: archived` only on records the user asked to keep or evidence a current note cites; age alone never justifies archiving or deleting.
- Never strip link markers when deleting a note: repoint them at the survivor or keep the old id in `alias`.

## Records you keep

- Keep `archive/` files, meeting notes, and notes about real external work even when date-stamped; extract durable facts into topic notes and leave the record intact.
- Authored work (manuscripts, grant applications, reviews, legal cases) is the user's text: edit when asked, never rewrite, merge or condense while tidying.

## Placement

- Set `parent` to a project or `type: index` note (move any note parented under a task and link it from the task instead). Maintain `type: index` notes for browsing clusters; never use unknown `type: moc`.
