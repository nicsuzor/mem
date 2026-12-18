# Topic Consolidation

Aggregate and reconcile scattered notes, memories, review documents, and settled task records on a single topic into current-state canonical notes.

## Input Contract

- **Target seed**: Topic query/domain scope for closed-component discovery, or a pre-supplied cluster of candidate node IDs.
- **Primary-source verification brief** (optional): Source-attributed findings (`repo#PR`, `path:line`) for claims outside the direct inspection surface.
- **Boundary**: Use `pkb://workflows/curation` for multi-cluster batch sweeps, and `pkb://workflows/unlearn-idea` for eradicating a single falsified claim.

## Stage 1 — Seed & Inventory the Working Set

1. Assemble the closed component using semantic and lexical `search` plus one-hop incoming/outgoing links (`get_document` / `locate`).
2. Read complete node bodies and incoming link sources without truncation.
3. Partition into: canonical target note(s), overlapping/narrow nodes to merge and retire, tasks to slim/close, and load-bearing external claims requiring source-of-record verification.

## Stage 2 — Establish Current Truth from Sources of Record

1. Verify before synthesizing (never average conflicting notes): check live tool schemas, graph records, merged PRs/issues/releases, and supplied primary-source briefs.
2. **Headless deferral boundary**: Leave unverified external claims/clusters unconsolidated, record the exact source-of-record question as a blocked prerequisite, and complete the verified subset.
3. Custodian owns survival, structure, links, and aliases.

## Stage 3 — Destination-First Synthesis & Graph Cleanup

1. Write canonical note(s) first (`update_body` / `upsert_section` / `create`): complete current truth with inline primary-source citations; strip dated progress blocks, historical review tables, changelog narration, and prohibited frontmatter keys (`sources`, `consolidated`, `consolidated_at`) while keeping durable design rationale.
2. Register every merged/retired node's ID and permalink in the survivor's `alias` list; repoint incoming links.
3. Delete redundant nodes (`delete`) only after durable content and aliases live on the survivor (complete any prior partial deletions missing aliases).
4. Slim and reconcile topic tasks to `## Goal`, checklist (rebuilt from the canonical note, converting actionable prose to steps before stripping), and `## Pointers`; transition verified-merged stale tasks to `done` (`release_task`).

## Exit Criteria & Output Contract

- Every verified node accounted for (`canonical updated`, `merged + deleted`, `deleted`, `task slimmed/closed`, `verified unchanged`, `deferred pending source verification`), clean frontmatter, complete aliases, zero broken links, disposition table, and checked argument block.
