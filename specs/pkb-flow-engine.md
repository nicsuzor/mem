---
id: pkb-flow-engine
title: "PKB engine and tools for the flow rule"
type: spec
status: settled
created: 2026-10-06
settled_at: 2026-10-12
depends_on_spec: flow-rule
tags:
  - ranking
  - flow-rule
  - mcp-tools
  - schema
  - spec
---

# PKB engine and tools for the flow rule

This spec says what the PKB server stores, computes and returns under the flow rule and edge model in [`flow-rule.md`](flow-rule.md). It owns: the stored schema for edges and target worth, failure semantics, the explanation contract, who may write `set_by`, and what each tool returns. Ordering, the ready/blocked predicate, the build pipeline and determinism are in [`ranking.md`](ranking.md); the labels, quantum and probability scales and worth anchor words are in `flow-rule.md` §4. The `flow-*` lint rules are in [`graph-lint.md`](graph-lint.md). Tool parameters are the schemas in `src/mcp_server/schemas.rs`.

The engine has five parts: one stored edge form, one stored target worth, one maths module (`src/flow.rs`), one display layer with one ordering (`src/display_rank.rs`), and tool outputs that carry gain, loss averted, decision value and their routes and no other ranking number.

---

## 1. Architecture

```text
frontmatter            parse (graph.rs)        maths: src/flow.rs              display: src/display_rank.rs        tools / CLI
links: [...]     ─►    Link {from,to,label,    FlowInput {ids, state,    ─►    FlowOutput per open node      ─►    ready / blocked, cliff lane,
worth: ±x              quantum,prob,effect,    worth, edges}                   gain, loss_averted,                 display order, get_task,
status                 set_by}                 SCC + baseline + knockouts      decision_value, stake,              list_tasks, export_graph, CLI
deadline_class, due    ParseWarning per entry  decision rule (EVPI)            loop_extra, flow_status
                                               routes (on demand)
```

**R1. The maths module.** `src/flow.rs` is the only code that computes worth. Its input type `FlowInput` holds node ids, node state (`open | done | gone`), target worth, and the edge fields of `flow-rule.md` §4.1. It has no field for a date, type, tag, stakeholder, severity, intent, effort or deadline class, so the maths cannot read them. Reason: dates and labels in the maths would make every figure depend on today's date or on how work is filed.

**Status to state** (`status_to_flow_state` in `src/flow.rs`; the status values themselves are in `references/TAXONOMY.md`):

| Frontmatter `status` | Flow state | Reason |
|---|---|---|
| `cancelled`, `failed`, `archived` | `gone` | withdrawn or finished-with work carries no worth and passes none |
| `done`, `retired` | `done` | completed work |
| missing | `done` | status-less legacy tasks read as complete, which gives them zero worth; the migration's `--status` flag lists them |
| any other value | `open` | evaluated by flow |

**R2. The display layer** (`src/display_rank.rs`) reads `FlowOutput` and any node field it needs. It writes nothing that `flow.rs` reads.

---

## 2. Stored schema

Edges are written either additively inside today's four keys (`depends_on`, `soft_depends_on`, `contributes_to`, `parent`), which accept both bare ids and map entries, or as entries in a consolidated `links:` list.

### 2.1. Links

**R4. Edge representation.**

```yaml
links:
  - to: syn_targ_alpha         # exactly one of `to` or `from`; the other end is this node
    label: serves              # serves | needs | part_of | supports | alternative | settles
    quantum: 0.6               # number or word; omitted → the label's default
    probability: probable      # number or word; omitted → 1.00
    effect: helps              # helps | harms; omitted → helps
    justification: "Second chapter of the monograph"   # optional free text
    set_by: nic                # nic | agent-proposed | migrated | unattributed; omitted → unattributed
```

- **`to`** is the natural form for work ("this task serves that target").
- **`from`** is the natural form for blocked work: `{from: X, label: needs}` on the blocked task. In the maths the edge always runs from the work to what it serves.
- **Words are stored as written** and mapped to numbers on parse, so Nic's words stay visible in the file.
- **Duplicates.** One logical edge declared at both ends is read once. If the declarations disagree, the parser emits a `ParseWarning` and reads the entry on the `from` node.

**R27. Who may write `set_by`.** `set_by: nic` is written only by the dashboard or by Nic's own git commits. An omitted `set_by` reads as `unattributed`, never `nic`. Reason: the graph must never attribute to Nic something he did not set.

