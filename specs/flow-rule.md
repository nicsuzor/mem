---
id: flow-rule
title: "Flow rule and edge model"
type: spec
status: settled
created: 2026-10-05
settled_at: 2026-10-12
tags:
  - ranking
  - prioritisation
  - flow-rule
  - edge-model
  - spec
---

# Flow rule and edge model

This spec defines the flow rule (how worth moves from priced targets to the work that serves them) and the edge model it reads. Flow is the only ranking engine. Ordering, the ready/blocked predicate, the build pipeline and determinism are in [`ranking.md`](ranking.md). Storage, failure behaviour, tool outputs and the explanation contract are in [`pkb-flow-engine.md`](pkb-flow-engine.md). The Rust code is `src/flow.rs`; `tests/flow_maths.rs` checks it against the synthetic fixture `specs/flow-rule/fixtures/synthetic.json`.

## Purpose and non-goals

This specification is written for contributors changing ranking and flow (`src/flow.rs`, `src/display_rank.rs`) and for client, CLI, UI, and agent authors consuming `display_cmp`, `list_tasks`, `pkb focus`, and graph exports. The prioritisation engine exists as decision support for human attention and working memory when candidate work is infinite and time is finite, helping manage cognitive load and executive-function or ADHD overwhelm.

It is not an automated agent dispatch scheduler, and the relative order of routine unpriced tasks matters little to the user. Treating `display_cmp` as a background worker queue invites scheduler heuristics (age or staleness boosts, FIFO fairness across routine chores, and calendar-date urgency multipliers) that distort human attention triage; those heuristics are excluded by design (see "What reads what" and "Old ranking measures: the ones that explain a design choice").

Four design goals drive the rules in this specification:

- Externalising complexity beyond working memory is handled by propagating worth across multi-hop prerequisite and contribution chains (see "The flow rule"), so hundreds of open tasks can stay on the graph without manual pruning (`pkb-rules.md`, "Task lifecycle").
- Surfacing strategic synergies and work that opens future options is handled by combining parallel routes without double-counting (see "Combining routes") and modelling lasting capabilities as unpriced capital-stock hubs that routine work feeds and ambitious projects draw upon (see "Design decisions and their reasons").
- Pricing the value of information lets cheap discriminating probes that resolve open choices earn `decision_value` through Expected Value of Perfect Information (`EVPI`) on `alternative` and `settles` edges (see "Decision rule (value of information)").
- Preserving effectual optionality (staying positioned for emerging futures and failing fast and cheap to rule options out) keeps affordable-loss screening at agent intake outside the continuous maths, never infers ripeness or decay from task age, and surfaces benefit per effort (`gain / effort_days` and `loss_averted / effort_days` in "Rules outside the maths").

## 1. What reads what

```text
inputs (frontmatter)              the maths                          display and agent logic
────────────────────              ─────────                          ───────────────────────
target worth (owner, ±)   ─┐
edge: label, quantum,    ├─►  realisation y (fixed point, §2)  ─►  gain, loss_averted, routes ─► ready filter, cliff lane,
      probability, effect│    knockout per open node                                            grouping, ordering
node state (open/done/gone)┘  decision rule (§5)
```

- **The maths reads** node state, target worths and edge fields.
- **The maths never reads** dates, deadline classes, effort, node type, tags, stakeholder, `severity` (`0`–`4`, `SEV0`–`SEV4`, `type: target` only) or intent. Reason: a date or a label that leaks into the maths makes every figure depend on today's date or on how work happens to be filed. A task's contribution to a target's severity is carried by edge weight (`quantum × probability`) to the target rather than duplicating severity on tasks.
- **Display reads what the maths wrote**, and anything else it likes. It never writes back into the maths.

## 2. The flow rule

### 2.1. In plain words

A piece of work is worth what would be lost if it were never done, assuming everything else gets done. Each link says how much of the thing it points at depends on this work: its quantum, discounted by its probability. Losing the work loses that share of what it feeds, and the loss passes on in turn, until it reaches the targets the owner has priced. A target counts once, however many routes lead to it. Different targets add. Gains and losses averted are kept apart.

### 2.2. As a formula

