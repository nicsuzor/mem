# Search and Hydration Design Rulings

This document records the standing design decisions and parameters governing search and context hydration in `mem`. For the full retrieval specification and exact constants in code, see [`specs/search.md`](../specs/search.md).

## TM2C2 Fusion and Retrieval Parameters

- **Fusion (TM2C2)**: Query-local min-max normalization with adaptive convex fusion weight $\alpha$: `0.35` (lexical-favoured) for identifier-like queries and `0.65` (dense-favoured) for prose (a fixed `0.7` was rejected).
- **Silence floor & reranker**: Raw-score dense silence floor (`SILENCE_FLOOR_COSINE = 0.55` in `src/ranking.rs`, bypassed on exact-ID matches and gated on lexical hits) returns nothing when no candidate clears it. Cross-encoder reranker support (PR #782, PR #825) is optional and falls back cleanly to fused scores (`ranking: "fused"`, `reranker_loaded: false`) when no reranker model is provisioned.
- **Priors & decay**: Identifier prior (`×2.0`), status prior (`done` `×0.60`, `cancelled`/`failed`/`archived`/`superseded` `×0.30`), graph degree/PageRank prior, proximity boost, and `title_match_boost`. Daily/log notes decay on `date` (14-day time constant); other non-task/target docs decay on `modified` (30-day time constant); recent-read salience boosts up to `×1.20`.
- **Lexical & chunking**: BM25 v2 (NFKD folding, stopword removal, Porter stemming, field weights); ~350-token line-boundary chunks with ~64-token overlap and `{title} | {type} | {heading path}` embedding headers.
- **Core shipped milestones**: Off-path graph rebuilds (PR #832), frontmatter-only tags (PR #862), `fp16` BGE-M3 support (PR #858), `extract` default formatting (PR #875), single-pass calibrated fusion and `reranker_reason` reporting (PR #876), single-writer `.lock`, ID collision refusal, inline embed freshness, `/health`, `index_empty`, `models.toml` manifest integrity (PR #877), BM25 alias/heading/acronym/series-collapse recall (PR #878), and derived `CorpusTier`, `pkb lint --fix tier`, pre-pool tier/privacy/superseded gates, `resolve`/`hydrate` MCP tools, and untruncated OTel `search.result_ids` (PR #879).

## Standing Decisions (D1–D8, 2026-10-24)

- **D1 — Privacy boundary for evaluation**: Open passages and prompts may be sent to agent-run judges; anything tagged `confidential`, `private`, or `sensitive` is excluded.
- **D2 — Qualitative evaluation over frozen golden sets**: Frozen golden sets remain paused (reaffirmed 2026-10-28); retrieval quality is evaluated qualitatively on real prompts in situ.
- **D3 — Tiering without moving files**: Archive and log material are tiered out of default reads via derived `CorpusTier` rather than moving files on disk.
- **D5 — Per-prompt hydration**: Per-prompt context injection remains enabled without running A/B splits.
- **D6 — Direct `main` integration**: `mem` integrates directly on `main` (see [`CONTRIBUTING.md`](../CONTRIBUTING.md)).
- **D7 — Query rewriter latency budget**: A parallel conversational query rewriter is bounded under a 900 ms sub-deadline.
- **D8 — Resource sizing**: Size host memory and GPU allocation to fit the active ONNX model footprint before scaling concurrency.

## Standing User Rulings (2026-10-24)

- **Hydration purpose and `done` prior**: `hydrate` exists to surface context callers would not know to look up on their own. A `done` task remains valid output when it is the latest statement of current state.
- **Single archive marker (DRY)**: Do not introduce duplicate parallel frontmatter fields for archive state.
- **Index freshness and background rebuilds**: Do not attach index-dirty status to every read response; freshness reporting belongs on `status` alone, and an empty index returns an explicit error. Index rebuilds execute in background/daemon paths, never on request threads.
- **Latency ceiling**: `hydrate` exceeding 5 s is a failure. Keep service-to-service MCP hops on direct internal networking where possible to avoid external proxy overhead.
- **Machine-written prompts may hydrate**: Do not apply a blanket `prompt_kind` refusal to automated callers.
- **No session-carry suppression**: Still-relevant items reappear on subsequent turns rather than folding into an `already shown` footer.
- **Prompt IDs surface in hydration**: Exact IDs, aliases, and unique prefixes named in a prompt resolve inside `hydrate`.
- **Hook trigger & search redundancy**: Trigger prompt hydration on prompt submission rather than duplicating it inside task-claim workflows; address remaining redundancy by lengthening the search query prompt.
