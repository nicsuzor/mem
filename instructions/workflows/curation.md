# Curation: the scheduled tidy-up

One unattended pass over what changed since the last run. Move what is worth keeping from tasks and short-term notes into canonical notes, delete the short-term records once nothing needs them, and check how well agents find things. Success is an agent finding the current answer on its first search, with nothing durable lost. Notes follow `pkb://guides/capture`; tasks follow `pkb://guides/task-graph`.

## Start

- Work through the PKB tools only. Editing files or running a local CLI bypasses the server's write checks and history.
- Load the evaluation note: `list_documents` with tag `dreaming-eval` (create it on the first run). It holds the watermark, meaning when the last completed run finished, and the lessons so far.
- Scope the run to what changed or settled since the watermark, plus settled tasks that have reached retention. Read lists and summaries first (`list_documents` with `since`, `list_tasks` with `released_since`) and full bodies only for what you act on. If nothing changed, move the watermark and stop.

## Promote before you delete

- Work cluster by cluster with `pkb://workflows/topic-consolidation`. Sources are settled or changed tasks and short-term notes (daily notes, memories, observations, insights).
- Slim the tasks you touch to the body shape in the task-graph guide, keeping `## Ask` and `## Acceptance`. Correct a status only when a linked record clearly shows it is wrong.
- Add canonical notes that no index lists to the right `type: index` note.

## Delete what is no longer needed

- **Settled tasks** (`done`, `cancelled`): once their durable content has moved, delete each at whichever comes first, 5 days after its parent closed or 30 days after it closed itself. Date it by `released_at`, the latest release if it was reopened; use `modified` only when `released_at` is missing, because this workflow's own edits change `modified`. These periods are the user's choice; the server doesn't apply them.
- **Short-term notes**: delete once their content has been promoted.
- **Empty stubs**: delete when the note has no content and every link to it can be pointed elsewhere.
- Never delete the records listed under "Records you keep" in the capture guide. Check archive membership with `search` and `tiers: "archive"`; if you can't tell, don't delete.
- Check each source against where its content went before deleting it. Don't write logs or lists of deleted records into the PKB.
- Check with `resolve` that every link you changed resolves.

## What the run decides alone

- If a cluster's truth depends on something the PKB can't show (repository code, a live system, an unsettled dispute), leave that cluster, file a task for the user with the exact question, and finish the rest. Nobody answers a scheduled run, so questions go on the graph.
- The user's standing approval for this workflow covers exactly this scope: the edits, merges and deletes these rules allow, on records in the run's scope, excluding the records you keep. Git is the recovery. Anything wider (a change to what may be kept or deleted, or to the retention periods) goes to the user as a task with a recommendation.

## Evaluate and improve

- Judge findability from real lookups, never invented queries. If a tracing server is connected, sample the PKB searches agents made in the run window and ask of each: did the first search find the right note; did a search for something absent correctly find nothing; did a stale note or a task outrank the canonical note; did the snippet show what the note holds? Spot-check some promoted notes against their sources.
- Rewrite the `dreaming-eval` note in place: watermark, trend, lessons that still apply, links to open follow-up tasks. Leave out dated run logs.
- When the evidence shows this workflow should change, file a task proposing the change with that evidence.

## Output

The updated `dreaming-eval` note, the changed notes and tasks, follow-up tasks for open questions and proposed workflow changes, and a short run report with counts, findability results and open questions.
