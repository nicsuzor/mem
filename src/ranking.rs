//! TM2C2 normalised convex-combination fusion, raw-score floor, and ranking pipeline.
//!
//! Replaces RRF (Reciprocal Rank Fusion, k = 60) with:
//! 1. Candidate pool union: P = P_dense (top 100) union P_lex (top 100) union direct exact-ID matches.
//! 2. Raw-score silence floor & per-candidate dense-silent lexical gate: unless an
//!    exact-ID match is present, if max_{d in P} s_raw^dense(q, d) < 0.55 and
//!    (max_{d in P} s_raw^lex(q, d) == 0 or no lexical hit matches either at least
//!    ceil(0.75 * Q) deduplicated coverage terms (`coverage_terms_v2`) or a specific
//!    lexical anchor), return [] before normalisation. During scoring, every non-exact
//!    candidate whose own raw dense cosine is below 0.55 has s_norm^dense = 0.0 and
//!    must meet the same coverage/anchor gate (zeroed and excluded from
//!    max_lex_non_exact otherwise), even when another candidate clears 0.55 or matches
//!    an exact ID.
//! 3. Calibrated dense scoring + ratio-to-max-non-exact lexical normalisation with
//!    partial-coverage lexical damping for non-anchor hits matching fewer than
//!    ceil(0.75 * Q) coverage terms when Q >= 2 (`m / Q` when 2m >= Q for identifier
//!    queries, untitled hits, or prose hits at or below
//!    `DENSE_COVERAGE_SOFTEN_START`, ramping linearly to `1.0` at
//!    `DENSE_COVERAGE_SOFTEN_FULL` for title-matching prose hits; `(m / Q)^2` when
//!    2m < Q).
//! 4. Adaptive convex combination (TM2C2):
//!    s_fused(q, d) = alpha(q) * s_norm^dense(q, d) + (1 - alpha(q)) * s_norm^lex(q, d)
//!    where alpha(q) = 0.35 for explicit wikilinks or identifier-heavy queries (<= 3 tokens)
//!    and 0.65 for prose.
//! 5. Single-pass multiplicative priors + single soft-knee ceiling:
//!    floor invariance compares the pre-status score (before `m_status` and temporal
//!    priors) against `floor`, then multiplies by `m_status` and passes through
//!    `soft_knee_ceiling` once (exact-ID matches pinned to 1.000).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use crate::vectordb::SearchResult;

/// Silence floor cosine threshold (tau_cos = 0.55).
pub const SILENCE_FLOOR_COSINE: f32 = 0.55;

/// Absolute dense cosine calibration range `[base, ceiling]` mapping raw cosines
/// into `[0, 1]` without stretching weak `0.55-0.60` matches to `1.0`.
pub const DENSE_CALIBRATION_BASE: f32 = 0.52;
pub const DENSE_CALIBRATION_CEILING: f32 = 0.90;

/// Numerator and denominator for the minimum fraction of deduplicated query content terms
/// a non-exact lexical candidate must match when dense cosine is below the silence floor.
pub const DENSE_SILENT_MIN_LEX_COVERAGE_NUM: usize = 3;
pub const DENSE_SILENT_MIN_LEX_COVERAGE_DEN: usize = 4;

/// Minimum distinct content terms a non-exact lexical candidate must match to survive
/// when dense cosine is below [`SILENCE_FLOOR_COSINE`]: `ceil(0.75 * Q)`.
#[inline]
pub fn required_dense_silent_lex_terms(query_content_terms: usize) -> usize {
    if query_content_terms == 0 {
        return 0;
    }
    (query_content_terms * DENSE_SILENT_MIN_LEX_COVERAGE_NUM)
        .div_ceil(DENSE_SILENT_MIN_LEX_COVERAGE_DEN)
}

/// Calibrated dense score where prose partial-coverage softening (`2m >= Q`)
/// begins ramping above linear `m / Q` (~0.566 raw cosine under default calibration,
/// keeping weak matches near `SILENCE_FLOOR_COSINE = 0.55` strictly at `m / Q`).
pub const DENSE_COVERAGE_SOFTEN_START: f32 = 0.12;

/// Calibrated dense score where prose partial-coverage softening (`2m >= Q`)
/// reaches full lexical credit `1.0` (~0.626 raw cosine under default calibration).
pub const DENSE_COVERAGE_SOFTEN_FULL: f32 = 0.28;

/// Partial-coverage lexical damping for non-anchor hits matching fewer than
/// [`required_dense_silent_lex_terms`] deduplicated query coverage terms on
/// queries with at least two coverage terms:
/// - `matched_terms * 2 >= query_content_terms` (50% to <75% coverage):
///   linear `matched_terms / Q` for identifier queries (`prose_s_norm_dense = 0.0`),
///   untitled hits, or prose hits with `prose_s_norm_dense <= DENSE_COVERAGE_SOFTEN_START`;
///   for title-matching prose hits with `prose_s_norm_dense > DENSE_COVERAGE_SOFTEN_START`,
///   ramps linearly from `matched_terms / Q` to `1.0` at `DENSE_COVERAGE_SOFTEN_FULL`.
/// - `matched_terms * 2 < query_content_terms` (<50% coverage): quadratic `(matched_terms / Q)^2`.
///
/// This stays monotonic across all `Q >= 2` (for example, `1/2 = 2/4 = 3/6 = 0.5 < 2/3`).
/// Dense-silent candidates remain gated to `0.0` by [`required_dense_silent_lex_terms`]
/// before damping applies.
#[inline]
pub fn lex_coverage_damping_for_candidate(
    matched_terms: usize,
    query_content_terms: usize,
    prose_s_norm_dense: f32,
    title_matched: bool,
) -> f32 {
    if query_content_terms < 2 {
        return 1.0;
    }
    if matched_terms >= required_dense_silent_lex_terms(query_content_terms) {
        return 1.0;
    }
    let ratio = (matched_terms as f32 / query_content_terms as f32).clamp(0.0, 1.0);
    if matched_terms * 2 >= query_content_terms {
        if title_matched && prose_s_norm_dense > DENSE_COVERAGE_SOFTEN_START {
            let span = (DENSE_COVERAGE_SOFTEN_FULL - DENSE_COVERAGE_SOFTEN_START).max(EPSILON);
            let weight =
                ((prose_s_norm_dense - DENSE_COVERAGE_SOFTEN_START) / span).clamp(0.0, 1.0);
            ratio + weight * (1.0 - ratio)
        } else {
            ratio
        }
    } else {
        ratio * ratio
    }
}

/// Partial-coverage lexical damping without dense-gated title softening.
#[inline]
pub fn lex_coverage_damping(matched_terms: usize, query_content_terms: usize) -> f32 {
    lex_coverage_damping_for_candidate(matched_terms, query_content_terms, 0.0, false)
}

/// Default relevance and relative drop-off floors for `hydrate` and `search`.
pub const DEFAULT_FUSED_HYDRATE_FLOOR: f32 = 0.28;
pub const DEFAULT_FUSED_SEARCH_FLOOR: f32 = 0.20;
pub const DEFAULT_RERANK_SEARCH_FLOOR: f32 = 0.30;
pub const DEFAULT_RERANK_DROPOFF_RATIO: f32 = 0.30;
pub const DEFAULT_FUSED_DROPOFF_RATIO: f32 = 0.45;

/// Calibrate a raw dense cosine score onto `[0.0, 1.0]` so weak matches right
/// above `silence_floor` (e.g. `0.55-0.60`) stay low instead of inflating to `1.0`.
#[inline]
pub fn calibrate_dense_score(raw_dense: f32, silence_floor: f32) -> f32 {
    if raw_dense < silence_floor {
        return 0.0;
    }
    let base = DENSE_CALIBRATION_BASE.min(silence_floor);
    let span = (DENSE_CALIBRATION_CEILING - base).max(EPSILON);
    ((raw_dense - base) / span).clamp(0.0, 1.0)
}

/// Candidate pool size for dense vector retrieval (K_vec = 100).
pub const POOL_SIZE_DENSE: usize = 100;

/// Candidate pool size for BM25 lexical retrieval (K_bm25 = 100).
pub const POOL_SIZE_LEX: usize = 100;

/// Convex combination alpha for prose queries.
pub const ALPHA_PROSE: f32 = 0.65;

/// Convex combination alpha for identifier-heavy queries.
pub const ALPHA_IDENTIFIER: f32 = 0.35;

/// Stability epsilon for min-max normalisation divisor.
pub const EPSILON: f32 = 1e-9;

/// Multiplier for exact ID, filename, or alias matches (m_id = 2.0).
pub const M_ID_EXACT_MATCH: f32 = 2.0;

/// Dominant anchor boost added in hybrid retrieval for exact ID matches (pinned to 1.000).
pub const EXACT_ID_HYBRID_BOOST: f32 = 1.0;

/// Default ID multiplier when no exact match (m_id = 1.0).
pub const M_ID_DEFAULT: f32 = 1.0;

/// Maximum number of hits per repetitive series type (`daily`, `transcript`) retained
/// in top-K search results when not explicitly requested via `type`.
pub const MAX_REPETITIVE_SERIES_SLOTS: usize = 2;

/// Hook for modular temporal and access multipliers (e.g. 8A recency decay and recent-read boost).
pub type TemporalAccessHook = Arc<dyn Fn(&SearchResult) -> f32 + Send + Sync>;

/// Graph structural information lookup interface for ranking priors.
pub trait GraphStructuralLookup {
    fn outdegree(&self, _id: &str) -> i32 {
        0
    }
    fn pagerank(&self, _id: &str) -> f64 {
        0.0
    }
    fn max_pagerank(&self) -> f64 {
        0.0
    }
    fn aliases(&self, _id: &str) -> Vec<String> {
        Vec::new()
    }
    fn canonical_id(&self, _id: &str) -> Option<String> {
        None
    }
    fn node_type(&self, _id: &str) -> Option<&str> {
        None
    }
    fn status(&self, _id: &str) -> Option<&str> {
        None
    }
    fn modified(&self, _id: &str) -> Option<&str> {
        None
    }
}

impl GraphStructuralLookup for () {}

impl GraphStructuralLookup for crate::graph_store::GraphStore {
    fn outdegree(&self, id: &str) -> i32 {
        self.get_node(id)
            .or_else(|| self.resolve(id))
            .map(|n| n.outdegree)
            .unwrap_or(0)
    }

    fn pagerank(&self, id: &str) -> f64 {
        self.get_node(id)
            .or_else(|| self.resolve(id))
            .map(|n| n.pagerank)
            .unwrap_or(0.0)
    }

    fn max_pagerank(&self) -> f64 {
        self.nodes().map(|n| n.pagerank).fold(0.0f64, f64::max)
    }

    fn aliases(&self, id: &str) -> Vec<String> {
        self.get_node(id)
            .or_else(|| self.resolve(id))
            .map(|n| {
                let mut out = n.permalinks.clone();
                if let Some(ref p) = n.permalink {
                    if !out.contains(p) {
                        out.push(p.clone());
                    }
                }
                if let Some(ref tid) = n.task_id {
                    if !out.contains(tid) {
                        out.push(tid.clone());
                    }
                }
                if n.id != id && !out.contains(&n.id) {
                    out.push(n.id.clone());
                }
                out
            })
            .unwrap_or_default()
    }

    fn canonical_id(&self, id: &str) -> Option<String> {
        self.get_node(id)
            .or_else(|| self.resolve(id))
            .map(|n| n.id.clone())
    }

    fn node_type(&self, id: &str) -> Option<&str> {
        self.get_node(id)
            .or_else(|| self.resolve(id))
            .and_then(|n| n.node_type.as_deref())
    }

    fn status(&self, id: &str) -> Option<&str> {
        self.get_node(id)
            .or_else(|| self.resolve(id))
            .and_then(|n| n.status.as_deref())
    }

    fn modified(&self, id: &str) -> Option<&str> {
        self.get_node(id)
            .or_else(|| self.resolve(id))
            .and_then(|n| n.modified.as_deref())
    }
}

/// Ranking pipeline configuration.
#[derive(Debug, Clone)]
pub struct RankingConfig {
    pub pool_size_dense: usize,
    pub pool_size_lex: usize,
    pub silence_floor_cosine: f32,
    pub alpha_prose: f32,
    pub alpha_identifier: f32,
    pub epsilon: f32,
    pub m_id_exact: f32,
    pub rerank_top_n: usize,
    pub include_done: bool,
    pub apply_type_boost: bool,
    pub floor: f64,
    pub proximity_boosts: Option<HashMap<String, f32>>,
    /// Optional request start time for cooperative deadline-ladder enforcement (e.g. `hydrate`).
    pub deadline_start: Option<std::time::Instant>,
    /// Optional end-to-end request budget paired with `deadline_start`.
    pub deadline_budget: Option<std::time::Duration>,
}

impl Default for RankingConfig {
    fn default() -> Self {
        Self {
            pool_size_dense: POOL_SIZE_DENSE,
            pool_size_lex: POOL_SIZE_LEX,
            silence_floor_cosine: SILENCE_FLOOR_COSINE,
            alpha_prose: ALPHA_PROSE,
            alpha_identifier: ALPHA_IDENTIFIER,
            epsilon: EPSILON,
            m_id_exact: M_ID_EXACT_MATCH,
            rerank_top_n: crate::rerank::DEFAULT_RERANK_TOP_N,
            include_done: false,
            apply_type_boost: false,
            floor: 0.0,
            proximity_boosts: None,
            deadline_start: None,
            deadline_budget: None,
        }
    }
}

fn is_iso_date_token(tok: &str) -> bool {
    let b = tok.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(|c| c.is_ascii_digit())
        && b[5..7].iter().all(|c| c.is_ascii_digit())
        && b[8..10].iter().all(|c| c.is_ascii_digit())
}

fn is_identifier_query_token(raw_token: &str, is_single_token: bool) -> bool {
    let tok = raw_token.trim_matches(|c: char| {
        matches!(
            c,
            '.' | ','
                | ':'
                | ';'
                | '!'
                | '?'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '"'
                | '\''
                | '`'
        )
    });
    if tok.is_empty() {
        return false;
    }
    if tok.contains('_') || tok.contains('/') || tok.contains('\\') {
        return true;
    }
    if is_iso_date_token(tok) {
        return is_single_token;
    }
    let is_all_caps_acronym = tok.len() >= 2
        && tok
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        && tok.chars().any(|c| c.is_ascii_uppercase());
    if is_all_caps_acronym {
        return true;
    }
    let has_lower = tok.chars().any(|c| c.is_ascii_lowercase());
    let has_upper_after_first = tok
        .char_indices()
        .skip(1)
        .any(|(_, c)| c.is_ascii_uppercase());
    if has_lower && has_upper_after_first {
        return true;
    }
    let has_alpha = tok.chars().any(|c| c.is_ascii_alphabetic());
    let has_digit = tok.chars().any(|c| c.is_ascii_digit());
    has_alpha && has_digit
}

/// Returns true if query `q` is an identifier-oriented query:
/// - Explicit `[[wikilink]]` -> `true`
/// - `tokens.len() > 3` -> `false` (prose, `alpha = 0.65`)
/// - For `1..=3` tokens: `id_tokens * 2 >= tokens.len()`, where a token is identifier-like if it
///   contains `_`, `/`, or `\`, is an ALL-CAPS acronym (`len >= 2`, uppercase ASCII/digits with
///   at least 1 letter), is CamelCase, or mixes ASCII letters and digits (not plain lowercase
///   hyphenated words like `in-session`, and not ISO dates inside multi-word queries).
pub fn is_identifier_query(query: &str) -> bool {
    if !extract_wikilink_targets(query).is_empty() {
        return true;
    }
    let clean = crate::bm25::strip_wikilink_brackets(query);
    let tokens: Vec<&str> = clean.split_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 3 {
        return false;
    }
    let is_single = tokens.len() == 1;
    let id_tokens = tokens
        .iter()
        .filter(|tok| is_identifier_query_token(tok, is_single))
        .count();
    id_tokens * 2 >= tokens.len()
}

/// Compute adaptive convex combination alpha(q).
/// Returns 0.35 when `q` is identifier-shaped, 0.65 otherwise.
pub fn compute_alpha(query: &str, config: &RankingConfig) -> f32 {
    if is_identifier_query(query) {
        config.alpha_identifier
    } else {
        config.alpha_prose
    }
}

/// Returns true if a sub-token in a multi-token query is identifier-shaped
/// (requires `_`, `/`, `\`, or mixed ASCII letters and digits — never plain words).
fn is_identifier_subtoken(token: &str) -> bool {
    token.contains('_')
        || token.contains('/')
        || token.contains('\\')
        || (token.chars().any(|c| c.is_ascii_alphabetic())
            && token.chars().any(|c| c.is_ascii_digit()))
}

/// Extract explicit wikilink targets (`[[target]]`, `[[target#heading]]`, `[[target|alias]]`) from a raw query.
fn extract_wikilink_targets(query: &str) -> Vec<&str> {
    let mut targets = Vec::new();
    let mut rest = query;
    while let Some(start) = rest.find("[[") {
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("]]") else {
            break;
        };
        let inner = &after_open[..end];
        let target = inner.split(['|', '#']).next().unwrap_or("").trim();
        if !target.is_empty() {
            targets.push(target);
        }
        rest = &after_open[end + 2..];
    }
    targets
}

/// Extract exact-identity lookup candidates from a query string:
/// (a) trimmed whole-query (after stripping optional `[[...]]`),
/// (b) explicit `[[wikilink]]` targets (stripping `#heading`/`|alias`), and
/// (c) identifier-shaped sub-tokens from multi-token queries (requiring `_`, `/`, `\`,
///     or mixed ASCII letters and digits).
pub fn extract_exact_id_candidates(query: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut push_unique = |cand: &str| {
        let trimmed = cand.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
            candidates.push(trimmed.to_string());
        }
    };

    let clean = crate::bm25::strip_wikilink_brackets(query);
    let q = clean.trim();
    if q.is_empty() {
        for target in extract_wikilink_targets(query) {
            push_unique(target);
        }
        return candidates;
    }

    // (a) Trimmed whole-query
    push_unique(q);

    // (b) Explicit [[wikilink]] targets
    for target in extract_wikilink_targets(query) {
        push_unique(target);
    }

    // (c) Individual tokens (identifier-shaped only when query has multiple tokens)
    let tokens: Vec<&str> = q
        .split(|c: char| {
            c.is_whitespace()
                || c == '['
                || c == ']'
                || c == '('
                || c == ')'
                || c == '{'
                || c == '}'
                || c == '<'
                || c == '>'
        })
        .map(|t| {
            t.trim_matches(|c: char| {
                matches!(c, '.' | ':' | ',' | ';' | '?' | '!' | '`' | '"' | '\'')
            })
        })
        .filter(|t| !t.is_empty())
        .collect();

    let is_multi_token = tokens.len() > 1;
    for trimmed_tok in tokens {
        if is_multi_token && !is_identifier_subtoken(trimmed_tok) {
            continue;
        }
        push_unique(trimmed_tok);
    }

    candidates
}