- The MCP write tools fill an omitted `set_by` with `agent-proposed`, and reject a call that passes `set_by: nic` ("Agents cannot attribute links to nic").
- Migration commits write `migrated`.
- `validate_git_commit_attribution` in `src/lint.rs` checks a commit's identity against the `set_by` values it adds, but nothing in the repo's hooks or CI calls it yet (open question).
- `set_by` is provenance only. The engine computes identical figures whatever its value, and agent-proposed links count at their stated quantum and probability from the start.

**R5. Parsing.** Each entry is parsed on its own.

- A malformed entry yields one `ParseWarning` naming its index and field, and is dropped; the other entries are kept.
- A recognised word maps to its number.
- An unrecognised word, or a quantum or probability outside `0.0..=1.0` (including NaN and infinity), yields a `ParseWarning` and the field is read as unstated: quantum takes the default, probability takes 1.00. The parser never invents a number.
- A label outside the set yields a `ParseWarning` and the entry is dropped.
- Write tools (`create_task`, `update_task`, `create`, `batch_update`) reject an entry the parser would warn about, so tools never write a value the parser would drop.

**R6. `parent: P`** is read as `{to: P, label: part_of}` at quantum 0.0. An explicit `part_of` entry with no quantum also takes 0.0.

**R7. Old keys during migration.** Until the migration retires them, the engine reads bare ids and map entries `{to, quantum, probability, effect, set_by, justification}` inside the four old keys:

| Old key | Read as | Default quantum |
|---|---|---|
| `depends_on` | `{from: X, label: needs}` | 1.0 |
| `soft_depends_on` | `{from: X, label: supports}` | 0.3 |
| `contributes_to` | `{to: X, label: serves}` | the old word's number, capped at 1.0 |
| `parent` | `{to: X, label: part_of}` | 0.0 |

Bare entries get `set_by: migrated`. When a node has both a mapped old key and a `links` entry for the same pair and label, the `links` entry wins, with a `ParseWarning`.

**R8. Not edges of the flow:** wikilinks, `supersedes`, `closes` and similarity edges. They stay as they are for search, `pkb_trace` and display. Reason: reading wikilinks as edges would put a large part of the graph into one loop and give untriaged notes phantom worth.

### 2.2. Target worth

**R9. `worth:`** is a finite number or an anchor word from `flow-rule.md` §4.6. A non-numeric value, an unknown word, NaN or infinity yields a `ParseWarning` and the node reads as unpriced (worth 0, never inferred).

- Any node may carry it, because the maths never reads type. The linter, not the maths, flags `worth` on a non-target.
- The old field `standing_weight` (0.0–1.0) is read as `worth` until migration retires it; if both are present `worth` wins, with a warning.

### 2.3. Deadline class

**R10. `deadline_class: fake | soft | hard`** sits on any node with a `due` date. An unclassed `due` reads as `fake`. Only the display layer reads it. The server stores only the current class, not extension history.

**R25. Ripeness only when told.** The server infers no ripeness. An opportunity stops pulling only when its status is set to `cancelled` (read as `gone`) or its `worth` changes. No date, age or inactivity changes any figure.

### 2.4. Fields stored but not read by the maths

`intent`/`priority`, `severity`, `goal_type`, `stakeholder`, `waiting_since`, `consequence`, `effort`, `confidence`, `affordable_loss`, and `edge_template` on `type: prototype` nodes (its old `weight` is replaced by template `quantum` and `probability`). They are returned as plain fields. The display layer reads `effort` for the cliff lane and benefit per effort.

---

## 3. Constants

The flow engine is the only ranking engine; no setting selects another. The numbers are constants in `src/flow.rs` (re-exported by `src/display_rank.rs`), changed by pull request: `DEFAULT_QUANTUM` 0.0, `PART_OF_QUANTUM` 0.0, `NEEDS_QUANTUM` 1.0, `SETTLES_QUANTUM` 1.0, `DEFAULT_EFFORT_DAYS` 3, `CLIFF_BUFFER_DAYS` 7, `ROUTE_CAP` 5 routes per target, `TOL` 1e-12, `ITERATION_CAP` 20,000 sweeps per component, `HARMS_DAMPING` 0.5. The display functions take the buffer and default effort as parameters whose defaults are these constants, so a test can vary them.

---

## 4. Computing the flow

`compute_flow` computes the quantities `flow-rule.md` §2.2 defines. The Python calculator `specs/flow-rule/flow.py` is the reference the fixture's expected values came from; the engine may compute faster but must give the same numbers (`tests/flow_maths.rs`).

