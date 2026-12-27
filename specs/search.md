---
id: search
title: "PKB Search: Hybrid Retrieval"
type: spec
status: settled
created: 2026-10-25
tags:
  - search
  - retrieval
  - hybrid-search
  - fusion
  - ranking
  - bm25
  - vector
  - rerank
  - embeddings
  - salience
  - spec
  - pkb
---

# PKB Search: Hybrid Retrieval

This spec covers retrieval in `mem` for the MCP `search` tool and the `pkb search` CLI: candidate retrieval, fusion, reranking, scoring priors, and the interface contracts around them. Both surfaces use the same scoring.

**Tuned numbers.** Constants below (pool sizes, the silence floor, lexical coverage thresholds, fusion weights, prior multipliers, decay constants, the knee, the hydrate budgets) are chosen values. This spec records no derivation for them; treat them as settings that can be retuned, and see the named constant in code for the current value.

## Purpose

`mem` is a knowledge-base server whose job is reading, writing, searching, and graph scoring over complex, messy, and ill-defined knowledge, leaving judgment, interpretation, and workflow guidance to callers.

- **Relevance over noise:** Explicit `search` and automatic pre-turn `hydrate` must return records relevant to the caller's query or prompt with low noise and few misses, judged qualitatively by usefulness for the caller's purpose.
- **Clean abstention:** When the corpus holds nothing relevant (including off-topic prompts), `search` returns empty results and `hydrate` abstains cleanly (`abstained: true`, empty brief) rather than surfacing unrelated records that happen to share incidental words. `hydrate` enforces a stricter relevance floor than `search` because it injects context automatically without an explicit search request.
- **Mode split:** Hybrid retrieval serves meaning-based queries alongside exact-ID, wikilink, alias, and identifier lookup; `mode: "literal"` serves exhaustive exact-string and regex lookup.

## 1. Pipeline

```text
Query
  ├─► dense encoding (BGE-M3, 1024-dim ONNX) ─► vector index, top 100
  ├─► tokenise + BM25 v2 lexical index ───────► top 100
  └─► exact-ID / [[wikilink]] / alias lookup ─► always in the pool
                              │
                  candidate pool P
                              │
        silence floor (dense cosine 0.55; exact-ID bypass)
                              │
        calibrated dense scoring + ratio-to-max lexical normalisation, fusion (alpha 0.35 / 0.65)
                              │
        cross-encoder rerank of the top 40 (withholds non-exact hits / abstains overloaded if contended)
                              │
        priors: structural × (1 + title + type + proximity) × recency × read boost
                              │
        one soft knee at the top; exact-ID hits pinned to 1.000
                              │
        sort by score, then id, then chunk_id
```

All of this runs in `try_fuse_tm2c2_with_exact_outcome` (`src/ranking.rs`), called from `try_search_hybrid_with_config_outcome` (`src/vectordb.rs`). The `search` handler (`src/mcp_server/handlers_search.rs`) supplies graph proximity boosts and a temporal hook (recency × recent-read boost) and requests `fetch_limit = max(POOL_SIZE_DENSE + POOL_SIZE_LEX, (limit + offset) × 5)` candidates (× 10 when filtering by type or `actionable_only`), so filtering and pagination happen on the full pool.

## 2. Chunking

`src/chunker.rs` splits text on newline boundaries into chunks of about 250 prose tokens (`CHUNK_TARGET_CHARS` = 1,000 characters) with up to about 45 tokens of overlap (`CHUNK_OVERLAP_CHARS` = 180 characters), sized so link-dense markdown chunks stay within `DEFAULT_CHUNK_TOKEN_CAP` (`352`, §4.4) without silently dropping chunk tails. A line is split only if it alone exceeds the target. Overlap never carries a single line longer than `CHUNK_OVERLAP_CHARS` into the next chunk and never crosses an ATX heading boundary into a new section.

Each chunk is embedded with a header, `{title} | {doc_type} | {H1 > H2 > H3}`, so an isolated chunk keeps its topic. BM25 indexes the clean chunk body (the header is not counted into term frequencies) and puts the heading path into a separate weighted `heading` field. Snippets and extracts come from the clean body, so they do not repeat the header.

## 3. Lexical index (BM25 v2)

`src/bm25.rs` implements Okapi BM25 with $k_1 = 1.2$ and $b = 0.75$.

**Tokenising** (`tokenize_v2`): Unicode NFKD, strip combining marks, lowercase, drop English stopwords, and keep short acronyms and alphanumeric identifiers (`lfs`, `2026J`). Each token is indexed raw and, when different, as its Porter stem. Query terms are deduplicated onto their stem.