/// Returns true if `candidate` case-insensitively matches `doc_id`, optional `file_stem`, or any alias.
pub fn matches_doc_identity(
    candidate: &str,
    doc_id: &str,
    file_stem: Option<&str>,
    aliases: &[String],
) -> bool {
    if candidate.eq_ignore_ascii_case(doc_id) {
        return true;
    }
    if let Some(stem) = file_stem {
        if candidate.eq_ignore_ascii_case(stem) {
            return true;
        }
    }
    aliases
        .iter()
        .any(|alias| candidate.eq_ignore_ascii_case(alias.trim()))
}

/// Compute m_id(q, d): 2.0 on exact ID, filename, or alias match; otherwise 1.0.
///
/// Uses [`extract_exact_id_candidates`] so whole-query matches, explicit `[[wikilink]]`
/// targets, and identifier-shaped sub-tokens (`_`, `/`, `\`, or mixed letters+digits)
/// match `doc_id`, `file_name`, `file_stem`, or `aliases`, while plain prose words in
/// multi-token queries never trigger exact-ID pinning.
pub fn compute_m_id(query: &str, doc_id: &str, path: &Path, aliases: &[String]) -> f32 {
    let candidates = extract_exact_id_candidates(query);
    if candidates.is_empty() {
        return M_ID_DEFAULT;
    }

    let file_name = path.file_name().and_then(|n| n.to_str());
    let file_stem = path.file_stem().and_then(|s| s.to_str());

    for cand in candidates {
        if matches_doc_identity(&cand, doc_id, file_stem, aliases)
            || file_name.is_some_and(|name| cand.eq_ignore_ascii_case(name))
        {
            return M_ID_EXACT_MATCH;
        }
    }

    M_ID_DEFAULT
}

/// Returns true if query contains an exact match for the document ID, file stem, or aliases.
pub fn is_exact_id_match(query: &str, doc_id: &str, path: &Path, aliases: &[String]) -> bool {
    compute_m_id(query, doc_id, path, aliases) > 1.0
}

/// Compute m_status(d) in {1.05, 1.00, 0.85, 0.60, 0.30}, neutralizing the `done`
/// discount (`0.60 -> 1.00`) when `include_done` is true.
pub fn compute_m_status_for_query(status: Option<&str>, include_done: bool) -> f32 {
    let s = match status {
        Some(s) => s.trim().to_lowercase(),
        None => return 1.00,
    };

    match s.as_str() {
        "ready" | "in_progress" | "active" => 1.05,
        "inbox" | "queued" => 1.00,
        "review" | "paused" | "someday" | "partial" => 0.85,
        "done" | "complete" | "completed" => {
            if include_done {
                1.00
            } else {
                0.60
            }
        }
        "cancelled" | "failed" | "archived" | "superseded" => 0.30,
        _ => 1.00,
    }
}

/// Relevance before the status prior: divides `compute_m_status_for_query`
/// back out of a final score, so default absolute floors judge how well a
/// record matches rather than its lifecycle state. Without this, records a
/// caller opted into (archived via `tiers`, superseded, cancelled) would need
/// a far stronger match than active ones to clear the same floor.
pub fn relevance_before_status(score: f32, status: Option<&str>, include_done: bool) -> f32 {
    let m = compute_m_status_for_query(status, include_done);
    if m > 0.0 {
        score / m
    } else {
        score
    }
}

/// Compute m_status(d) in {1.05, 1.00, 0.85, 0.60, 0.30} (default `include_done = false`).
pub fn compute_m_status(status: Option<&str>) -> f32 {
    compute_m_status_for_query(status, false)
}

/// Compute m_graph(d) = 1 + 0.08 * min(1, ln(1 + deg+(d)) / ln(21)).
pub fn compute_m_graph(outdegree: i32) -> f32 {
    if outdegree <= 0 {
        return 1.0;
    }
    let deg_f = outdegree as f32;
    let ratio = (1.0 + deg_f).ln() / 21.0f32.ln();
    1.0 + 0.08 * ratio.min(1.0)
}

/// Compute bounded `m_graph(d) in [1.0, 1.08]` using normalized PageRank when
/// `max_pagerank > 0.0`, falling back to `compute_m_graph(outdegree)` otherwise.
pub fn compute_m_graph_with_pagerank(outdegree: i32, pagerank: f64, max_pagerank: f64) -> f32 {
    if max_pagerank > 0.0 {
        if pagerank <= 0.0 {
            return 1.0;
        }
        let scaled = ((pagerank / max_pagerank) * 20.0).round() as i32;
        return compute_m_graph(scaled);
    }
    compute_m_graph(outdegree)
}

/// Compute bounded M_struct(q, d) = m_id(q, d) * m_status(d) * m_graph(d) with `include_done`.
pub fn compute_m_struct_with_config(
    query: &str,
    doc_id: &str,
    path: &Path,
    aliases: &[String],
    status: Option<&str>,
    outdegree: i32,
    include_done: bool,
) -> f32 {
    compute_m_id(query, doc_id, path, aliases)
        * compute_m_status_for_query(status, include_done)
        * compute_m_graph(outdegree)
}

/// Compute bounded M_struct(q, d) = m_id(q, d) * m_status(d) * m_graph(d).
pub fn compute_m_struct(
    query: &str,
    doc_id: &str,
    path: &Path,
    aliases: &[String],
    status: Option<&str>,
    outdegree: i32,
) -> f32 {
    compute_m_struct_with_config(query, doc_id, path, aliases, status, outdegree, false)
}

#[derive(Debug)]
struct Candidate {
    result: SearchResult,
    s_raw_dense: f32,
    s_raw_lex: f32,
    in_dense: bool,
    in_lex: bool,
}

/// Fuse vector and BM25 search results using TM2C2 normalised convex combination,
/// raw-score silence floor, and structural priors, propagating any `RerankerError`.
pub fn try_fuse_tm2c2<G: GraphStructuralLookup>(
    vector_results: Vec<SearchResult>,
    bm25_results: Vec<SearchResult>,
    query: &str,
    config: &RankingConfig,
    reranker: Option<&crate::rerank::CrossEncoderReranker>,
    graph_lookup: &G,
    temporal_hook: Option<&TemporalAccessHook>,
    limit: usize,
) -> std::result::Result<Vec<SearchResult>, crate::rerank::RerankerError> {
    try_fuse_tm2c2_with_exact(
        vector_results,
        bm25_results,
        Vec::new(),
        query,
        config,
        reranker,
        graph_lookup,
        temporal_hook,
        limit,
    )
}

/// Outcome of [`try_fuse_tm2c2_with_exact_outcome`], preserving whether the cross-encoder
/// reranker degraded due to session contention or cooperative deadline enforcement.
#[derive(Debug, Clone)]
pub struct FusionOutcome {
    pub results: Vec<SearchResult>,
    pub reranker_degraded: bool,
    pub rerank_halved: bool,
    pub deadline_exceeded: bool,
}

/// Fuse vector, BM25, and direct exact-identity search results in a single unified pass
/// using TM2C2 normalised convex combination, recalibrated raw-score silence floor,
/// bounded stemmed title relevance, structural priors, optional temporal/access priors,
/// and a single terminal `soft_knee_ceiling` (with `1.000` reserved exclusively for exact IDs).
#[allow(clippy::too_many_arguments)]
pub fn try_fuse_tm2c2_with_exact<G: GraphStructuralLookup>(
    vector_results: Vec<SearchResult>,
    bm25_results: Vec<SearchResult>,
    exact_candidates: Vec<SearchResult>,
    query: &str,
    config: &RankingConfig,
    reranker: Option<&crate::rerank::CrossEncoderReranker>,
    graph_lookup: &G,
    temporal_hook: Option<&TemporalAccessHook>,
    limit: usize,
) -> std::result::Result<Vec<SearchResult>, crate::rerank::RerankerError> {
    try_fuse_tm2c2_with_exact_outcome(
        vector_results,
        bm25_results,
        exact_candidates,
        query,
        config,
        reranker,
        graph_lookup,
        temporal_hook,
        limit,
    )
    .map(|o| o.results)
}

/// Same as [`try_fuse_tm2c2_with_exact`], additionally reporting whether `CrossEncoderReranker`
/// failed closed due to contention or cooperative deadline enforcement.
#[allow(clippy::too_many_arguments)]
pub fn try_fuse_tm2c2_with_exact_outcome<G: GraphStructuralLookup>(
    vector_results: Vec<SearchResult>,
    bm25_results: Vec<SearchResult>,
    exact_candidates: Vec<SearchResult>,
    query: &str,
    config: &RankingConfig,
    reranker: Option<&crate::rerank::CrossEncoderReranker>,
    graph_lookup: &G,
    temporal_hook: Option<&TemporalAccessHook>,
    limit: usize,
) -> std::result::Result<FusionOutcome, crate::rerank::RerankerError> {
    let is_deadline_exceeded = || {
        matches!(
            (config.deadline_start, config.deadline_budget),
            (Some(s), Some(b)) if b.is_zero() || s.elapsed() >= b
        )
    };
    if is_deadline_exceeded() {
        return Ok(FusionOutcome {
            results: Vec::new(),
            reranker_degraded: true,
            rerank_halved: false,
            deadline_exceeded: true,
        });
    }

    // 1. Candidate pool union: P = P_dense (top 100) union P_lex (top 100) union direct exact-ID matches
    let mut map: HashMap<String, Candidate> = HashMap::new();

    for r in vector_results {
        let score = r.score;
        map.insert(
            r.id.clone(),
            Candidate {
                result: r,
                s_raw_dense: score,
                s_raw_lex: 0.0,
                in_dense: true,
                in_lex: false,
            },
        );
    }

    for r in bm25_results {
        let score = r.score;
        if let Some(c) = map.get_mut(&r.id) {
            c.s_raw_lex = score;
            c.in_lex = true;
            c.result.matched_terms = c.result.matched_terms.max(r.matched_terms);
            c.result.matched_lexical_anchor |= r.matched_lexical_anchor;
            if c.result.modified.is_none() {
                c.result.modified = r.modified;
            }
            if c.s_raw_dense <= 0.0 && score > 0.0 {
                c.result.chunk_id = r.chunk_id;
                c.result.chunk_text = r.chunk_text;
                c.result.snippet = r.snippet;
            }
        } else {
            map.insert(
                r.id.clone(),
                Candidate {
                    result: r,
                    s_raw_dense: 0.0,
                    s_raw_lex: score,
                    in_dense: false,
                    in_lex: true,
                },
            );
        }
    }

    for r in exact_candidates {
        map.entry(r.id.clone()).or_insert_with(|| Candidate {
            result: r,
            s_raw_dense: 0.0,
            s_raw_lex: 0.0,
            in_dense: false,
            in_lex: false,
        });
    }

    if map.is_empty() {
        return Ok(FusionOutcome {
            results: Vec::new(),
            reranker_degraded: false,
            rerank_halved: false,
            deadline_exceeded: false,
        });
    }

    // 2. Raw-score silence floor with exact-ID bypass and multi-term lexical gate
    let clean_query = crate::bm25::strip_wikilink_brackets(query);
    let has_exact_id = map.values().any(|c| {
        let aliases = graph_lookup.aliases(&c.result.id);
        is_exact_id_match(query, &c.result.id, &c.result.path, &aliases)
    });

    let max_raw_dense = map
        .values()
        .filter(|c| c.in_dense)
        .map(|c| c.s_raw_dense)
        .fold(f32::NEG_INFINITY, f32::max);

    let max_raw_lex = map
        .values()
        .filter(|c| c.in_lex)
        .map(|c| c.s_raw_lex)
        .fold(0.0f32, f32::max);

    let dense_below_floor = max_raw_dense < config.silence_floor_cosine;
    let apply_dense_silent_lex_gate = !has_exact_id && dense_below_floor;
    let query_content_tokens = crate::bm25::coverage_terms_v2(&clean_query).len();
    let min_dense_silent_lex_terms = required_dense_silent_lex_terms(query_content_tokens);
    let qualifies_dense_silent = |c: &Candidate| -> bool {
        c.result.matched_lexical_anchor || c.result.matched_terms >= min_dense_silent_lex_terms
    };

    if apply_dense_silent_lex_gate {
        if max_raw_lex <= 0.0 {
            return Ok(FusionOutcome {
                results: Vec::new(),
                reranker_degraded: false,
                rerank_halved: false,
                deadline_exceeded: false,
            });
        }
        if min_dense_silent_lex_terms > 0 {
            let any_qualifying_lex = map
                .values()
                .any(|c| c.in_lex && c.s_raw_lex > 0.0 && qualifies_dense_silent(c));
            if !any_qualifying_lex {
                return Ok(FusionOutcome {
                    results: Vec::new(),
                    reranker_degraded: false,
                    rerank_halved: false,
                    deadline_exceeded: false,
                });
            }
        }
    }

    let mut candidates: Vec<Candidate> = map.into_values().collect();
    let p_len = candidates.len();

    // 3. Calibrated dense scoring + ratio-to-max-non-exact lexical normalisation
    let is_id_query = is_identifier_query(query);
    let alpha = if is_id_query {
        config.alpha_identifier
    } else {
        config.alpha_prose
    };

    if p_len == 1 {
        let c = &mut candidates[0];
        let is_exact = has_exact_id
            && is_exact_id_match(
                query,
                &c.result.id,
                &c.result.path,
                &graph_lookup.aliases(&c.result.id),
            );
        let c_dense_below_floor = !c.in_dense || c.s_raw_dense < config.silence_floor_cosine;
        let lex_qualifies = is_exact || !c_dense_below_floor || qualifies_dense_silent(c);
        let s_norm_dense = if c_dense_below_floor {
            0.0
        } else {
            calibrate_dense_score(c.s_raw_dense, config.silence_floor_cosine)
        };
        let mut s_norm_lex = if c.in_lex && c.s_raw_lex > 0.0 && lex_qualifies {
            1.0
        } else {
            0.0
        };
        if !c.result.matched_lexical_anchor {
            let prose_dense = if is_id_query { 0.0 } else { s_norm_dense };
            let title_matched = prose_dense > DENSE_COVERAGE_SOFTEN_START
                && title_match_boost(query, &c.result.title) > 0.0;
            s_norm_lex *= lex_coverage_damping_for_candidate(
                c.result.matched_terms,
                query_content_tokens,
                prose_dense,
                title_matched,
            );
        }
        let s_fused = if s_norm_dense > 0.0 && s_norm_lex > 0.0 {
            alpha * s_norm_dense + (1.0 - alpha) * s_norm_lex
        } else if s_norm_dense > 0.0 {
            s_norm_dense
        } else if s_norm_lex > 0.0 {
            s_norm_lex
        } else {
            0.0
        };
        c.result.score = s_fused;
    } else {
        let cand_gates: Vec<(bool, bool, bool)> = candidates
            .iter()
            .map(|c| {
                let is_exact = has_exact_id
                    && is_exact_id_match(
                        query,
                        &c.result.id,
                        &c.result.path,
                        &graph_lookup.aliases(&c.result.id),
                    );
                let c_dense_below_floor =
                    !c.in_dense || c.s_raw_dense < config.silence_floor_cosine;
                let lex_qualifies = is_exact || !c_dense_below_floor || qualifies_dense_silent(c);
                (is_exact, c_dense_below_floor, lex_qualifies)
            })
            .collect();

        let max_lex = candidates
            .iter()
            .zip(&cand_gates)
            .filter(|(c, &(_, _, lex_qualifies))| c.in_lex && c.s_raw_lex > 0.0 && lex_qualifies)
            .map(|(c, _)| c.s_raw_lex)
            .fold(0.0f32, f32::max);
        let max_lex_non_exact = {
            let m = candidates
                .iter()
                .zip(&cand_gates)
                .filter(|(c, &(is_exact, _, lex_qualifies))| {
                    c.in_lex && c.s_raw_lex > 0.0 && lex_qualifies && !is_exact
                })
                .map(|(c, _)| c.s_raw_lex)
                .fold(0.0f32, f32::max);
            if m > 0.0 {
                m
            } else {
                max_lex
            }
        };

        for (c, &(_, c_dense_below_floor, lex_qualifies)) in
            candidates.iter_mut().zip(&cand_gates)
        {
            let s_norm_dense = if c_dense_below_floor {
                0.0
            } else {
                calibrate_dense_score(c.s_raw_dense, config.silence_floor_cosine)
            };

            let mut s_norm_lex =
                if !c.in_lex || c.s_raw_lex <= 0.0 || max_lex_non_exact <= 0.0 || !lex_qualifies {
                    0.0
                } else {
                    (c.s_raw_lex / max_lex_non_exact).clamp(0.0, 1.0)
                };
            if !c.result.matched_lexical_anchor {
                let prose_dense = if is_id_query { 0.0 } else { s_norm_dense };
                let title_matched = prose_dense > DENSE_COVERAGE_SOFTEN_START
                    && title_match_boost(query, &c.result.title) > 0.0;
                s_norm_lex *= lex_coverage_damping_for_candidate(
                    c.result.matched_terms,
                    query_content_tokens,
                    prose_dense,
                    title_matched,
                );
            }

            c.result.score = alpha * s_norm_dense + (1.0 - alpha) * s_norm_lex;
        }
    }

    // 4. Sort candidates before optional reranking: fused score descending, breaking ties
    // (including dense-silent zero-fused candidates) by raw BM25 then raw dense so strong
    // lexical candidates enter the top-N rerank pool instead of losing alphabetical ID ties.
    candidates.sort_by(|a, b| {
        ordered_float::OrderedFloat(b.result.score)
            .cmp(&ordered_float::OrderedFloat(a.result.score))
            .then_with(|| {
                ordered_float::OrderedFloat(b.s_raw_lex)
                    .cmp(&ordered_float::OrderedFloat(a.s_raw_lex))
            })
            .then_with(|| {
                ordered_float::OrderedFloat(b.s_raw_dense)
                    .cmp(&ordered_float::OrderedFloat(a.s_raw_dense))
            })
            .then_with(|| a.result.id.cmp(&b.result.id))
            .then_with(|| a.result.chunk_id.cmp(&b.result.chunk_id))
    });

    let mut intermediate: Vec<SearchResult> = candidates.into_iter().map(|c| c.result).collect();

    // Re-evaluate the cooperative deadline ladder immediately before reranking.
    let mut reranker_degraded = false;
    let mut rerank_halved = false;
    let mut effective_rerank_top_n = config.rerank_top_n;
    let reranker_active = reranker.is_some_and(|r| {
        r.is_enabled()
            && r.is_model_loaded()
            && r.config().top_n_candidates > 0
            && config.rerank_top_n > 0
    });
    let mut run_reranker = reranker.is_some();
    let mut rerank_deadline = None;

    if let (Some(start), Some(budget)) = (config.deadline_start, config.deadline_budget) {
        let budget_ms = budget.as_millis() as u64;
        let elapsed = start.elapsed();
        let elapsed_ms = elapsed.as_millis() as u64;
        if budget_ms == 0 || elapsed >= budget {
            return Ok(FusionOutcome {
                results: Vec::new(),
                reranker_degraded: true,
                rerank_halved: false,
                deadline_exceeded: true,
            });
        } else if elapsed_ms.saturating_mul(10) >= budget_ms.saturating_mul(7) {
            if reranker_active {
                // When a cross-encoder reranker is loaded, never skip it to serve
                // un-reranked fused scores (which cannot guarantee short-query
                // off-topic abstention); abstain overloaded instead.
                return Ok(FusionOutcome {
                    results: Vec::new(),
                    reranker_degraded: true,
                    rerank_halved: false,
                    deadline_exceeded: true,
                });
            }
            run_reranker = false;
            reranker_degraded = true;
        } else if elapsed_ms.saturating_mul(10) >= budget_ms.saturating_mul(4) {
            effective_rerank_top_n = (config.rerank_top_n / 2).max(1);
            rerank_halved = reranker_active;
            rerank_deadline = Some(start + budget);
        } else {
            effective_rerank_top_n = config.rerank_top_n.max(1);
            rerank_deadline = Some(start + budget);
        }
    }

    let mut reranked_limit: Option<usize> = None;
    let mut withhold_unreranked_non_exact = false;
    if run_reranker {
        if let Some(r) = reranker {
            match r.rerank_with_deadline(
                &clean_query,
                &mut intermediate,
                effective_rerank_top_n,
                rerank_deadline,
            ) {
                Ok(()) => {
                    if reranker_active {
                        reranked_limit = Some(
                            intermediate
                                .len()
                                .min(r.config().top_n_candidates)
                                .min(effective_rerank_top_n),
                        );
                    }
                }
                Err(crate::rerank::RerankerError::Contended(reason)) => {
                    tracing::warn!(
                        "CrossEncoderReranker contended ({reason}); withholding un-reranked non-exact candidates"
                    );
                    reranker_degraded = true;
                    if config.deadline_budget.is_some() || is_deadline_exceeded() {
                        return Ok(FusionOutcome {
                            results: Vec::new(),
                            reranker_degraded: true,
                            rerank_halved,
                            deadline_exceeded: true,
                        });
                    }
                    withhold_unreranked_non_exact = reranker_active;
                }
                Err(err) => return Err(err),
            }
        }
    }

    // 5. Single-pass post-fusion priors: M_struct, title_match_boost, type_boost,
    // proximity_boost, temporal/access hook, floor invariance, and single soft_knee_ceiling.
    let floor = if reranker_degraded && !reranker_active {
        config
            .floor
            .clamp(0.0, 1.0)
            .min(DEFAULT_FUSED_HYDRATE_FLOOR as f64)
    } else {
        config.floor.clamp(0.0, 1.0)
    };
    let max_pagerank = graph_lookup.max_pagerank();
    let mut scored_entries: Vec<(bool, bool, usize, SearchResult)> = intermediate
        .into_iter()
        .enumerate()
        .filter_map(|(idx, mut r)| {
            let outdegree = graph_lookup.outdegree(&r.id);
            let pagerank = graph_lookup.pagerank(&r.id);
            let aliases = graph_lookup.aliases(&r.id);
            let is_exact = is_exact_id_match(query, &r.id, &r.path, &aliases);
            if is_exact {
                r.score = EXACT_ID_HYBRID_BOOST;
                return Some((true, true, idx, r));
            }

            if withhold_unreranked_non_exact {
                // Loaded cross-encoder was contended; withhold un-reranked non-exact
                // candidates rather than leaking fused-mode false positives.
                return None;
            }

            if reranked_limit.is_some_and(|n| idx >= n) {
                // Non-exact candidates beyond the reranked prefix were never judged by
                // the cross-encoder; keep their relative fused order strictly after
                // reranked hits with score 0.0 so they never leapfrog reranked hits or
                // clear reranked relevance floors (`DEFAULT_RERANK_SEARCH_FLOOR` / `tau_s`).
                r.score = 0.0;
                return Some((false, false, idx, r));
            }

            let fresh_status = graph_lookup.status(&r.id).or(r.status.as_deref());
            let fresh_type = graph_lookup.node_type(&r.id).or(r.doc_type.as_deref());
            let m_graph = compute_m_graph_with_pagerank(outdegree, pagerank, max_pagerank);
            let m_status = compute_m_status_for_query(fresh_status, config.include_done);
            let title_boost = title_match_boost(query, &r.title);
            let type_boost = if config.apply_type_boost {
                type_boost_for(fresh_type)
            } else {
                0.0
            };
            let proximity_boost = config
                .proximity_boosts
                .as_ref()
                .and_then(|map| {
                    map.get(&r.id).copied().or_else(|| {
                        graph_lookup
                            .canonical_id(&r.id)
                            .and_then(|cid| map.get(&cid).copied())
                    })
                })
                .unwrap_or(0.0);

            let pre_status_score = (r.score
                * compute_m_id(query, &r.id, &r.path, &aliases)
                * m_graph
                * (1.0 + title_boost + type_boost + proximity_boost))
                as f64;
            let m_temporal = match temporal_hook {
                Some(hook) => {
                    let canonical = graph_lookup.canonical_id(&r.id);
                    let fallback_type = if r.doc_type.is_none() {
                        graph_lookup.node_type(&r.id)
                    } else {
                        None
                    };
                    let fallback_mod = if r.modified.is_none() {
                        graph_lookup.modified(&r.id)
                    } else {
                        None
                    };
                    let needs_override = canonical.as_deref().is_some_and(|cid| cid != r.id)
                        || fallback_type.is_some()
                        || fallback_mod.is_some();
                    if needs_override {
                        let mut resolved = r.clone();
                        if let Some(cid) = canonical {
                            resolved.id = cid;
                        }
                        if let Some(dt) = fallback_type {
                            resolved.doc_type = Some(dt.to_string());
                        }
                        if let Some(m) = fallback_mod {
                            resolved.modified = Some(m.to_string());
                        }
                        hook(&resolved)
                    } else {
                        hook(&r)
                    }
                }
                None => 1.0,
            } as f64;

            // Compare relevance before `m_status` against `floor` (matching §§8 and 9.6),
            // so status priors neither strip temporal boosts from above-floor
            // partial/done/archived records nor let active status pull below-floor
            // records over the pre-status relevance floor (or into the above-floor
            // temporal-boost branch).
            let pre_status_final = if pre_status_score < floor {
                let attenuated = pre_status_score * m_temporal.min(1.0);
                attenuated
                    .min(pre_status_score)
                    .min(if floor > 1e-6 { floor - 1e-6 } else { floor })
                    .max(0.0)
            } else {
                (pre_status_score * m_temporal).max(floor)
            };
            r.score =
                crate::salience::soft_knee_ceiling(pre_status_final * (m_status as f64)) as f32;
            Some((false, true, idx, r))
        })
        .collect();

    // 6. Final sort: exact-ID matches first, then scored/reranked candidates descending by
    // score (breaking ties by document ID then chunk ID), followed by any un-reranked tail
    // candidates in their original relative fused order.
    scored_entries.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| {
                if a.1 {
                    ordered_float::OrderedFloat(b.3.score)
                        .cmp(&ordered_float::OrderedFloat(a.3.score))
                        .then_with(|| a.3.id.cmp(&b.3.id))
                        .then_with(|| a.3.chunk_id.cmp(&b.3.chunk_id))
                } else {
                    a.2.cmp(&b.2)
                }
            })
    });

    let mut intermediate: Vec<SearchResult> =
        scored_entries.into_iter().map(|(_, _, _, r)| r).collect();

    intermediate.truncate(limit);
    Ok(FusionOutcome {
        results: intermediate,
        reranker_degraded,
        rerank_halved,
        deadline_exceeded: false,
    })
}