1. **Flow edges.** Keep edges whose label is not `alternative` or `settles`, whose endpoints are both not `gone`, and whose strength is above 0.
2. **Loops.** Find strongly connected components over flow edges (`tarjan_scc`), then order the components topologically, ties by node id.
3. **Saturated loops.** Mark each component in which open nodes are joined by full-strength `helps` edges into a loop.
4. **Baseline.** Compute `y⁰`: every open node assumed done, only harms from done nodes fire. With no harms this is 1.0 everywhere.
5. **Knockouts.** For each open node `u` whose forward cone reaches a priced target, knock `u` out (for harms, compare done against knocked out) and propagate forward over `u`'s cone only: one pass outside loops, Gauss–Seidel sweeps in a `helps`-only loop, synchronous damped steps in a loop with any `harms` edge. Stop at `TOL` or fail that component with `no_convergence`.
6. **Figures.** Read `δ_t(u)` per priced target in the cone; form `gain`, `loss_averted` and `stake`. Round to 9 decimal places.
7. **Loop extra.** Record `δ_t(u)` minus the loop-free bound `1 − ∏(1 − route strength)` when positive.

**R12. Default output.** Every open node gets a `FlowOutput`. A node with no priced target in its cone gets `gain = loss_averted = decision_value = 0` and `flow_status = "ok"`.

A done node holds `y = 1`, so an open child of a done parent carries nothing through that parent: the parent's worth is already realised.

**R13. Failure status.** `flow_status` is `ok`, `saturated_loop` (with `loop: [ids]`) or `no_convergence` (with `loop: [ids]`). A node whose cone reaches a priced target and touches a saturated or unsettled component gets `flow_status ≠ ok` with `gain`, `loss_averted` and `decision_value` as `null`, not 0. Reason: 0 would read the same as "linked to nothing". R12 is checked first: a node whose cone reaches no priced target is 0/0/0 `ok`, even if its cone touches a failed loop. Other nodes are ranked as normal, and the linter names the loop.

**R14. `compute_decision_value`** runs after `compute_flow` and implements `flow-rule.md` §5: EVPI over the options of each open node with at least two incoming `alternative` edges, and `quantum × EVPI` added to each open node with a `settles` edge into it. `decision_value` is never added to `gain` or `loss_averted`.

**R15. Cost.** A full recompute on the committed fixture takes milliseconds. The budget is 0.25 s in a release build for `compute_flow` plus `compute_decision_value`; `test_flow_cost_budget` checks it, but it is `#[ignore]` and CI does not run it (open question). The budget assumes wikilinks stay out of the flow (R8).

**R16. Recompute on every rebuild.** The flow is recomputed in full on every background and full rebuild. After a single write, the synchronous in-place patch carries over the node's previous `FlowOutput` (0/0/0 `ok` for a new node), so figures are "as of the last rebuild" until the background rebuild lands. There is no incremental recompute: a full run is cheap, so the complexity is not worth it.

**R17. Determinism.** `FlowOutput` is a pure function of `FlowInput`; see `ranking.md` §1.1 for the build entry points and ordering rules. Loops with a harms edge use synchronous updates so results do not depend on id order.

**R18. Routes on demand.** Routes are computed when asked for, not stored. For node `u` and each priced target `t` with `δ_t(u) ≠ 0`, `routes(u)` returns:

1. the strongest route: the largest absolute product of strengths, found exactly as a maximum-product path over the cone (Dijkstra on `−log(strength)` when no harms edge), with its node ids, strength (signed across a harms edge) and labels;
2. up to `ROUTE_CAP − 1` further simple routes, strongest first, with `routes_truncated: true` when more exist (enumerating all routes would grow exponentially);
3. `loop_extra_t(u)` when positive.

The one-sentence explanation is built from the strongest route to each target: "`<u>` serves `<t1>` × `<δ>` and `<t2>` × `<δ>`, via `<path>`."

---

## 5. Display layer

**R19. Ordering and ready/blocked/roots** are in `ranking.md` §2–§3 (`display_cmp`). The ordering is one comparator for every surface; the server has no other ranking. The do-next draw policy (`flow-rule.md` §6) is not used by any tool today.

**R21. Never summed.** No tool, CLI command or export emits a sum, mean or total of `gain`, `loss_averted` or `decision_value` across two or more nodes. Reason: parallel prerequisites each carry the full worth of what they unblock, so a sum double-counts. Group views such as `nested_tasks` and `task_summary` show counts and the share of children done.

**R22. Benefit per effort.** Display may show `gain / effort_days` and `loss_averted / effort_days` side by side. They are display fields, never stored inputs. `list_tasks` offers sorting by them as a non-default `sort` value.

---

## 6. Interfaces

A `FlowOutput` serialises as:

```json
"flow": {
  "gain": 1.11, "loss_averted": 0.0, "decision_value": 0.0,
  "flow_status": "ok",
  "stake": {"syn_targ_alpha": 1.0, "syn_targ_beta": 0.85},
  "loop_extra": {}
}
```

