---
id: graph-lint
title: "Graph linter for the flow model"
type: spec
depends_on: flow-rule
tags:
  - ranking
  - flow-rule
  - lint
  - spec
---

# Graph linter for the flow model

`pkb lint` (`src/lint.rs`) checks that the inputs the flow model reads are things its maths can read. If they are not, a number goes quietly wrong. The linter reports on inputs. It never computes or changes a worth, and it never reads what is displayed (order, rank, filters, menus), or today's date.

This spec is the one home for the `flow-*` rules: their id, what fires them, severity and fix authority. The flow concepts they refer to are defined in [`flow-rule.md`](flow-rule.md) (edge model, worth, decisions, deadlines, loops) and [`pkb-flow-engine.md`](pkb-flow-engine.md) (storage, `set_by`, failure semantics). Read those for what a quantum, a saturated loop or a deadline class is.

Not covered here: file hygiene rules (`fm-*`, `doc-*`, `md-*`, id and project checks).

## 1. How the linter runs

- Pass 1 (field checks, one file at a time) runs on every `pkb lint`, including single-file mode.
- Passes 2 and 3 (whole-graph structure checks, and the flow engine's own verdicts on loops and reachability) run only when the whole PKB is linted with `--refs`, because they need a full scan.
- The output is a pure function of the PKB files: byte-identical across runs, whatever the file order or the clock.
- Exit code 1 means at least one error.

The linter must not write `worth`, `quantum`, `probability` or `deadline_class`, create proposals, or change any number the engine emits. `--fix` applies only `agent_fix: yes`.

## 2. Severity and fix authority

| Severity | Meaning | Effect |
|---|---|---|
| error | The maths cannot read the input, or refuses it, so some number is wrong or absent | exit 1 |
| warning | The maths reads the input, but the number probably does not match reality | reported; exit 0 |
| style | Information for curation; often the right state | reported; exit 0 |

Each diagnostic carries `severity`, `rule`, `message`, optional `line`, `fixable` (true exactly when `agent_fix` is `yes`), `agent_fix` and a `subject` (a node id, or `{from, to, label}` for an edge), so an agent can act without parsing the message. `--format json` emits them.

**Fix authority** says whether an agent may fix the problem without being asked:

- **yes**: the fix keeps the meaning and needs no judgement (trimming stray spaces around a word). `--fix` or any agent may apply it.
- **propose**: an agent may put a value in a proposal marked `set_by: agent-proposed` with a justification. Anything that sets a value (a price, a quantum, a deadline class) is the user's to approve, so it is never done unasked. How proposals count in flow is in `pkb-flow-engine.md`.
- **no**: the fix needs a judgement about the world. The agent reports it.

**Matching.** Words (labels, effects, scale words, deadline classes) match regardless of letter case. A word padded with spaces does not match and scores zero, which is why trimming it is the one value-adjacent fix allowed unasked.

## 3. Rules

Each table row: what fires it, severity, and whether an agent may fix it unasked. Definitions are in the section named.

### 3.1. Targets and worth (`flow-rule.md` §4.6)

| Rule | Fires when | Severity | Fix |
|---|---|---|---|
| `flow-target-unpriced` | An open target (`STRATEGIC_TARGET_TYPES` in `src/graph.rs`) has no `worth`. The maths gives everything behind it zero | warning | propose |
| `flow-worth-invalid` | `worth` is not a valid number or anchor word (NaN, infinity, unrecognised string). Any finite float passes | error | no |
| `flow-worth-not-target` | A node that is not a target carries `worth` | error | no |

### 3.2. Edge labels and signs (`flow-rule.md` §4.1, §4.2)

| Rule | Fires when | Severity | Fix |
|---|---|---|---|
| `flow-edge-label-invalid` | `label` is not a stored label (`LinkLabel::STORED` in `src/graph.rs`). A computed label such as `blocks` is refused with its replacement named | error | yes if only padding differs; else no |
| `flow-edge-effect-invalid` | `effect` is not `helps` or `harms` | error | no |
| `flow-edge-negative` | `quantum` or `probability` is below 0. The sign belongs in `effect`; `-0.3` may be a typo or a harm, which is a judgement | error | no |
| `flow-edge-effect-ignored` | `effect: harms` on an `alternative` or `settles` edge. The flow does not read these edges | warning | no |

### 3.3. Edge values and provenance (`flow-rule.md` §4.3–4.5; `pkb-flow-engine.md` R27)

| Rule | Fires when | Severity | Fix |
|---|---|---|---|
| `flow-edge-quantum-invalid` | `quantum` is not a number in 0..=1 or a quantum scale word (includes values above 1 and likelihood words such as `probable`) | error | yes if only padding differs; else propose |
| `flow-edge-probability-invalid` | `probability` is not a number in 0..=1 or an accepted probability word | error | yes if only padding differs; else propose |
| `flow-edge-unvalued` | An edge states no quantum, so it is read at the default | style | propose |
| `flow-edge-set-by-invalid` | `set_by` is not a recognised provenance value | error | no |
| `flow-edge-unattributed` | A link has no `set_by` (reads as `unattributed`) | style | propose |
| `flow-edge-proposal-unjustified` | An `agent-proposed` edge has no `justification`. Only the proposer can say why | warning | no |

### 3.4. Edge endpoints and duplicates

| Rule | Fires when | Severity | Fix |
|---|---|---|---|
| `flow-edge-dangling` | An edge names a node that does not exist, whatever the state of its source. The flow drops it, so the work loses that worth silently | warning | no |
| `flow-edge-to-cancelled` | Open work has an edge to a cancelled node. The flow does not read it. Not emitted for a done source | warning | no |
| `flow-edge-duplicate` | Two edges join the same ordered pair. The flow reads them as independent, so one relationship can count twice. Which label is meant is a judgement | warning | no |
| `flow-edge-self` | An edge runs from a node to itself | error | no |

`parent-cycle` (a child that is its own ancestor) stays an error, because a parent cycle is a filing mistake whatever the edge strength. `ref-broken-dep` stays for `supersedes`, `blocks` and `soft_blocks`.

### 3.5. Loops (`flow-rule.md` §2.2)

Loops are allowed; the linter separates the ones the maths refuses from the ones it accepts. A loop through a done or cancelled node is accepted, because a done node is fixed and breaks the dependency.

| Rule | Fires when | Severity | Fix |
|---|---|---|---|
| `flow-loop-saturated` | Every node on a loop is open and every edge is a full-strength helps edge. The maths refuses it, and its nodes get no worth | error | no |
| `flow-loop-no-convergence` | A loop containing a harms edge does not settle within the iteration cap | error | no |
| `flow-loop` | Any other loop. Nothing is wrong; the user judges whether it is real. The diagnostic gives the loop's nodes and strongest cycle product | style | n/a |

### 3.6. Decisions (`flow-rule.md` §5)

| Rule | Fires when | Severity | Fix |
|---|---|---|---|
| `flow-decision-one-option` | An open node has exactly one incoming `alternative` edge; the decision rule needs two | warning | no |
| `flow-settles-no-decision` | A `settles` edge points at a node with fewer than two `alternative` edges, so it earns nothing | warning | no |

### 3.7. Deadlines (`flow-rule.md` §6; `pkb-flow-engine.md` R10)

| Rule | Fires when | Severity | Fix |
|---|---|---|---|
| `flow-deadline-unclassed` | An open node has `due` and no `deadline_class`. It is read as `fake` until classed | warning | propose |
| `flow-deadline-class-invalid` | `deadline_class` is not `fake`, `soft` or `hard` | error | yes if only padding differs; else no |
| `flow-deadline-class-no-due` | `deadline_class` is set but `due` is not | warning | no |

No check looks at how near a date is. A hard deadline with no `effort` is deliberately not checked: it would tie a lint rule to the cliff trigger, which sits outside the maths.

### 3.8. Coverage and legacy fields

| Rule | Fires when | Severity | Fix |
|---|---|---|---|
| `flow-no-route` | Open work has no route to any priced target along edges of nonzero strength, so its worth is exactly 0. Text output prints one summary line (count and first ten ids); JSON lists every node | style | propose |
| `flow-legacy-field` | `stated_weight`, `multiplier` or `standing_weight` is still present (on a node, in `links`, or `multiplier` in `contributes_to`) | warning | no |

### 3.9. Double counting: specified, not built

`flow-double-counting` (warning, fix: no) is specified but has no implementation in `src/lint.rs`. It would fire when an ancestor (by `part_of` containment) and one of its descendants both hold a `serves` or `supports` edge of strength above 0 to the same target, because the same work then earns credit twice. It would be a lint report only, never a write-time refusal. See open question 1.

## 4. Open questions

1. **Build `flow-double-counting`?** It is specified here but absent from the code. Build it if wanted; otherwise delete §3.9.
2. **Write-time cycle rejection.** An earlier decision says full-strength loops are reported by the linter and never refused at write time. The code still refuses writes that would create a hard or parent cycle (`would_create_hard_cycle`, `would_create_parent_cycle` in `src/batch_ops/reparent.rs` and `src/mcp_server/handlers_task*.rs`). Either the code or this decision needs changing.
3. **`lint_display_independent`** in `src/lint.rs` has an empty body (a comment only), so nothing tests that lint output ignores display settings and the date. Write the test or drop the claim.
4. **`flow-legacy-field`** is a warning with no fix. Whether it becomes an error after migration cleanup is undecided; the code has no promotion.
5. **Harms on hard links.** Can a `needs` or `part_of` edge carry `effect: harms`? The linter does not check it.
6. **Strong loops, and targets serving targets.** Whether a loop at or above some strength cap, or an edge between two priced targets, should be a warning. Neither is checked.
7. **`fm-intent-*` checks** stay while the `intent` field exists.

`specs/graph-lint/examples.py` is no longer referenced. It tests the Python reference calculator, not `src/lint.rs`, and uses its own definition of a target (`{"target","goal"}`, where the code has only `target`). It can be deleted.