/// Maximum bounded weight applied to max-denominator title coverage in [`title_match_boost`].
pub const TITLE_BOOST_WEIGHT: f32 = 0.25;

/// Bounded stemmed title-relevance boost in `[0.0, 0.25]`.
///
/// Uses Porter-stemmed [`crate::bm25::content_terms_v2`] deduplicated into `HashSet<String>`
/// and normalizes by `max(|q|, |t|)` so short stub titles cannot overpower substantive
/// multi-term notes.
pub fn title_match_boost(query: &str, title: &str) -> f32 {
    let q = crate::bm25::content_terms_v2(query);
    let t = crate::bm25::content_terms_v2(title);
    if q.is_empty() || t.is_empty() {
        return 0.0;
    }

    let intersection = q.intersection(&t).count() as f32;
    let denom = q.len().max(t.len()) as f32;

    (intersection / denom) * TITLE_BOOST_WEIGHT
}

/// `type_boost` for `search`'s type-based ranking bump: surfaces
/// knowledge/memory/note/insight/observation/index docs over transient tasks,
/// absent a title match.
pub fn type_boost_for(doc_type: Option<&str>) -> f32 {
    match doc_type.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("knowledge") | Some("memory") | Some("note") | Some("insight")
        | Some("observation") | Some("index") => 0.15,
        _ => 0.0,
    }
}

/// Per-result base ranking score for `search`: fused/semantic `r.score`
/// rescaled by graph-proximity `boost`, `type_boost`, and `title_boost`.
pub fn ranked_score(query: &str, r: &SearchResult, boost: f32) -> f32 {
    let type_boost = type_boost_for(r.doc_type.as_deref());
    let title_boost = title_match_boost(query, &r.title);
    r.score * (1.0 + boost + type_boost + title_boost)
}

/// Per-result ranking score for `task_search` (no `type_boost`, shares `title_match_boost`).
pub fn task_search_score(query: &str, r: &SearchResult) -> f32 {
    r.score * (1.0 + title_match_boost(query, &r.title))
}

/// Full breakdown of post-hybrid scoring components for a candidate.
#[derive(Debug, Clone)]
pub struct PostHybridScore {
    pub node_id: String,
    pub type_boost: f32,
    pub title_boost: f32,
    pub proximity_boost: f32,
    pub base_score: f32,
    pub recency_decay: f64,
    pub read_boost: f64,
    pub salience_score: f64,
    pub is_exact_id: bool,
    pub final_score: f32,
}

/// Post-hybrid scoring used only by offline evaluation (`examples/rank_eval.rs`).
/// Live search does not call it: `handle_pkb_search` scores through the fusion
/// path and `soft_knee_ceiling`, so offline numbers can differ from live ranking.
pub fn score_post_hybrid_candidate(
    query: &str,
    r: &SearchResult,
    graph: Option<&crate::graph_store::GraphStore>,
    boost_map: Option<&HashMap<String, f32>>,
    salience_store: Option<&crate::salience::SalienceStore>,
    now: chrono::DateTime<chrono::Utc>,
    floor: f64,
) -> PostHybridScore {
    let node = graph.and_then(|g| g.get_node(&r.id).or_else(|| g.resolve(&r.id)));
    let node_id = node
        .as_ref()
        .map(|n| n.id.clone())
        .unwrap_or_else(|| r.id.clone());

    let proximity_boost = boost_map
        .and_then(|m| m.get(&node_id).copied())
        .unwrap_or(0.0);
    let type_boost = type_boost_for(r.doc_type.as_deref());
    let title_boost = title_match_boost(query, &r.title);
    let base_score = r.score * (1.0 + proximity_boost + type_boost + title_boost);

    let doc_type = r
        .doc_type
        .as_deref()
        .or_else(|| node.as_ref().and_then(|n| n.node_type.as_deref()));
    let date = r.date.as_deref();
    let modified = node.as_ref().and_then(|n| n.modified.as_deref());

    let recency_decay = crate::salience::document_recency_decay(doc_type, date, modified, now);
    let salience_score = salience_store
        .map(|s| s.get_salience(&node_id))
        .unwrap_or(0.0);
    let default_config;
    let salience_config = match salience_store {
        Some(s) => s.config(),
        None => {
            default_config = crate::salience::SalienceConfig::default();
            &default_config
        }
    };
    let read_boost = crate::salience::recent_read_boost(salience_score, salience_config);

    let aliases = graph.map(|g| g.aliases(&r.id)).unwrap_or_default();
    let is_exact_id = is_exact_id_match(query, &r.id, &r.path, &aliases);

    let floor_clamped = floor.clamp(0.0, 1.0);
    let final_score = if is_exact_id {
        1.0f32
    } else if (base_score as f64) < floor_clamped {
        let attenuated = (base_score as f64) * recency_decay;
        attenuated
            .min(base_score as f64)
            .min(if floor_clamped > 1e-6 {
                floor_clamped - 1e-6
            } else {
                floor_clamped
            })
            .max(0.0) as f32
    } else {
        // Do not call soft_knee_ceiling here so offline/caller paths that pass
        // fused scores never double-compress scores.
        ((base_score as f64) * recency_decay * read_boost).clamp(floor_clamped.min(0.990), 0.990)
            as f32
    };

    PostHybridScore {
        node_id,
        type_boost,
        title_boost,
        proximity_boost,
        base_score,
        recency_decay,
        read_boost,
        salience_score,
        is_exact_id,
        final_score,
    }
}

/// Fuse vector and BM25 search results using TM2C2 normalised convex combination,
/// raw-score silence floor, and structural priors.
pub fn fuse_tm2c2<G: GraphStructuralLookup>(
    vector_results: Vec<SearchResult>,
    bm25_results: Vec<SearchResult>,
    query: &str,
    config: &RankingConfig,
    reranker: Option<&crate::rerank::CrossEncoderReranker>,
    graph_lookup: &G,
    temporal_hook: Option<&TemporalAccessHook>,
    limit: usize,
) -> Vec<SearchResult> {
    try_fuse_tm2c2(
        vector_results,
        bm25_results,
        query,
        config,
        reranker,
        graph_lookup,
        temporal_hook,
        limit,
    )
    .expect("reranker failed in fuse_tm2c2; use try_fuse_tm2c2 to handle RerankerError")
}

fn repetitive_series_key(doc_type: Option<&str>) -> Option<&'static str> {
    let dt = doc_type?.trim();
    if dt.eq_ignore_ascii_case("daily") {
        Some("daily")
    } else if dt.eq_ignore_ascii_case("transcript") {
        Some("transcript")
    } else if dt.eq_ignore_ascii_case("log") {
        Some("log")
    } else {
        None
    }
}

/// Returns true if `type_filter` contains an explicit positive match (exact or bare,
/// case-insensitive) for `target_type`. Negated tokens (`!daily`, `!=daily`) return false.
pub fn type_filter_explicitly_requests(type_filter: Option<&str>, target_type: &str) -> bool {
    let Some(filter) = type_filter else {
        return false;
    };
    filter.split(',').any(|part| {
        let trimmed = part.trim();
        if trimmed.is_empty() || trimmed.starts_with('!') {
            return false;
        }
        let bare = trimmed.strip_prefix('=').unwrap_or(trimmed).trim();
        bare.eq_ignore_ascii_case(target_type)
            || (target_type.eq_ignore_ascii_case("log")
                && crate::graph::derive_tier(Some(bare), None) == crate::graph::CorpusTier::Log)
    })
}

/// Collapse repetitive series types (`daily`, `transcript`) to at most
/// [`MAX_REPETITIVE_SERIES_SLOTS`] per series when not explicitly requested by `type_filter`.
///
/// Preserves relative order among all retained items and never drops exact-ID `1.000` hits.
pub fn collapse_repetitive_series_by<T, FType, FScore>(
    items: Vec<T>,
    type_filter: Option<&str>,
    doc_type_of: FType,
    score_of: FScore,
) -> Vec<T>
where
    FType: Fn(&T) -> Option<&str>,
    FScore: Fn(&T) -> f32,
{
    let mut series_counts: HashMap<&'static str, usize> = HashMap::new();
    let mut kept = Vec::with_capacity(items.len());

    for item in items {
        let score = score_of(&item);
        let is_exact = score >= EXACT_ID_HYBRID_BOOST - 1e-6;
        if is_exact {
            if let Some(key) = repetitive_series_key(doc_type_of(&item)) {
                *series_counts.entry(key).or_insert(0) += 1;
            }
            kept.push(item);
            continue;
        }

        if let Some(key) = repetitive_series_key(doc_type_of(&item)) {
            if !type_filter_explicitly_requests(type_filter, key) {
                let count = series_counts.entry(key).or_insert(0);
                if *count >= MAX_REPETITIVE_SERIES_SLOTS {
                    continue;
                }
                *count += 1;
            }
        }
        kept.push(item);
    }

    kept
}