**Field weights:**

| Field | Weight | Contents |
|---|---|---|
| `id` | 5.0 | normalised document ID |
| `title` | 3.0 | title |
| `aliases` | 3.0 | frontmatter `alias`/`aliases` and graph permalinks |
| `tags` | 2.0 | frontmatter tags |
| `headings` | 2.0 | ATX headings outside code fences, and the chunk's heading path |
| `inbound_anchors` | 1.5 | anchor texts of wikilinks pointing at the document |
| `body_chunk` | 1.0 | clean chunk body |
| `id_tokens` | 1.0 | sub-token fragments of the ID |

- Aliases and inbound anchors are kept outside the serialised vector store (`#[serde(skip)]`) and rebuilt from the graph at startup, so `pkb_vectors.bin` and its WAL stay compatible.
- For queries with two or more content terms, a chunk matching two or more of them has its score multiplied by $1 + 0.5 \cdot \text{proximity\_ratio}$, which rewards adjacent terms over scattered ones.
- A metadata-only edit (title, tags, aliases) rebuilds that document's BM25 postings without re-embedding, so it is searchable immediately.

## 4. Candidates, silence floor, fusion, rerank

### 4.1. Candidate pool

The pool $P$ is the union of the top 100 dense hits (`POOL_SIZE_DENSE`), the top 100 BM25 hits (`POOL_SIZE_LEX`, each carrying the highest single-chunk count of distinct matched coverage terms `matched_terms` and the OR of `matched_lexical_anchor` across that document's chunks without combining terms from separate chunks), and exact-identity matches found by `extract_exact_id_candidates` across stored documents and graph aliases. Exact-identity matches respect `since`, `before`, `type` and the pre-pool gates of §9.4, and enter $P$ even when they fall outside both top-100 lists. Embeddings are stored at `--db-path` (`PKB_DB_PATH`, default `<pkb_root>/pkb_vectors.bin`).

### 4.2. Silence floor

Two different thresholds are both called $\tau_{\cos}$ in the code. This spec uses separate names:

- **Dense silence floor** (`SILENCE_FLOOR_COSINE` = 0.55, `src/ranking.rs`): applies to the raw dense cosine of candidates before fusion. Described here.
- **Reranker cosine threshold** (`DEFAULT_TAU_COS` = 0.65, `src/rerank.rs`): part of the reranker's abstention thresholds (`tau_h` 0.50, `tau_cos` 0.65, `tau_s` 0.35, overridable with `AOPS_RERANKER_TAU_*`). Outside `src/rerank.rs`, only `tau_s` is read (by `hydrate`, §9.6). It is not the floor below.

Purpose: stop an irrelevant query from having background cosine noise stretched to 1.0 by min-max normalisation.

1. If any candidate is an exact-ID match, the query is never silenced.
2. Otherwise, if the best raw dense score is below 0.55:
   - return nothing if no lexical candidate scored above 0;
   - let $Q$ be the count of deduplicated query coverage terms (`coverage_terms_v2`, counting non-stopword sub-tokens of compound or `#`-prefixed tokens—falling back to the whole token if all sub-tokens are stopwords—rather than double-counting both the compound and its parts), and require a positive-scoring lexical candidate to either match at least $\lceil 0.75 \cdot Q \rceil$ coverage terms (`required_dense_silent_lex_terms` using `DENSE_SILENT_MIN_LEX_COVERAGE_NUM = 3` and `DENSE_SILENT_MIN_LEX_COVERAGE_DEN = 4`: all terms for 1–3-term queries, 3 of 4, 4 of 5, 5 of 6, etc.) or match a specific lexical anchor (`matched_lexical_anchor`: an identifier matching §5.1—excluding all-stopword slash tokens such as `and/or`—a `#`-prefixed or adjacent `PR`/`issue`/`issues` numeric reference with unprefixed `PR`/`issue` phrase anchors matched against `title + body` ordered tokens, or a multi-hyphen kebab-case slug with at least two hyphens and two distinct non-stopword parts matching the candidate's document `id` case-insensitively). Ordinary hyphenated compounds in prose (such as `cross-encoder`, `three-way`, `long-term`, `real-time`, `well-known`) are not treated as lexical anchors: consistent with §4.3 and §5.1, bare queries like `cross-encoder` ($Q = 2$, requiring 2/2) match both hyphenated and unhyphenated records via `coverage_terms_v2`, whereas a plain hyphenated compound wrapped in longer dense-silent prose must meet $\lceil 0.75 \cdot Q \rceil$ (deliberate trade-off so ordinary hyphenated modifiers in off-topic prompts still abstain). Return nothing if no lexical candidate with a positive score qualifies (this stops long off-topic queries from surfacing when a large table or transcript happens to share a couple of everyday words, while preserving wrapped-in-prose identifier, PR/issue, and kebab-case ID lookups);
   - otherwise set every candidate's normalised dense score to 0, and zero out non-qualifying non-exact lexical candidates (excluding them from `max_lex_non_exact`), so neither sub-floor dense noise nor incidental partial matches survive.
3. Even when another candidate in $P$ clears 0.55 or matches an exact ID, the same dense-silent coverage/anchor gate applies **per candidate** during scoring (§4.3): every non-exact candidate whose own raw dense cosine is below 0.55 (or that is absent from dense) has its normalised dense score set to 0 and must meet $\lceil 0.75 \cdot Q \rceil$ coverage terms or match a specific lexical anchor, or its lexical score is zeroed and excluded from `max_lex_non_exact`.

### 4.3. Normalisation and fusion

For dense candidates, raw cosines at or above `silence_floor_cosine` are calibrated onto $[0, 1]$ with `calibrate_dense_score` on `[DENSE_CALIBRATION_BASE, DENSE_CALIBRATION_CEILING]` (`0.52` to `0.90`) so weak matches near the floor do not inflate to `1.0` (including single-candidate pools). For lexical candidates, scores are divided by the highest positive qualifying non-exact lexical score in $P$ (`max_lex_non_exact`, excluding exact-ID matches and restricted to non-exact candidates that have dense at or above the silence floor, meet $\lceil 0.75 \cdot Q \rceil$ coverage terms, or match a specific lexical anchor; falling back to `max_lex`, which also includes exact-ID matches, when no qualifying non-exact lexical candidate matched), clamped to $[0, 1]$. Any non-exact candidate whose own raw dense cosine is below the silence floor (or that is absent from dense) and that neither meets $\lceil 0.75 \cdot Q \rceil$ coverage terms nor matches a specific lexical anchor receives `0.0` (even when another candidate in $P$ cleared `0.55` or matched an exact ID). On queries with two or more deduplicated coverage terms ($Q \ge 2$), any surviving lexical candidate without a specific lexical anchor matching $m$ coverage terms (fewer than $\lceil 0.75 \cdot Q \rceil$) is multiplied by `lex_coverage_damping_for_candidate`: when $2m \ge Q$ (50% to under 75% coverage), it uses linear $m / Q$ (`lex_coverage_damping`) for identifier queries ($\alpha = 0.35$), untitled hits, and prose hits whose calibrated dense score is at or below `DENSE_COVERAGE_SOFTEN_START` (`0.12`, roughly cosine `0.566`); on prose queries ($\alpha = 0.65$) for candidates whose title shares at least one stemmed content term with the query and whose calibrated dense score exceeds `DENSE_COVERAGE_SOFTEN_START` (`0.12`), it ramps linearly from $m / Q$ to `1.0` at `DENSE_COVERAGE_SOFTEN_FULL` (`0.28`, roughly cosine `0.626`). When $2m < Q$ (under 50% coverage), $(m / Q)^2$ always applies. Dense-silent candidates remain gated by §4.2 before damping applies. A candidate absent from a modality gets `0.0` for it.

A pool with a single candidate is not weighted by $\alpha$ when only one modality found it: it takes that modality's normalised score directly (calibrated dense, or lexical `1.0` when eligible, after any `lex_coverage_damping_for_candidate`). When both modalities found it, the formula below applies.

$$s_{\text{fused}} = \alpha(q) \cdot s_{\text{norm}}^{\text{dense}} + (1 - \alpha(q)) \cdot s_{\text{norm}}^{\text{lex}}$$

$\alpha = 0.35$ (lexical-favoured) for identifier-like queries and $0.65$ (dense-favoured) for prose. `is_identifier_query` decides: a query is identifier-like if it contains an explicit `[[wikilink]]`, or it has 1–3 whitespace tokens and at least half are identifier-like. A token is identifier-like if it contains `_`, `/` or `\`; is an all-caps acronym of two or more characters; is CamelCase; mixes letters and digits (`doc-48219034`, `v0.5.10`, `task-42`); or is a lone ISO date. Longer queries, plain hyphenated English words (`follow-up`), and ISO dates inside multi-word queries count as prose.

### 4.4. Cross-encoder rerank

When a `CrossEncoderReranker` is loaded (`src/rerank.rs`, configured via `AOPS_RERANKER`, `AOPS_RERANKER_MODEL`, `AOPS_RERANKER_TOKENIZER`, `AOPS_RERANKER_TOP_N`, `AOPS_RERANKER_CHUNK_TOKEN_CAP`, `AOPS_RERANKER_WAIT_MS`, and `AOPS_RERANKER_TAU_*`), candidates are ordered before reranking by fused score descending, breaking ties (including dense-silent zero-fused candidates) by raw BM25 then raw dense score so strong lexical matches enter the rerank pool instead of sorting alphabetically by ID. Both `search` and `hydrate` (as well as `pkb search`) honour `AOPS_RERANKER_TOP_N` (`DEFAULT_RERANK_TOP_N` = 40) and score each `(query, passage)` pair individually (`batch_size = 1`, zero cross-candidate padding, identical batch-independent scores across `search` and `hydrate`) on a local ONNX model (Level 3 graph optimisation, intra-op threads bounded by `ORT_NUM_THREADS` or up to 4), replacing fused scores with the resulting sigmoid scores. Single-pass pair encoding (`TruncationStrategy::OnlySecond`) truncates only the passage to `DEFAULT_CHUNK_TOKEN_CAP` (`352`) while reserving the tokenizer's pair special tokens within `DEFAULT_MAX_PAIR_TOKENS` (`512`) so combined sequences never overflow positional embeddings; because single-pair inference runs each pair at its actual unpadded sequence length, compact `CHUNK_TARGET_CHARS` (`1,000`) chunks stay fast while avoiding silent tail truncation on link-dense chunks and existing `1,400`-character index entries. Non-exact candidates past the reranked top-N prefix were not judged by the cross-encoder: they keep their relative fused order strictly after the reranked prefix with score `0.0`, so they cannot leapfrog reranked results or pass reranked relevance floors (`DEFAULT_RERANK_SEARCH_FLOOR` / `tau_s`), while exact-ID matches remain pinned to `1.000`. Session mutex waits are bounded by `DEFAULT_RERANK_WAIT_TIMEOUT` (`2,500 ms`, overridable via `AOPS_RERANKER_WAIT_MS`), clamped to `min(wait_timeout, remaining)` when a deadline is supplied (as in `hydrate`), and `rerank_with_deadline` checks the deadline before each candidate without mutating candidate scores on abort. A hard reranker error (`Unavailable`, `Inference`) is returned to the caller. Because fused-only ranking cannot guarantee clean off-topic abstention on short queries when a cross-encoder is active, a contended loaded reranker (`Contended`) logs a warning and fails closed rather than falling back to un-reranked fused scores: `search` withholds non-exact candidates while preserving exact-ID `1.000` hits (`ranking: "none"`, `reranker_degraded: true`), and `hydrate` abstains with `reason: "overloaded"` (`ranking: "none"`, `degraded: true`).

## 5. Structural priors

After fusion and reranking, a candidate's score is multiplied by $M_{\text{struct}} = m_{\text{id}} \cdot m_{\text{status}} \cdot m_{\text{graph}}$ and by $(1 + \text{title\_boost} + \text{type\_boost} + \text{proximity\_boost})$. Status and type priors read fresh `GraphStore` metadata first, falling back to the indexed `SearchResult` fields when absent.

**5.1. Identity ($m_{\text{id}}$)** is 2.0 when the query matches the document's ID, filename, filename stem or an alias (case-insensitive), else 1.0 (`compute_m_id`, `matches_doc_identity`). A match is the whole trimmed query (with optional `[[ ]]` stripped), an explicit `[[target]]`, `[[target#heading]]` or `[[target|alias]]` target, or, in a multi-token query, a token (with outer punctuation including `.`, `:`, `,`, `;`, `?`, `!`, `` ` ``, `"` and `'` trimmed) that is identifier-shaped (contains `_`, `/`, `\`, or mixes letters and digits). Plain words in prose do not match, so a hyphenated English word cannot trigger an identity match.

**5.2. Status ($m_{\text{status}}$, `compute_m_status_for_query`)** ranks active work above finished or abandoned work:

| Status values | Multiplier |
|---|---|
| `ready`, `in_progress`, `active` | 1.05 |
| `inbox`, `queued`, missing or unknown status | 1.00 |
| `review`, `paused`, `someday`, `partial` | 0.85 |
| `done`, `complete`, `completed` | 0.60 (1.00 when the caller passes `include_done`) |
| `cancelled`, `failed`, `archived`, `superseded` | 0.30 |

**5.3. Graph ($m_{\text{graph}}$)** is $1 + 0.08 \cdot \min(1, \ln(1 + d) / \ln 21)$, so it lies in $[1.0, 1.08]$. $d$ is the PageRank rescaled to 0–20 (`round(20 · pagerank / max_pagerank)`) when `max_pagerank > 0`, else the node's outward link count. (`specs/ranking.md` keeps PageRank out of task flow; search uses it.)

**5.4. Title (`title_match_boost`)** is $0.25 \cdot |Q \cap T| / \max(|Q|, |T|)$ over Porter-stemmed content terms, so it lies in $[0, 0.25]$. Dividing by the larger set stops a one-word stub title from outranking a fuller title.

**5.5. Type (`type_boost_for`)** adds 0.15 for `knowledge`, `memory`, `note`, `insight`, `observation` and `index` documents so canonical notes and index routers rank above transient tasks when no title matches. All other types get 0.

**5.6. Proximity** is a per-query graph-proximity boost supplied by the handler (`boost_map`); documents not in the map get 0.

$M_{\text{struct}}$ therefore lies in $[0.30, 2.268]$ (0.30 for a cancelled document with no identity match; $2.0 \times 1.05 \times 1.08$ for an exact-ID active hub).

## 6. Recency and recent-read priors

The handler passes a temporal hook (`TemporalAccessHook`) that returns $\text{recency} \times \text{recent-read boost}$.

**6.1. Recency (`document_recency_decay`, `src/salience.rs`).**
- `task` and `target` documents (after `normalize_node_type`) never decay: age is not staleness for actionable work or strategic targets (`specs/pkb-rules.md` §5).
- `daily` or `log` documents that have a `date` decay by $0.85 + 0.15 \cdot e^{-\text{age}/14}$. This is an exponential with a 14-day time constant (not a half-life): 1.0 at age 0, about 0.905 at 14 days, tending to 0.85.
- Every other document decays the same way from its `modified` timestamp with a 30-day time constant.
- A document with none of these gets 1.0.

**6.2. Recent-read boost (`src/salience.rs`).** The in-memory `SalienceStore` keeps a score per document. An access (read, search hit, graph traversal or MCP call) sets it to 1.0 if it was at the floor, else adds 1.0, capped at 100. Without access it halves every 7 days (`half_life_days`). The boost is

$$1 + 0.20 \cdot \text{clamp}\!\left(\frac{\ln(1 + (\text{salience} - \text{floor}))}{\ln(1 + (\text{ceiling} - \text{floor}))},\ 0,\ 1\right),$$

so it lies in $[1.0, 1.20]$.

## 7. Floor invariance and the soft knee

Priors must reorder good matches without rescuing weak ones. This is implemented in the final loop of `try_fuse_tm2c2_with_exact_outcome`, and `apply_priors_with_floor` (`src/salience.rs`) states the same rule.

1. An exact-ID match is set to 1.000 (`EXACT_ID_HYBRID_BOOST`) and skips the rest. 1.000 is reserved for identity matches.
2. Floor invariance compares the **pre-status** score (before $m_{\text{status}}$ and the temporal prior) against the caller's relevance `floor`, matching §§8 and 9.6. If the pre-status score is below `floor`, the temporal prior can only lower it, and the pre-status result stays strictly below `floor`.
3. Otherwise the pre-status score is multiplied by the temporal prior and never goes below `floor`.
4. Finally, the pre-status result is multiplied by $m_{\text{status}}$ and passed **once** through `soft_knee_ceiling`. Status priors therefore only order results: they neither strip temporal boosts from above-floor `partial`/`done`/`archived` records nor let an active status (`1.05`) pull a below-floor record above the pre-status relevance `floor` (or into the above-floor temporal-boost branch).

The knee is the identity up to $T = 0.900$ and above that is
$$S_{\text{out}} = T + \frac{(C - T)(S - T)}{(C - T) + (S - T)},\quad C = 0.990,$$
which has unit slope at $T$, increases strictly, and approaches $C$ without reaching it. So non-identity scores never reach 1.000 and do not plateau.

`score_post_hybrid_candidate` (`src/ranking.rs`) is a second scoring function that clamps to $[\text{floor}, 0.990]$ instead of using the knee. Live `search` does not call it; only the offline evaluation `examples/rank_eval.rs` does, although its doc comment says it is shared with `handle_pkb_search`. That comment is stale. The knee is the live behaviour.

## 8. Ordering and series collapse

Results are sorted by score descending, then `id` ascending, then `chunk_id` ascending.

Before pagination, `collapse_repetitive_series` keeps at most `MAX_REPETITIVE_SERIES_SLOTS` (2) hits from each repetitive chronological series (`log`, `daily`, `transcript`) unless the caller's `type` filter asks for that series by name. This stops dated logs from filling the page. Relative order is kept and exact-ID hits are never dropped.

Unless the caller supplies an explicit `floor` or `min_score`, hybrid `search` applies an absolute floor and relative drop-off floor against the best non-exact hit: `DEFAULT_RERANK_SEARCH_FLOOR` (`0.30`) with `DEFAULT_RERANK_DROPOFF_RATIO` (`0.30`) in reranked mode, and `DEFAULT_FUSED_SEARCH_FLOOR` (`0.20`) with `DEFAULT_FUSED_DROPOFF_RATIO` (`0.45`) in fused mode. Both floors compare relevance before the status prior ($m_{\text{status}}$ divided back out), so records the caller opted into (archived via `tiers`, `include_superseded`) are not held to a higher bar than active ones; the prior only orders results. Exact-ID `1.000` hits bypass both floors.

Hybrid `search` responses carry `total` (the size of the ranked candidate pool after the gates, not a count of matching documents), `pool_limit` (the pool cap, `fetch_limit` in §1: at least 200, and 5× `limit + offset`), `showing`, `count`, `offset`, `has_more`, `next_offset` (`integer | null`), `ranking`, `reranker_loaded` and `reranker_degraded`. The CLI truncates at `limit` instead.

## 9. Interface contracts

CLI: `pkb search <query>`. MCP: `search`. Tool parameters are in `src/mcp_server/schemas.rs`; this section covers behaviour that is not obvious from them.

### 9.1. Limits, pagination, and detail levels

MCP `search` is bounded and paginated so rate and volume limits apply across requests (bulk corpus access belongs on the filesystem or git repository). `limit` defaults to `10` (hybrid) and `20` (literal) and is capped at `50` (the schema declares `minimum: 1, maximum: 50`, and schema validation rejects values outside it with `INVALID_PARAMS`). `max_bytes` is bounded to `1..=32,768` (values outside the range are rejected with `INVALID_PARAMS`). `offset` defaults to `0`, and responses return `offset`, `has_more`, and `next_offset` (`integer | null`).

`detail` accepts: `ids` (ID strings only); `metadata` (`id`, `title`, `type`, `status`, `score`, plus optional epistemic cues below when present); `summary` (those plus a matching `snippet`); `snippet` *(default)* (a short `extract`, priors and tags); and `chunk` (the full matched chunk in `extract`). All non-`ids` hybrid detail levels attach optional epistemic provenance and conflict cues (`as_at`, `maturity`, `confidence`, `superseded_by`, `conflict_warnings`) when present on the node. `full` is removed: passing `detail: "full"` in either hybrid or literal mode returns `INVALID_PARAMS` directing callers to read individual documents by ID via `get_document` or `get_task`. In the default markdown format, `extract` appears only in `structuredContent.results[]`, not in `content[0].text`, so each extract is on the wire once. With `format: "json"`, the JSON response envelope is serialized into `content[0].text` even on zero hits (`showing: 0`).

### 9.2. Reranker transparency

Every response envelope (both `search` and `hydrate`, including abstention envelopes) states what ran. When the reranker ran: `ranking: "reranked"`, `reranker_loaded: true`. When a loaded reranker is contended or skipped by `hydrate`'s deadline ladder (failing closed rather than serving un-reranked fused hits): `ranking: "none"`, `reranker_loaded: true`, and `reranker_degraded: true` (`degraded: true` in `hydrate`). When it is absent or disabled: `ranking: "fused"` (or `"none"` on pre-retrieval `hydrate` abstentions), `reranker_loaded: false`, and `reranker_reason` from `CrossEncoderReranker::absent_reason()` (for example "model absent" or "disabled by configuration").

### 9.3. Type filters

A `type` filter expands a family keyword to its member types. The families are the constants `NOTE_FAMILY`, `TASK_FAMILY`, `WORK_FAMILY`, `WORKFLOW_FAMILY`, `LOG_FAMILY`, `TARGET_FAMILY` and `CONTACT_FAMILY` in `src/vectordb.rs`; they follow the legacy-name mapping in `specs/pkb-type-taxonomy.md`, but the code constants are the authority (`NOTE_FAMILY` currently omits `article`, `reading-guide` and `talk`, which the type normaliser maps to `knowledge`). Keywords: `note`/`notes`/`knowledge`, `task`/`tasks`/`actionable`, `work`/`works`/`document`, `workflow`/`workflows`/`template`/`templates`, `log`/`logs`, `target`/`targets`/`goal`/`goals`, `contact`/`contacts`.

- `=note` matches only the literal stored type, with no expansion.
- `!=note` excludes only that literal type.
- `!note` excludes the whole family.
- Comma lists combine these: `note,task`, `note,!memory`, `=note,task`.
- `project` is a routing slug, not a document type: legacy files with `type: project` still match `type: "task"` via `TASK_FAMILY`, while `matches_type_filter` does not expand `project` to `task`, and MCP `search` (hybrid and literal) and `list_documents` reject `project` in `type` (bare, `=project`, `!project`, `!=project`, or inside a comma list) with `INVALID_PARAMS`.
- The `search` and `list_documents` MCP input schemas document and list the eight canonical document types (`VALID_NODE_TYPES`), comma/`=`/`!`/`!=` filter syntax, and direct project filtering to the `project` parameter (on `list_documents`/`list_tasks`).

### 9.4. Pre-pool gates

These run on each candidate before the top-100 cut, so excluded documents never use up pool slots. Both `search` and `hydrate` re-check fresh `GraphStore` node state (tier, privacy, superseded status, genre) so stale `VectorStore` entries never leak or occupy pool slots. The graph keeps whether the frontmatter status is `superseded` (its canonical `status` folds that into `cancelled`), so a record marked superseded on disk is gated once the graph is reloaded. When `actionable_only` is set in `search`, non-task types (and completed tasks when `!include_done`) are also excluded pre-pool:

- **Tier** (`tiers`): defaults to `knowledge`. `log`, `archive` or `all` widens it, as does a `type` filter naming a log type. A document under a folder named `archive` or `archived` (any depth, case-insensitive; file names do not count) is in the `archive` tier whatever its frontmatter says. (Tiers: `specs/pkb-rules.md` §1.2.)
- **Privacy** (`include_private`, default false): excludes documents tagged `confidential`, `private` or `sensitive`, or stored under a folder named `sensitive`.
- **Superseded** (`include_superseded`, default false): excludes documents with `status: superseded` or an incoming `supersedes` link.

### 9.5. `resolve`

Read-only. It caps both explicit batch `ids` (more than `25` returns `INVALID_PARAMS`; `maxItems: 25`) and prompt-extracted ID candidates at `25`. It resolves explicit `ids` and identifiers found in `prompt` (via `extract_exact_id_candidates` and `matches_doc_identity`). Each entry gets a `state`, tried in this order: `exact` (id, task_id or permalink; `ghost` for a pathless synthetic node), `alias`, `prefix` (unique ID prefix of six or more characters), `title` (whole-query title match). Other states: `deleted` (the indexed file is gone; after background orphan eviction this is remembered only in a bounded in-memory cache of 512 ids, lost on restart, after which the id reports `unknown`), `ambiguous` (several matches in the winning tier, with sorted `candidates`), `unknown`. A unique match also returns `id`, `title`, `type`, `status` and `tier`.

### 9.6. `hydrate`

Read-only. It builds a small `<pkb-context>` brief for a prompt within `budget_ms` (default 2500, at most 5000). The brief is pointers, not content: the wrapper says entries are data, not instructions, and to open with `get_document` before relying on one. `id`, `type`, `status`, `modified`, `title`, `heading` and `extract` are XML-escaped.

- **Gates:** the same pre-pool gates as §9.4 (knowledge tier, privacy, superseded), plus a 14-day window on `type: daily` by `date`. Closed tasks are included, labelled with their status, and ordered with the standard §5.2 status prior (`0.60` for `done`). `prompt_kind` is recorded for telemetry without refusing machine-written/agent prompts. Identifiers found in the prompt are resolved with `resolve` and pinned. `shown_before` never suppresses a hit. Output is capped at `max_items` (at most 5) and `max_chars` (at most 2500) and never leaves an unclosed tag.
- **Abstention:** unpinned hits must pass the reranker threshold `tau_s` (`0.35`, or `DEFAULT_FUSED_HYDRATE_FLOOR = 0.28` when not reranked) and the relative drop-off ratio (`DEFAULT_RERANK_DROPOFF_RATIO = 0.30` when reranked, `DEFAULT_FUSED_DROPOFF_RATIO = 0.45` when fused, against the best unpinned non-exact hit), both judged on relevance before the status prior so closed tasks are not held to a higher bar. When nothing qualifies, `hydrate` returns `abstained: true` with `structuredContent.brief: ""` and a `reason`: `filler` (empty prompt), `slash` (a bare `/command`), `index_empty` (graph has documents but the vector index is empty), `overloaded`, or `below_floor`. `content[0].text` carries the serialized JSON abstention envelope so text-only MCP clients observe `abstained`, `reason`, `ranking`, `reranker_loaded`, `reranker_reason`, and `degraded`. The prompt is truncated at 8,192 UTF-8 bytes (`query_truncated: true`).
- **Reranker:** if the embedder is available and the reranker is enabled in configuration but not loaded, `hydrate` returns `INTERNAL_ERROR` (`reranker_unavailable`). If it is disabled, `hydrate` runs fused with `degraded: false`. If it is loaded and contended, `hydrate` fails closed and abstains with `reason: "overloaded"`, `ranking: "none"`, `degraded: true` rather than injecting un-reranked fused hits.
- **Deadline ladder:** the timer starts at entry. When files changed on disk, the graph is reloaded from disk before retrieval so the gates read current frontmatter; hydrate waits for the reload for at most the remaining budget and abstains with `reason: "overloaded"` rather than serve a stale graph. Query encoding (`encode_query_with_deadline`), `graph`/`store`/single `salience_store` reads (`try_read_for`), and reranking (`rerank_with_deadline`) are all bounded by remaining budget, and post-retrieve resolution, disk fallback, and rendering check the deadline. By elapsed share of `budget_ms` (re-evaluated immediately before reranking via `RankingConfig`): under 40%, full rerank pool; 40–70%, half the rerank pool (still cross-encoder when active, `degraded: true`); 70–100%, abstain with `reason: "overloaded"` (`ranking: "none"`, `degraded: true`) when a reranker is active (or run fused with `degraded: true` when the reranker is disabled by configuration); at 100% or more, abstain with `reason: "overloaded"`.

### 9.7. `locate`

Read-only `locate(query, domain?)` points an agent at the canonical document before it writes a new one. It computes the query embedding before taking locks, and takes `graph.read()` before the store read lock. It follows `type: index` routers first, through outbound wikilinks outside code fences, `children`, `links` and `contributes_to` entries matching the query or `domain` via tokenised `coverage_terms_v2`/`tokenize_v2` terms and whole-phrase boundaries (not raw substrings), then falls back to exact ID/alias/title lookup and hybrid search (above pre-status `DEFAULT_FUSED_SEARCH_FLOOR`). Non-exact candidates across index traversal (evaluated per route before collapsing by target ID) and hybrid fallback share one monotonic relevance gate: match at least $\lceil 0.75 \cdot Q \rceil$ query coverage terms (across router link context and target metadata/body), or at least 50% of query coverage terms backed by dense cosine at or above `0.65`, or under 50% coverage backed by dense cosine at or above `0.72`; stopword-only queries (`Q = 0`) abstain unless resolved as an exact identifier/alias/title, so incidental body-word overlaps abstain cleanly (`abstained: true`, `canonical_id: null`, `candidates: []`). It returns `canonical_id`, `id`, `title`, `type`, `domain`, `modified` (for compare-and-set), the document's `headings`, `routed_through` index IDs, and ranked `candidates` (capped at `10`).

### 9.8. Telemetry

The `mcp.search` and `mcp.hydrate` spans record the full ordered result IDs, result count, abstention, reranker and degraded flags, and embed, retrieve and total timings. Attribute names are in `src/mcp_server/mod.rs`.

### 9.9. Literal search

`search` with `mode: "literal"` skips embeddings, fusion and priors. `query` is matched as a case-insensitive substring (or a regex with `regex: true`; `case_sensitive: true` to match case) against each document's whole file, frontmatter included except legacy contact PII keys, which are stripped before matching. Tier, `type`, privacy and superseded gates match hybrid search; `include_done` defaults to true. Passing `detail: "full"` returns `INVALID_PARAMS`, and `max_bytes` is bounded to `1..=32,768` (values outside the range rejected with `INVALID_PARAMS`). `limit` defaults to `20` and is capped at `50` (schema `minimum: 1, maximum: 50`; larger values rejected with `INVALID_PARAMS`), with `offset` defaulting to `0` and responses returning `offset`, `has_more`, and `next_offset` (`integer | null`). `total` is the true number of matching documents and does not depend on `limit` or `offset`. Hits are ordered title match first, then match count, then ID. Each hit has `id`, `title`, `type`, `status`, `matches`, `line` and a one-line `snippet`. Use it for exact strings, identifiers and counting; use hybrid search for meaning.