For each node `v`, its realisation `y_v ∈ [0, 1]` is how far `v` is achieved. For a target the owner wants to avoid, it is how far that target is avoided:

```text
y_v = d_v · ∏_{e = (w → v)} φ_e(y_w)

φ_e(y) = 1 − s_e · (1 − y)    if e helps   (losing w loses s_e of v)
φ_e(y) = 1 − s_e · y          if e harms   (doing w costs s_e of v)
s_e   = |quantum_e| × probability_e

d_v = 0 if v is the node knocked out, else 1
y_v = 1 if v is done
edges touching a cancelled node, and decision-label edges (§5), are not read
```

A negative `quantum` reverses the edge's effect: `{to: v, quantum: -0.6}` (with the default `effect: helps`) is identical in the maths to `{to: v, quantum: 0.6, effect: harms}` — doing `w` costs `0.6 × probability` of `v`. An edge's effect is also read reversed at each end that is a target to avoid (`worth < 0`). Each reversal flips parity (`flips = (effect == harms) + (quantum < 0) + (worth_src < 0) + (worth_dst < 0)`; the edge helps iff `flips` is even). Combining a negative `quantum` with `effect: harms` therefore applies both reversals (resolving to `helps`) and triggers a lint warning (`flow-edge-double-negative`); state the harm once, in either field. A negative target therefore flows like any other: it is computed as the positive target "avoid it" and reported in the loss-averted column.

**Baseline.** In the baseline, open harmful edges do not fire: open harmful work is a risk that has not happened. Only harms from work already done, and harms inside feedback loops, fire. When evaluating an open node `u`, its harms are switched on and compared with `u` not done. Reason: otherwise open harmful work would rescale or zero unrelated work.

For each open node `u`, let `y^{with u}` be the fixed point with `u` done and its harms active, and `y^{without u}` the fixed point with `u` knocked out:

```text
δ_t(u)          = y^{with u}_t − y^{without u}_t          share of target t at stake on u, in [−1, 1]
gain(u)         = Σ_{t : W_t > 0, δ_t(u) > 0}  W_t · δ_t(u)
loss_averted(u) = Σ_{t : W_t < 0} |W_t| · δ_t(u) + Σ_{t : W_t > 0, δ_t(u) < 0} W_t · δ_t(u)
```

Gain and loss averted are never netted into one number. Reason: a task that gains 0.6 on one target and harms another at 0.6 must read `(0.6, −0.6)`, not `(0, 0)`, or it looks the same as a task linked to nothing.

**Fixed point.**

- **Loops with only `helps` edges.** The map is monotone, so a greatest fixed point exists (Tarski 1955). Gauss–Seidel sweeps in topological order find it.
- **Full-strength loops are rejected.** A loop of open nodes whose edge strengths multiply to 1.0 has no stable answer: any loss collapses the whole loop. It is reported as `saturated_loop` and never ranked.
- **Loops containing a `harms` edge.** The map is not monotone. Synchronous (Jacobi) damped steps with damping 0.5 are used, so mutual harm is symmetric and does not depend on node id order. No general convergence proof is offered.
- **No fixed point within the iteration cap.** The affected component fails as `no_convergence`. Independent components stay ranked. What the failed nodes show is in `pkb-flow-engine.md` (failure status).

**Properties the code keeps** (checked in `tests/flow_maths.rs`):

- A source never counts twice: `|δ_t(u)| ≤ 1`.
- Every route counts at least its own strength: `δ_t(u)` is at least the strongest route's strength.
- Without loops, `δ_t(u) ≤ 1 − ∏(1 − route strength)`. Any excess comes from a loop and is reported as `loop_extra`.
- Nothing is normalised: adding or splitting a node changes no number outside its upstream.
- Parallel prerequisites each carry the full worth of what they unblock; a blocked node keeps its worth; the last open step of a necessary set carries the set's full worth.
- A node with no route to a priced target is exactly 0.
- Shifting every date changes no figure.

### 2.3. Combining routes

Along one path, strengths multiply: `s_p = ∏ |quantum_e| × probability_e`. Several uncertain steps stand in for calendar time, so there is no time discounting: a task one step away at probability 0.9 outranks one five steps away (0.9⁵ ≈ 0.59) without any decay parameter.

