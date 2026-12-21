# Unlearn an idea

Remove a falsified or superseded idea from every PKB note and task that carries it, so stale copies stop teaching agents the old idea.

## Input

- The old idea and the correction that replaces it, each in one sentence.
- Where the correction was established (a source or note id).

## Steps

1. List the ways the old idea is expressed: terms, synonyms, field names, and the steps or checks it implies.
2. Search for each one across everything (`search` with `tiers: "all"` and `include_done: true`). Read each hit in full and keep the ones that carry the idea. Leave the user's own writing (their work, drafts and meeting notes) and source records (transcripts, interviews, verbatim records, source captures and raw research data) as they are, and list them. Every other note and task is editable, archived or not.
3. Give the caller the ids and count of the notes and tasks to change. Change more than one only once the caller approves that list.
4. In each, delete every sentence carrying the old idea (`upsert_section` or `update_body`). Where the surrounding point depends on it, state the correction as current fact, with no note that it was corrected. Delete a note or task that exists only for the old idea, after moving anything durable it holds.
5. List places outside the PKB that carry the old idea (`file:line`), then run every search from step 2 again to confirm nothing editable is left.

## Output

For the caller: the changed ids with the removed sentences quoted, the deleted ids, the records left as they are, the outside references, and the final search results.