/// Collapse repetitive series types in a [`SearchResult`] slice to at most
/// [`MAX_REPETITIVE_SERIES_SLOTS`] per series when not explicitly requested by `type_filter`.
pub fn collapse_repetitive_series(
    results: Vec<SearchResult>,
    type_filter: Option<&str>,
) -> Vec<SearchResult> {
    collapse_repetitive_series_by(results, type_filter, |r| r.doc_type.as_deref(), |r| r.score)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn make_result(id: &str, title: &str, score: f32, status: Option<&str>) -> SearchResult {
        SearchResult {
            path: PathBuf::from(format!("docs/{id}.md")),
            title: title.to_string(),
            score,
            snippet: format!("Snippet for {title}"),
            chunk_text: format!("Chunk for {title}"),
            id: id.to_string(),
            date: None,
            doc_type: Some("task".to_string()),
            status: status.map(|s| s.to_string()),
            tags: vec![],
            confidence: None,
            chunk_id: None,
            matched_terms: 0,
            matched_lexical_anchor: false,
            modified: None,
        }
    }

    // ── AC1: Silence floor tests ──

    #[test]
    fn test_silence_floor_on_garbage_queries_returns_empty() {
        let config = RankingConfig::default();
        let vec_res = vec![
            make_result("doc_1", "Low match", 0.52, None),
            make_result("doc_2", "Lower match", 0.21, None),
        ];
        let bm25_res = vec![];

        let fused = fuse_tm2c2(
            vec_res,
            bm25_res,
            "garbage search",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert!(
            fused.is_empty(),
            "Garbage query with max_dense < 0.55 and max_lex == 0 must return empty"
        );
    }

    #[test]
    fn test_silence_floor_dense_above_threshold_passes() {
        let config = RankingConfig::default();
        let vec_res = vec![make_result("doc_1", "Good match", 0.60, None)];
        let bm25_res = vec![];

        let fused = fuse_tm2c2(
            vec_res,
            bm25_res,
            "search query",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(
            fused.len(),
            1,
            "Dense match >= 0.55 must pass silence floor"
        );
        assert_eq!(fused[0].id, "doc_1");
    }

    #[test]
    fn test_silence_floor_lex_above_threshold_passes() {
        let config = RankingConfig::default();
        let vec_res = vec![make_result("doc_1", "Low match", 0.20, None)];
        let mut lex_hit = make_result("doc_2", "Lexical match", 5.2, None);
        lex_hit.matched_terms = 2;
        let bm25_res = vec![lex_hit];

        let fused = fuse_tm2c2(
            vec_res,
            bm25_res,
            "search query",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(
            fused.len(),
            2,
            "Positive lexical score meeting coverage threshold must pass silence floor"
        );
    }

    #[test]
    fn test_silence_floor_empty_input_returns_empty() {
        let config = RankingConfig::default();
        let fused = fuse_tm2c2(vec![], vec![], "anything", &config, None, &(), None, 10);
        assert!(fused.is_empty());
    }

    // ── AC2: Query-local min-max normalisation & |P| == 1 ──

    #[test]
    fn test_single_candidate_dense_surviving() {
        let config = RankingConfig::default();
        let vec_res = vec![make_result("doc_single", "Single Dense", 0.75, None)];
        let bm25_res = vec![];

        let fused = fuse_tm2c2(
            vec_res,
            bm25_res,
            "prose query for doc",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(fused.len(), 1);
        // Single candidate with raw dense 0.75 uses absolute calibration rather than inflating to 1.0
        let expected = calibrate_dense_score(0.75, config.silence_floor_cosine);
        assert!(
            (fused[0].score - expected).abs() < 1e-4,
            "expected calibrated score {expected}, got {}",
            fused[0].score
        );
        assert!(fused[0].score < 0.75);
    }

    #[test]
    fn test_weak_dense_cosines_do_not_inflate_to_one() {
        let config = RankingConfig::default();
        for weak in [0.55f32, 0.58, 0.60] {
            let fused = fuse_tm2c2(
                vec![make_result("doc_weak", "Weak Match", weak, None)],
                vec![],
                "prose query about policy",
                &config,
                None,
                &(),
                None,
                10,
            );
            assert_eq!(fused.len(), 1);
            assert!(
                fused[0].score < DEFAULT_FUSED_HYDRATE_FLOOR,
                "weak cosine {weak} inflated to {} (>= hydrate floor {})",
                fused[0].score,
                DEFAULT_FUSED_HYDRATE_FLOOR
            );
        }
    }

    #[test]
    fn test_single_term_lex_damping() {
        let config = RankingConfig::default();
        let mut one_term = make_result("doc_one_term", "One Term", 10.0, None);
        one_term.matched_terms = 1;
        let mut three_term = make_result("doc_three_term", "Three Terms", 10.0, None);
        three_term.matched_terms = 3;

        let fused = fuse_tm2c2(
            vec![],
            vec![one_term, three_term],
            "model selection policy architecture",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(fused[0].id, "doc_three_term");
        assert!(
            fused[1].score < fused[0].score * 0.5,
            "single-term incidental match ({}) must be heavily damped vs multi-term ({})",
            fused[1].score,
            fused[0].score
        );
    }

    #[test]
    fn test_pre_rerank_deadline_ladder_transitions() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        let run_case = |elapsed_frac_ms: u64, budget_ms: u64| -> (FusionOutcome, usize) {
            let calls = Arc::new(AtomicUsize::new(0));
            let c = Arc::clone(&calls);
            let reranker = crate::rerank::CrossEncoderReranker::new_with_scorer(move |_q, _d| {
                c.fetch_add(1, Ordering::Relaxed);
                1.5
            })
            .with_top_n(6);

            let vec_res: Vec<SearchResult> = (0..6)
                .map(|i| make_result(&format!("d{i}"), &format!("Doc {i}"), 0.85, None))
                .collect();
            let config = RankingConfig {
                rerank_top_n: 6,
                deadline_start: Some(Instant::now() - Duration::from_millis(elapsed_frac_ms)),
                deadline_budget: Some(Duration::from_millis(budget_ms)),
                ..Default::default()
            };
            let out = try_fuse_tm2c2_with_exact_outcome(
                vec_res,
                vec![],
                vec![],
                "deadline ladder query",
                &config,
                Some(&reranker),
                &(),
                None,
                10,
            )
            .unwrap();
            (out, calls.load(Ordering::Relaxed))
        };

        // < 40%: full pool
        let (full, full_calls) = run_case(100, 1000);
        assert!(!full.deadline_exceeded);
        assert!(!full.reranker_degraded);
        assert!(!full.rerank_halved);
        assert_eq!(full_calls, 6);

        // 40-70%: half pool
        let (half, half_calls) = run_case(500, 1000);
        assert!(!half.deadline_exceeded);
        assert!(!half.reranker_degraded);
        assert!(half.rerank_halved);
        assert_eq!(half_calls, 3);

        // 70-100% with active reranker: abstain overloaded rather than dropping to un-reranked fused
        let (skip, skip_calls) = run_case(800, 1000);
        assert!(skip.deadline_exceeded);
        assert!(skip.reranker_degraded);
        assert!(!skip.rerank_halved);
        assert!(skip.results.is_empty());
        assert_eq!(skip_calls, 0);

        // >= 100%: deadline_exceeded
        let (over, over_calls) = run_case(1050, 1000);
        assert!(over.deadline_exceeded);
        assert!(over.reranker_degraded);
        assert_eq!(over_calls, 0);
    }

    #[test]
    fn test_single_candidate_lex_surviving() {
        let config = RankingConfig::default();
        let vec_res = vec![];
        let mut lex_hit = make_result("doc_single", "Single Lex", 14.5, None);
        lex_hit.matched_terms = 3;
        let bm25_res = vec![lex_hit];

        let fused = fuse_tm2c2(
            vec_res,
            bm25_res,
            "prose query for doc",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(fused.len(), 1);
        // A normalised 1.0 is a non-identity hit, so it passes through the
        // soft-knee ceiling (search.md §7.1): never 1.000.
        assert!((fused[0].score as f64 - crate::salience::soft_knee_ceiling(1.0)).abs() < 1e-4);
    }

    #[test]
    fn test_single_candidate_both_surviving() {
        let config = RankingConfig::default();
        let vec_res = vec![make_result("doc_both", "Both Legs", 0.85, None)];
        let mut lex = make_result("doc_both", "Both Legs", 12.0, None);
        lex.matched_terms = 2;
        let bm25_res = vec![lex];

        let fused = fuse_tm2c2(
            vec_res,
            bm25_res,
            "prose query",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(fused.len(), 1);
        let expected_fused = ALPHA_PROSE * calibrate_dense_score(0.85, config.silence_floor_cosine)
            + (1.0 - ALPHA_PROSE) * 1.0;
        let expected = crate::salience::soft_knee_ceiling(expected_fused as f64) as f32;
        assert!(
            (fused[0].score - expected).abs() < 1e-4,
            "expected calibrated fused score {expected}, got {}",
            fused[0].score
        );
    }

    #[test]
    fn test_query_local_min_max_multiple_candidates() {
        let config = RankingConfig::default();
        let vec_res = vec![
            make_result("doc_a", "Doc A", 0.90, None),
            make_result("doc_b", "Doc B", 0.50, None),
        ];
        let mut lex_a = make_result("doc_a", "Doc A", 10.0, None);
        lex_a.matched_terms = 2;
        let mut lex_b = make_result("doc_b", "Doc B", 2.0, None);
        lex_b.matched_terms = 2;
        let bm25_res = vec![lex_a, lex_b];

        let fused = fuse_tm2c2(
            vec_res,
            bm25_res,
            "test query",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(fused.len(), 2);
        // doc_a has max in both (s_norm_dense=1.0, s_norm_lex=1.0) -> fused = 1.0 before the soft-knee ceiling
        // doc_b has sub-floor dense (0.0) and ratio lex (2.0 / 10.0 = 0.20) -> 0.35 * 0.20 = 0.07
        assert_eq!(fused[0].id, "doc_a");
        assert!((fused[0].score as f64 - crate::salience::soft_knee_ceiling(1.0)).abs() < 1e-3);
        assert_eq!(fused[1].id, "doc_b");
        assert!(
            (fused[1].score - 0.07).abs() < 1e-3 && fused[1].score < 0.15,
            "expected doc_b ratio-normalized score ~0.07, got {}",
            fused[1].score
        );
    }

    // ── AC3: Adaptive convex combination alpha(q) ──

    #[test]
    fn test_alpha_routing_identifier_queries() {
        let config = RankingConfig::default();
        // Explicit wikilink (even > 3 words)
        assert!(is_identifier_query("[[doc_alpha]]"));
        assert!(is_identifier_query(
            "please inspect [[doc_alpha]] right now"
        ));
        // Underscore token
        assert!(is_identifier_query("doc_p1_m1a"));
        assert_eq!(compute_alpha("doc_p1_m1a", &config), ALPHA_IDENTIFIER);

        // Mixed letters+digits with hyphen
        assert!(is_identifier_query("task-123"));
        assert_eq!(compute_alpha("task-123", &config), ALPHA_IDENTIFIER);
        assert!(is_identifier_query("doc-48219034"));
        assert!(is_identifier_query("v0.5.10"));
        assert!(is_identifier_query("2026J"));

        // ALL-CAPS acronyms (len >= 2)
        assert!(is_identifier_query("TM2C2"));
        assert!(is_identifier_query("ONNX"));
        assert!(is_identifier_query("LFS"));

        // <= 3 tokens with path chars
        assert!(is_identifier_query("src/search.rs"));
        assert_eq!(compute_alpha("src/search.rs", &config), ALPHA_IDENTIFIER);

        // <= 3 tokens with CamelCase
        assert!(is_identifier_query("CrossEncoder"));
        assert!(is_identifier_query("VectorStore"));
        assert_eq!(compute_alpha("CrossEncoder", &config), ALPHA_IDENTIFIER);

        // Single-token ISO date
        assert!(is_identifier_query("2026-11-09"));
    }

    #[test]
    fn test_alpha_routing_prose_queries() {
        let config = RankingConfig::default();
        // Prose queries (> 3 tokens always prose even if tokens have underscores/acronyms)
        assert!(!is_identifier_query("how does search ranking work"));
        assert_eq!(
            compute_alpha("how does search ranking work", &config),
            ALPHA_PROSE
        );
        assert!(!is_identifier_query("how does VectorStore ONNX work"));

        // <= 3 tokens with all lowercase and no special chars
        assert!(!is_identifier_query("search ranking pipeline"));
        assert_eq!(
            compute_alpha("search ranking pipeline", &config),
            ALPHA_PROSE
        );

        // Hyphenated lowercase English words must NOT route as identifier queries
        assert!(!is_identifier_query("in-session"));
        assert!(!is_identifier_query("end-to-end"));
        assert!(!is_identifier_query("follow-up"));

        // Standalone ISO date inside multi-word query must NOT route as identifier
        assert!(!is_identifier_query("notes 2026-11-09"));
        assert!(!is_identifier_query("issue 42"));
        assert!(!is_identifier_query("Title Case Query"));
    }

    #[test]
    fn test_alpha_weighting_affects_fused_scores() {
        let config = RankingConfig::default();
        // doc_sem wins dense, doc_lex wins BM25
        let vec_res = vec![
            make_result("doc_sem", "Semantic Doc", 0.90, None),
            make_result("doc_lex", "Lexical Doc", 0.50, None),
        ];
        let mut lex_l = make_result("doc_lex", "Lexical Doc", 15.0, None);
        lex_l.matched_terms = 3;
        lex_l.matched_lexical_anchor = true;
        let mut lex_s = make_result("doc_sem", "Semantic Doc", 2.0, None);
        lex_s.matched_terms = 3;
        let bm25_res = vec![lex_l, lex_s];

        // 1. Prose query (alpha = 0.65 -> dense favored)
        let fused_prose = fuse_tm2c2(
            vec_res.clone(),
            bm25_res.clone(),
            "how to search documents",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(
            fused_prose[0].id, "doc_sem",
            "Prose query must favor dense modality"
        );

        // 2. Identifier query (alpha = 0.35 -> lex favored)
        let fused_id = fuse_tm2c2(
            vec_res,
            bm25_res,
            "doc_lex_id",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(
            fused_id[0].id, "doc_lex",
            "Identifier query must favor lexical modality"
        );
    }

    // ── AC4: Multiplicative structural priors M_struct ──

    #[test]
    fn test_m_id_exact_matches() {
        let path = PathBuf::from("tasks/doc_p1_m1a.md");
        let aliases = vec!["p1-m1a".to_string(), "ranking-core".to_string()];

        // Match exact ID
        assert_eq!(
            compute_m_id("doc_p1_m1a", "doc_p1_m1a", &path, &aliases),
            2.0
        );
        // Case-insensitive ID match
        assert_eq!(
            compute_m_id("DOC_P1_M1A", "doc_p1_m1a", &path, &aliases),
            2.0
        );
        // Match filename
        assert_eq!(
            compute_m_id("doc_p1_m1a.md", "other_id", &path, &aliases),
            2.0
        );
        // Match filename stem
        assert_eq!(compute_m_id("doc_p1_m1a", "other_id", &path, &aliases), 2.0);
        // Match alias
        assert_eq!(compute_m_id("p1-m1a", "other_id", &path, &aliases), 2.0);
        // No match
        assert_eq!(compute_m_id("unrelated", "other_id", &path, &aliases), 1.0);
    }

    #[test]
    fn test_m_status_values() {
        assert_eq!(compute_m_status(Some("ready")), 1.05);
        assert_eq!(compute_m_status(Some("in_progress")), 1.05);
        assert_eq!(compute_m_status(Some("active")), 1.05);
        assert_eq!(compute_m_status(Some("inbox")), 1.00);
        assert_eq!(compute_m_status(Some("queued")), 1.00);
        assert_eq!(compute_m_status(None), 1.00);
        assert_eq!(compute_m_status(Some("review")), 0.85);
        assert_eq!(compute_m_status(Some("paused")), 0.85);
        assert_eq!(compute_m_status(Some("someday")), 0.85);
        assert_eq!(compute_m_status(Some("partial")), 0.85);
        assert_eq!(compute_m_status(Some("done")), 0.60);
        assert_eq!(compute_m_status(Some("completed")), 0.60);
        assert_eq!(compute_m_status(Some("cancelled")), 0.30);
        assert_eq!(compute_m_status(Some("failed")), 0.30);
        assert_eq!(compute_m_status(Some("archived")), 0.30);
        assert_eq!(compute_m_status(Some("superseded")), 0.30);
    }

    #[test]
    fn test_m_graph_outdegree_formula_and_bounds() {
        // deg+ = 0 -> 1.0
        assert_eq!(compute_m_graph(0), 1.0);
        // negative outdegree defaults to 1.0
        assert_eq!(compute_m_graph(-5), 1.0);
        // deg+ = 20 -> 1 + 0.08 * (ln(21)/ln(21)) = 1.08
        let m_20 = compute_m_graph(20);
        assert!((m_20 - 1.08).abs() < 1e-5);
        // deg+ > 20 -> capped at 1.08
        assert_eq!(compute_m_graph(100), 1.08);
        // deg+ = 1 -> strictly between 1.0 and 1.08
        let m_1 = compute_m_graph(1);
        assert!(m_1 > 1.0 && m_1 < 1.08);
    }

    #[test]
    fn test_m_graph_pagerank_bounds_and_fallback() {
        // When max_pagerank <= 0.0, falls back to compute_m_graph(outdegree)
        assert_eq!(compute_m_graph_with_pagerank(0, 0.0, 0.0), 1.0);
        assert_eq!(
            compute_m_graph_with_pagerank(20, 0.0, 0.0),
            compute_m_graph(20)
        );

        // When max_pagerank > 0.0, bounded strictly in [1.0, 1.08]
        assert_eq!(compute_m_graph_with_pagerank(10, 0.0, 0.5), 1.0);
        let top_pr = compute_m_graph_with_pagerank(0, 0.5, 0.5);
        assert!((top_pr - 1.08).abs() < 1e-5);
        let mid_pr = compute_m_graph_with_pagerank(0, 0.25, 0.5);
        assert!(mid_pr > 1.0 && mid_pr < 1.08);
    }

    #[test]
    fn test_m_struct_overall_bounds() {
        // Min possible M_struct = 1.0 (no id match) * 0.30 (cancelled) * 1.0 (deg+ 0) = 0.30
        let min_m_struct = compute_m_struct(
            "query",
            "doc_x",
            &PathBuf::from("x.md"),
            &[],
            Some("cancelled"),
            0,
        );
        assert!((min_m_struct - 0.30).abs() < 1e-5);

        // Max possible M_struct = 2.0 (id match) * 1.05 (ready) * 1.08 (deg+ >= 20) = 2.268
        let max_m_struct = compute_m_struct(
            "doc_x",
            "doc_x",
            &PathBuf::from("doc_x.md"),
            &[],
            Some("ready"),
            25,
        );
        assert!((max_m_struct - 2.268).abs() < 1e-4);

        assert!(min_m_struct >= 0.30);
        assert!(max_m_struct <= 2.268);
    }

    // ── Modular hook composition ──

    #[test]
    fn test_modular_temporal_access_hook() {
        let config = RankingConfig::default();
        let vec_res = vec![
            make_result("doc_boosted", "Boosted Doc", 0.80, None),
            make_result("doc_regular", "Regular Doc", 0.70, None),
        ];

        let hook: TemporalAccessHook = Arc::new(
            |r: &SearchResult| {
                if r.id == "doc_boosted" {
                    1.5
                } else {
                    1.0
                }
            },
        );

        let fused = fuse_tm2c2(
            vec_res,
            vec![],
            "test search",
            &config,
            None,
            &(),
            Some(&hook),
            10,
        );
        assert_eq!(fused[0].id, "doc_boosted");
    }

    // ── Tie breaking ──

    #[test]
    fn test_tie_breaking_by_id() {
        let config = RankingConfig::default();
        let vec_res = vec![
            make_result("doc_z", "Title Z", 0.60, None),
            make_result("doc_a", "Title A", 0.60, None),
        ];

        let fused = fuse_tm2c2(vec_res, vec![], "test query", &config, None, &(), None, 10);
        assert_eq!(fused.len(), 2);
        assert_eq!(
            fused[0].id, "doc_a",
            "Equal score must break ties alphabetically by ID"
        );
        assert_eq!(fused[1].id, "doc_z");
    }

    #[test]
    fn test_exact_id_dominant_anchor_in_hybrid_fusion() {
        let config = RankingConfig::default();
        // Target document whose title does not repeat the slug
        let target = make_result(
            "item_55556666",
            "Framework basics: Ida follow-ups, follow-through and the three fixes",
            0.15,
            Some("ready"),
        );
        // Competitor document with high vector similarity
        let competitor = make_result(
            "doc_semantic",
            "Highly related vector match for generic topic",
            0.95,
            Some("active"),
        );

        let vec_res = vec![competitor.clone(), target.clone()];
        let bm25_res = vec![
            make_result(
                "item_55556666",
                target.title.as_str(),
                1005.0,
                Some("ready"),
            ),
            make_result(
                "doc_semantic",
                competitor.title.as_str(),
                5.0,
                Some("active"),
            ),
        ];

        let fused = fuse_tm2c2(
            vec_res,
            bm25_res,
            "item_55556666",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert!(!fused.is_empty());
        assert_eq!(
            fused[0].id, "item_55556666",
            "Exact ID match must be ranked #1 in hybrid retrieval"
        );
        assert!(
            fused[0].score >= EXACT_ID_HYBRID_BOOST,
            "Exact ID match must receive dominant anchor boost"
        );
        if fused.len() > 1 {
            assert!(fused[0].score > fused[1].score);
        }
    }

    #[test]
    fn test_wikilink_bracketed_exact_id_in_hybrid_fusion() {
        let config = RankingConfig::default();
        let target = make_result("doc_33334444", "System Architecture", 0.10, Some("active"));
        let competitor = make_result(
            "academicops_guide",
            "academicops overview",
            0.90,
            Some("active"),
        );

        let vec_res = vec![competitor.clone(), target.clone()];
        let bm25_res = vec![
            make_result(
                "doc_33334444",
                target.title.as_str(),
                1005.0,
                Some("active"),
            ),
            make_result(
                "academicops_guide",
                competitor.title.as_str(),
                10.0,
                Some("active"),
            ),
        ];

        let fused = fuse_tm2c2(
            vec_res,
            bm25_res,
            "[[doc_33334444]]",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert!(!fused.is_empty());
        assert_eq!(
            fused[0].id, "doc_33334444",
            "Bracketed ID query must rank target #1 in hybrid retrieval"
        );
        assert!(fused[0].score >= EXACT_ID_HYBRID_BOOST);
    }

    #[test]
    fn test_exact_id_scores_one_prose_hits_sub_one() {
        // C2: Searching by exact ID returns score: 1.000. Searching topical prose returns top hits with score <= 0.990.
        let config = RankingConfig::default();
        let target = make_result(
            "doc_search_ranking",
            "Search Ranking and Fusion",
            0.10,
            Some("active"),
        );
        let competitor = make_result(
            "doc_semantic",
            "Search Ranking in Practice",
            0.95,
            Some("active"),
        );

        let vec_res = vec![competitor.clone(), target.clone()];
        let bm25_res = vec![
            make_result(
                "doc_search_ranking",
                target.title.as_str(),
                1005.0,
                Some("active"),
            ),
            make_result(
                "doc_semantic",
                competitor.title.as_str(),
                5.0,
                Some("active"),
            ),
        ];

        // 1. Exact ID query returns 1.000
        let fused_exact = fuse_tm2c2(
            vec_res.clone(),
            bm25_res.clone(),
            "doc_search_ranking",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert!(!fused_exact.is_empty());
        assert_eq!(fused_exact[0].id, "doc_search_ranking");
        assert_eq!(
            fused_exact[0].score, 1.0,
            "Exact ID query must score exactly 1.000"
        );

        // 2. Topical prose query returns <= 0.990
        let fused_prose = fuse_tm2c2(
            vec_res,
            bm25_res,
            "search ranking in distributed systems",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert!(!fused_prose.is_empty());
        for hit in &fused_prose {
            assert!(
                hit.score <= 0.990,
                "Topical prose hits must be <= 0.990; got {}",
                hit.score
            );
        }
    }

    #[test]
    fn test_token_exact_id_match_in_multiword_query() {
        let path = PathBuf::from("tasks/item_55556666.md");
        let aliases: Vec<String> = vec![];
        assert_eq!(
            compute_m_id(
                "check task item_55556666 please",
                "item_55556666",
                &path,
                &aliases
            ),
            2.0
        );
        assert!(is_exact_id_match(
            "check task item_55556666 please",
            "item_55556666",
            &path,
            &aliases
        ));
        assert!(is_exact_id_match(
            "see [[doc_33334444]] here",
            "doc_33334444",
            &path,
            &aliases
        ));
    }

    #[test]
    fn test_multiword_prose_plain_word_does_not_pin_id() {
        let config = RankingConfig::default();
        let notes_path = PathBuf::from("docs/notes.md");
        let aliases = vec!["notes".to_string(), "my multi word alias".to_string()];

        // (a) Multi-word prose containing plain alphabetic words matching doc_id/stem/alias must NOT pin
        assert_eq!(
            compute_m_id(
                "organize folder hierarchy and archive stale notes",
                "notes",
                &notes_path,
                &aliases
            ),
            1.0
        );
        assert!(!is_exact_id_match(
            "organize folder hierarchy and archive stale notes",
            "notes",
            &notes_path,
            &aliases
        ));
        assert_eq!(
            compute_m_id(
                "check project research details",
                "research_doc_1",
                &PathBuf::from("docs/research.md"),
                &[]
            ),
            1.0
        );

        // In hybrid fusion, a plain-word stem match in multi-word prose must NOT receive score 1.000
        let incidental = make_result("notes", "General Notes Index", 0.45, Some("active"));
        let semantic = make_result("draft_guide", "Draft Archive Rules", 0.95, Some("active"));
        let vec_res = vec![semantic.clone(), incidental.clone()];
        let bm25_res = vec![
            make_result("notes", incidental.title.as_str(), 12.0, Some("active")),
            make_result("draft_guide", semantic.title.as_str(), 10.0, Some("active")),
        ];
        let fused = fuse_tm2c2(
            vec_res,
            bm25_res,
            "organize folder hierarchy and archive stale notes",
            &config,
            None,
            &(),
            None,
            10,
        );
        let notes_hit = fused.iter().find(|r| r.id == "notes").unwrap();
        assert!(
            notes_hit.score <= 0.990,
            "Plain prose word matching doc stem must not pin to 1.0; got {}",
            notes_hit.score
        );
        assert_eq!(fused[0].id, "draft_guide");

        // (b) Single-token exact IDs, multi-word exact aliases, [[wikilink]] tokens,
        // and structured ID tokens inside multi-word queries MUST still get m_id = 2.0
        assert_eq!(compute_m_id("notes", "notes", &notes_path, &[]), 2.0);
        assert_eq!(
            compute_m_id("my multi word alias", "other_id", &notes_path, &aliases),
            2.0
        );
        assert_eq!(
            compute_m_id("see [[notes]] here", "notes", &notes_path, &[]),
            2.0
        );
        assert_eq!(
            compute_m_id("see [[notes|custom]] here", "notes", &notes_path, &[]),
            2.0
        );
        assert_eq!(
            compute_m_id(
                "inspect item_1234 and doc-48219034 please",
                "item_1234",
                &PathBuf::from("tasks/item_1234.md"),
                &[]
            ),
            2.0
        );
        assert_eq!(
            compute_m_id(
                "inspect item_1234 and doc-48219034 please",
                "doc-48219034",
                &PathBuf::from("docs/doc-48219034.md"),
                &[]
            ),
            2.0
        );
        // Hyphenated lowercase English words in multi-word queries must NOT pin
        assert_eq!(
            compute_m_id(
                "review follow-up in-session notes",
                "follow-up",
                &PathBuf::from("docs/follow-up.md"),
                &[]
            ),
            1.0
        );

        // Bracketed wikilink on a plain word inside multi-word fuse_tm2c2 still pins to 1.0
        let fused_wikilink = fuse_tm2c2(
            vec![semantic, incidental.clone()],
            vec![make_result(
                "notes",
                incidental.title.as_str(),
                12.0,
                Some("active"),
            )],
            "see [[notes]] here",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(fused_wikilink[0].id, "notes");
        assert_eq!(fused_wikilink[0].score, 1.0);
    }

    #[test]
    fn test_score_post_hybrid_candidate_shared_logic() {
        use chrono::{TimeZone, Utc};

        let now = Utc.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).unwrap();
        let mut memory_doc =
            make_result("doc_alpha", "Synthetic Memory Note", 0.50, Some("active"));
        memory_doc.doc_type = Some("memory".to_string());

        let mut task_doc =
            make_result("task_beta", "Unrelated Synthetic Item", 0.50, Some("ready"));
        task_doc.doc_type = Some("task".to_string());

        // Without title overlap, memory doc receives 0.15 type_boost over task doc.
        let s_mem = score_post_hybrid_candidate(
            "quarterly audit plan",
            &memory_doc,
            None,
            None,
            None,
            now,
            0.0,
        );
        let s_task = score_post_hybrid_candidate(
            "quarterly audit plan",
            &task_doc,
            None,
            None,
            None,
            now,
            0.0,
        );
        assert!((s_mem.type_boost - 0.15).abs() < 1e-6);
        assert_eq!(s_task.type_boost, 0.0);
        assert!(!s_mem.is_exact_id);
        assert!(s_mem.final_score > s_task.final_score);

        // Exact ID match pins final_score to 1.0 regardless of raw score.
        let s_exact =
            score_post_hybrid_candidate("task_beta", &task_doc, None, None, None, now, 0.0);
        assert!(s_exact.is_exact_id);
        assert_eq!(s_exact.final_score, 1.0);

        // Title match boost applies on overlapping tokens.
        let s_title = score_post_hybrid_candidate(
            "synthetic memory note",
            &memory_doc,
            None,
            None,
            None,
            now,
            0.0,
        );
        assert!((s_title.title_boost - TITLE_BOOST_WEIGHT).abs() < 1e-6);
        assert!(s_title.final_score <= 0.990);
        assert!(s_title.final_score > s_mem.final_score);
    }

    #[test]
    fn test_title_match_boost_bounded_max_denominator_and_stemmed() {
        // 1-word stub matching 1 token of a 5-word query receives only (1/5)*0.25 = 0.05 (1.05x)
        let stub_boost = title_match_boost("alpha beta gamma delta epsilon", "alpha");
        assert!(
            (stub_boost - 0.05).abs() < 1e-6,
            "expected 0.05, got {stub_boost}"
        );

        // Stemmed exact coverage receives full TITLE_BOOST_WEIGHT = 0.25
        let stemmed_boost = title_match_boost(
            "running distributed database queries",
            "Run Distributed Database Query",
        );
        assert!(
            (stemmed_boost - TITLE_BOOST_WEIGHT).abs() < 1e-6,
            "expected {TITLE_BOOST_WEIGHT}, got {stemmed_boost}"
        );

        // In fusion, a 1-word stub with lower base relevance loses to a substantive multi-term note
        let config = RankingConfig::default();
        let vec_res = vec![
            make_result(
                "doc_substantive",
                "Alpha Beta Gamma Delta Notes",
                0.90,
                Some("active"),
            ),
            make_result("doc_stub", "Alpha", 0.72, Some("active")),
        ];
        let mut lex_sub = make_result(
            "doc_substantive",
            "Alpha Beta Gamma Delta Notes",
            14.0,
            Some("active"),
        );
        lex_sub.matched_terms = 4;
        let mut lex_stub = make_result("doc_stub", "Alpha", 9.0, Some("active"));
        lex_stub.matched_terms = 1;

        let fused = fuse_tm2c2(
            vec_res,
            vec![lex_sub, lex_stub],
            "alpha beta gamma delta epsilon",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(
            fused[0].id, "doc_substantive",
            "1-word stub must lose to substantive multi-term note"
        );
    }

    #[test]
    fn test_extract_exact_id_candidates_and_matches_doc_identity() {
        let cands = extract_exact_id_candidates(
            "check [[doc_001#sec|Alias]] and item_1234 doc-48219034 notes brain",
        );
        assert!(cands.iter().any(|c| c == "doc_001"));
        assert!(cands.iter().any(|c| c == "item_1234"));
        assert!(cands.iter().any(|c| c == "doc-48219034"));
        assert!(
            !cands.iter().any(|c| c == "notes"),
            "plain word must not be extracted as sub-token ID"
        );
        assert!(
            !cands.iter().any(|c| c == "brain"),
            "plain word must not be extracted as sub-token ID"
        );

        let single = extract_exact_id_candidates("wf-example");
        assert_eq!(single, vec!["wf-example"]);

        assert!(matches_doc_identity(
            "spec-alias",
            "doc_001",
            Some("doc_001_guide"),
            &["spec-alias".to_string()],
        ));
        assert!(matches_doc_identity(
            "doc_001_guide",
            "doc_001",
            Some("doc_001_guide"),
            &[],
        ));
        assert!(!matches_doc_identity(
            "other",
            "doc_001",
            Some("doc_001_guide"),
            &[]
        ));
    }

    #[test]
    fn test_single_soft_knee_ceiling_not_double_compressed() {
        let config = RankingConfig::default();
        let vec_res = vec![make_result(
            "doc_high",
            "Unrelated Title",
            0.90,
            Some("ready"),
        )];
        let fused = fuse_tm2c2(vec_res, vec![], "prose query", &config, None, &(), None, 10);
        // Single surviving candidate: s_fused = 1.0, m_status("ready") = 1.05, soft_knee_ceiling(1.05)
        let expected = crate::salience::soft_knee_ceiling(1.05) as f32;
        let double_compressed = crate::salience::soft_knee_ceiling(expected as f64) as f32;
        assert!(
            (fused[0].score - expected).abs() < 1e-5,
            "score {} must match single soft_knee_ceiling(1.05) = {} (double would be {})",
            fused[0].score,
            expected,
            double_compressed
        );
        assert!((fused[0].score - double_compressed).abs() > 1e-3);
    }

    #[test]
    fn test_include_done_neutralizes_done_status_discount() {
        assert_eq!(compute_m_status_for_query(Some("done"), false), 0.60);
        assert_eq!(compute_m_status_for_query(Some("done"), true), 1.00);
        assert_eq!(compute_m_status_for_query(Some("completed"), true), 1.00);
        assert_eq!(compute_m_status_for_query(Some("cancelled"), true), 0.30);

        let vec_res = vec![
            make_result("doc_inbox", "Common Topic", 0.85, Some("inbox")),
            make_result("doc_done", "Common Topic", 0.85, Some("done")),
        ];

        let cfg_default = RankingConfig::default();
        let res_default = fuse_tm2c2(
            vec_res.clone(),
            vec![],
            "search query",
            &cfg_default,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(res_default[0].id, "doc_inbox");
        assert!(res_default[0].score > res_default[1].score);

        let cfg_done = RankingConfig {
            include_done: true,
            ..Default::default()
        };
        let res_done = fuse_tm2c2(
            vec_res,
            vec![],
            "search query",
            &cfg_done,
            None,
            &(),
            None,
            10,
        );
        assert!((res_done[0].score - res_done[1].score).abs() < 1e-6);
        // Deterministic tie-breaking puts doc_done before doc_inbox
        assert_eq!(res_done[0].id, "doc_done");
    }

    #[test]
    fn test_required_dense_silent_lex_terms_coverage() {
        let expected = [
            (0, 0),
            (1, 1),
            (2, 2),
            (3, 3),
            (4, 3),
            (5, 4),
            (6, 5),
            (7, 6),
            (8, 6),
        ];
        for (q, req) in expected {
            assert_eq!(
                required_dense_silent_lex_terms(q),
                req,
                "required_dense_silent_lex_terms({q})"
            );
        }
    }

    #[test]
    fn test_single_term_damping_above_floor_and_pure_semantic_hydrate_floor() {
        let config = RankingConfig::default();

        // When dense is above floor, single-term lexical damping still penalizes 1-term hits.
        let dense_ok = vec![
            make_result("doc_multi", "Multi Term", 0.72, None),
            make_result("doc_single", "Single Term", 0.72, None),
        ];
        let mut lex_multi = make_result("doc_multi", "Multi Term", 10.0, None);
        lex_multi.matched_terms = 3;
        let mut lex_single = make_result("doc_single", "Single Term", 10.0, None);
        lex_single.matched_terms = 1;
        let fused = fuse_tm2c2(
            dense_ok,
            vec![lex_multi, lex_single],
            "model selection policy architecture",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(fused[0].id, "doc_multi");
        assert!(
            fused[1].score < fused[0].score,
            "single-term match ({}) must rank below multi-term ({}) when dense is above floor",
            fused[1].score,
            fused[0].score
        );

        // Pure-semantic cosine in 0.68..=0.72 clears DEFAULT_FUSED_HYDRATE_FLOOR (0.28).
        for raw_cos in [0.68f32, 0.70, 0.72] {
            let pure_sem = fuse_tm2c2(
                vec![make_result("doc_sem", "Semantic Paraphrase", raw_cos, None)],
                vec![],
                "pure semantic paraphrase query",
                &config,
                None,
                &(),
                None,
                5,
            );
            assert_eq!(pure_sem.len(), 1);
            assert!(
                pure_sem[0].score >= DEFAULT_FUSED_HYDRATE_FLOOR,
                "pure-semantic cosine {raw_cos} scored {} (< hydrate floor {DEFAULT_FUSED_HYDRATE_FLOOR})",
                pure_sem[0].score
            );
        }
    }

    #[test]
    fn test_silence_floor_recalibrated_055_and_multiterm_lex_gate() {
        let config = RankingConfig::default();

        // 1. Sub-0.55 dense (0.54) with no lex returns empty
        let sub_floor = fuse_tm2c2(
            vec![make_result("doc_noise", "Noise", 0.54, None)],
            vec![],
            "arbitrary query",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert!(
            sub_floor.is_empty(),
            "max_dense 0.54 < 0.55 with no lex must return empty"
        );

        // 2. 5-word no-answer query hitting only 1 or 2 incidental BM25 terms is silenced (needs ceil(0.75 * 5) = 4)
        for matched in [1usize, 2usize, 3usize] {
            let mut partial_lex = make_result("doc_incidental", "Quantum overview", 8.0, None);
            partial_lex.matched_terms = matched;
            let suppressed = fuse_tm2c2(
                vec![make_result("doc_dense_noise", "Unrelated", 0.42, None)],
                vec![partial_lex],
                "quantum entanglement vacuum polarization lattice",
                &config,
                None,
                &(),
                None,
                10,
            );
            assert!(
                suppressed.is_empty(),
                "5-word query with dense < 0.55 and only {matched} matched BM25 terms must be silenced"
            );
        }

        // 3. 2-word query: 1 matched term is silenced (< 2), 2 matched terms survive
        let mut two_q_one = make_result("doc_two_q_one", "Chocolate Table", 8.0, None);
        two_q_one.matched_terms = 1;
        assert!(
            fuse_tm2c2(
                vec![make_result("doc_dense_noise", "Unrelated", 0.42, None)],
                vec![two_q_one],
                "cake recipe",
                &config,
                None,
                &(),
                None,
                10,
            )
            .is_empty(),
            "2-word query with dense < 0.55 and 1 matched term must be silenced"
        );
        let mut two_q_two = make_result("doc_two_q_two", "Cake Recipe", 8.0, None);
        two_q_two.matched_terms = 2;
        assert_eq!(
            fuse_tm2c2(
                vec![make_result("doc_dense_noise", "Unrelated", 0.42, None)],
                vec![two_q_two],
                "cake recipe",
                &config,
                None,
                &(),
                None,
                10,
            )[0]
            .id,
            "doc_two_q_two"
        );

        // 4. 3-word query: 2 matched terms is silenced (< 3), 3 matched terms survive
        let mut three_q_two = make_result("doc_three_q_two", "Chocolate Baking", 8.0, None);
        three_q_two.matched_terms = 2;
        assert!(
            fuse_tm2c2(
                vec![make_result("doc_dense_noise", "Unrelated", 0.42, None)],
                vec![three_q_two],
                "chocolate cake recipe",
                &config,
                None,
                &(),
                None,
                10,
            )
            .is_empty(),
            "3-word query with dense < 0.55 and 2 matched terms must be silenced"
        );
        let mut three_q_three =
            make_result("doc_three_q_three", "Chocolate Cake Recipe", 8.0, None);
        three_q_three.matched_terms = 3;
        assert_eq!(
            fuse_tm2c2(
                vec![make_result("doc_dense_noise", "Unrelated", 0.42, None)],
                vec![three_q_three],
                "chocolate cake recipe",
                &config,
                None,
                &(),
                None,
                10,
            )[0]
            .id,
            "doc_three_q_three"
        );

        // 5. 5-word query hitting >= 4 BM25 terms survives; sub-floor dense noise and
        // sub-threshold lexical hits are zeroed and cannot skew max_lex_non_exact
        let query_5 = "quantum entanglement vacuum polarization lattice";
        let mut four_term_lex = make_result("doc_real_lex", "Quantum Lattice", 8.0, None);
        four_term_lex.matched_terms = 4;
        let mut two_term_rider = make_result("doc_partial_rider", "Big Table", 20.0, None);
        two_term_rider.matched_terms = 2;
        let surviving = fuse_tm2c2(
            vec![make_result("doc_dense_noise", "Unrelated", 0.42, None)],
            vec![two_term_rider, four_term_lex],
            query_5,
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(surviving[0].id, "doc_real_lex");
        // Since doc_partial_rider is excluded from max_lex_non_exact, doc_real_lex normalises
        // to s_norm_lex = 1.0 -> (1 - ALPHA_PROSE) * 1.0 * (1 + title_match_boost) = 0.35 * 1.10 = 0.385.
        let expected_score =
            (1.0 - ALPHA_PROSE) * (1.0 + title_match_boost(query_5, "Quantum Lattice"));
        assert!(
            (surviving[0].score - expected_score).abs() < 1e-4,
            "qualifying dense-silent hit should not be skewed by sub-threshold rider: expected {expected_score}, got {}",
            surviving[0].score
        );
        let rider_hit = surviving
            .iter()
            .find(|r| r.id == "doc_partial_rider")
            .unwrap();
        assert_eq!(
            rider_hit.score, 0.0,
            "sub-threshold lexical rider must be zeroed when dense is below floor"
        );
        let noise_hit = surviving
            .iter()
            .find(|r| r.id == "doc_dense_noise")
            .unwrap();
        assert_eq!(
            noise_hit.score, 0.0,
            "sub-floor dense noise must have s_norm_dense = 0.0"
        );

        // 6. Exact-ID bypasses silence floor even when max_dense < 0.55 and max_lex == 0
        let exact = fuse_tm2c2(
            vec![make_result("doc_001", "Unrelated Title", 0.10, None)],
            vec![],
            "doc_001",
            &config,
            None,
            &(),
            None,
            10,
        );
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].id, "doc_001");
        assert_eq!(exact[0].score, 1.0);
    }

    #[test]
    fn test_temporal_hook_receives_graph_node_fallbacks() {
        struct FallbackLookup;
        impl GraphStructuralLookup for FallbackLookup {
            fn canonical_id(&self, id: &str) -> Option<String> {
                if id == "alias_hit" {
                    Some("canonical_doc".to_string())
                } else {
                    None
                }
            }
            fn node_type(&self, id: &str) -> Option<&str> {
                if id == "alias_hit" {
                    Some("note")
                } else {
                    None
                }
            }
            fn modified(&self, id: &str) -> Option<&str> {
                if id == "alias_hit" {
                    Some("2026-01-15")
                } else {
                    None
                }
            }
        }

        let config = RankingConfig::default();
        let mut r_fallback = make_result("alias_hit", "Fallback Hit", 0.85, None);
        r_fallback.doc_type = None;
        r_fallback.modified = None;
        let r_plain = make_result("plain_doc", "Plain Doc", 0.85, None);

        let hook: TemporalAccessHook = Arc::new(|r| {
            if r.id == "canonical_doc"
                && r.doc_type.as_deref() == Some("note")
                && r.modified.as_deref() == Some("2026-01-15")
            {
                1.20
            } else {
                1.0
            }
        });

        let fused = fuse_tm2c2(
            vec![r_fallback, r_plain],
            vec![],
            "search query",
            &config,
            None,
            &FallbackLookup,
            Some(&hook),
            10,
        );
        assert_eq!(fused[0].id, "alias_hit");
        assert!(fused[0].score > fused[1].score);
    }

    #[test]
    fn test_collapse_repetitive_series_caps_unfiltered_and_preserves_exact_and_explicit() {
        let make_typed = |id: &str, doc_type: &str, score: f32| {
            let mut r = make_result(id, id, score, None);
            r.doc_type = Some(doc_type.to_string());
            r
        };

        let items = vec![
            make_typed("daily_1", "daily", 0.95),
            make_typed("daily_2", "daily", 0.94),
            make_typed("daily_3", "daily", 0.93),
            make_typed("daily_4", "daily", 0.92),
            make_typed("transcript_1", "transcript", 0.91),
            make_typed("transcript_2", "transcript", 0.90),
            make_typed("transcript_3", "transcript", 0.89),
            make_typed("know_1", "knowledge", 0.85),
            make_typed("task_1", "task", 0.84),
        ];

        // Unfiltered: each series capped to MAX_REPETITIVE_SERIES_SLOTS = 2, relative order preserved
        let collapsed = collapse_repetitive_series(items.clone(), None);
        let ids: Vec<&str> = collapsed.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "daily_1",
                "daily_2",
                "transcript_1",
                "transcript_2",
                "know_1",
                "task_1",
            ]
        );

        // Negation filter (!task) does NOT exempt daily/transcript
        let negated = collapse_repetitive_series(items.clone(), Some("!task"));
        assert_eq!(
            negated
                .iter()
                .filter(|r| r.doc_type.as_deref() == Some("daily"))
                .count(),
            MAX_REPETITIVE_SERIES_SLOTS
        );

        // Explicit type_filter: "daily" disables collapse for daily only
        let daily_explicit = collapse_repetitive_series(items.clone(), Some("DAILY"));
        assert_eq!(
            daily_explicit
                .iter()
                .filter(|r| r.doc_type.as_deref() == Some("daily"))
                .count(),
            4
        );
        assert_eq!(
            daily_explicit
                .iter()
                .filter(|r| r.doc_type.as_deref() == Some("transcript"))
                .count(),
            MAX_REPETITIVE_SERIES_SLOTS
        );

        // Exact-ID 1.000 hits are NEVER dropped even if more than MAX_REPETITIVE_SERIES_SLOTS
        let exact_items = vec![
            make_typed("daily_exact_1", "daily", 1.0),
            make_typed("daily_exact_2", "daily", 1.0),
            make_typed("daily_exact_3", "daily", 1.0),
            make_typed("daily_normal", "daily", 0.80),
            make_typed("know_1", "knowledge", 0.70),
        ];
        let exact_collapsed = collapse_repetitive_series(exact_items, None);
        let exact_ids: Vec<&str> = exact_collapsed.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            exact_ids,
            vec!["daily_exact_1", "daily_exact_2", "daily_exact_3", "know_1"]
        );
    }

    #[test]
    fn test_single_term_damping_on_exact_id_dense_below_floor_path() {
        let config = RankingConfig::default();
        let query = "Explain hydration beacon protocol for done_item_0192";

        let exact = make_result("done_item_0192", "Done Item", 0.20, Some("active"));

        let mut lex_multi = make_result("doc_multi", "Unrelated Alpha", 10.0, Some("inbox"));
        lex_multi.matched_terms = 3;
        lex_multi.matched_lexical_anchor = false;

        let mut lex_single_non_anchor =
            make_result("doc_single", "Unrelated Beta", 10.0, Some("inbox"));
        lex_single_non_anchor.matched_terms = 1;
        lex_single_non_anchor.matched_lexical_anchor = false;

        let mut lex_single_anchor =
            make_result("doc_anchor", "Unrelated Gamma", 10.0, Some("inbox"));
        lex_single_anchor.matched_terms = 1;
        lex_single_anchor.matched_lexical_anchor = true;

        let fused = fuse_tm2c2(
            vec![exact],
            vec![lex_multi, lex_single_non_anchor, lex_single_anchor],
            query,
            &config,
            None,
            &(),
            None,
            10,
        );

        let score_of = |id: &str| fused.iter().find(|r| r.id == id).unwrap().score;
        assert_eq!(score_of("done_item_0192"), 1.0);

        let expected_undamped = 1.0 - ALPHA_PROSE;

        // Per-candidate dense-silent gating zeros non-exact dense-silent partial hits even
        // when an exact-ID match is present in the pool; lexical anchors survive undamped.
        assert_eq!(
            score_of("doc_multi"),
            0.0,
            "dense-silent partial non-anchor hit (3/7) must be gated to 0.0 on exact-ID path"
        );
        assert_eq!(
            score_of("doc_single"),
            0.0,
            "dense-silent single-term non-anchor hit (1/7) must be gated to 0.0 on exact-ID path"
        );
        assert!(
            (score_of("doc_anchor") - expected_undamped).abs() < 1e-4,
            "single-term lexical anchor hit must NOT be damped ({expected_undamped}), got {}",
            score_of("doc_anchor")
        );

        // Dense-above-floor path: partial non-anchor hits are damped linearly by m / Q
        // for >= 50% coverage and quadratically by (m / Q)^2 below 50%, while
        // full-coverage (>= ceil(0.75 * Q)) and anchor hits stay undamped.
        let q4 = "model selection policy architecture";
        let dense_ok = vec![
            make_result("d_full", "Unrelated Full", 0.72, Some("inbox")),
            make_result("d_two", "Unrelated Two", 0.72, Some("inbox")),
            make_result("d_one", "Unrelated One", 0.72, Some("inbox")),
            make_result("d_anchor", "Unrelated Anchor", 0.72, Some("inbox")),
        ];
        let mut l_full = make_result("d_full", "Unrelated Full", 10.0, Some("inbox"));
        l_full.matched_terms = 3;
        let mut l_two = make_result("d_two", "Unrelated Two", 10.0, Some("inbox"));
        l_two.matched_terms = 2;
        let mut l_one = make_result("d_one", "Unrelated One", 10.0, Some("inbox"));
        l_one.matched_terms = 1;
        let mut l_anchor = make_result("d_anchor", "Unrelated Anchor", 10.0, Some("inbox"));
        l_anchor.matched_terms = 1;
        l_anchor.matched_lexical_anchor = true;

        let fused_ok = fuse_tm2c2(
            dense_ok,
            vec![l_full, l_two, l_one, l_anchor],
            q4,
            &config,
            None,
            &(),
            None,
            10,
        );
        let dense_cal = calibrate_dense_score(0.72, config.silence_floor_cosine);
        let ok_score = |id: &str| fused_ok.iter().find(|r| r.id == id).unwrap().score;
        let exp_full = ALPHA_PROSE * dense_cal + (1.0 - ALPHA_PROSE) * 1.0;
        let exp_two = ALPHA_PROSE * dense_cal + (1.0 - ALPHA_PROSE) * 0.5;
        let exp_one = ALPHA_PROSE * dense_cal + (1.0 - ALPHA_PROSE) * (0.25f32 * 0.25);

        assert!((ok_score("d_full") - exp_full).abs() < 1e-4);
        assert!((ok_score("d_anchor") - exp_full).abs() < 1e-4);
        assert!((ok_score("d_two") - exp_two).abs() < 1e-4);
        assert!((ok_score("d_one") - exp_one).abs() < 1e-4);
    }

    #[test]
    fn test_lex_coverage_damping_values() {
        assert_eq!(lex_coverage_damping(0, 0), 1.0);
        assert_eq!(lex_coverage_damping(0, 1), 1.0);
        assert_eq!(lex_coverage_damping(1, 1), 1.0);

        // Q = 2: linear 0.5 damping once dense clears silence floor; dense-silent 1/2 is gated to 0.0.
        assert!((lex_coverage_damping(1, 2) - 0.5).abs() < 1e-6);
        assert_eq!(lex_coverage_damping(2, 2), 1.0);

        // Q >= 2: linear damping for >= 50% coverage, quadratic for < 50%.
        assert!((lex_coverage_damping(1, 3) - (1.0f32 / 9.0)).abs() < 1e-6);
        assert!((lex_coverage_damping(2, 3) - (2.0f32 / 3.0)).abs() < 1e-6);
        assert_eq!(lex_coverage_damping(3, 3), 1.0);

        assert!((lex_coverage_damping(1, 4) - 0.0625).abs() < 1e-6);
        assert!((lex_coverage_damping(2, 4) - 0.5).abs() < 1e-6);
        assert_eq!(lex_coverage_damping(3, 4), 1.0);
        assert_eq!(lex_coverage_damping(4, 4), 1.0);

        assert!((lex_coverage_damping(2, 5) - 0.16).abs() < 1e-6);
        assert!((lex_coverage_damping(3, 5) - 0.6).abs() < 1e-6);
        assert_eq!(lex_coverage_damping(4, 5), 1.0);

        assert!((lex_coverage_damping(1, 6) - (1.0f32 / 36.0)).abs() < 1e-6);
        assert!((lex_coverage_damping(2, 6) - (4.0f32 / 36.0)).abs() < 1e-6);
        assert!((lex_coverage_damping(3, 6) - 0.5).abs() < 1e-6);
        assert!((lex_coverage_damping(4, 6) - (4.0f32 / 6.0)).abs() < 1e-6);
        assert_eq!(lex_coverage_damping(5, 6), 1.0);

        // Monotonicity across Q = 2, 3, 4.
        assert!(lex_coverage_damping(1, 2) < lex_coverage_damping(2, 3));
        assert!((lex_coverage_damping(1, 2) - lex_coverage_damping(2, 4)).abs() < 1e-6);
    }

    #[test]
    fn test_extract_exact_id_candidates_strips_question_and_exclamation() {
        let q1 = extract_exact_id_candidates("What is the status and goal of task_1234abcd?");
        assert!(q1.iter().any(|c| c == "task_1234abcd"), "got {q1:?}");

        let q2 = extract_exact_id_candidates("Check task_1234abcd!");
        assert!(q2.iter().any(|c| c == "task_1234abcd"), "got {q2:?}");

        let q3 = extract_exact_id_candidates("task_1234abcd?");
        assert!(q3.iter().any(|c| c == "task_1234abcd"), "got {q3:?}");

        let q4 = extract_exact_id_candidates("What about 'task_1234abcd'?");
        assert!(q4.iter().any(|c| c == "task_1234abcd"), "got {q4:?}");

        let q5 = extract_exact_id_candidates("What is the status?");
        assert!(
            !q5.iter().any(|c| c == "status"),
            "plain word followed by '?' must not be extracted as ID: {q5:?}"
        );
    }

    #[test]
    fn test_weak_dense_outlier_does_not_rescue_dense_silent_or_partial_offtopic_hits() {
        let config = RankingConfig {
            apply_type_boost: true,
            ..Default::default()
        };
        let query = "Give me a three-way comparison of espresso grinders";

        let mut weak_grinder_d = make_result("doc_grinder", "Workshop Grinder", 0.59, None);
        weak_grinder_d.doc_type = Some("knowledge".to_string());
        let mut weak_grinder_l = make_result("doc_grinder", "Workshop Grinder", 8.0, None);
        weak_grinder_l.doc_type = Some("knowledge".to_string());
        weak_grinder_l.matched_terms = 1;

        let mut weak_comp_d = make_result("doc_comparison", "Model Comparison", 0.56, None);
        weak_comp_d.doc_type = Some("knowledge".to_string());
        let mut weak_comp_l = make_result("doc_comparison", "Model Comparison", 7.5, None);
        weak_comp_l.doc_type = Some("knowledge".to_string());
        weak_comp_l.matched_terms = 2;

        let mut silent_d = make_result("doc_silent", "Off-Topic Table", 0.40, None);
        silent_d.doc_type = Some("knowledge".to_string());
        let mut silent_l = make_result("doc_silent", "Off-Topic Table", 12.0, None);
        silent_l.doc_type = Some("knowledge".to_string());
        silent_l.matched_terms = 4;

        let fused = fuse_tm2c2(
            vec![weak_grinder_d, weak_comp_d, silent_d],
            vec![weak_grinder_l, weak_comp_l, silent_l],
            query,
            &config,
            None,
            &(),
            None,
            10,
        );

        let silent_hit = fused.iter().find(|r| r.id == "doc_silent").unwrap();
        assert_eq!(
            silent_hit.score, 0.0,
            "dense-silent partial hit must not be rescued by a weak dense outlier"
        );
        for hit in &fused {
            assert!(
                hit.score < DEFAULT_FUSED_SEARCH_FLOOR,
                "off-topic hit {} scored {} (>= search floor {DEFAULT_FUSED_SEARCH_FLOOR})",
                hit.id,
                hit.score
            );
            assert!(
                hit.score < DEFAULT_FUSED_HYDRATE_FLOOR,
                "off-topic hit {} scored {} (>= hydrate floor {DEFAULT_FUSED_HYDRATE_FLOOR})",
                hit.id,
                hit.score
            );
        }
    }

    #[test]
    fn test_dense_silent_lexical_anchor_survives_and_excludes_riders() {
        let config = RankingConfig::default();
        let query = "When is the 2026J milestone scheduled?";

        let mut anchor_hit = make_result("cohort_2026j", "Cohort Plan", 8.0, Some("inbox"));
        anchor_hit.matched_terms = 1;
        anchor_hit.matched_lexical_anchor = true;

        let mut rider = make_result("doc_rider", "Big Table", 25.0, Some("inbox"));
        rider.matched_terms = 2;
        rider.matched_lexical_anchor = false;

        let fused = fuse_tm2c2(
            vec![make_result("doc_noise", "Unrelated", 0.35, Some("inbox"))],
            vec![rider, anchor_hit],
            query,
            &config,
            None,
            &(),
            None,
            10,
        );

        let score_of = |id: &str| fused.iter().find(|r| r.id == id).unwrap().score;
        let expected = 1.0 - ALPHA_PROSE;
        assert!(
            (score_of("cohort_2026j") - expected).abs() < 1e-4,
            "lexical anchor must normalise to 1.0 without rider skew or damping ({expected}), got {}",
            score_of("cohort_2026j")
        );
        assert!(
            score_of("cohort_2026j") >= DEFAULT_FUSED_HYDRATE_FLOOR,
            "lexical anchor score {} must clear DEFAULT_FUSED_HYDRATE_FLOOR ({DEFAULT_FUSED_HYDRATE_FLOOR})",
            score_of("cohort_2026j")
        );
        assert_eq!(score_of("doc_rider"), 0.0);
        assert_eq!(score_of("doc_noise"), 0.0);
    }

    #[test]
    fn test_index_type_boost_and_two_term_dense_above_floor_ranking() {
        assert!((type_boost_for(Some("index")) - 0.15).abs() < 1e-6);
        assert_eq!(type_boost_for(Some("moc")), 0.0);
        assert_eq!(type_boost_for(Some("task")), 0.0);

        let config = RankingConfig {
            apply_type_boost: true,
            ..Default::default()
        };
        let query = "atlas architecture";

        // Canonical index router clears dense silence floor and matches 1/2 terms lexically.
        let mut idx_d = make_result("atlas-index", "Atlas Index Guide", 0.62, Some("ready"));
        idx_d.doc_type = Some("index".to_string());
        let mut idx_l = make_result("atlas-index", "Atlas Index Guide", 9.0, Some("ready"));
        idx_l.doc_type = Some("index".to_string());
        idx_l.matched_terms = 1;

        // Dense-silent task matches both literal terms.
        let mut task_l = make_result("atlas-task", "Atlas Task", 10.0, Some("ready"));
        task_l.doc_type = Some("task".to_string());
        task_l.matched_terms = 2;

        // Dense-silent partial hit (1/2) must still be gated to 0.0.
        let mut silent_partial_l =
            make_result("atlas-partial", "Unrelated Atlas Mention", 11.0, Some("ready"));
        silent_partial_l.doc_type = Some("knowledge".to_string());
        silent_partial_l.matched_terms = 1;

        let fused = fuse_tm2c2(
            vec![idx_d],
            vec![idx_l, task_l, silent_partial_l],
            query,
            &config,
            None,
            &(),
            None,
            10,
        );
        let score_of = |id: &str| fused.iter().find(|r| r.id == id).unwrap().score;
        assert!(
            score_of("atlas-index") > score_of("atlas-task"),
            "dense-above-floor index note ({}) must outrank dense-silent task ({})",
            score_of("atlas-index"),
            score_of("atlas-task")
        );
        assert_eq!(
            score_of("atlas-partial"),
            0.0,
            "dense-silent 1/2 hit must remain gated to 0.0"
        );
    }

    #[test]
    fn test_two_term_weak_dense_partial_damping_preserves_precision() {
        let config = RankingConfig {
            apply_type_boost: true,
            include_done: false,
            ..Default::default()
        };

        // 1. Prose Q = 2 (alpha = 0.65): weak-dense (cos = 0.55) 1/2 hit stays below
        // DEFAULT_FUSED_HYDRATE_FLOOR before status prior and below a cos = 0.75 semantic hit.
        let prose_query = "atlas architecture";
        let mut weak_d = make_result("weak-partial", "Unrelated Overview", 0.55, Some("ready"));
        weak_d.doc_type = Some("knowledge".to_string());
        let mut weak_l = make_result("weak-partial", "Unrelated Overview", 10.0, Some("ready"));
        weak_l.doc_type = Some("knowledge".to_string());
        weak_l.matched_terms = 1;
        let mut sem_d = make_result("strong-semantic", "Unrelated Overview", 0.75, Some("ready"));
        sem_d.doc_type = Some("knowledge".to_string());

        let prose_fused = fuse_tm2c2(
            vec![weak_d, sem_d],
            vec![weak_l],
            prose_query,
            &config,
            None,
            &(),
            None,
            10,
        );
        let prose_score = |id: &str| prose_fused.iter().find(|r| r.id == id).unwrap().score;
        let weak_rel_before_status =
            relevance_before_status(prose_score("weak-partial"), Some("ready"), false);
        assert!(
            weak_rel_before_status < DEFAULT_FUSED_HYDRATE_FLOOR,
            "weak-dense Q=2 1/2 prose hit (rel_before_status={weak_rel_before_status}) must stay below hydrate floor ({DEFAULT_FUSED_HYDRATE_FLOOR})"
        );
        assert!(
            prose_score("strong-semantic") > prose_score("weak-partial"),
            "strong semantic hit ({}) must outrank weak-dense 1/2 prose hit ({})",
            prose_score("strong-semantic"),
            prose_score("weak-partial")
        );

        // 2. Identifier-like Q = 2 (alpha = 0.35): weak-dense (cos = 0.55) 1/2 non-anchor hit
        // must remain below a dense-silent lexical anchor hit.
        let id_query = "v2 architecture";
        let mut non_anchor_d = make_result("weak-non-anchor", "General Notes", 0.55, Some("ready"));
        non_anchor_d.doc_type = Some("knowledge".to_string());
        let mut non_anchor_l =
            make_result("weak-non-anchor", "General Notes", 10.0, Some("ready"));
        non_anchor_l.doc_type = Some("knowledge".to_string());
        non_anchor_l.matched_terms = 1;
        non_anchor_l.matched_lexical_anchor = false;

        let mut anchor_d = make_result("anchor-hit", "General Notes", 0.40, Some("ready"));
        anchor_d.doc_type = Some("task".to_string());
        let mut anchor_l = make_result("anchor-hit", "General Notes", 10.0, Some("ready"));
        anchor_l.doc_type = Some("task".to_string());
        anchor_l.matched_terms = 1;
        anchor_l.matched_lexical_anchor = true;

        let id_fused = fuse_tm2c2(
            vec![non_anchor_d, anchor_d],
            vec![non_anchor_l, anchor_l],
            id_query,
            &config,
            None,
            &(),
            None,
            10,
        );
        let id_score = |id: &str| id_fused.iter().find(|r| r.id == id).unwrap().score;
        assert!(
            id_score("anchor-hit") > id_score("weak-non-anchor"),
            "lexical anchor hit ({}) must outrank weak-dense 1/2 non-anchor hit ({})",
            id_score("anchor-hit"),
            id_score("weak-non-anchor")
        );
    }

    #[test]
    fn test_lex_coverage_damping_for_candidate_title_softening() {
        // Without title_matched, delegates identically to lex_coverage_damping at all dense scores.
        for dense in [0.0, 0.20, DENSE_COVERAGE_SOFTEN_FULL, 0.80] {
            for q in 1..=6 {
                for m in 0..=q {
                    assert_eq!(
                        lex_coverage_damping_for_candidate(m, q, dense, false),
                        lex_coverage_damping(m, q),
                        "dense={dense}, m={m}, q={q}"
                    );
                }
            }
        }

        // At or below DENSE_COVERAGE_SOFTEN_START, matches lex_coverage_damping even with title_matched.
        for dense in [0.0, 0.079, DENSE_COVERAGE_SOFTEN_START] {
            for q in 1..=6 {
                for m in 0..=q {
                    assert_eq!(
                        lex_coverage_damping_for_candidate(m, q, dense, true),
                        lex_coverage_damping(m, q),
                        "dense={dense}, m={m}, q={q}"
                    );
                }
            }
        }

        // At midpoint (0.20, weight = 0.5), 2m >= Q ramps linearly halfway from m/Q to 1.0.
        let mid = 0.5 * (DENSE_COVERAGE_SOFTEN_START + DENSE_COVERAGE_SOFTEN_FULL);
        let d_1_2 = lex_coverage_damping_for_candidate(1, 2, mid, true);
        assert!((d_1_2 - 0.75).abs() < 1e-6, "got {d_1_2}");
        assert!(d_1_2 > lex_coverage_damping(1, 2) && d_1_2 < 1.0);

        let d_2_3 = lex_coverage_damping_for_candidate(2, 3, mid, true);
        assert!((d_2_3 - (5.0f32 / 6.0)).abs() < 1e-6, "got {d_2_3}");
        assert!(d_2_3 > d_1_2 && d_2_3 < 1.0, "monotonic: d(1,2) < d(2,3) < 1.0");

        let d_2_4 = lex_coverage_damping_for_candidate(2, 4, mid, true);
        let d_3_6 = lex_coverage_damping_for_candidate(3, 6, mid, true);
        assert!((d_2_4 - d_1_2).abs() < 1e-6);
        assert!((d_3_6 - d_1_2).abs() < 1e-6);

        // At or above DENSE_COVERAGE_SOFTEN_FULL, 2m >= Q reaches 1.0.
        for dense in [DENSE_COVERAGE_SOFTEN_FULL, 0.50, 0.90] {
            assert!((lex_coverage_damping_for_candidate(1, 2, dense, true) - 1.0).abs() < 1e-6);
            assert!((lex_coverage_damping_for_candidate(2, 3, dense, true) - 1.0).abs() < 1e-6);
            assert!((lex_coverage_damping_for_candidate(2, 4, dense, true) - 1.0).abs() < 1e-6);
        }

        // Below 50% coverage, quadratic damping still applies even at high dense score with title match.
        assert!((lex_coverage_damping_for_candidate(1, 3, 0.50, true) - (1.0f32 / 9.0)).abs() < 1e-6);
        assert!((lex_coverage_damping_for_candidate(1, 4, 0.50, true) - 0.0625).abs() < 1e-6);
        assert!((lex_coverage_damping_for_candidate(2, 5, 0.50, true) - 0.16).abs() < 1e-6);
    }

    #[test]
    fn test_title_match_boost_preserves_short_query_length_precision() {
        // Exact match still gets full TITLE_BOOST_WEIGHT = 0.25.
        let exact = title_match_boost("atlas architecture", "Atlas Architecture");
        assert!((exact - TITLE_BOOST_WEIGHT).abs() < 1e-6);

        // 1-word stub on a 5-word query stays heavily penalized (1/5 * 0.25 = 0.05).
        let stub = title_match_boost("alpha beta gamma delta epsilon", "alpha");
        assert!((stub - 0.05).abs() < 1e-6, "got {stub}");

        // On |Q| = 1, verbose 12-word and 20-word titles remain strongly separated from exact 0.25.
        let q1_exact = title_match_boost("atlas", "Atlas");
        let q1_12w = title_match_boost(
            "atlas",
            "Atlas Quarterly Planning Sync Notes Review Action Followup Draft Agenda Summary Template",
        );
        let q1_20w = title_match_boost(
            "atlas",
            "Atlas Alpha Beta Gamma Delta Epsilon Zeta Eta Theta Iota Kappa Lambda Mu Nu Xi Omicron Pi Rho Sigma Tau",
        );
        assert!((q1_exact - TITLE_BOOST_WEIGHT).abs() < 1e-6);
        assert!((q1_12w - (1.0 / 12.0) * TITLE_BOOST_WEIGHT).abs() < 1e-6, "got {q1_12w}");
        assert!((q1_20w - (1.0 / 20.0) * TITLE_BOOST_WEIGHT).abs() < 1e-6, "got {q1_20w}");

        // On |Q| = 2, a 12-word title matching 1 term gets 6x less boost than a 1-word canonical title.
        let concise = title_match_boost("atlas overview", "Atlas");
        let verbose_12w = title_match_boost(
            "atlas overview",
            "Atlas Quarterly Planning Sync Notes Review Action Followup Draft Agenda Summary Template",
        );
        assert!((concise - 0.125).abs() < 1e-6, "got {concise}");
        assert!(
            (verbose_12w - (1.0 / 12.0) * TITLE_BOOST_WEIGHT).abs() < 1e-6,
            "got {verbose_12w}"
        );
        assert!((concise / verbose_12w - 6.0).abs() < 1e-5);
    }

    #[test]
    fn test_two_term_overview_canonical_note_and_index_outrank_dense_silent_records() {
        let config = RankingConfig {
            apply_type_boost: true,
            include_done: false,
            floor: DEFAULT_FUSED_HYDRATE_FLOOR as f64,
            ..Default::default()
        };
        let query = "atlas overview";

        // Canonical note & dedicated 6-word index router clear dense silence floor with
        // moderate semantic support and match 1/2 terms (with title match). Task, consumer
        // note, and generic root index are dense-silent with 2/2 lexical terms and no title match.
        let make_cand =
            |id: &str, title: &str, doc_type: &str, status: &str, score: f32, m: usize| {
                let mut r = make_result(id, title, score, Some(status));
                r.doc_type = Some(doc_type.to_string());
                r.matched_terms = m;
                r
            };

        // Apply 30-day recency decay to knowledge/index notes (tasks do not decay).
        let decay_30d = (0.85 + 0.15 * (-1.0f64).exp()) as f32;
        let temporal_hook: TemporalAccessHook = Arc::new(move |r| {
            if r.doc_type.as_deref() == Some("task") {
                1.0
            } else {
                decay_30d
            }
        });

        let dense = vec![
            make_cand("atlas-note", "Atlas", "knowledge", "ready", 0.60, 0),
            make_cand(
                "atlas-index",
                "Atlas Research Pipeline Infrastructure Map Content",
                "index",
                "ready",
                0.595,
                0,
            ),
            make_cand("study-task", "Conduct benchmark study", "task", "ready", 0.45, 0),
            make_cand("consumer-note", "Downstream Data Plane", "knowledge", "ready", 0.42, 0),
            make_cand("root-index", "Knowledge Map Content", "index", "ready", 0.40, 0),
        ];
        let lex = vec![
            make_cand("atlas-note", "Atlas", "knowledge", "ready", 9.0, 1),
            make_cand(
                "atlas-index",
                "Atlas Research Pipeline Infrastructure Map Content",
                "index",
                "ready",
                8.5,
                1,
            ),
            make_cand("study-task", "Conduct benchmark study", "task", "ready", 10.0, 2),
            make_cand("consumer-note", "Downstream Data Plane", "knowledge", "ready", 9.8, 2),
            make_cand("root-index", "Knowledge Map Content", "index", "ready", 9.5, 2),
        ];

        let fused = fuse_tm2c2(
            dense,
            lex,
            query,
            &config,
            None,
            &(),
            Some(&temporal_hook),
            10,
        );
        let ids: Vec<&str> = fused.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids[..2],
            ["atlas-note", "atlas-index"],
            "canonical note #1 and dedicated index #2 must lead: {ids:?}"
        );

        let score_of = |id: &str| fused.iter().find(|r| r.id == id).unwrap().score;
        let idx_pre_status = relevance_before_status(score_of("atlas-index"), Some("ready"), false);
        assert!(
            idx_pre_status >= DEFAULT_FUSED_HYDRATE_FLOOR,
            "dedicated index router pre-status score ({idx_pre_status}) must clear hydrate floor ({DEFAULT_FUSED_HYDRATE_FLOOR}) even with 30-day decay"
        );
        for silent_id in ["study-task", "consumer-note", "root-index"] {
            assert!(
                score_of("atlas-index") > score_of(silent_id),
                "dedicated index ({}) must outrank dense-silent {silent_id} ({})",
                score_of("atlas-index"),
                score_of(silent_id)
            );
        }
    }

    #[test]
    fn test_pre_status_floor_invariance_matches_search_and_hydrate() {
        let query = "alpha beta gamma delta";
        let boost = 1.15f32;
        let temporal_boost: TemporalAccessHook = Arc::new(move |_| boost);

        // Single-candidate dense cosines placing pre_status >= 0.28 while unboosted post_status
        // falls strictly inside [0.20, 0.28):
        //   - done (0.60):    cos = 0.672 -> pre_status = 0.40, unboosted post = 0.240
        //   - partial (0.85): cos = 0.634 -> pre_status = 0.30, unboosted post = 0.255
        let cos_30 =
            DENSE_CALIBRATION_BASE + 0.30 * (DENSE_CALIBRATION_CEILING - DENSE_CALIBRATION_BASE);
        let run_single = |id: &str, status: &str, cos: f32, floor: f64, hook: &TemporalAccessHook| {
            let cfg = RankingConfig {
                floor,
                include_done: false,
                ..Default::default()
            };
            let out = fuse_tm2c2(
                vec![make_result(id, "Unrelated Title", cos, Some(status))],
                vec![],
                query,
                &cfg,
                None,
                &(),
                Some(hook),
                5,
            );
            out[0].score
        };

        // 1. done (0.60) and partial (0.85) with unboosted post_status in [0.20, 0.28) get
        //    identical boosted scores under floor = 0.20 (search) and floor = 0.28 (hydrate).
        for (id, status, cos, pre_status) in [
            ("done-doc", "done", 0.672f32, 0.40f32),
            ("partial-doc", "partial", cos_30, 0.30f32),
        ] {
            let m_status = compute_m_status(Some(status));
            let unboosted_post = pre_status * m_status;
            assert!(
                (DEFAULT_FUSED_SEARCH_FLOOR..DEFAULT_FUSED_HYDRATE_FLOOR).contains(&unboosted_post),
                "{status}: unboosted post-status ({unboosted_post}) must sit in [0.20, 0.28)"
            );
            let s_search =
                run_single(id, status, cos, DEFAULT_FUSED_SEARCH_FLOOR as f64, &temporal_boost);
            let s_hydrate =
                run_single(id, status, cos, DEFAULT_FUSED_HYDRATE_FLOOR as f64, &temporal_boost);
            assert!(
                (s_search - s_hydrate).abs() < 1e-6,
                "{status}: search ({s_search}) and hydrate ({s_hydrate}) must agree"
            );
            let expected = pre_status * boost * m_status;
            assert!(
                (s_hydrate - expected).abs() < 1e-4,
                "{status}: expected {expected}, got {s_hydrate}"
            );
        }

        // 2. Weak ready (1.05) with pre_status = 0.27 < 0.28 cannot be rescued over floor = 0.28
        //    by active status or recent-read boost (1.20).
        let cos_27 = DENSE_CALIBRATION_BASE + 0.27 * (DENSE_CALIBRATION_CEILING - DENSE_CALIBRATION_BASE);
        let boost_120: TemporalAccessHook = Arc::new(|_| 1.20);
        let ready_weak = run_single(
            "weak-ready",
            "ready",
            cos_27,
            DEFAULT_FUSED_HYDRATE_FLOOR as f64,
            &boost_120,
        );
        let ready_pre_status = relevance_before_status(ready_weak, Some("ready"), false);
        assert!(
            ready_pre_status < DEFAULT_FUSED_HYDRATE_FLOOR,
            "weak ready record must stay strictly below hydrate floor pre-status, got {ready_pre_status}"
        );

        // 3. Weak partial (0.85) with pre_status = 0.26 gets boost at floor = 0.20,
        //    and stays strictly below floor = 0.28 pre-status at floor = 0.28.
        let cos_26 = DENSE_CALIBRATION_BASE + 0.26 * (DENSE_CALIBRATION_CEILING - DENSE_CALIBRATION_BASE);
        let partial_search = run_single(
            "weak-partial",
            "partial",
            cos_26,
            DEFAULT_FUSED_SEARCH_FLOOR as f64,
            &temporal_boost,
        );
        let partial_hydrate = run_single(
            "weak-partial",
            "partial",
            cos_26,
            DEFAULT_FUSED_HYDRATE_FLOOR as f64,
            &temporal_boost,
        );
        assert!(
            relevance_before_status(partial_search, Some("partial"), false) > 0.26,
            "partial above 0.20 floor should keep temporal boost in search"
        );
        assert!(
            relevance_before_status(partial_hydrate, Some("partial"), false)
                < DEFAULT_FUSED_HYDRATE_FLOOR,
            "partial below 0.28 floor must stay below 0.28 pre-status in hydrate"
        );

        // 4. Decaying done note with pre_status = 0.30 >= 0.28 and recency = 0.85 clamps
        //    pre_status_final to 0.28, giving 0.28 * 0.60 = 0.168.
        let decay_85: TemporalAccessHook = Arc::new(|_| 0.85);
        let decaying_done = run_single(
            "decaying-done",
            "done",
            cos_30,
            DEFAULT_FUSED_HYDRATE_FLOOR as f64,
            &decay_85,
        );
        assert!(
            (decaying_done - DEFAULT_FUSED_HYDRATE_FLOOR * 0.60).abs() < 1e-5,
            "expected decaying done score 0.168, got {decaying_done}"
        );
    }

    #[test]
    fn test_one_third_title_match_keeps_quadratic_damping_below_hydrate_floor() {
        let config = RankingConfig {
            apply_type_boost: true,
            include_done: false,
            floor: DEFAULT_FUSED_HYDRATE_FLOOR as f64,
            ..Default::default()
        };
        let query = "cobalt harbor lantern";
        let mut d = make_result("incidental-title", "Cobalt Notes", 0.56, Some("ready"));
        d.doc_type = Some("knowledge".to_string());
        let mut l = make_result("incidental-title", "Cobalt Notes", 10.0, Some("ready"));
        l.doc_type = Some("knowledge".to_string());
        l.matched_terms = 1;

        let out = fuse_tm2c2(vec![d], vec![l], query, &config, None, &(), None, 5);
        let rel = relevance_before_status(out[0].score, Some("ready"), false);
        assert!(
            rel < DEFAULT_FUSED_HYDRATE_FLOOR,
            "1/3 title-matching weak-dense hit (rel={rel}) must stay below hydrate floor ({DEFAULT_FUSED_HYDRATE_FLOOR})"
        );
        assert!(
            (lex_coverage_damping_for_candidate(1, 3, calibrate_dense_score(0.62, 0.55), true)
                - (1.0f32 / 9.0))
                .abs()
                < 1e-6,
            "1/3 coverage must stay quadratic even at cos = 0.62 with title match"
        );
    }

    #[test]
    fn test_weak_dense_half_coverage_title_matches_abstain_and_preserve_id_anchors() {
        let config = RankingConfig {
            apply_type_boost: true,
            include_done: false,
            floor: DEFAULT_FUSED_HYDRATE_FLOOR as f64,
            ..Default::default()
        };

        let title_6w = "Atlas Alpha Beta Gamma Delta Epsilon";
        let title_12w =
            "Atlas Alpha Beta Gamma Delta Epsilon Zeta Eta Theta Iota Kappa Lambda";

        for (query, m, doc_type, title) in [
            ("atlas overview", 1, "task", title_12w),
            ("atlas overview", 1, "knowledge", title_12w),
            ("atlas overview", 1, "knowledge", title_6w),
            ("atlas overview", 1, "index", title_6w),
            ("atlas overview quartz signal", 2, "task", title_6w),
            ("atlas overview quartz signal", 2, "knowledge", title_6w),
            ("atlas overview quartz signal ridge basin", 3, "task", title_6w),
            ("atlas overview quartz signal ridge basin", 3, "knowledge", title_6w),
        ] {
            let mut d = make_result("weak-title", title, 0.55, Some("ready"));
            d.doc_type = Some(doc_type.to_string());
            let mut l = make_result("weak-title", title, 10.0, Some("ready"));
            l.doc_type = Some(doc_type.to_string());
            l.matched_terms = m;
            let mut other = make_result("other-doc", "Unrelated", 0.55, Some("ready"));
            other.doc_type = Some("knowledge".to_string());

            let out = fuse_tm2c2(vec![d, other], vec![l], query, &config, None, &(), None, 5);
            let score = out.iter().find(|r| r.id == "weak-title").unwrap().score;
            let pre_status = relevance_before_status(score, Some("ready"), false);
            assert!(
                pre_status < DEFAULT_FUSED_HYDRATE_FLOOR,
                "weak-dense cos=0.55 {doc_type} ({m} terms on '{query}', title='{title}') pre_status={pre_status} must stay < {DEFAULT_FUSED_HYDRATE_FLOOR}"
            );
        }

        // Identifier-like Q = 2 query (alpha = 0.35): weak-dense cos = 0.59 non-anchor knowledge
        // note matching only the generic word in a 2-word title must stay below a dense-silent
        // exact identifier-anchor task.
        let id_query = "v2 architecture";
        let mut non_anchor_d =
            make_result("generic-note", "System Architecture", 0.59, Some("ready"));
        non_anchor_d.doc_type = Some("knowledge".to_string());
        let mut non_anchor_l =
            make_result("generic-note", "System Architecture", 10.0, Some("ready"));
        non_anchor_l.doc_type = Some("knowledge".to_string());
        non_anchor_l.matched_terms = 1;

        let mut anchor_d = make_result("anchor-task", "Release Task", 0.40, Some("ready"));
        anchor_d.doc_type = Some("task".to_string());
        let mut anchor_l = make_result("anchor-task", "Release Task", 10.0, Some("ready"));
        anchor_l.doc_type = Some("task".to_string());
        anchor_l.matched_terms = 1;
        anchor_l.matched_lexical_anchor = true;

        let id_out = fuse_tm2c2(
            vec![non_anchor_d, anchor_d],
            vec![non_anchor_l, anchor_l],
            id_query,
            &config,
            None,
            &(),
            None,
            5,
        );
        let id_score = |id: &str| id_out.iter().find(|r| r.id == id).unwrap().score;
        assert!(
            id_score("anchor-task") > id_score("generic-note"),
            "identifier anchor task ({}) must outrank cos=0.59 non-anchor generic-title note ({})",
            id_score("anchor-task"),
            id_score("generic-note")
        );
    }

    #[test]
    fn test_dense_silent_prose_recall_and_pool_monotonicity() {
        let config = RankingConfig {
            apply_type_boost: true,
            include_done: false,
            floor: DEFAULT_FUSED_HYDRATE_FLOOR as f64,
            ..Default::default()
        };
        let query = "cobalt harbor lantern beacon";

        let make_cand = |id: &str, doc_type: &str, lex_score: f32, m: usize| {
            let mut r = make_result(id, "Unrelated Title", lex_score, Some("ready"));
            r.doc_type = Some(doc_type.to_string());
            r.matched_terms = m;
            r
        };

        // 1. Dense-silent 4/4 task keeps identical score >= hydrate floor whether or not an
        //    unrelated cos = 0.55 document enters the candidate pool.
        let lex_pool = vec![
            make_cand("task-top", "task", 10.0, 4),
            make_cand("task-second", "task", 8.0, 4),
            make_cand("note-second", "knowledge", 9.0, 4),
        ];
        let without_dense = fuse_tm2c2(vec![], lex_pool.clone(), query, &config, None, &(), None, 10);
        let with_noise_dense = fuse_tm2c2(
            vec![make_result("unrelated-noise", "Other", 0.55, Some("ready"))],
            lex_pool,
            query,
            &config,
            None,
            &(),
            None,
            10,
        );

        let score_of = |res: &[SearchResult], id: &str| res.iter().find(|r| r.id == id).unwrap().score;
        for id in ["task-top", "task-second", "note-second"] {
            let s_without = score_of(&without_dense, id);
            let s_with = score_of(&with_noise_dense, id);
            assert!(
                (s_without - s_with).abs() < 1e-6,
                "{id}: unrelated cos=0.55 doc must not shift dense-silent score ({s_without} vs {s_with})"
            );
        }

        let top_pre = relevance_before_status(score_of(&with_noise_dense, "task-top"), Some("ready"), false);
        let second_task_pre =
            relevance_before_status(score_of(&with_noise_dense, "task-second"), Some("ready"), false);
        let second_note_pre =
            relevance_before_status(score_of(&with_noise_dense, "note-second"), Some("ready"), false);

        assert!(top_pre >= DEFAULT_FUSED_HYDRATE_FLOOR, "task-top pre={top_pre}");
        assert!(
            second_task_pre >= DEFAULT_FUSED_HYDRATE_FLOOR,
            "task-second (0.80x BM25) pre={second_task_pre} must clear both search ({DEFAULT_FUSED_SEARCH_FLOOR}) and hydrate ({DEFAULT_FUSED_HYDRATE_FLOOR}) floors"
        );
        assert!(
            second_note_pre >= DEFAULT_FUSED_HYDRATE_FLOOR,
            "note-second (0.90x BM25) pre={second_note_pre}"
        );
    }

    #[test]
    fn test_reranker_pre_rerank_tiebreak_preserves_bm25_order_over_alphabetical_id() {
        let reranker = crate::rerank::CrossEncoderReranker::new_with_scorer(|_q, doc| {
            if doc.contains("Atlas Core") {
                3.5
            } else if doc.contains("Atlas Research Map") {
                1.0
            } else {
                -5.0
            }
        })
        .with_top_n(10);

        let config = RankingConfig {
            apply_type_boost: true,
            include_done: false,
            rerank_top_n: 10,
            floor: crate::rerank::DEFAULT_TAU_S as f64,
            ..Default::default()
        };

        let mut vec_res = vec![{
            let mut r = make_result("atlas-core", "Atlas Core", 0.72, Some("ready"));
            r.doc_type = Some("knowledge".to_string());
            r
        }];
        let mut bm25_res = vec![
            {
                let mut r = make_result("atlas-core", "Atlas Core", 12.0, Some("ready"));
                r.doc_type = Some("knowledge".to_string());
                r.matched_terms = 1;
                r
            },
            {
                let mut r = make_result("zeta-atlas-map", "Atlas Research Map", 11.0, Some("ready"));
                r.doc_type = Some("index".to_string());
                r.matched_terms = 1;
                r
            },
        ];
        // Dense-silent zero-fused noise whose IDs sort alphabetically before "zeta-atlas-map"
        for i in 0..25 {
            let id = format!("aaa-noise-{i:02}");
            let mut d = make_result(&id, "Quarterly Summary", 0.40, Some("ready"));
            d.doc_type = Some("task".to_string());
            vec_res.push(d);
            let mut l = make_result(&id, "Quarterly Summary", 1.5, Some("ready"));
            l.doc_type = Some("task".to_string());
            l.matched_terms = 1;
            bm25_res.push(l);
        }

        let out = try_fuse_tm2c2_with_exact_outcome(
            vec_res,
            bm25_res,
            vec![],
            "atlas summary",
            &config,
            Some(&reranker),
            &(),
            None,
            10,
        )
        .unwrap();

        let ids: Vec<&str> = out.results.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids[..2],
            ["atlas-core", "zeta-atlas-map"],
            "high-BM25 dense-silent index map must enter top-N rerank pool ahead of alphabetical noise, got {ids:?}"
        );
        let map_pre = relevance_before_status(out.results[1].score, Some("ready"), false);
        assert!(
            map_pre >= crate::rerank::DEFAULT_TAU_S,
            "reranked index map must clear hydrate tau_s, got {map_pre}"
        );
    }

    #[test]
    fn test_reranker_tail_beyond_top_n_cannot_leapfrog_or_clear_floor() {
        // Cross-encoder rejects all top-4 candidates (off-topic); un-reranked tail candidates
        // 4..10 must not leapfrog them or clear reranked floors on stale fused scores, while
        // preserving their relative fused order and still pinning an exact-ID tail match.
        let reranker = crate::rerank::CrossEncoderReranker::new_with_scorer(|_q, _doc| -5.0)
            .with_top_n(4);

        let config = RankingConfig {
            apply_type_boost: true,
            include_done: false,
            rerank_top_n: 4,
            floor: DEFAULT_RERANK_SEARCH_FLOOR as f64,
            ..Default::default()
        };

        let mut vec_res = Vec::new();
        for i in 0..8 {
            let mut r = make_result(
                &format!("doc-{i:02}"),
                "General Hub Note",
                0.80 - i as f32 * 0.02,
                Some("ready"),
            );
            r.doc_type = Some("knowledge".to_string());
            vec_res.push(r);
        }
        let mut exact_tail = make_result("exact_tail_id", "Exact Tail", 0.56, Some("ready"));
        exact_tail.doc_type = Some("knowledge".to_string());
        vec_res.push(exact_tail);

        let out = try_fuse_tm2c2_with_exact_outcome(
            vec_res,
            vec![],
            vec![],
            "exact_tail_id quartz",
            &config,
            Some(&reranker),
            &(),
            None,
            20,
        )
        .unwrap();

        assert_eq!(out.results[0].id, "exact_tail_id");
        assert!(
            (out.results[0].score - EXACT_ID_HYBRID_BOOST).abs() < 1e-6,
            "exact-ID match beyond top_n must still pin to 1.000, got {}",
            out.results[0].score
        );

        // Reranked prefix (doc-00..03) sits ahead of un-reranked tail (doc-04..07)
        let reranked_ids: Vec<&str> = out.results[1..5].iter().map(|r| r.id.as_str()).collect();
        let tail_ids: Vec<&str> = out.results[5..9].iter().map(|r| r.id.as_str()).collect();
        assert_eq!(reranked_ids, ["doc-00", "doc-01", "doc-02", "doc-03"]);
        assert_eq!(
            tail_ids,
            ["doc-04", "doc-05", "doc-06", "doc-07"],
            "un-reranked tail must keep relative fused order after reranked prefix"
        );
        for r in &out.results[1..5] {
            assert!(
                r.score < DEFAULT_RERANK_SEARCH_FLOOR,
                "rejected reranked hit {} must stay below floor, got {}",
                r.id,
                r.score
            );
        }
        for r in &out.results[5..9] {
            assert_eq!(
                r.score, 0.0,
                "un-reranked tail candidate {} must have score 0.0, got {}",
                r.id, r.score
            );
        }
    }

    #[test]
    fn test_reranker_zero_top_n_leaves_fused_scores_intact() {
        let reranker = crate::rerank::CrossEncoderReranker::new_with_scorer(|_q, _doc| -10.0);
        let config = RankingConfig {
            apply_type_boost: true,
            rerank_top_n: 0,
            ..Default::default()
        };
        let mut d = make_result("doc-a", "Atlas Architecture", 0.78, Some("ready"));
        d.doc_type = Some("knowledge".to_string());
        let out = try_fuse_tm2c2_with_exact_outcome(
            vec![d],
            vec![],
            vec![],
            "atlas architecture",
            &config,
            Some(&reranker),
            &(),
            None,
            5,
        )
        .unwrap();
        assert_eq!(out.results.len(), 1);
        assert!(
            out.results[0].score > 0.5,
            "rerank_top_n=0 must not invoke reranker or zero fused scores, got {}",
            out.results[0].score
        );
    }
}