When several independent routes lead from `u` to one target `t`, and there are no loops, knocking out `u` severs them together and the shares combine as independent failures (noisy-OR):

```text
δ_t(u) = 1 − ∏_j (1 − s_{r_j})        so  max_j s_{r_j} ≤ δ_t(u) ≤ 1 − ∏_j (1 − s_{r_j})
```

One full-strength route already gives 1.0, so extra parallel routes never push a target past its price. Distinct targets add: `gain(u) = Σ W_t · δ_t(u)`.

## 3. Design decisions and their reasons

Each decision is kept with one reason.

- **Necessity, not share.** Worth is what is lost if the work is never done. Splitting a whole between its parts (Shapley-style) would halve parallel prerequisites and would move a node when an unrelated contributor joins; summing over walks would double-count. Cost of the choice: worths are not additive across tasks, so no display may sum worth across tasks (parallel prerequisites each carry the full worth, so a sum double-counts).
- **Loops reinforce, boundedly.** The fixed point lets a loop raise a feeder's worth while staying below the target's price. Full-strength loops are rejected (§2.2). Cost: a node's number has no closed form, so explanations list routes and report loop extra separately.
- **Decisions use value of information.** Work that settles an open decision is worth the expected value of perfect information (§5), in its own `decision_value` column. Ignoring it would leave such work at zero; using the best-minus-worst stake would ignore probabilities.
- **Negative targets use the avoidance form.** Restating a target as "avoid X" and the protections as harms edges gives each protective task the same figure in the loss-averted column as it had in the gain column. The alternative (modelling "harm happens unless stopped") makes the answer depend on how the target is phrased. A single net figure is rejected for the reason in §2.2.
- **A floor outside the maths.** Catastrophic must-not-miss obligations surface through the cliff lane plus a list the owner keeps, not through the continuous maths. Reason: in a compensatory model a catastrophic threat can be outweighed by enough routine points. An almost empty floor is the healthy state.
- **Odds live on edges and chain by multiplication** (§2.3). No calendar discounting.
- **Open-ended log scale for target prices** (§4.6). Reason: research and venture payoffs are heavy-tailed, and a capped scale (0.05–1.0) lets reliable chores always beat a long-shot with a much larger payoff.
- **Capital stocks (reputation, funding base, collaborators, shared tooling) are unpriced hub targets.** Routine work feeds them; ambitious work draws on them. Reason: this models accumulation without a belief-updating calculus. For the same reason there is no "opening futures" bonus term.
- **No separate impact distribution or variance penalty.** Reason: expected value is linear, so tail exposure belongs in the target's price. A per-task variance term double-counts.
- **Prototype nodes are unpriced hubs.** Each instance links to its prototype at quantum 1.0; the prototype's own links to priced targets decide what every instance is worth. Reason: this avoids pricing hundreds of repeated tasks.
- **Waiting has no separate rule.** A waiting person is agent triage or a priced target, and a name alone adds no worth. Reason: it prevents squeaky-wheel distortion.
- **Affordable loss is agent logic.** An agent decides whether a task's downside is acceptable before it enters the graph; the maths has no such term.
- **The do-next list is not a plain argmax.** The intent is an exploitation-heavy draw with some exploration weighted by uncertainty, so a wall of the highest-friction items does not trap the user. What the code does today is in §6 and `ranking.md`.

## 4. Edge model

### 4.1. Edge fields

