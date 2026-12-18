# PKB Capture & Note Quality Guide

Write and maintain durable knowledge under **synthesize-not-accrete**: state current truth in synthesized prose with one canonical note per topic, without changelogs or dated layers.

## Core Invariants

- **Current state only**: Hold what is true now. Never fabricate claims, record opinions about what should have happened, or keep retrospective provenance arrays (`sources:`, `synthesized:`, `consolidated:`, `consolidated_at:`, `last_reviewed:`, `mined:`, `maturity:`) or dead citations. Cite non-trivial claims inline via `[[wikilink]]` or the single `source` field, preserving active citations when stripping legacy provenance keys.
- **Rewrite in place & keep concise (30-80 lines)**: Delete obsolete facts outright rather than annotating or quoting old text. Capture durable principles, architectural decisions, invariants, and verified findings cleanly in 30-80 lines (under 8 KB; keep atomic notes concise so sections can be rewritten whole), stripping execution trivia, line numbers, and transient timestamps.
- **Search before writing & one note per subject**: Query existing notes (`search` / `locate`) before creating or updating; keep one canonical note per subject and split omnibus notes into focused topics.
- **Protected records (never delete)**: Preserve every `archive/` record, authored `work` document, `contact` card, meeting note, session transcript, and real external work note intact even when date-stamped—extract durable facts into canonical topic notes without deleting or auto-distilling the source record.
- **Four-category retirement on sight**: Resolve, merge, correct, or delete immediately on discovery rather than deferring:
  - *Conflicting*: State the resolved current fact and delete the losing version (keep one forward-looking warning line if the retired premise would otherwise be re-derived; if unresolvable from evidence, record the open question rather than keeping both assertions as fact).
  - *Unnecessary*: Merge duplicates, overlapping fragments, or scraps into the canonical topic note, register retired IDs/permalinks in the survivor's `alias` list, and delete the redundant note.
  - *Demonstrably false*: Delete or correct claims contradicting verified live state or primary sources.
  - *Stale*: Archive or delete obsolete records after checking inbound links (never archive or cancel by age alone).
- **Targets, tasks, and bugs**: Target nodes (`type: target`) hold strategic destination and worth; task bodies are bounded work checklists, not logs; transient implementation/debug bugs do not belong in knowledge notes.

## Capture & Graph Integration

1. **Search first**: Query existing topic notes (`search`, `locate`) and scan settled tasks for unfiled durable facts.
2. **Augment canonical note or create**: Rewrite affected sections whole (`update_body` or `upsert_section`, passing body markdown only without frontmatter `---`) rather than using `edit_body` or `append` beside a sentence a new fact contradicts. Follow any `[[wikilink]]` in that section to update linked canonical notes in the same pass. Create `type: knowledge` (or `log` for dated entries) via `create` only when no canonical topic exists.
3. **Destination-first persistence**: Write the destination canonical note before rewriting or deleting any source record.
4. **Densify inline**: Place `[[wikilink]]` edges inside the prose that needs them; never add trailing `## Relationships`, `## Related`, `## See also`, or `## References` lists. Express task dependencies via graph edges, never prose.
5. **Frontmatter & placement**: `create` accepts `title`, `type`, `slug` (required, <= 30 chars), `tags`, `confidence` (0-1), and `source` (single string). Set `parent` only to a project or `type: index` node, or pass a PKB-relative artifact path in `source`; never parent notes or non-task nodes under tasks.
6. **Re-parenting & navigation**: Re-parent any note found under a task in the same pass to a project or index node (or fold it into the canonical topic note if redundant) and link it to the task via `[[wikilink]]` or `source` so the task stays unblocked. Maintain `type: index` navigation notes (never `type: moc`) for clusters of 5+ notes.

## Quality Standards & Antipatterns

Evaluate knowledge notes against five criteria:

1. **Current truth & traceable**: States what is true now directly in synthesized prose with inline `[[wikilink]]` or `source` citations, free of historical accretion logs.
2. **Grounded voice**: Rooted in concrete observations, decisions, and domain specifics rather than generic assistant exposition.
3. **Single topic**: Dedicated to one coherent subject without stray trailing sections.
4. **Concrete**: Anchored in real numbers, names, and verified behaviors rather than abstract platitudes.
5. **Right abstraction**: Generalizes enough to inform adjacent work without hardcoding transient local or ephemeral paths.

Avoid these antipatterns:
- **Stray sections** (unrelated content appended to a note—move to a dedicated note).
- **Overlap** (parallel notes on the same topic—merge into one canonical note and delete the duplicate).
- **Fabrication** (claims not supported by underlying sources).
- **Under-attribution** (unreferenced non-trivial claims).
- **Historical accretion** (session logs, changelogs, or `sources:` arrays instead of current-state synthesis).
- **Aging detail** (ephemeral version strings or tooling trivia that expire quickly).
- **Unmarked sensitive content** (unflagged personal, institutional, or financial data).
