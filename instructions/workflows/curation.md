# PKB Nightly Dreaming and Curation

Execute one unattended, incremental memory-consolidation pass so agents retrieve authoritative current-state knowledge on the first try with zero loss of durable or protected records.

## Orient and Incremental Scope

- **Execution surface and governance**: Run strictly via PKB (and trace-store, if available) MCP tools—never invoke a local CLI binary for reindex, lint, or local search:
  - Detect protected `archive/` records via metadata checks (`archive`/`archived` tag, `archive/` permalink/alias, `status: archived`, or `archive*` ID/parent) plus archive-tier PKB search (`search` with `tiers: "archive"`). Skip deletion whenever non-archive membership cannot be verified, keeping meeting notes, session transcripts, and real external work notes intact.
  - Date settled tasks from `released_at`, falling back to `modified` only when `released_at` is absent and skipping uncertain reopened tasks.
  - Verify modified `[[...]]` links across touched notes via direct PKB lookups (`resolve` / `get_document`).
  - Limit unattended self-edits to tightening curation and findability execution within this mandate: hold pre-edit body in working context, write via `update_body` / `upsert_section` with `expected_modified` CAS, and escalate retention, protection-boundary, or mass-cull changes via a scoped task (`create_task`) for user decision.
- **Evaluation watermark**: Search PKB documents by tag `dreaming-eval` (creating one canonical note with that tag via `create` on first run) to load the latest completed watermark and active systemic lessons.
- **Incremental delta**: Read compact metadata/summaries (`search` / `list_documents` / `list_tasks`) before full bodies (`get_document` / `get_task`) for items changed, settled, or reaching retention eligibility since the watermark, advancing the watermark strictly across completed scopes.
- **Observed trace sample**: When a trace-store MCP server is connected, query observed PKB lookup spans over the run window, grouping by session where `session.id` is present so evaluation reflects real retrieval (never synthetic queries), recording coverage, index staleness, and ranking mode.
- **Headless deferral boundary**: Skip any cluster whose truth turns on external repository code, runtime state, or unresolved external conflicts, filing a scoped task with the exact source-of-record question and completing the verified set.

## Promote Before Prune

- **Destination-first synthesis**: Promote durable knowledge from settled/changed tasks and short-term notes (`daily`, `memory`, `observation`, `insight`, untyped) into canonical topic notes before modifying or pruning sources. Halt a cluster if the destination write fails.
- **Canonical note standard**: One coherent subject per note (30-80 lines, under 8 KB, splitting omnibus notes), descriptive title, scope-bounded opening, current truth only with inline `[[wikilink]]` citations or single `source` field, omitting legacy provenance keys (`sources`, `consolidated`, `consolidated_at`, `last_reviewed`, `mined`, `maturity`), and recording merged IDs/permalinks in `alias`.
- **Topic disambiguation**: Keep distinct near-duplicate subjects separate, sharpening titles and opening scope sentences so retrieval embeddings diverge.
- **Task slimming and status hygiene**: Rewrite touched bloated tasks in place to `## Goal`, checklist (regenerating open items from the canonical note and converting actionable prose to steps first), and `## Pointers`, preserving `## Ask` and `## Acceptance` on open tasks. Flag stale statuses contradicted by linked durable records; update only on verified evidence.
- **One-way navigation indexes**: Add unindexed canonical topic notes and sub-indexes to `type: index` notes (not `type: moc`) while keeping existing `[[...]]` task markers and project-map entries intact.

## Protected Exclusions and Safe Pruning

- **Protected records**: Preserve every `archive/` record, authored `work` document, `contact` card, meeting note, session transcript, and real external work note intact even when date-stamped, extracting durable facts without deleting or auto-distilling them.
- **Settled task retention**: Slim non-protected settled tasks (`done`/`cancelled`) after extraction; delete strictly at whichever comes first: 5 days after parent closure (when parented) or 30 days after self closure (from latest settlement if reopened).
- **Stubs and short-term clutter**: Delete contentless stubs (`delete`) only after confirming zero substance and zero un-repointable inbound links; delete non-protected promoted short-term notes once no longer needed.
- **Pre-deletion verification**: Verify promotion fidelity and deletion eligibility against the full source record and hold concise pre-deletion verification notes in working context.
- **Pruning restraints**: Keep `[[...]]` link markers intact; omit deletion logs or removed-node rosters.
- **Pre-exit verification**: Verify modified `[[...]]` links resolve across surviving records; confirm every merged/retired duplicate note's ID and permalink appears on its canonical survivor's `alias` list.

## Self-Evaluation and Workflow Improvement

- **Retrieval quality rubric**: Rising `first-try-needle` hits and clean `true-negative-floor` restraint; driving down missed needles, stale/task shadows outranking canonical truth, and opaque snippets.
- **Run evaluation**: Classify observed lookup episodes from the trace window against the rubric; cold spot-check promoted canonical notes against surviving sources and pre-deletion notes.
- **Guarded workflow refinement**: Tighten verified systemic defects via `expected_modified` CAS + separate reviewer verification; revert and file a follow-on task if rejected.
- **Persistent evaluation update**: Rewrite the single canonical `dreaming-eval` note in place (30-80 lines, <8 KB: watermark, trend, active systemic lessons, open follow-on links); omit dated run logs (transient counts go only in the run report).

## Output Contract

- Rewritten `dreaming-eval` note, updated/created canonical notes, slimmed tasks, pruned clutter, verified indexes/aliases/links, review verdict on any refinement, follow-on tasks for deferred issues, and a concise run report.
