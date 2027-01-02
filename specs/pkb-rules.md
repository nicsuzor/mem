---
id: pkb-rules
title: "PKB Rules: what the PKB holds and how it is written, linked, maintained and ranked"
type: spec
status: approved
created: 2026-10-04
tags:
  - pkb
  - rules
  - graph-hygiene
  - prioritisation
  - spec
---

# PKB Rules

The rules for the personal knowledge base (PKB): what it may hold, how a node is written and linked, what curation may merge, delete or archive, how agents read and write it, and how importance is assigned. The PKB holds facts only; rules about the PKB live here.

Other specs hold the mechanisms these rules sit on, and this one does not restate them:

| Mechanism | Where |
| --- | --- |
| Flow rule, its stored fields and the `display_cmp` ordering | `specs/flow-rule.md`, `specs/pkb-flow-engine.md`, `specs/ranking.md` |
| Node types, `classification`, size limits, the `work` consolidation rule | `specs/pkb-type-taxonomy.md` |
| Status values, transitions, edge semantics | `references/TAXONOMY.md` |
| MCP tools and write-path mechanics | `specs/pkb-server-spec.md`, `AGENTS.md` |
| CRUD, capture, search, and task-graph guides | `instructions/` (workflows live in PKB `type: workflow` notes) |

Where a PKB note and this repository disagree, the repository wins.

---

## 1. What the PKB holds

### 1.1. Current facts only

The PKB holds what is true now: one canonical document per topic, densely linked, findable. It does not hold:

- **logs**: dated entries, progress stacks, resume sections, execution traces;
- **event records**: what happened, when, in what order;
- **narration of work done**: "we tried X, then Y, then discovered Z". The finding is durable; the story of arriving at it is not;
- **rules about how the PKB or its agents work**. Those live in specs, agent definitions and the always-on axioms. A rule copied into the PKB cannot be kept in step with its source, so it becomes drift with a delay on it. Never file behavioural rules or operational constraints as standing-decision or `memory` nodes;
- **procedures**: how to do a job that applies to any project is a workflow (`type: workflow`); knowledge or procedure for one codebase lives in that repository's docs.

That material belongs in audit logs, session transcripts and git history. Episodic material in the PKB displaces what a reader came for.

A date is durable when it is part of the fact: a deadline, a decision's provenance, a measurement's vintage. What is barred is the dated *entry*, not the dated *fact*. Test: does a reader who never cared what happened still need the date to use the fact?

### 1.2. The log/knowledge boundary and corpus tiers

The log tier records what happened and is never revised. The knowledge tier records what is true and is revised the moment it stops being. Test: anything whose correctness depends on when it was written belongs in the log tier. Every knowledge node must be currently true; admitting historically-true nodes means a search hit can no longer be assumed current.

The PKB may hold pointers into the log and claims derived from it, never copies. A claim crosses into knowledge, with a citation, only when it passes the durability bar (Section 3.1).

Session transcripts are never PKB nodes. A task quotes only the user's words that authorise it, under `## Ask`, with the message id.

**Corpus tier** is derived from metadata and location; there is no `tier:` field.

- `archive`: any document with `status: archived` (case-insensitive), and any document inside a folder named `archive` or `archived` (case-insensitive, at any depth; the file name never counts). Archive overrides `log`.
- `log`: any non-archived document whose canonical type is `log` (including `daily`, `meeting`, `session-log`, `transcript`, `verbatim-log`; `workflow` / legacy `template` is never `log`).
- `knowledge`: everything else, including active and closed tasks.

These are the only two archive markers; no parallel archive fields exist. Archived and log material stays in place, hidden from default search and hydration (except `type: daily` entries within 14 days in `hydrate`), and reachable on request via `tiers`. Nothing is moved out of the PKB by an archive script. `pkb lint --fix` migrates retired marker tags into this scheme and fills a missing `date` on `daily` notes (`doc-tier-legacy-marker`, `doc-daily-no-date`).

Documents tagged `confidential`, `private` or `sensitive`, or stored in a folder named `sensitive`, stay in the corpus but are excluded from retrieval unless `include_private: true` is passed to `search`, and are never surfaced by `hydrate`.

### 1.3. The flat-file test

Apply before creating any new store, ledger, digest or generated `.md` artifact. A generated flat file is legitimate only as a rendered view that is:

1. **bounded by construction**: its size is capped by its definition, not by how long the job has run;
2. **stamped with generation time**, so staleness is visible;
3. **read by something that would visibly break** if it went stale.

If the artifact is the only copy of its content, it is appended, never regenerated: a regenerating writer over a sole copy loses data. An unread view is cost with no reader. These tests prevent a shadow corpus of flat files carrying stale doctrine that agents load as current.

---

## 2. Writing a node

### 2.1. One correct current version, rewritten in place

**A fact that is no longer true is deleted, not annotated.** This governs every note and task body an agent writes.

Barred:

- "Superseded" / "historical" sections kept below the current version;
- changelogs and dated append-only layers ("REVISED <date>", "Update:" or clarification notes, progress stacks, resume, log, report, verdict or handback sections);
- raw merge dividers (`## Merged from:`), embedded YAML frontmatter blocks inside bodies, consecutive duplicate headings produced by repeated section writes, and coexisting pre- and post-event claims that contradict each other;
- frontmatter keys no write tool takes (provenance, run or session bookkeeping);
- corrections that quote what the node used to say. Delete the old claim;
- retained losing options with their refutations, where the option is not a live temptation.

**Extracting durable facts precedes stripping plumbing**: when a document mixes durable domain or user facts with leaked agent instructions, tool recipes, ephemeral local or container paths, or mechanical byte and count quotas, move the durable facts into their owning canonical notes first before removing the operational plumbing.

**One narrow carve-out.** Where a retired premise would otherwise be re-derived by the next reader, keep one line of warning beside the claim it retires, and delete the derivation. Test: does a reader who never knew the old version still need this sentence to avoid walking back into it?

Corrections go where the claim is, never below it: a claim at the top with its retraction at the bottom sits at two depths, and chunked retrieval returns the stale half.

Deleting is safe because git, session transcripts and audit logs hold the history. Two notes on one topic are a defect even when both are true: reconcile them into one document that states the resolution. Capture at the resolution you have and refine in place; incompleteness is no reason to withhold a node.

### 2.2. Contradictions

When two sources disagree, the note states the resolved fact, not the disagreement. A contradiction no checkable source settles is put to the user: one `## Open conflict` block at the top of the canonical note holds both claims and the evidence that would settle them, and the note is tagged `open-conflict`. Remove the block when settled. Filing both claims elsewhere and moving on is not a resolution.

### 2.3. A task is a unit of work, not a store of knowledge

A task body's intake sections hold what is to be done (ask, goal, optional `## Next step` stating one short plain sentence replaced in place for the human-facing immediate unblocking move rather than a progress stack or machine status, context when needed, acceptance criteria, output when distinct, pointers); execution steps (`## Instructions` and `## Appendix: Sources`) are assembled from actual workflow templates solely by a workflow composer, never copied or invented at intake. The body is rewritten when the work changes, never corrected by appending below stale text. Acceptance criteria, once set, are kept as written so delivery can be checked against the ask.

Durable facts found while doing the work are extracted into knowledge notes. A task body that accumulates unconsolidated observations is the defect. Every writer who sees one repairs it in that pass: closure, a second need for the fact, and a consolidation sweep all trigger extraction, and a later sweep is no excuse to leave a body unconsolidated now.

### 2.4. Reviews are PKB nodes, written as advice

A completed review the user commissioned (a draft, a grant application, a PR, a plan) is durable knowledge and is written into the PKB as it is produced; a scratch copy may sit alongside but never instead. A brief commissioning a review names the PKB node as the artifact, not a file path; otherwise the review lands nowhere.

An agent's review verdict is advice, never a ruling, and is recorded so it cannot later be read as one:

1. Name the author and standing with the verdict ("three agents reviewing blind reached REJECT", not "REJECT").
2. Never state a verdict as an outcome: "recommends closing", never "rejected, not merged".
3. Keep each finding separable from the disposition, so it survives the verdict being overturned.
4. The disposition is unknown until the owner acts; where the artifact carries the truth (a PR's `mergedBy`, `state`), cite it.
5. When a do-not-merge verdict sits on a node whose PR has since merged, delete the verdict, re-check each blocker it named against the merged base, and return whatever the merge did not settle to `inbox`.

The tell is a downstream task whose premise is "this was rejected and shipped anyway". Treat it as a defect in the record until the artifact is checked.

### 2.5. Node ids

Resolution looks up claimed identity (frontmatter `id:`, explicit `permalink:`) before derived keys (filename stem, id prefix), then title. Matching is exact at every tier; same-tier collisions break deterministically and are logged as ambiguous. Collisions are visible, not impossible, so:

- Never mint a bare-word id that an existing file's name already produces. Auto-generated `<slug>-<hex>` ids are safe.
- Write a whole id in `parent:`, never a shorthand the resolver must widen.
- Never duplicate an explicit `permalink:` across nodes.
- Omit `alias` and `permalink` on new nodes. `alias` holds alternative lookup names other than record ids: add one only when other names may still be used to find the node, checking across the entire graph first that the added value causes zero `id` or `alias` collisions (including against root domain task ids). When records merge, a record is retired or an id changes, repoint every link to the old id at the surviving record and drop the old id.
- A filename stem is frozen at creation; frontmatter `id:` and `title:` are authoritative.

### 2.6. Linking

Every frontmatter edge field is parsed on every node type. Which field means what is in `references/TAXONOMY.md` ("Edge Semantics and Cycle Policy"). Authoring rules:

- **`parent` says where a node lives; a `serves` link says what it is for** (`links`, labels and values in the link-schema section of `specs/flow-rule.md`). A dangling `parent` makes the node an orphan.
- **Targets are never parents.** Work reaches a `target` through a `serves` link.
- **Load-bearing relations go in frontmatter**: `parent`, `depends_on`, `links`, `supersedes`. `contributes_to` and `soft_depends_on` are legacy keys the migration converts to links; don't write them. Never write `superseded_by`; it is the computed reverse.
- **Readable inline body wikilinks** (`[[id|readable phrase]]`, with Markdown footnotes `[^1]` for low-level technical provenance) carry context and serve as the only "see also" edge mechanism on every node type, keeping reference-tier nodes off the orphan list.
- **Inline code backticks around `[[wikilinks]]`** are barred because code spans bypass `pkb lint` link validation and render as code literals rather than navigable links.
- **Broken references and dead edges** are never silenced by stripping brackets into bare or backticked opaque ids. Repoint a broken reference to its live survivor, restore a wrongly deleted enduring node from git history when inbound links show enduring value, or rewrite a retired ephemeral task reference into plain prose; remove dangling edges and edges to or from `cancelled` tasks.
- **Never author inert relations**: a `related:` or `goals:` field, or a `## Related` / `## See also` / `## References` heading. None builds an edge.
- **Refer to documents by id or wikilink, never by filesystem path.** Where a path is unavoidable, make it relative to the PKB root.
- **Wire at the highest node where the answer is the same for everything beneath it.** Members that would all take the same link value and justification are one obligation: wire their shared container once. Per-leaf edges on fungible members invent a discrimination that does not exist. Members with their own contribution and ship risk carry their own edges.
- **A deliverable that is one instance of a recurring class** (a release, a report, a dashboard) wires to a class-level production target, not to a goal (over-aggregates), a project epic (couples the output to one application) or a vague container (no priced target worth to propagate).

Why edges matter: a node with no link to a priced target is worth zero and is invisible to prioritisation, and orphaned work cannot be sequenced. The agent that creates a node places it.

### 2.7. Importing material

Imported material (documents, old notes, transcripts) is valued mostly for the connections it reveals between existing nodes. Ask what a source connects, not whether its content is new.

- Matching an existing concept is no reason to discard material. Work the relational context into the existing node's prose where the link is needed, never as an appended block.
- When a source names several existing projects together, record the relation even if each project is documented alone.
- A recurring strategic tension (prototyping against shipping) is knowledge in its own right: one note, wikilinked from every project it affects.

### 2.8. One subject, one note, domain placement, and primitive roles

Every subject has exactly one canonical note. A ruling and its current operational state (built, deployed, enforced) sit together in that note, never in twin notes, so checking whether a ruling is live means reading one document. When a second note on a subject appears, merge it into the canonical one immediately (Section 3.3); never leave it as a companion or shadow.

In domain-organised vaults, pass `dir` on `create` or `convert_document` so records land in their owning semantic domain directory rather than generic format buckets or mechanical id-prefix folders (`create_task` routes new tasks to `<parent domain>/tasks/`, falling back to `<PKB_DEFAULT_DOMAIN>/tasks/`, an existing `<project>/tasks/`, or `tasks/` without creating id-prefix folders). Keep each primitive strictly in its role: `type: index` serves as a clean thematic routing list of annotated links without third-person dossier prose, raw tables, scope or maintenance boilerplate, telemetry counters, or missing-note tombstones, while `type: contact` holds people and organisations rather than topic notes.

---

## 3. Graph hygiene and placement

### 3.1. Settled tasks: the durability bar

When a task settles, its durable knowledge moves to a canonical note and the task may be deleted. Ask four questions, in order, of every proposition in it:

1. **Does it persist beyond the task?** Checklist state, branch names, PR links and debug flags stop mattering once the criteria are met.
2. **Is it narration?** Retry logs, test output, diffs and commit SHAs are history. Only the surviving lesson passes forward.
3. **Is it one of the durable kinds?** Empirical finding with a verified root cause; standing personal or domain decision (software-repository architectural decisions and system docs belong in that repository's docs or decision records; never an agent behavioural rule); domain concept, mental model, or live open tension. Anything else is commentary; a procedure goes where Section 1.1 says.
4. **Is it already canonical?** If an existing note holds it as accurately, add no copy.

Only a proposition passing all four is extracted. A task that yields nothing is deleted without a knowledge write. Deletion ends the extraction; it never substitutes for it.

**Retention is a curation policy, not server behaviour.** Nothing in the server deletes anything on a timer. How long a settled task is kept is set in the consolidation workflow, which is also where the period lives.

### 3.2. Destination and pre-deletion gate

Extracted knowledge goes into the existing canonical `knowledge` node (use `locate` to find it and its section headings first), synthesised into its prose with `upsert_section` or `edit_body` rather than appended as a dated entry; otherwise into a new `knowledge` note linked under the relevant `index`. Size limits are in `specs/pkb-type-taxonomy.md`. Resolve the destination id before any write.

Before deleting the source, confirm the destination write succeeded and every link other nodes hold to the source is rerouted. If either step fails, halt and leave the source intact.

### 3.3. Merging overlapping nodes

Merging has two failure modes: picking a winner and silently losing facts only the loser held, and concatenating both bodies. A concatenated body means the merge failed.

The merging agent therefore lists each node's atomic claims (shared, contradictory, only in A, only in B), resolves contradictions against the source of record (Section 2.2), and gives each single-source fact a disposition: folded into the synthesised body, or dropped with a stated reason. The result is one minimal current statement of goal, scope, state and acceptance criteria. This is the agent's judgment, not something the server checks.

Over MCP, merge nodes using standard CRUD (`update_body`/`edit_body`/`upsert_section` for the consolidated body, `update_task` for metadata and links, and `delete` to remove merged sources). The CLI helper `pkb batch merge` only unions tags and `depends_on`, reparents children, redirects inbound references, records `supersedes` on the canonical node and deletes the sources outright, leaving no cancelled stub; it rejects a merge that would create a dependency cycle and does not carry bodies across.

Duplicate detection (via `search` or CLI `pkb duplicates`) returns candidates, not verdicts. A similarity score never gates a merge, in either direction: title-pattern collisions (date or meeting prefixes, one project prefix on different artefacts, section numbering across sibling epics) score near 1.0 without content equivalence, and genuine pairs often score low. Decide by reading full records rather than filenames, id prefixes, or narrow regexes. When score and titles disagree, trust the titles and body content.

When curation finds a structural, referential, primitive, or accretion defect, treat it as an exemplar of a general class and sample unrelated domains for sibling occurrences before closing. Passing mechanical schema or broken-link lint is a floor rather than certification: full-record inspection confirms primitive fidelity, semantic domain placement, unmasked inline links, current-state temporal synthesis, and untouched `work`, `archive`, and `log` verbatim bodies.

Hygiene runs in every consolidation pass and whenever a task is released as done; it does not wait to be asked.

### 3.4. Archive versus delete

Never delete material under `archive`, meeting notes, or notes about real external work, even when date-stamped. They are the record, and nothing else holds them. Archive such material (`status: archived`) when it should leave default search.

Daily notes and settled tasks may be deleted once their durable content is captured. Superseded statements of framework or development state may be deleted outright: git and session history reproduce them, and the PKB holds only what is true now (Sections 1.1 and 2.1).

### 3.5. Clean first; git is the recovery

Curation deletes, merges and consolidates on these rules without per-batch sign-off; git is the recovery. The user's standing approval is scoped once, in the consolidation workflow; a bulk change outside a workflow that carries such a scope needs the caller's approval naming the records. Anything visible outside the owner's own systems still waits for explicit user sign-off.

### 3.6. Grouping related work

Related tasks sit under one container task, even when added separately, so a body of work can be dispatched whole. Search for the parent container first: an ask that overlaps an existing task is adopted into it, not filed beside it, and new context for an existing task merges into it rather than creating a twin. Work one executor would do in one sitting on one surface becomes subtasks of one task; work on different surfaces or for different executors becomes separate children of one parent. A project root is not a container: group its related children under a named container task. Sibling `depends_on` edges under one task collapse into subtask ordering; cross-container dependencies stay edges. Avoid flat links from a target to hundreds of leaves. The procedure is in `instructions/guides/task-graph.md`.

Whenever a task is added or touched, check its neighbours for overlap. Repeatedly hitting the same obstacle is evidence for a higher intent band.

### 3.7. One node per obligation; tags drive nothing

- **One node per obligation.** Accepting or declining an invitation, or writing or refusing a reference, is the same obligation as doing it, and the task that does it records the answer. A "decide whether" node beside a "do it" node is merged into the do-it task. A genuine fork, two mutually exclusive courses each of which is real work, is modelled as mutually blocking option nodes. This keeps the queue to work, not deliberation.
- **Tags carry no work and drive no surface.** Nothing in the engine, a brief or a dispatch surface reads a tag to decide what the user is shown or what an agent does. A real decision is a task on the graph.

### 3.8. Locating and minting work

- **Search before creating.** Use `search` across all types to find parents and duplicates; filtering to a legacy container subtype misses overlapping `task` nodes. Do not walk the graph node by node to explore hierarchy; it burns tool calls and context.
- **Work tracked outside the PKB** — keep a single canonical write path per tracker. Software-repository implementation tasks, bugs, and parked backlogs live in the owning repository's issue tracker (using its native parent-child and blocking edges) rather than being duplicated as PKB tasks. Personal or academic obligations arriving on external channels (such as an email or ad-hoc note) — or a cross-project PKB task coordinating work across trackers — get a PKB task linked to the external artifact.
- **A named, fixable defect becomes a node as it is named**, and the sentence cites the node. A bullet in a brief cannot be claimed or carry status, and a defect narrated only in chat is gone at session end.
- **Relationships and blockers discovered in a session are written to the graph** as edges or wikilinks; conversation is ephemeral.
- **Ask, or probe.** A question a person can answer in a sentence is asked in conversation, not filed. An unknown that needs investigation becomes a probe task with observable acceptance criteria, and the work waiting on it `depends_on` it. Where paths diverge on an unknown, a cheap discriminating probe comes before heavy work on any branch.
- **Place work where its scope is shared**: under the highest container whose whole scope it serves. Work affecting several projects is not buried in one project's leaf; it reaches the target it serves through a `serves` link.
- **No task flooding.** Never batch-generate unverified nodes; check each for duplicates first.
- **A review is its own node only when a separate evaluator must discharge it in a different session.** Otherwise it is a line on the task it reviews. An empty placeholder review node is deleted.

---

## 4. Write and read discipline

### 4.1. Concurrent writers

Fan out as many PKB writers as the work needs, on any nodes, overlapping or not; there is no store-wide write lane. Compare-and-swap is opt-in and is the writer's job: pass `expected_modified` (the `modified` value from your own last read or `locate`) on `upsert_section`, `update_body`, `edit_body` and `append` (log nodes only) whenever another writer may hold the node. On `stale_write`, read the newer revision first: if it supersedes or contradicts your premise, halt rather than overwriting; otherwise merge against the current revision before retrying (a blind retry re-derives the conflict or clobbers a third writer).

### 4.2. Trust a success response

A success response from a write means the write landed; do not read the node back to confirm. A write that reports success without landing is a server defect: file it against `nicsuzor/mem` so the server checks it mechanically.

- **A failure response is not evidence the write did not land.** Before retrying, read the target and compare `last_modified` with the value held before the call: unmoved means nothing landed; moved means re-plan the retry. After a failed surgical write, do not fall back to a whole-document rewrite as the "safe" option; it has a larger clobber window.
- **A self-reported clobber is not evidence either way.** A `git diff` of the PKB repository across the suspected revisions settles whether content was lost.
- After a heavy parallel wave, an id-vs-filename scan detects whole-node overwrites (frontmatter `id:` not matching the filename stem). It cannot detect two writers on one file; Section 4.1 covers that.

### 4.3. Index lag, orphans and reindexing

- A write is not searchable when it lands: embedding is deferred (`AGENTS.md`, "Working Rules"), and a retitled node surfaces under its old title until re-embedded. So a search miss on a fresh write is not evidence of loss, and workers launch against a node by id, not after a search confirms it.
- A search hit is not proof a node exists: search and hydrate check hits against the graph, which can lag a change made outside the server. Resolve an id through `get_document` or `get_task` before citing it.
- The server removes a deleted document's index entry itself: at once for a delete through the server, and by background reconciliation for a file removed outside it (`specs/pkb-server-spec.md`, "Freshness & background reconciliation"). No manual repair step is needed.
- A `get_document` or `get_task` "not found" is identical for a deleted, never-existing or invented id (`resolve` reports `deleted` only for a while after a file is removed outside the server; after a delete through the server it reports `unknown` at once). Before reporting a record missing, probe a deliberately fabricated id as a control.
- **Never run a forced full re-embed of the store without explicit user approval.** Incremental reindexing of named files is fine. A banner recommending a rebuild is not authority to run one.

### 4.4. Closing a parent

Closing a parent with open child tasks is refused. The check counts only `type: task` descendants (`graph_store.rs`, `open_descendants`): `knowledge`, `work`, `workflow`, `index`, `contact` and `log` children neither block closing nor get cascade-stamped `done`. Use `recursive=true` only when every open task descendant is genuinely finished: the cascade writes `status: done` on child tasks with no evidence, because the evidence requirement guards only the parent. A refusal naming a child already deleted is index lag; confirm the child is gone by id before closing with `recursive=true`, and do not re-create it.

### 4.5. A PKB note versus the primary source

Sort the claim first.

- **Claims about intent** (what was asked for, decided, in or out of scope) do not decay. The record is where they are checked; re-deriving them from code or transcripts spends an investigation on something with no primary source.
- **Claims about the world** (a path, line number, schema, config key, version-pinned behaviour, every negative claim) decay silently. Re-confirm them before acting.

Prefer the cheapest observation that could refute the claim, and check only load-bearing claims. On an explicit user correction, verify at source on the first push. When a retrieved note contradicts the user or a newer note verified this session, go to the primary source and write the result back. A knowledge note explaining a system behaviour is filed only after confirming the input that produced it is the one specified; a stored open question was true when written, so confirm it is still open before spending the user's attention on it.

### 4.6. Using the write tools

- **Write through the PKB tools, never by editing node files.** A direct edit bypasses compare-and-swap, path lint and the per-write commit. The exception is a field no write tool exposes.
- **Pass list fields (`depends_on`, `tags`, …) as native arrays.** A list passed as a string is stored as a string. An update replaces a list field whole: read it, extend it, write the full list.
- **A changed `body_chars_before` in an `update_body` result is a clobber alarm**: another writer has been there since your read. Re-read and merge (Section 4.1).

---

## 5. Task lifecycle

Status values, definitions and who may set them are in `references/TAXONOMY.md` ("Status Values and Transitions"). Operational rules:

- **Task volume is not a problem.** Hundreds of open tasks is the healthy state, because ranking surfaces what matters. Never flag a high count or propose a clean-out for its own sake.
- **Never schedule by calendar day.** Decompose work into tasks with typed dependency edges. `due` is only for real external or contractual deadlines and never expresses importance (Section 6).
- **Age is not staleness.** Age alone never justifies cancelling, archiving or deprioritising. The only valid cancellation reason is irrelevance: the opportunity closed, the request was withdrawn, the context was eliminated.
- **Blocked is computed, not a status.** A dependency is a `depends_on` edge, never a hand-set `status: blocked`. An overdue blocked task with no linked blocker is an integrity defect.
- **State lives in fields, never only in prose.** Readers decide done, blocked or ready from stored `status` and dependency edges, not body text. Set terminal states with `release_task`, which carries the evidence or reason. Never leave a status the body denies: pick the true value, or say on the node that none fits.
- **Work done outside agent sessions** is reconciled into the graph so status does not drift.

---

## 6. Prioritisation

The engine, its edge fields and scales, target `worth` and the one queue ordering are specified in `specs/flow-rule.md`, `specs/pkb-flow-engine.md` and `specs/ranking.md`. As stated in `specs/flow-rule.md` ("Purpose and non-goals"), prioritisation serves human attention and strategic triage under finite time rather than automated worker dispatch ordering, so unlinked routine chores can remain at zero worth without artificial tie-breakers. These are the authoring rules around them.

- **Value enters only through links and target `worth`.** `intent`, `severity` (`0`–`4`, `SEV0`–`SEV4`, `type: target` only), `stakeholder`, `waiting_since` and `consequence` are stored fields the maths never reads (`specs/pkb-flow-engine.md` R1); setting them does not move a task.
- **Link at creation.** A node with no flow path (`serves` or `needs`) to a priced target is worth zero; `parent` (`part_of`, `PART_OF_QUANTUM = 0.0`) is structural grouping only and carries no worth. Price the lasting component or initiative as a whole, and wire members that would all take the same value once at their shared container.
- **Agents propose, the user prices.** Writing a one-line `justification` on `links` entries naming what the work delivers and its ship risk is an optional authoring convention, not enforced by `pkb lint`; the user adjusts. The working agent never inflates its own work, and never self-assigns intent or values to fix a ranking it dislikes: it surfaces the discrepancy.
- **Severity prompts the price of a target.** `severity` (`0`–`4`, `SEV0`–`SEV4`) belongs only to `type: target`, never `type: task`, and sits outside flow maths. Setting severity on tasks would double-count failure impact; a task's contribution to a target's severity is carried instead by the weight on the edge to that target. Ladder: `4` (`SEV4`) existential (loss of employment, academic misconduct, bankruptcy, severe health failure); `3` (`SEV3`) severe institutional, legal or compliance failure; `2` (`SEV2`) substantial professional deliverables and core commitments; `1` (`SEV1`) routine responsibilities and courtesies; `0` (`SEV0`) negligible. User-confirmed anchors: major contractual or regulatory deliverables `4` (`SEV4`); institutional compliance `3` (`SEV3`); peer review, active collaborations with owed work, and arranged travel `2` (`SEV2`); stakeholder responses and courtesy to loose contacts `1` (`SEV1`). Keep a small reusable set of failure-type targets; an empty `SEV4` band is the desired state.
- **`due` only for a real external or contractual deadline**, with `deadline_class` (`specs/flow-rule.md` §6). Urgency, importance and age never set a date.
- **Model fidelity before formula tuning.** When an ordering looks wrong, the pricing (links, worth) is wrong, not the engine: fix missing worth, misplaced links and readiness (status, acceptance criteria, unmet dependencies) first, and park re-weighting of terms until the value layer is complete.
- **Three channels stay apart.** Standing values live on targets and links; time-boxed steering ("this week, push X") is a boost with an explicit expiry, never a change to a stable field; in-the-moment triage (energy, mood) stays out of the graph.
- **One ordering.** The queue has exactly one ordering, `display_cmp` (`specs/ranking.md`). A visualisation projects it and the flow figures and never adds a second urgency signal (deadline borders, countdown badges, colour overrides).
- **A confirmed divergence is filed when confirmed.** When code, spec and doctrine disagree, the agent that confirms it files a fix task in the same pass.

---

## 7. Where a rule lives

Every rule is scoped when adopted:

| Scope | Binds | Home |
| --- | --- | --- |
| Task | the current task or session | that task's body |
| PKB | anything that reads or writes the PKB | this specification |
| Framework | work on the agent framework itself | the framework's own rules |
| Universal | every project using the framework plugins | plugin surfaces: agent definitions, skills, hooks, always-on axioms |

A rule with ambiguous scope is unresolved. The recurring error is promoting a task-scoped preference ("for this task") into a standing surface because it was the nearest place to write; when in doubt the task body is the home. A rule that names a value that will change (a branch name, a temporary commit) is task-scoped by construction.

A rule that must bind every agent (privacy and egress, data boundaries, halt on failure) belongs in the always-on axioms, never in a skill- or agent-scoped file: scoped placement silently exempts every worker that does not load that scope. A defect in anything shipped via framework plugins is fixed in its source repository, not in an installed or symlinked copy, which is overwritten on the next install.