When `flow_status ≠ ok` the three figures are `null` and a `loop: [ids]` key is present.

**R23. No other ranking number.** No tool emits a ranking number other than `gain`, `loss_averted`, `decision_value`, `stake`, `loop_extra`, `display_rank` and the centrality diagnostics. Reason: the old pipeline's many derived scores disagreed with each other.

### 6.1. Tools

Parameters are in `src/mcp_server/schemas.rs`; this says what each returns.

- **`get_task`** (and `claim_task`, which returns it): `flow`; `links_out` and `links_in` with every §2.1 field plus `strength`; `display: {ready, blocked, on_cliff, cliff_enters_on, deadline_class, days_until_due}`; and, when `include_routes` is true (default false), `routes: {target: [{strength, path, labels}]}`, `routes_truncated` and `explanation`.
- **`list_tasks`:** per row `id`, `title`, `status`, `gain`, `loss_averted`, `decision_value`, `flow_status`, `ready`, `blocked`, `on_cliff`, `due`, `deadline_class`, `effort`, ordered by `display_cmp`. Filters `gain_gte`, `loss_averted_gte`; `sort` takes `default`, `gain`, `loss_averted`, `decision_value`, `gain_per_effort`, `loss_averted_per_effort`, `due`, `id`.
- **`nested_tasks`:** each node carries `gain`, `loss_averted`, `decision_value`, `blocked`; parents show the share of children done, never a sum; siblings are in `display_cmp` order.
- **`task_search` (markdown):** Gain / Loss averted per hit; order stays semantic. **`search`** is unchanged: its `confidence` nudge is a search score, not ranking.
- **`get_dependency_tree`:** each node adds `gain`, `loss_averted`; edges are read from `needs` links (and mapped `depends_on`).
- **`task_summary`:** counts only (ready, blocked, on the cliff lane, carrying worth, at zero, with `flow_status ≠ ok`); never sums worth.
- **`top_n_by_metric`:** `metric` adds `gain`, `loss_averted`, `decision_value`, and keeps `pagerank`, `betweenness`, `degree`. **`get_network_metrics`:** pagerank, betweenness, degrees.
- **`detect_weight_divergence`:** edges whose `quantum × probability` is at least 0.75 with an idle source, showing quantum, probability and strength separately.
- **`export_graph` (json):** per node `flow` (no routes), `display`, `display_rank` (1..N under `display_cmp` over the exported set), `uncertainty` and `target_ancestors`; top-level `cliff: [ids]`; edges carry the §2.1 fields.
- **`graph_stats`:** adds priced and unpriced target counts, nodes carrying worth, loops, saturated loops and unsettled components.
- **`create_task`, `update_task`, `create`, `batch_update`:** accept `links`, `worth`, `deadline_class`, with the rejection rule in R5; the old `contributes_to` / `depends_on` / `soft_depends_on` inputs stay, mapped by R7.

### 6.2. CLI

The CLI and MCP tools print the same figures from the same `FlowOutput` and the same order (`tests/cli_default_ordering.rs` checks it).

- `pkb tasks`, `pkb list`: default order `display_cmp`; `--sort gain|loss|decision|due|intent`; columns Gain / Loss averted / Due.
- `pkb focus` (the default command): the cliff lane, then the head of `display_cmp` over ready work.
- `pkb show`: the `get_task` flow block and explanation. `pkb metrics`: pagerank, betweenness, degrees.
- `pkb graph --format mcp-index`: `gain`, `loss_averted`, `decision_value`, `display_rank`.
- Excalidraw card size: the larger of `gain` and `|loss_averted|`, never their sum.
- `pkb migrate flow`: the migration command (`--dry-run`, `--apply`, `--revert`, `--status`, `--cleanup`; see its `--help`). `--status` lists status-less tasks.

---

## 7. Tests

`tests/flow_maths.rs` checks the flow properties against the fixture (one test per property, plus parity with `specs/pkb-flow-engine/expected-synthetic.json`, failure handling and the cost budget), `tests/display_rank.rs` the display layer, and `tests/cli_default_ordering.rs` CLI/MCP parity. As `ranking.md` §6 says, they check that the code does what the spec says; they do not show the order is right for Nic.

## 8. Files

| Path | What |
|---|---|
| `specs/pkb-flow-engine/expected-synthetic.json` | expected `gain` and `loss_averted` for every open node of `specs/flow-rule/fixtures/synthetic.json`, produced by `specs/flow-rule/flow.py`. Rust matching it shows two implementations agree; it is not independent validation |
