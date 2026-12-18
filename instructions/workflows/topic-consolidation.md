# Topic consolidation

Merge the notes, memories, reviews and settled tasks on one topic into current canonical notes. For many topics in one scheduled pass use `pkb://workflows/curation`; to remove one falsified idea everywhere use `pkb://workflows/unlearn-idea`. Notes follow `pkb://guides/capture`.

## Input

- A topic, or a list of note ids.
- Optionally, findings from outside the PKB with their sources (`repo#PR`, `path:line`), for claims you can't check yourself.

## Steps

1. **Gather.** `search` for the topic, then follow links one step each way (`get_document` lists the notes that link in). Read every body in full.
2. **Sort.** Decide which note or notes will hold the topic, which notes merge into them, which tasks to slim or close, and which claims need checking outside the PKB. Keep near-duplicate subjects that really differ apart, and sharpen their titles and opening sentences so a search can tell them apart.
3. **Establish what is true now** from sources of record (tool schemas, code, merged changes, the user's own words), not by averaging the notes. If a claim can't be checked, leave its part unmerged, file a task with the exact question, and finish the rest.
4. **Write the canonical notes first.** Every fact that only one source holds either goes in or is dropped for a stated reason; pasting bodies together is not a merge. Keep the reasons behind design choices; drop dated progress, review tables and changelog narration.
5. **Retire the merged notes.** First move every durable fact each holds, including facts about other topics, to the note that owns it. Add each one's id to the survivor's `alias`, point incoming links at the survivor, then `delete` it. Finish any earlier deletion that left no alias.
6. **Tidy the topic's tasks.** Slim them to the body shape in the task-graph guide. Release delivered work as `done`. Delete a task that merely duplicates another, or exists only for a note's old content, after moving anything still live, the same way as a note.
7. **Check** with `resolve` that every link you changed resolves.

## Output

For the caller, not written into the PKB: what happened to each note and task (updated, merged and deleted, deleted, slimmed or closed, unchanged, or waiting on a question), and the open questions.
