# Unlearn an Idea

Remove a falsified or superseded idea from every PKB node that carries it so stale copies stop teaching agents the old idea.

## Input

- The old idea, and the correction that replaces it, each stated in one sentence.
- The reference or source ID where the correction was established.

## Steps

1. List phrasings of the old idea: terms, synonyms, field names, and implied steps or checks.
2. Search the PKB (`search` across all node types and tiers, including `include_done: true`) for each phrasing; read each matching hit in full (`get_document` / `get_task`) and retain the nodes carrying the old idea.
3. In each retained node, delete every sentence carrying the old idea (`update_body` / `upsert_section`); where the surrounding point depends on it, restate it as the correction in current state with no historical correction notice.
4. Delete any note (`delete`) or cancel any task (`release_task` with `status: "cancelled"`) that exists solely for the old idea after moving any durable content elsewhere.
5. List external references carrying the old idea (`file:line`).
6. Re-run every search from step 2 to confirm clean removal across the PKB.

## Output

- Changed node IDs with removed sentences quoted; deleted or cancelled node IDs; external `file:line` references; final clean search results.
