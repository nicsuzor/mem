---
id: weekly-search-eval
title: PKB search weekly evaluation
type: template
alias: [wf-pkb-search-eval]
description: 'Crew (weekly): sample, rubric and cost lines for rating in-situ knowledge-base retrieval and search cost -- run with the wf-empirical-review method.'
---

## What this step does

Evaluate a week's in-situ knowledge base search episodes (`pkb_search`, `pkb_context`) for qualitative retrieval delight (`delightful / passable / crap`) and operational cost/efficiency using two independent polecat readers, disagreement adjudication, stratified spot-checks, and OpenTelemetry telemetry.

**When not to select:** evaluating automatic `UserPromptSubmit` hook hydration in isolation, or running synthetic mechanical unit tests.

## Weekly Input and Output

- **Weekly Input:** Either (a) a frozen dataset persisted in the PKB or committed and pushed to a designated GitHub repository path, or (b) a 7-day UTC window (`since_utc`, `until_utc`) from which Stage 1 queries OpenTelemetry traces (`pkb_search` tool calls grouped into lookup episodes with the calling turn's intent, query strings, top-$k$ returned titles/IDs/snippets/ranking mode, and subsequent document opens, excluding notes tagged `confidential`, `private`, or `sensitive`) to freeze and save $N = 40$ stratified lookup episodes with SHA-256 checksum in the PKB or on a pushed GitHub branch, plus full-week search telemetry.
- **Weekly Output:** The evaluation report also records:
  1. Sampled episode count $N$, and full-week search call count $N_{\text{pop}}$.
  2. Quality ledger: category counts and shares, `first-try-needle` + `true-negative-floor` rate, mean penalty score ($\sum \text{weight}_i / N$), and delight distribution (`delightful`, `passable`, `crap`).
  3. Cost & efficiency ledger: search availability and error rate, cross-encoder reranker active share (`ranking: "reranked"` vs degraded `"fused"`), $p50$/$p95$ query latency, reformulation multiplier (mean queries per lookup episode), search tool-output token footprint, and **USD cost per `first-try-needle`**.
  4. Spot-check findings with episode citations (`id`, `session_id`).

## Quality Rubric ("Is It a Delight to Use?")

Categories are assigned by qualitative agentic judgment of real search episodes in situ, never by static golden-set substring matching. Quality measures whether search effortlessly puts the right authoritative knowledge in the agent's hands on the first try.

| Category | Weight | Definition | Example Cue |
| :--- | :---: | :--- | :--- |
| `zero-recall-or-buried-needle` | **3** | The target note, task, or spec exists in the PKB, but top-$k$ missed it or buried it below irrelevant hits, forcing $\ge 3$ query reformulations or causing a duplicate task or missed ruling. | Agent searches three phrasings for an existing epic, gets noisy partial matches, and creates a duplicate task. |
| `ranking-inversion-or-stale-shadow` | **2** | Superseded, `done`, archived, or noisy episodic records outranked the authoritative current-state note, active epic, or specification. | Completed child task or old daily log ranks #1–#3 above the active canonical architecture note. |
| `chunk-or-snippet-blindness` | **1** | The right document appeared in top-$k$, but its chunk header or snippet hid the deciding substance, forcing extra full-document reads to tell if it matched. | Top hit snippet shows only frontmatter or a generic heading, requiring 4 `pkb_get_document` calls to verify relevance. |
| `true-negative-floor` | **0** | Query targeted a genuinely new topic with no existing PKB record and the silence floor cleanly returned empty or low-score notice without junk hits. | `/q` deduplication search on a brand-new ask returns zero false-positive distractors. |
| `first-try-needle` | **0** | Target outcome: the authoritative record ranked in top-3 on the first query with a self-explanatory chunk header and snippet. | First `pkb_search` returns the exact note at #1 with the deciding constraint visible in the snippet. |

### Qualitative Delight Scale

- **`delightful`** (`excellent`): First-query bullseye; top-3 ranking and contextual chunk snippet answer or ground the lookup immediately with zero query thrash.
- **`passable`**: Target found within 2 queries or after opening 1–2 candidate documents; minor ranking clutter.
- **`crap`**: Frustrating multi-query search loop, buried explicit ID/title, or stale/done noise masquerading as current truth.

## Cost & Efficiency Ledger ("Does It Run & What Does It Cost?")

1. **Run & Index Health ("Does it run?")**: Full-week `pkb_search` success rate vs. timeouts/errors, index health status, and cross-encoder reranker active rate (`reranked` vs degraded `fused` fallback).
2. **Latency & Reformulation Thrash**: Query latency ($p50$, $p95$), mean queries per lookup episode (reformulation multiplier), and follow-up full-read ratio.
3. **Token & Compute Spend**: Weekly tool-output tokens returned by `pkb_search`, agent turn spend during search episodes from OpenTelemetry `span_costs`, and **USD cost per `first-try-needle`**.

## Per-Item Procedure (What a Reader Does with One Search Episode)

Given one JSONL episode (`id`, `session_id`, `turn_intent`, `queries`, `results`, `opened_docs`, `outcome`):
1. **Identify lookup intent**: Read `turn_intent` and `queries` to determine whether the caller sought an explicit ID, an active task/epic, a durable topic note/spec, or an existence check.
2. **Evaluate ranking and snippet quality**: Inspect `results` and `opened_docs` (running at most one targeted counterfactual PKB lookup if the episode ended in a miss) to classify the highest-weight defect (`zero-recall-or-buried-needle`, `ranking-inversion-or-stale-shadow`, `chunk-or-snippet-blindness`) or target outcome (`first-try-needle`, `true-negative-floor`).
3. **Rate delight**: Assign `delightful`, `passable`, or `crap`.
4. **Record episode judgment**: Emit `{id, session_id, primary_category, secondary_categories, penalty_weight, delight, rationale}` with a 1–2 sentence `rationale` citing the query, top hit IDs/ranks, and deciding snippet or miss.

## Procedure

Composed with an evaluation method that owns the freeze and provenance check, the independent readers, adjudication and spot-check, the instruction-improvement loop and the report. This template supplies only what is specific to the feature: the population and sample, the rubric, the delight scale, the item procedure and the cost lines above, and these specifics:

- **Spot-check**: agreed-clean is `first-try-needle`; the missed error is a buried needle.