| Field | Type | Default | Read by |
|---|---|---|---|
| `from` | node id (the work) | required | maths |
| `to` | node id (what it serves) | required | maths |
| `label` | one of §4.2 | `serves` | display, linter; decision rule for `alternative`/`settles` |
| `quantum` | float `-1.0..=1.0`, or a §4.4 word; negative values express harm (reversing the edge's effect); the linter rejects values outside `-1.0..=1.0` | the default quantum (§4.3) | maths |
| `probability` | float `0.0..=1.0`, or a §4.5 word | `1.00` | maths |
| `effect` | `helps` \| `harms` | `helps` | maths |
| `justification` | text | none | agents, the owner (optional; not linted) |

**Strength** is `|quantum| × probability` (magnitude in `[0, 1]`). Quantum and probability are separate fields because the owner answers them as different questions ("how much" and "how likely"); the maths reads the product's magnitude and the combined sign of `quantum` and `effect`.

**Signed `quantum` and `effect: harms`.** A negative `quantum` (`-1.0..0.0`) with the default `effect: helps` expresses negative influence — doing the work costs `|quantum| × probability` of what it points at (or, when pointing at a negative target to avoid, prevents that share of the harm and contributes to `loss_averted`). It is mathematically identical to a positive `quantum` of the same magnitude with `effect: harms`: both flip the edge's direction (§2.2). `effect: harms` stays supported for readability and backwards compatibility, and both fields are stored and read back unchanged. Combining a negative `quantum` with `effect: harms` flips the direction twice (effective `helps`) and emits a lint warning (`flow-edge-double-negative`).

**`justification` is optional authoring metadata.** It is not enforced by `pkb lint`.

### 4.2. Label set

Labels name what the link is for. Two feed the decision rule. None changes how worth flows.

| Label | Meaning | Default quantum | Display use |
|---|---|---|---|
| `serves` | advances what it points at | the default quantum | — |
| `needs` | the thing pointed at cannot proceed until this is done (hard block) | 1.0 | ready filter |
| `part_of` | a component of a larger piece of work | 0.0 | grouping, progress |
| `supports` | makes the thing pointed at easier or better | the default quantum | — |
| `alternative` | one option of an open decision | — (decision rule only) | menus; never summed |
| `settles` | finding this out would settle the decision | 1.0 (decision rule only) | — |

- **Not edges of this model:** wikilinks and `supersedes`. Tool output shows an inbound wikilink in `links_in` with the computed label `link`; `link` is never stored, and the parser, write path and linter refuse it as a `links[].label` and name `serves` as the replacement. `blocks` and `soft_blocks` are inverses filled in from `depends_on` and `soft_depends_on` during the build; they are not stored.
- **One definition.** The label set lives in the edge-label schema table in `src/graph.rs` (`LinkLabel::STORED`, `LinkLabel::COMPUTED`). The parser, write-path validation, error messages and `pkb lint` read it from there; `edge_label_schema_tests` fails if any keeps its own copy.
- **`needs` is its own label** because display needs it for the ready filter; in the maths it is a contribution at full quantum.
- **`part_of` carries quantum 0.** It is a filing label: grouping and progress read it, but it moves no worth, so a task may belong to several projects without diluting independent dependency chains.

### 4.3. Default quantum

The default quantum is 0.0: an edge with no stated quantum moves no worth. Reason: it keeps the graph sparse and stable, so untriaged links cannot create phantom worth or loops. Display shows an unvalued link as unvalued, never as weak.

### 4.4. Quantum scale

An agent asks: "If this were never done and everything else were, how much of the thing it points at would be lost?"

| Word | Quantum | Meaning |
|---|---|---|
| all | 1.00 | it fails without this |
| most | 0.60 | most of its value goes |
| a good part | 0.30 | a substantial part goes |
| some | 0.10 | a noticeable part goes |
| a little | 0.03 | it is slightly worse |
| none | 0.00 | the default |

The parser also accepts aliases for these words; `src/graph.rs` has the full list. Words that express likelihood belong on the probability scale, not here.

### 4.5. Probability scale

The probability is the chance the work delivers its quantum. The default is 1.00.

| Word | Value |
|---|---|
| certain | 1.00 |
| probable | 0.85 |
| expected | 0.75 |
| fifty-fifty | 0.50 |
| uncertain | 0.25 |
| improbable | 0.15 |
| impossible | 0.00 |

The parser also accepts aliases (for example `likely`, `maybe`); `numeric_weight` in `src/graph.rs` has the list.

### 4.6. Target worth

Targets are priced on an open-ended scale: `worth` is any finite number, with no cap. The unit is 1.0, a foundational core commitment. Moonshots can be priced at 5, 10 or 100 or more. A target the owner wants to avoid carries a negative price on the same scale.

`parse_worth` in `src/graph.rs` accepts either a finite number or one of these anchor words (case-insensitive). This is the only list of them:

| Word | Price | Word | Price |
|---|---|---|---|
| `critical` | +1.00 | `catastrophic loss` | −1.00 |
| `high` | +0.60 | `severe loss` | −0.60 |
| `substantial` | +0.35 | `substantial loss` | −0.35 |
| `moderate` | +0.15 | `moderate loss` | −0.15 |
| `low` | +0.05 | `minor loss` | −0.05 |

Any other word is a parse warning and the node reads as unpriced. An unpriced target has worth 0 and is never inferred; the linter reports it. Agents may propose a price on a target; the owner reviews and corrects them. Gain and loss averted are in the same unit.

## 5. Decision rule (value of information)

**Where it applies.** On each open node `D` with at least two incoming `alternative` edges:

```text
w_i  = gain(O_i) + loss_averted(O_i)          worth of option i if chosen and it works
p_i  = probability on O_i's alternative edge   chance option i works out
EVPI(D) = E[ max(0, max_i X_i · w_i) ] − max(0, max_i p_i · w_i),   X_i ~ Bernoulli(p_i) independent
decision_value(u) += |quantum(u → D)| · EVPI(D)   for each open u with a settles edge to D
```

- The expected maximum is computed exactly by sorting options by `w_i`.
- Once `D` is done, the term is zero.
- `alternative` and `settles` edges are not read by the flow, so options are not treated as jointly necessary. Options are worth what they would deliver if chosen; exclusivity lives in display, which must not add up alternatives.
- Summing gain and loss averted into `w_i` happens only inside this comparison, because comparing options needs one number each. `decision_value` is its own figure and is never added to gain or loss averted.
- A decision that is modelled as a parent with `part_of` children makes every option necessary under §2. Such children should be `alternative`, each carrying the decision's own outgoing edges.

## 6. Rules outside the maths

Each reads the maths' output; nothing it writes feeds back.

| Rule | What it does |
|---|---|
| Deadline classes | Each `due` carries `deadline_class: fake \| soft \| hard`. An unclassed date is `fake`. Reason: most academic deadlines are soft, and a date that presses by default would make the whole list urgent. |
| Cliff lane | A hard deadline surfaces its node at the top once `days_left ≤ effort_days + buffer` (buffer 7 days, `CLIFF_BUFFER_DAYS` in `src/flow.rs`; default effort `DEFAULT_EFFORT_DAYS`, 3 days), whatever its worth. Fake and soft dates never do. |
| Soft → hard | A soft deadline becomes hard only by a deliberate agent step after repeated extension, recorded on the node. |
| Ripeness | An opportunity stops pulling only when its status is set to `cancelled` or its target is repriced. Nothing infers it, because academic time is mostly fake. |
| Ready filter | Hide work that is not an open, actionable leaf with no open `needs`; targets are never listed as work. Exact predicate: `ranking.md`. |
| Grouping and progress | Show `part_of` trees and the share of children done; never sum worths. |
| Benefit per effort | `gain / effort_days` and `loss_averted / effort_days` side by side. The last step of a necessary set carries full worth, so it stands out. |
| Ordering | `ranking.md` §3 (`display_cmp`). |
| Do-next draw | The intended policy is an exploitation-heavy draw with some exploration weighted by uncertainty. The code has `compute_draw_distribution` in `src/display_rank.rs`: a fixed mixture of an exploit share (proportional to `max(0, gain + loss_averted)`) and an explore share (proportional to decision value plus uncertainty plus a small floor). It is not Thompson sampling or softmax, and only tests call it; no tool uses it. The do-next list a tool returns today is the deterministic `display_cmp` order. |
| Must-not-miss floor | The cliff lane plus a list the owner keeps. Obligations with a hard deadline reach it whatever their worth. |
| Treemap | Tile area is shared between parallel prerequisites of one target, while each still carries full worth in the maths; target and blocked nodes are hidden by default. |
| Varied menu | Stuck mode picks across groups and effort, not the top N. |

## 7. Migration from the old edge kinds

The old kinds map to labels at these default quanta. The tool is `pkb migrate flow` (`src/flow_migration.rs`); the engine spec describes how old keys are read.

| Old | New label | Quantum |
|---|---|---|
| `parent` | `part_of` | 0.0 |
| `depends_on` | `needs` | 1.0 |
| `soft_depends_on` | `supports` | 0.3 (the old "soft" factor) |
| `contributes_to` | `serves` | the old word's number, capped at 1.0; no word gets the default |
| wikilink, `supersedes` | not edges | — |

Wikilinks stay out of the flow: they are navigation, and reading them as edges would put most of the graph into loops and give untriaged notes phantom worth. Agents propose values for the unvalued edges and the owner adjusts any that look off; writing a `justification` is an optional authoring convention (not enforced by `pkb lint`).

## 8. Old ranking measures: the ones that explain a design choice

The old ranking pipeline is gone (`CHANGELOG.md` lists the removals). These are the measures whose absence needs a reason:

| Old measure | Outcome | Reason |
|---|---|---|
| `focus_score`, sort tuple | dropped | one rule replaces them; ordering is display |
| `severity_gate`, severity ladder | moved | catastrophic obligations are hard-deadline cliffs or strongly negative targets; `severity` (`0`–`4`, `SEV0`–`SEV4`) belongs only to `type: target`, never `type: task`, prompts pricing, and is not read by the maths (task contribution is carried by edge weight to the target, avoiding double-counting) |
| deadline multiplier, courtesy decay, `age_staleness_bonus` | dropped | dates and age are not worth; an unclassed date is `fake` |
| `stakeholder_waiting` | moved | agent triage or a priced target |
| `downstream_weight`, `unlock_breadth`, blast radius | dropped | a blocker carries the full worth of what it unblocks |
| `affordable_loss` filter | moved | agent logic, not maths |
| `criticality` | dropped | removed from the engine and every output; `pagerank`, `betweenness` and degrees stay as diagnostics |
| node-level `confidence` | dropped | probability lives on the edge |
| `has_open_question` and similar gates | dropped | value of information comes only from `alternative` edges (§5); an open question with no modelled options earns nothing until someone adds them |
| intent bands (P0–P4) | moved | not read by the maths; kept as a stored field and filter |
| `multiplier` / `x` edge field, `current_weight` | dropped from the model | quantum is stated directly. The parser still reads both on legacy `contributes_to` entries |

## 9. Interface contract

**Engine outputs, per node** (`FlowOutput`):

| Field | Meaning |
|---|---|
| `gain` | Σ over positive targets; negative when the work harms a positive target |
| `loss_averted` | Σ over negative targets; negative when the work brings a harm about, shown as "loss caused" |
| `stake` | map target → `δ_t`: the share of each priced target at stake |
| `decision_value` | settle worth from §5, its own column |
| `loop_extra` | map target → share above the combined loop-free routes |

- **No other ranking number is emitted.** Reason: the old pipeline grew about twenty derived scores that disagreed; one set of figures keeps every surface consistent.
- **Deterministic.** The output is a pure function of node states, target worths and edge fields (`ranking.md` §1.1).
- **Inputs.** `worth:` on a target; the §4.1 edge fields; `deadline_class` on any node with `due` (read by display only).
- **Failure and explanation.** If a loop is saturated or does not settle, nodes feeding it return `null` with `flow_status ≠ ok` and the loop named; unaffected components stay ranked. Explanations list routes per target. Both are in `pkb-flow-engine.md`.

## 10. Files

| Path | What |
|---|---|
| `src/flow.rs`, `src/display_rank.rs` | the maths and the display rules |
| `tests/flow_maths.rs` | checks the properties in §2.2 against the fixture |
| `specs/flow-rule/fixtures/synthetic.json` | synthetic graph with no PKB data, used by the tests |
| `specs/pkb-flow-engine/expected-synthetic.json` | expected `gain` and `loss_averted` per open node of that fixture, produced by the Python calculator `specs/flow-rule/flow.py`. Rust matching it shows two implementations agree; it is not independent validation |

The other Python scripts in `specs/flow-rule/` are design-time reference code. No test or CI step runs them.
