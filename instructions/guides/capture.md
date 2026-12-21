# Capturing and keeping knowledge

Write knowledge so the next agent finds the current answer on its first search. The rule is synthesize-not-accrete: one note per subject, saying what is true now, rewritten in place rather than added to.

## What is worth keeping

A fact earns a place in a note when it will still matter after the task that produced it is finished: a constraint or invariant of a system, a finding with a verified cause, a standing decision, or a domain concept. Leave out narration (what was tried, logs, diffs, commit hashes), checklist state, and anything a note already says. How to do something is not a note: a procedure for any project is a workflow (`pkb://guides/templates`), and knowledge or procedure for one codebase goes in that repository's docs.

## Writing a note

- Search first (`search`, `locate`) and add to the note that owns the subject. Create a `type: knowledge` note (or `log` for dated records such as meetings) only when no note does. Use only the seven types: `knowledge`, `index`, `log`, `contact`, `work` (authored writing, workflows, specs), `task`, `target`. A spec (`work`, `genre: spec`) states the current intended design only: no history, proposals or decision narrative.
- Rewrite the affected section whole. Don't use `edit_body` or `append` to put a new fact next to the sentence it contradicts. If the change affects notes the section links to, update them in the same pass.
- State the current fact and delete what is no longer true rather than marking it old. No changelogs, "Update"/clarification notes, appended log, report or verdict sections, and no frontmatter beyond the fields the write tools take (no `sources:`, `consolidated:`, `last_reviewed:`); git keeps the history.
- Write from concrete observations (names, numbers, verified behaviour), not generic explanation, and leave out detail that expires quickly (line numbers, scratch paths, version strings). Cite non-trivial claims inline with a `[[wikilink]]` or the note's `source` field.
- Keep each note to one subject. The server rejects a `knowledge` or `index` body over 8,000 bytes; when a note outgrows that, split it by subject rather than cutting facts.
- Tag personal, financial or confidential notes `sensitive`; default `search` and `hydrate` then leave them out.

## Putting right what you find

When you come across a problem in the notes you are working with, fix it in the same pass:

- **Conflicting**: keep the fact the evidence supports and delete the other. If the evidence can't settle it, write it as an open question, not as two facts.
- **Duplicate**: merge it into the note that owns the subject, add its id to the survivor's `alias` list (`update_task` sets `alias` on any note) so links to it still resolve, then delete it.
- **False**: correct it or delete it.
- **Superseded** (an old progress summary, a status that no longer holds): delete it. Mark `status: archived` only on records the user asked to keep or evidence a current note cites. Age alone is no reason to archive or delete anything.

Never fix a link to a deleted note by removing the link markers: point it at the survivor or add the old id to the survivor's `alias`.

## Records you keep

- Don't delete anything under `archive/`, meeting notes, or notes about real external work (as opposed to framework and development work), even when date-stamped: they are the user's record of what happened. Take durable facts out of them into topic notes and leave the record as it is.
- The user's own authored work (manuscripts, grant applications, reviews, legal cases) is their text: edit it when asked, but don't rewrite, merge or condense it while tidying.

## Placement

- Set `parent` to a project or a `type: index` note. If you find a note parented under a task, move it to a project or index note and link it from the task instead.
- Keep `type: index` notes that list each cluster of related notes, so a cluster can be browsed as well as searched. Don't use `type: moc`; the server doesn't know it.
