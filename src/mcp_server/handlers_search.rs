use rmcp::model::*;
use rmcp::ErrorData as McpError;
use serde_json::Value as JsonValue;
use std::borrow::Cow;
use std::collections::HashSet;
use std::path::PathBuf;

use super::{PkbSearchServer, MAX_RESULTS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TierMask {
    pub(super) knowledge: bool,
    pub(super) log: bool,
    pub(super) archive: bool,
}

impl TierMask {
    pub(super) fn contains(&self, tier: crate::graph::CorpusTier) -> bool {
        match tier {
            crate::graph::CorpusTier::Knowledge => self.knowledge,
            crate::graph::CorpusTier::Log => self.log,
            crate::graph::CorpusTier::Archive => self.archive,
        }
    }
}

pub(super) fn parse_search_tier_mask(
    args: &JsonValue,
    doc_type: Option<&str>,
) -> Result<TierMask, McpError> {
    if let Some(raw) = args.get("tiers").filter(|v| !v.is_null()) {
        let mut mask = TierMask {
            knowledge: false,
            log: false,
            archive: false,
        };
        let mut tokens: Vec<String> = Vec::new();
        if let Some(arr) = raw.as_array() {
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(
                            "Invalid 'tiers' element: expected string (knowledge|log|archive|all)",
                        ),
                        data: None,
                    });
                };
                for part in s.split(',') {
                    let t = part.trim().to_ascii_lowercase();
                    if !t.is_empty() {
                        tokens.push(t);
                    }
                }
            }
        } else if let Some(s) = raw.as_str() {
            for part in s.split(',') {
                let t = part.trim().to_ascii_lowercase();
                if !t.is_empty() {
                    tokens.push(t);
                }
            }
        } else {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Invalid 'tiers' parameter: expected array of strings or comma-separated string",
                ),
                data: None,
            });
        }

        if tokens.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Invalid 'tiers' parameter: must specify at least one tier (knowledge|log|archive|all)",
                ),
                data: None,
            });
        }

        for token in tokens {
            match token.as_str() {
                "knowledge" => mask.knowledge = true,
                "log" => mask.log = true,
                "archive" => mask.archive = true,
                "all" => {
                    mask.knowledge = true;
                    mask.log = true;
                    mask.archive = true;
                }
                other => {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Invalid tier '{other}'. Valid values: knowledge, log, archive, all"
                        )),
                        data: None,
                    });
                }
            }
        }
        return Ok(mask);
    }

    let mut mask = TierMask {
        knowledge: true,
        log: false,
        archive: false,
    };
    if let Some(dt) = doc_type {
        for raw_tok in dt.split(',') {
            let tok = raw_tok.trim();
            if tok.is_empty() || tok.starts_with('!') {
                continue;
            }
            let exact = tok.strip_prefix('=').unwrap_or(tok).trim();
            if crate::graph::derive_tier(Some(exact), None) == crate::graph::CorpusTier::Log {
                mask.log = true;
            }
        }
    }
    Ok(mask)
}

impl PkbSearchServer {
    pub(crate) fn handle_task_search(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: query"),
                data: None,
            })?;

        let limit =
            (args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize).min(MAX_RESULTS);
        let include_subtasks = args
            .get("include_subtasks")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        // By default `task_search` hides done/cancelled tasks — when the user
        // is searching for work to do, completed work is noise. Set
        // `include_done=true` (or `include_closed=true`) to opt back in.
        let include_done = args
            .get("include_done")
            .and_then(|v| v.as_bool())
            .or_else(|| args.get("include_closed").and_then(|v| v.as_bool()))
            .unwrap_or(false);

        // Optional `type` filter: either a single type ("epic") or a comma-
        // separated list ("epic,feature"). When set, only matching types are
        // returned. Recognised actionable types: project, epic, task, learn.
        let type_filter: Option<HashSet<String>> =
            args.get("type").and_then(|v| v.as_str()).map(|s| {
                s.split(',')
                    .map(|t| t.trim().to_ascii_lowercase())
                    .filter(|t| !t.is_empty())
                    .collect()
            });

        let _date_filter = crate::date_filter::DateFilter::from_args(args)?;

        if self.embedder.is_available()
            && self.reranker.is_enabled()
            && !self.reranker.is_model_loaded()
        {
            return Err(McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from("reranker_unavailable"),
                data: None,
            });
        }

        let query_embedding = self.embedder.encode_query(query).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("embedder_unavailable: {e}")),
            data: None,
        })?;

        let graph = self.graph.read();
        let store = self.acquire_store_read();
        // When a type filter is present (or done tasks are excluded) fetch
        // more candidates so we still fill the limit after filtering.
        let since = args.get("since").and_then(|v| v.as_str());
        let before = args.get("before").and_then(|v| v.as_str());

        let fetch_limit = (crate::ranking::POOL_SIZE_DENSE + crate::ranking::POOL_SIZE_LEX).max(
            if type_filter.is_some() || !include_done {
                limit * 10
            } else {
                limit * 5
            },
        );
        let ranking_config = crate::ranking::RankingConfig {
            include_done,
            apply_type_boost: false,
            ..Default::default()
        };
        let results = store
            .try_search_hybrid_with_config(
                query,
                &query_embedding,
                fetch_limit,
                &self.pkb_root,
                since,
                before,
                None,
                Some(&self.reranker),
                None,
                &*graph,
                None,
                &ranking_config,
            )
            .map_err(|e| McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(e.to_string()),
                data: None,
            })?;

        let mut candidates: Vec<(&crate::vectordb::SearchResult, f32)> = Vec::new();

        for r in &results {
            // Withhold unresolvable / orphaned index entries
            if !r.path.is_file() {
                continue;
            }
            let node = match graph.get_node(&r.id).or_else(|| graph.resolve(&r.id)) {
                Some(n) => n,
                None => continue,
            };

            let effective_type = node.node_type.as_deref().or(r.doc_type.as_deref());

            let is_target = effective_type == Some("target")
                || r.doc_type
                    .as_deref()
                    .map(|t| {
                        t.eq_ignore_ascii_case("target")
                            || t.eq_ignore_ascii_case("goal")
                            || t.eq_ignore_ascii_case("capability")
                    })
                    .unwrap_or(false);
            let explicit_target = is_target
                && type_filter
                    .as_ref()
                    .map(|f| {
                        f.iter().any(|t| {
                            t.eq_ignore_ascii_case("target") || t.eq_ignore_ascii_case("goal")
                        })
                    })
                    .unwrap_or(false);

            let is_task = effective_type
                .map(|t| crate::graph_store::ACTIONABLE_TYPES.contains(&t))
                .unwrap_or(false)
                || explicit_target;

            if !is_task {
                continue;
            }
            let is_subtask = effective_type
                .map(|t| t.eq_ignore_ascii_case("subtask"))
                .unwrap_or(false)
                || node
                    .raw_node_type
                    .as_deref()
                    .map(|t| t.eq_ignore_ascii_case("subtask"))
                    .unwrap_or(false)
                || r.doc_type
                    .as_deref()
                    .map(|t| t.eq_ignore_ascii_case("subtask"))
                    .unwrap_or(false);
            let subtask_allowed = include_subtasks
                || type_filter
                    .as_ref()
                    .map(|f| f.contains("subtask"))
                    .unwrap_or(false);
            if is_subtask && !subtask_allowed {
                continue;
            }
            if let Some(ref filter) = type_filter {
                let matches = filter.iter().any(|f| {
                    effective_type
                        .map(|t| t.eq_ignore_ascii_case(f))
                        .unwrap_or(false)
                        || r.doc_type
                            .as_deref()
                            .map(|t| t.eq_ignore_ascii_case(f))
                            .unwrap_or(false)
                        || node
                            .raw_node_type
                            .as_deref()
                            .map(|t| t.eq_ignore_ascii_case(f))
                            .unwrap_or(false)
                });
                if !matches {
                    continue;
                }
            }

            // Closed-status filter (default on): hide done/cancelled unless the
            // caller explicitly asked for them via include_done.
            if !include_done {
                if let Some(status) = node.status.as_deref() {
                    let s = status.to_ascii_lowercase();
                    if s == "done" || s == "cancelled" || s == "canceled" || s == "failed" {
                        continue;
                    }
                }
            }

            candidates.push((r, r.score));
        }

        candidates.sort_by(|a, b| {
            ordered_float::OrderedFloat(b.1)
                .cmp(&ordered_float::OrderedFloat(a.1))
                .then_with(|| a.0.id.cmp(&b.0.id))
                .then_with(|| a.0.chunk_id.cmp(&b.0.chunk_id))
        });

        let mut output = String::new();
        let mut count = 0;

        for (r, score) in candidates.into_iter().take(limit) {
            count += 1;
            output.push_str(&format!(
                "### {}. {} (score: {:.3})\n",
                count, r.title, score
            ));

            // Direct ID lookup in the graph
            if let Some(node) = graph.get_node(&r.id) {
                let id = node.task_id.as_deref().unwrap_or(&node.id);
                output.push_str(&format!("**ID:** `{id}`\n"));
                if let Some(ref s) = node.status {
                    output.push_str(&format!("**Status:** {s}\n"));
                }
                if let Some(p) = node.intent {
                    output.push_str(&format!("**Intent:** {p}\n"));
                }
                if !node.blocks.is_empty() {
                    output.push_str(&format!("**Blocks:** {}\n", node.blocks.join(", ")));
                }
                if !node.depends_on.is_empty() {
                    output.push_str(&format!("**Depends on:** {}\n", node.depends_on.join(", ")));
                }
                if let Some(ref flow) = node.flow {
                    let g = flow.gain.unwrap_or(0.0);
                    let l = flow.loss_averted.unwrap_or(0.0);
                    if g > 0.0 || l > 0.0 {
                        output
                            .push_str(&format!("**Flow:** gain={:.2} loss_averted={:.2}\n", g, l));
                    }
                }
            } else if let Some(node) = graph.resolve(&r.id) {
                let id = node.task_id.as_deref().unwrap_or(&node.id);
                output.push_str(&format!("**ID:** `{id}`\n"));
                if let Some(ref s) = node.status {
                    output.push_str(&format!("**Status:** {s}\n"));
                }
            } else {
                output.push_str(&format!("**ID:** `{}`\n", r.id));
            }
            output.push('\n');
        }

        if count == 0 {
            let zero = serde_json::json!({
                "total": 0,
                "showing": 0,
                "items": [],
                "tasks": [],
            });
            return Ok(Self::structured_result(
                "No tasks found matching query.".to_string(),
                zero,
            ));
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(format!(
            "**Found {count} tasks for:** \"{query}\"\n\n{output}"
        ))]))
    }

    #[cfg(test)]
    const TITLE_BOOST_WEIGHT: f32 = crate::ranking::TITLE_BOOST_WEIGHT;

    #[cfg(test)]
    pub(crate) fn title_match_boost(query: &str, title: &str) -> f32 {
        crate::ranking::title_match_boost(query, title)
    }

    #[cfg(test)]
    pub(crate) fn ranked_score(query: &str, r: &crate::vectordb::SearchResult, boost: f32) -> f32 {
        crate::ranking::ranked_score(query, r, boost)
    }

    #[cfg(test)]
    pub(crate) fn task_search_score(query: &str, r: &crate::vectordb::SearchResult) -> f32 {
        crate::ranking::task_search_score(query, r)
    }

    fn resolve_hit_extract<'a>(
        &self,
        r: &'a crate::vectordb::SearchResult,
        node: Option<&crate::graph::GraphNode>,
        detail: &str,
        max_bytes: Option<usize>,
    ) -> (Cow<'a, str>, bool, usize) {
        match detail.to_ascii_lowercase().as_str() {
            "metadata" | "ids" => (Cow::Borrowed(""), false, 0),
            "snippet" | "summary" => {
                let total = r.snippet.len();
                match max_bytes {
                    Some(cap) if total > cap => {
                        let (txt, trunc, tot) =
                            Self::truncate_body_with_info(r.snippet.clone(), Some(cap));
                        (Cow::Owned(txt), trunc, tot)
                    }
                    _ => (Cow::Borrowed(&r.snippet), false, total),
                }
            }
            "full" => {
                // Read full document from disk (uncapped unless explicit max_bytes is given)
                let abs_path = node
                    .and_then(|n| self.abs_path_for_node(n, None).ok())
                    .unwrap_or_else(|| {
                        if r.path.as_os_str().is_empty() {
                            PathBuf::new()
                        } else {
                            r.path.clone()
                        }
                    });
                if !abs_path.as_os_str().is_empty() {
                    match std::fs::read_to_string(&abs_path) {
                        Ok(content) => {
                            let total = content.len();
                            match max_bytes {
                                Some(cap) if total > cap => {
                                    let (txt, trunc, tot) =
                                        Self::truncate_body_with_info(content, Some(cap));
                                    (Cow::Owned(txt), trunc, tot)
                                }
                                _ => (Cow::Owned(content), false, total),
                            }
                        }
                        Err(_) => {
                            let total = r.chunk_text.len();
                            match max_bytes {
                                Some(cap) if total > cap => {
                                    let (txt, trunc, tot) = Self::truncate_body_with_info(
                                        r.chunk_text.clone(),
                                        Some(cap),
                                    );
                                    (Cow::Owned(txt), trunc, tot)
                                }
                                _ => (Cow::Borrowed(&r.chunk_text), false, total),
                            }
                        }
                    }
                } else {
                    let total = r.chunk_text.len();
                    match max_bytes {
                        Some(cap) if total > cap => {
                            let (txt, trunc, tot) =
                                Self::truncate_body_with_info(r.chunk_text.clone(), Some(cap));
                            (Cow::Owned(txt), trunc, tot)
                        }
                        _ => (Cow::Borrowed(&r.chunk_text), false, total),
                    }
                }
            }
            _ => {
                let total = r.chunk_text.len();
                match max_bytes {
                    Some(cap) if total > cap => {
                        let (txt, trunc, tot) =
                            Self::truncate_body_with_info(r.chunk_text.clone(), Some(cap));
                        (Cow::Owned(txt), trunc, tot)
                    }
                    _ => (Cow::Borrowed(&r.chunk_text), false, total),
                }
            }
        }
    }

    fn attach_reranker_reason(&self, payload: &mut serde_json::Value, reranker_loaded: bool) {
        if !reranker_loaded {
            payload["reranker_reason"] =
                serde_json::json!(self.reranker.absent_reason().unwrap_or("model absent"));
        }
    }

    pub(crate) fn handle_pkb_search(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        match args.get("mode").and_then(|v| v.as_str()) {
            None | Some("hybrid") => {}
            Some("literal") => return self.handle_literal_search(args),
            Some(other) => {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Invalid mode '{other}'. Valid values: hybrid, literal"
                    )),
                    data: None,
                })
            }
        }
        self.ensure_graph_fresh();
        let search_start = std::time::Instant::now();
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: query"),
                data: None,
            })?;

        let limit =
            (args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize).min(MAX_RESULTS);
        let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

        let boost_id = args.get("boost_id").and_then(|v| v.as_str());
        let detail = args
            .get("detail")
            .and_then(|v| v.as_str())
            .unwrap_or("snippet");
        const VALID_SEARCH_DETAILS: &[&str] =
            &["chunk", "snippet", "summary", "full", "metadata", "ids"];
        if let Some(raw_detail) = args.get("detail") {
            if let Some(d) = raw_detail.as_str() {
                if !VALID_SEARCH_DETAILS.contains(&d.to_ascii_lowercase().as_str()) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Invalid detail '{d}'. Valid values: chunk, snippet, summary, full, metadata, ids"
                        )),
                        data: None,
                    });
                }
            } else {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(
                        "Invalid detail. Valid values: chunk, snippet, summary, full, metadata, ids",
                    ),
                    data: None,
                });
            }
        }
        let ids_only = args
            .get("ids_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || detail.eq_ignore_ascii_case("ids");
        let actionable_only = args
            .get("actionable_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let include_done = args
            .get("include_done")
            .and_then(|v| v.as_bool())
            .or_else(|| args.get("include_closed").and_then(|v| v.as_bool()))
            .unwrap_or(false);
        let max_bytes: Option<usize> = args
            .get("max_bytes")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        let format = super::validate_format_param(args, &["markdown", "json"], "markdown")?;

        let _date_filter = crate::date_filter::DateFilter::from_args(args)?;

        if self.embedder.is_available()
            && self.reranker.is_enabled()
            && !self.reranker.is_model_loaded()
        {
            return Err(McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from("reranker_unavailable"),
                data: None,
            });
        }

        let ranking_requested = self.reranker.is_enabled() && self.reranker.is_model_loaded();
        let reranker_loaded = self.reranker.is_model_loaded();

        let doc_type = args.get("type").and_then(|v| v.as_str());
        let explicit_genre = args
            .get("genre")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (effective_doc_type, effective_genre) =
            super::handlers_document::resolve_type_and_genre_filter(doc_type, explicit_genre);
        let allowed_tiers = parse_search_tier_mask(args, effective_doc_type)?;
        let include_superseded = args
            .get("include_superseded")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let include_private = args
            .get("include_private")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let caller_ctx = args
            .get("caller")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let surface_ctx = args
            .get("surface")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let prompt_kind_ctx = args
            .get("prompt_kind")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let embed_start = std::time::Instant::now();
        let query_embedding = self.embedder.encode_query(query).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("embedder_unavailable: {e}")),
            data: None,
        })?;
        let embed_ms = embed_start.elapsed().as_secs_f64() * 1000.0;

        let since = args.get("since").and_then(|v| v.as_str());
        let before = args.get("before").and_then(|v| v.as_str());

        let graph = self.graph.read();
        let store = self.acquire_store_read();
        let graph_doc_count = graph
            .nodes_map()
            .values()
            .filter(|n| !n.path.as_os_str().is_empty())
            .count();
        if graph_doc_count > 0 && store.is_empty() {
            return Err(McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(format!(
                    "index_empty: vector store has 0 documents while knowledge graph has {graph_doc_count} document nodes. \
                     Run `pkb reindex` or check index health.",
                )),
                data: None,
            });
        }

        // Build proximity boost map if boost_id provided
        let boost_map: std::collections::HashMap<String, f32> = if let Some(bid) = boost_id {
            if let Some(node) = graph.resolve(bid) {
                let node_id = node.id.clone();
                graph
                    .ego_subgraph(&node_id, 3)
                    .into_iter()
                    .map(|(nid, dist)| (nid, 0.3 / dist as f32))
                    .collect()
            } else {
                std::collections::HashMap::new()
            }
        } else {
            std::collections::HashMap::new()
        };

        let (salience_snapshot, salience_config, now) = {
            let s = self.salience_store.read();
            let map: std::collections::HashMap<String, f64> = s.iter_scores().into_iter().collect();
            (
                std::sync::Arc::new(map),
                s.config().clone(),
                s.clock().now(),
            )
        };

        let hook_salience = std::sync::Arc::clone(&salience_snapshot);
        let hook_config = salience_config.clone();
        let temporal_hook: crate::ranking::TemporalAccessHook = std::sync::Arc::new(move |r| {
            let recency = crate::salience::document_recency_decay(
                r.doc_type.as_deref(),
                r.date.as_deref(),
                r.modified.as_deref(),
                now,
            );
            let sal = hook_salience
                .get(&r.id)
                .copied()
                .unwrap_or(hook_config.floor);
            let boost = crate::salience::recent_read_boost(sal, &hook_config);
            (recency * boost) as f32
        });

        let explicit_floor = args
            .get("floor")
            .and_then(|v| v.as_f64())
            .or_else(|| args.get("min_score").and_then(|v| v.as_f64()));
        let default_floor = if ranking_requested {
            crate::ranking::DEFAULT_RERANK_SEARCH_FLOOR as f64
        } else {
            crate::ranking::DEFAULT_FUSED_SEARCH_FLOOR as f64
        };
        let ranking_floor = explicit_floor.unwrap_or(default_floor);

        let ranking_config = crate::ranking::RankingConfig {
            include_done,
            apply_type_boost: true,
            floor: ranking_floor,
            proximity_boosts: if boost_map.is_empty() {
                None
            } else {
                Some(boost_map)
            },
            ..Default::default()
        };

        let fetch_limit = (crate::ranking::POOL_SIZE_DENSE + crate::ranking::POOL_SIZE_LEX).max(
            if effective_doc_type.is_some()
                || effective_genre.is_some()
                || actionable_only
            {
                limit.saturating_add(offset) * 10
            } else {
                limit.saturating_add(offset) * 5
            },
        );
        let pkb_root: &std::path::Path = &self.pkb_root;
        let pre_pool_gate = |cand: &crate::vectordb::GateCandidate| -> bool {
            // Re-check fresh GraphStore state so stale VectorStore entries (e.g. newly
            // archived, deleted, superseded, or privatised files) never consume pool slots or leak.
            let Some(node) = graph.get_node(cand.id).or_else(|| graph.resolve(cand.id)) else {
                return false;
            };
            let fresh_tier = crate::graph::effective_tier(node.tier, &node.path, pkb_root);
            if !allowed_tiers.contains(fresh_tier) {
                return false;
            }
            if !include_private && crate::graph::is_private_doc(&node.tags, &node.path, pkb_root) {
                return false;
            }
            if !include_superseded && node.is_superseded() {
                return false;
            }
            if !crate::vectordb::matches_type_filter(node.node_type.as_deref(), effective_doc_type) {
                return false;
            }
            if actionable_only {
                let node_type = node.node_type.as_deref().unwrap_or("untyped");
                let is_actionable = crate::graph::TASK_TYPES.contains(&node_type)
                    || matches!(node_type, "project" | "epic" | "task" | "learn");
                if !is_actionable {
                    return false;
                }
                if !include_done && crate::graph::is_completed(node.status.as_deref()) {
                    return false;
                }
            }
            effective_genre.is_none()
                || super::handlers_document::matches_genre_filter(
                    node.genre.as_deref(),
                    effective_genre,
                )
        };

        let retrieve_start = std::time::Instant::now();
        let outcome = store
            .try_search_hybrid_with_config_outcome(
                query,
                &query_embedding,
                fetch_limit,
                &self.pkb_root,
                since,
                before,
                // Filter against fresh GraphStore node_type inside pre_pool_gate so
                // pre-existing index entries with stale doc_type (e.g. "work" for
                // workflows) are not dropped before the gate runs.
                None,
                Some(&self.reranker),
                Some(&pre_pool_gate),
                &*graph,
                Some(&temporal_hook),
                &ranking_config,
            )
            .map_err(|e| McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(e.to_string()),
                data: None,
            })?;
        let reranker_degraded = outcome.reranker_degraded;
        let ranking_label = if ranking_requested && !reranker_degraded {
            "reranked"
        } else {
            "fused"
        };
        let results = outcome.results;
        let retrieve_ms = retrieve_start.elapsed().as_secs_f64() * 1000.0;

        let mut scored: Vec<_> = results
            .iter()
            .map(|r| {
                let node = graph.get_node(&r.id).or_else(|| graph.resolve(&r.id));
                let node_id = node
                    .as_ref()
                    .map(|n| n.id.as_str())
                    .unwrap_or(r.id.as_str());
                let effective_type = node
                    .and_then(|n| n.node_type.as_deref())
                    .or(r.doc_type.as_deref());
                let modified = r
                    .modified
                    .as_deref()
                    .or_else(|| node.and_then(|n| n.modified.as_deref()));
                let recency_decay = crate::salience::document_recency_decay(
                    effective_type,
                    r.date.as_deref(),
                    modified,
                    now,
                );
                let salience_score = salience_snapshot
                    .get(node_id)
                    .or_else(|| salience_snapshot.get(&r.id))
                    .copied()
                    .unwrap_or(salience_config.floor);
                let read_boost =
                    crate::salience::recent_read_boost(salience_score, &salience_config);
                (r, r.score, recency_decay, read_boost, salience_score)
            })
            .collect();

        // Withhold any orphaned/unresolvable index entry so a search result
        // never serves title or tags for an id that get_task/get_document cannot resolve.
        scored.retain(|(r, _, _, _, _)| r.path.is_file() && graph.resolve(&r.id).is_some());

        scored.sort_by(|a, b| {
            ordered_float::OrderedFloat(b.1)
                .cmp(&ordered_float::OrderedFloat(a.1))
                .then_with(|| a.0.id.cmp(&b.0.id))
                .then_with(|| a.0.chunk_id.cmp(&b.0.chunk_id))
        });

        // Apply relevance and relative drop-off floors (never dropping exact-ID 1.000 hits).
        let is_exact_score = |s: f32| s >= crate::ranking::EXACT_ID_HYBRID_BOOST - 1e-6;
        if let Some(f) = explicit_floor {
            if f > 0.0 {
                let f32_floor = f as f32;
                scored.retain(|(_, score, _, _, _)| is_exact_score(*score) || *score >= f32_floor);
            }
        } else {
            let abs_floor = if ranking_label == "reranked" {
                crate::ranking::DEFAULT_RERANK_SEARCH_FLOOR
            } else {
                crate::ranking::DEFAULT_FUSED_SEARCH_FLOOR
            };
            let dropoff_ratio = if ranking_label == "reranked" {
                crate::ranking::DEFAULT_RERANK_DROPOFF_RATIO
            } else {
                crate::ranking::DEFAULT_FUSED_DROPOFF_RATIO
            };
            // Both floors judge relevance before the status prior, so records
            // the caller opted into (archived, superseded, cancelled) are not
            // held to a higher bar than active ones; the prior only orders.
            let relevance = |r: &crate::vectordb::SearchResult, score: f32| {
                let status = graph
                    .get_node(&r.id)
                    .or_else(|| graph.resolve(&r.id))
                    .and_then(|n| n.status.as_deref())
                    .or(r.status.as_deref());
                crate::ranking::relevance_before_status(score, status, include_done)
            };
            let best_non_exact = scored
                .iter()
                .filter(|(_, s, _, _, _)| !is_exact_score(*s))
                .map(|(r, s, _, _, _)| relevance(r, *s))
                .fold(0.0f32, f32::max);
            let min_keep = abs_floor.max(best_non_exact * dropoff_ratio);
            scored.retain(|(r, score, _, _, _)| {
                is_exact_score(*score) || relevance(r, *score) >= min_keep
            });
        }

        scored = crate::ranking::collapse_repetitive_series_by(
            scored,
            effective_doc_type,
            |(r, _, _, _, _)| {
                graph
                    .get_node(&r.id)
                    .or_else(|| graph.resolve(&r.id))
                    .and_then(|n| n.node_type.as_deref())
                    .or(r.doc_type.as_deref())
            },
            |(_, score, _, _, _)| *score,
        );

        let total = scored.len();
        let scored: Vec<_> = scored.into_iter().skip(offset).take(limit).collect();
        let has_more = offset + scored.len() < total;

        let record_telemetry = |ids: Vec<String>, abstained: bool| {
            crate::otel::call_metrics::CallMetrics::record_search_telemetry(
                crate::otel::call_metrics::SearchTelemetry {
                    result_count: ids.len(),
                    result_ids: ids,
                    abstained,
                    reranker_loaded,
                    degraded: reranker_degraded,
                    stage_embed_ms: Some(embed_ms),
                    stage_retrieve_ms: Some(retrieve_ms),
                    stage_total_ms: Some(search_start.elapsed().as_secs_f64() * 1000.0),
                    caller: caller_ctx.clone(),
                    surface: surface_ctx.clone(),
                    prompt_kind: prompt_kind_ctx.clone(),
                },
            );
        };

        if scored.is_empty() {
            record_telemetry(Vec::new(), total == 0);
            let mut zero = serde_json::json!({
                "query": query,
                "total": total,
                "pool_limit": fetch_limit,
                "showing": 0,
                "count": 0,
                "offset": offset,
                "has_more": false,
                "results": [],
                "ranking": ranking_label,
                "reranker_loaded": reranker_loaded,
                "reranker_degraded": reranker_degraded,
            });
            self.attach_reranker_reason(&mut zero, reranker_loaded);
            return Ok(Self::structured_result(String::new(), zero));
        }

        if ids_only {
            let id_list: Vec<String> = scored
                .iter()
                .map(|(r, _, _, _, _)| {
                    let node = graph.get_node(&r.id);
                    node.map(|n| n.task_id.as_deref().unwrap_or(&n.id))
                        .unwrap_or(&r.id)
                        .to_string()
                })
                .collect();
            record_telemetry(id_list.clone(), false);

            let mut payload = serde_json::json!({
                "query": query,
                "total": total,
                "pool_limit": fetch_limit,
                "showing": id_list.len(),
                "count": id_list.len(),
                "offset": offset,
                "has_more": has_more,
                "ids": id_list.clone(),
                "results": id_list,
                "ranking": ranking_label,
                "reranker_loaded": reranker_loaded,
                "reranker_degraded": reranker_degraded,
            });
            self.attach_reranker_reason(&mut payload, reranker_loaded);

            if format.eq_ignore_ascii_case("json") {
                let json_str = serde_json::to_string(&payload).unwrap_or_default();
                return Ok(Self::structured_result(json_str, payload));
            }

            let mut output = format!(
                "**Found {} results for:** \"{}\"{}\n\n",
                id_list.len(),
                query,
                if boost_id.is_some() {
                    " (with graph proximity boost)"
                } else {
                    ""
                }
            );
            for id in &id_list {
                output.push_str(&format!("- `{}`\n", id));
            }
            return Ok(Self::structured_result(output, payload));
        }

        let returned_ids: Vec<String> = scored
            .iter()
            .map(|(r, _, _, _, _)| {
                let node = graph.get_node(&r.id);
                node.map(|n| n.task_id.as_deref().unwrap_or(&n.id))
                    .unwrap_or(&r.id)
                    .to_string()
            })
            .collect();
        record_telemetry(returned_ids, false);

        if format.eq_ignore_ascii_case("json") {
            let json_results: Vec<serde_json::Value> = scored
                .iter()
                .map(|(r, score, recency_decay, read_boost, salience_score)| {
                    let node = graph.get_node(&r.id).or_else(|| graph.resolve(&r.id));
                    let display_id = node
                        .map(|n| n.task_id.as_deref().unwrap_or(&n.id))
                        .unwrap_or(&r.id);
                    let node_type = node
                        .and_then(|n| n.node_type.as_deref())
                        .or(r.doc_type.as_deref())
                        .unwrap_or("untyped");
                    let status = node.and_then(|n| n.status.clone());
                    let project = node.and_then(|n| n.project.clone());

                    if detail.eq_ignore_ascii_case("metadata") {
                        let hit_status = status.or_else(|| r.status.clone());
                        let mut obj = serde_json::json!({
                            "id": display_id,
                            "title": r.title,
                            "type": node_type,
                            "status": hit_status,
                            "score": score,
                        });
                        Self::attach_epistemic_cues(&mut obj, &graph, node);
                        return obj;
                    }

                    if detail.eq_ignore_ascii_case("summary") {
                        let hit_status = status.or_else(|| r.status.clone());
                        let mut obj = serde_json::json!({
                            "id": display_id,
                            "title": r.title,
                            "type": node_type,
                            "status": hit_status,
                            "score": score,
                            "snippet": r.snippet,
                        });
                        Self::attach_epistemic_cues(&mut obj, &graph, node);
                        return obj;
                    }

                    let mut obj = serde_json::json!({
                        "id": display_id,
                        "title": r.title,
                        "type": node_type,
                        "score": score,
                        "tags": r.tags,
                        "recency_decay": recency_decay,
                        "recent_read_boost": read_boost,
                        "salience": salience_score,
                    });
                    if let Some(s) = status {
                        obj["status"] = serde_json::json!(s);
                    }
                    if let Some(p) = project {
                        obj["project"] = serde_json::json!(p);
                    }
                    if !detail.eq_ignore_ascii_case("metadata") {
                        let (ext, trunc, total_bytes) =
                            self.resolve_hit_extract(r, node, detail, max_bytes);
                        obj["extract"] = serde_json::json!(ext.as_ref());
                        if max_bytes.is_some() {
                            obj["truncated"] = serde_json::json!(trunc);
                            obj["total_bytes"] = serde_json::json!(total_bytes);
                        }
                    }
                    Self::attach_epistemic_cues(&mut obj, &graph, node);
                    obj
                })
                .collect();

            let mut payload = serde_json::json!({
                "query": query,
                "total": total,
                "pool_limit": fetch_limit,
                "showing": json_results.len(),
                "count": json_results.len(),
                "offset": offset,
                "has_more": has_more,
                "results": json_results,
                "ranking": ranking_label,
                "reranker_loaded": reranker_loaded,
                "reranker_degraded": reranker_degraded,
            });
            self.attach_reranker_reason(&mut payload, reranker_loaded);
            let json_str = serde_json::to_string(&payload).unwrap_or_default();
            return Ok(Self::structured_result(json_str, payload));
        }

        let mut output = format!(
            "**Found {} results for:** \"{}\"{}\n\n",
            scored.len(),
            query,
            if boost_id.is_some() {
                " (with graph proximity boost)"
            } else {
                ""
            }
        );

        for (i, (r, score, recency_decay, read_boost, salience_score)) in scored.iter().enumerate()
        {
            let node = graph.get_node(&r.id).or_else(|| graph.resolve(&r.id));
            let display_id = node
                .map(|n| n.task_id.as_deref().unwrap_or(&n.id))
                .unwrap_or(&r.id);
            let node_type = node
                .and_then(|n| n.node_type.as_deref())
                .or(r.doc_type.as_deref())
                .unwrap_or("untyped");
            let is_task = crate::graph::TASK_TYPES.contains(&node_type);

            output.push_str(&format!(
                "### {}. {} (score: {:.3})\n",
                i + 1,
                r.title,
                score
            ));
            if !detail.eq_ignore_ascii_case("metadata")
                && ((*recency_decay - 1.0).abs() > 1e-4
                    || (*read_boost - 1.0).abs() > 1e-4
                    || *salience_score > 0.0)
            {
                output.push_str(&format!(
                    "**Priors:** recency={:.3}, recent_read={:.3}, salience={:.1}\n",
                    recency_decay, read_boost, salience_score
                ));
            }
            output.push_str(&format!("**ID:** `{display_id}`\n"));
            output.push_str(&format!("**Type:** {node_type}\n"));
            // Only actionable task nodes carry actionable task status (AC3)
            if is_task {
                if let Some(status) = node.and_then(|n| n.status.as_deref()) {
                    output.push_str(&format!("**Status:** {status}\n"));
                }
            }
            if let Some(project) = node.and_then(|n| n.project.as_deref()) {
                output.push_str(&format!("**Project:** {project}\n"));
            }
            if !detail.eq_ignore_ascii_case("metadata") && !r.tags.is_empty() {
                output.push_str(&format!("**Tags:** {}\n", r.tags.join(", ")));
            }
            if let Some(n) = node {
                let mut prov_parts: Vec<String> = Vec::new();
                if let Some(ref aa) = n.as_at {
                    prov_parts.push(format!("as_at={aa}"));
                }
                if let Some(ref mat) = n.maturity {
                    prov_parts.push(format!("maturity={mat}"));
                }
                if let Some(conf) = n.confidence {
                    prov_parts.push(format!("confidence={conf:.2}"));
                }
                if !n.superseded_by.is_empty() {
                    prov_parts.push(format!("superseded_by={}", n.superseded_by.join(", ")));
                }
                if !prov_parts.is_empty() {
                    output.push_str(&format!("**Provenance:** {}\n", prov_parts.join(", ")));
                }
                let warnings = Self::collect_conflict_warnings(&graph, &n.id);
                if !warnings.is_empty() {
                    output.push_str(&format!("**Conflicts:** {}\n", warnings.join("; ")));
                }
            }
            output.push('\n');
        }

        let mut payload = serde_json::json!({
            "query": query,
            "total": total,
            "pool_limit": fetch_limit,
            "showing": scored.len(),
            "count": scored.len(),
            "offset": offset,
            "has_more": has_more,
            "ranking": ranking_label,
            "reranker_loaded": reranker_loaded,
            "reranker_degraded": reranker_degraded,
            "results": scored.iter().map(|(r, score, recency_decay, read_boost, salience)| {
                let node = graph.get_node(&r.id);
                let display_id = node
                    .map(|n| n.task_id.as_deref().unwrap_or(&n.id))
                    .unwrap_or(&r.id);
                let node_type = r
                    .doc_type
                    .as_deref()
                    .or_else(|| node.and_then(|n| n.node_type.as_deref()))
                    .unwrap_or("untyped");
                let hit_status = node.and_then(|n| n.status.clone()).or_else(|| r.status.clone());

                if detail.eq_ignore_ascii_case("metadata") {
                    let mut obj = serde_json::json!({
                        "id": display_id,
                        "title": r.title,
                        "type": node_type,
                        "status": hit_status,
                        "score": score,
                    });
                    Self::attach_epistemic_cues(&mut obj, &graph, node);
                    obj
                } else if detail.eq_ignore_ascii_case("summary") {
                    let mut obj = serde_json::json!({
                        "id": display_id,
                        "title": r.title,
                        "type": node_type,
                        "status": hit_status,
                        "score": score,
                        "snippet": r.snippet,
                    });
                    Self::attach_epistemic_cues(&mut obj, &graph, node);
                    obj
                } else {
                    let (extract, trunc, total_bytes) = self.resolve_hit_extract(r, node, detail, max_bytes);
                    let project = node.and_then(|n| n.project.clone());
                    let mut obj = serde_json::json!({
                        "id": display_id,
                        "title": r.title,
                        "type": node_type,
                        "score": score,
                        "tags": r.tags,
                        "recency_decay": recency_decay,
                        "recent_read_boost": read_boost,
                        "salience": salience,
                        "extract": extract.as_ref(),
                    });
                    if max_bytes.is_some() {
                        obj["truncated"] = serde_json::json!(trunc);
                        obj["total_bytes"] = serde_json::json!(total_bytes);
                    }
                    if let Some(ref s) = hit_status {
                        obj["status"] = serde_json::json!(s);
                    }
                    if let Some(p) = project {
                        obj["project"] = serde_json::json!(p);
                    }
                    Self::attach_epistemic_cues(&mut obj, &graph, node);
                    obj
                }
            }).collect::<Vec<_>>(),
        });
        self.attach_reranker_reason(&mut payload, reranker_loaded);
        Ok(Self::structured_result(output, payload))
    }

    pub(crate) fn handle_pkb_trace(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let from = args
            .get("from")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Missing required parameter: from. Example: pkb_trace(from=\"node-a\", to=\"node-b\")",
                ),
                data: None,
            })?;

        let to = args
            .get("to")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Missing required parameter: to. Example: pkb_trace(from=\"node-a\", to=\"node-b\")",
                ),
                data: None,
            })?;

        let max_paths = args.get("max_paths").and_then(|v| v.as_u64()).unwrap_or(3) as usize;

        let graph = self.graph.read();

        let from_node = graph.resolve(from).ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Source node not found: {from}")),
            data: None,
        })?;
        let from_id = from_node.id.clone();
        let from_label = from_node.label.clone();

        let to_node = graph.resolve(to).ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Target node not found: {to}")),
            data: None,
        })?;
        let to_id = to_node.id.clone();
        let to_label = to_node.label.clone();

        let paths = graph.all_shortest_paths(&from_id, &to_id, max_paths);

        if paths.is_empty() {
            return Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                "No path found between `{from_id}` ({from_label}) and `{to_id}` ({to_label})."
            ))]));
        }

        let mut output = format!(
            "## Paths from `{from_id}` to `{to_id}`\n\n**{} path(s) found** (length: {} hops)\n\n",
            paths.len(),
            paths[0].len() - 1
        );

        for (i, path) in paths.iter().enumerate() {
            output.push_str(&format!("### Path {}\n", i + 1));
            for (j, nid) in path.iter().enumerate() {
                let label = graph.get_node(nid).map(|n| n.label.as_str()).unwrap_or("?");
                let prefix = if j == 0 { "  " } else { "  → " };
                output.push_str(&format!("{prefix}`{nid}` ({label})\n"));
            }
            output.push('\n');
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(output)]))
    }

    pub(crate) fn handle_pkb_orphans(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);

        let include_all = args
            .get("include_all")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let type_filter: Option<Vec<String>> =
            args.get("types").and_then(|v| v.as_array()).map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            });
        let graph = self.graph.read();
        let mut orphans = graph.orphans();
        let mut lint_warnings: Vec<&crate::graph::GraphNode> = graph
            .nodes()
            .filter(|n| !n.parse_warnings.is_empty())
            .collect();

        // Filter by type if requested
        if let Some(ref types) = type_filter {
            let matches_type = |n: &&crate::graph::GraphNode| {
                n.node_type
                    .as_deref()
                    .map(|t| types.iter().any(|f| f.eq_ignore_ascii_case(t)))
                    .unwrap_or(false)
            };
            orphans.retain(matches_type);
            lint_warnings.retain(matches_type);
        } else if !include_all {
            // Default: only show actionable types and exclude completed nodes
            // — matches graph_stats orphan_count definition
            let matches_default = |n: &&crate::graph::GraphNode| {
                let is_actionable = n
                    .node_type
                    .as_deref()
                    .map(|t| crate::graph_store::ACTIONABLE_TYPES.contains(&t))
                    .unwrap_or(false);
                let is_completed = crate::graph::is_completed(n.status.as_deref());
                is_actionable && !is_completed
            };
            orphans.retain(matches_default);
            lint_warnings.retain(matches_default);
        }

        if orphans.is_empty() && lint_warnings.is_empty() {
            return Ok(CallToolResult::success(vec![ContentBlock::text(
                "No orphan nodes or lint warnings found.",
            )]));
        }

        let mut output = String::new();

        if !orphans.is_empty() {
            // Sort by label for consistent output
            orphans.sort_by(|a, b| a.label.cmp(&b.label));

            let max = match limit {
                None | Some(0) => orphans.len(),
                Some(n) => n,
            };
            let total = orphans.len();
            let showing = total.min(max);

            let type_desc = type_filter
                .as_ref()
                .map(|t| format!(" (types: {})", t.join(", ")))
                .unwrap_or_default();

            output.push_str(&format!(
                "**{total} orphan nodes{type_desc}** (showing {showing})\n\nThese nodes have no valid parent.\n\n"
            ));

            for node in orphans.iter().take(max) {
                output.push_str(&format!("- **{}**", node.label));
                if let Some(ref t) = node.node_type {
                    output.push_str(&format!(" [{t}]"));
                }
                // Project status (AC2) so callers can tell open orphans from closed.
                output.push_str(&format!(" [{}]", node.status.as_deref().unwrap_or("-")));
                let cid = node.task_id.as_deref().unwrap_or(&node.id);
                output.push_str(&format!(" — `{cid}`\n"));
            }

            if total > max {
                output.push_str(&format!("\n...and {} more\n", total - max));
            }
            output.push('\n');
        }

        if !lint_warnings.is_empty() {
            lint_warnings.sort_by(|a, b| a.label.cmp(&b.label));

            let max = match limit {
                None | Some(0) => lint_warnings.len(),
                Some(n) => n,
            };
            let total = lint_warnings.len();
            let showing = total.min(max);

            output.push_str(&format!(
                "**{total} nodes with lint warnings** (showing {showing})\n\n"
            ));

            for node in lint_warnings.iter().take(max) {
                output.push_str(&format!("- **{}**", node.label));
                let cid = node.task_id.as_deref().unwrap_or(&node.id);
                output.push_str(&format!(" — `{cid}`\n"));
                for w in &node.parse_warnings {
                    output.push_str(&format!("  - [{}] {}\n", w.field, w.message));
                }
            }

            if total > max {
                output.push_str(&format!("\n...and {} more\n", total - max));
            }
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(output)]))
    }

    pub(crate) fn handle_get_semantic_neighbors(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        let threshold = args
            .get("threshold")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.85);
        let limit =
            (args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize).min(MAX_RESULTS);

        let graph = self.graph.read();
        let store = self.acquire_store_read();

        let neighbors =
            crate::batch_ops::similarity::find_neighbors(id, &graph, &store, threshold, limit);

        if neighbors.is_empty() {
            return Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                "No semantic neighbors found for '{}' above threshold {:.2}.",
                id, threshold
            ))]));
        }

        let mut output = format!(
            "## Semantic Neighbors for `{id}` (threshold {:.2})\n\n**{} neighbor(s) found**\n\n",
            threshold,
            neighbors.len()
        );

        for n in neighbors {
            let edge = if n.is_explicit_edge {
                " (explicitly linked)"
            } else {
                ""
            };
            output.push_str(&format!(
                "- **{}** (`{}`): score {:.3}{}\n",
                n.title, n.id, n.score, edge
            ));
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(output)]))
    }

    pub(crate) fn handle_search_by_tag(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let tags: Vec<String> = args
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: tags"),
                data: None,
            })?;

        if tags.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("tags array cannot be empty"),
                data: None,
            });
        }

        let type_filter = args.get("type").and_then(|v| v.as_str());
        let limit =
            (args.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize).min(MAX_RESULTS);

        let store = self.acquire_store_read();
        let all = store.list_documents(None, None, None, &self.pkb_root);
        drop(store);

        let graph = self.graph.read();
        let mut matching: Vec<_> = all
            .into_iter()
            .filter(|r| {
                tags.iter()
                    .all(|tag| r.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
            })
            // Withhold unresolvable / orphaned index entries and filter on fresh graph type
            .filter(|r| {
                r.path.is_file()
                    && graph.resolve(&r.id).is_some_and(|n| {
                        crate::vectordb::matches_type_filter(n.node_type.as_deref(), type_filter)
                    })
            })
            .collect();
        matching.truncate(limit);

        if matching.is_empty() {
            let zero = serde_json::json!({
                "total": 0,
                "showing": 0,
                "items": [],
                "documents": [],
            });
            return Ok(Self::structured_result(
                format!("No documents found with tags: {}", tags.join(", ")),
                zero,
            ));
        }

        let total = matching.len();
        let mut output = format!("**{total} documents with tags [{}]**\n\n", tags.join(", "));

        for r in &matching {
            let fresh_type = graph
                .resolve(&r.id)
                .and_then(|n| n.node_type.as_deref())
                .or(r.doc_type.as_deref());
            output.push_str(&format!("- **{}**", r.title));
            if let Some(dt) = fresh_type {
                output.push_str(&format!(" [{dt}]"));
            }
            output.push_str(&format!(" ({})", r.tags.join(", ")));
            let id = &r.id;
            output.push_str(&format!(" — `{id}`"));
            output.push('\n');
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(output)]))
    }

    pub(crate) fn handle_find_duplicates(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let filters = crate::batch_ops::filters::parse_filter_set(args);
        let mode_str = args.get("mode").and_then(|v| v.as_str()).unwrap_or("both");
        let mode = crate::batch_ops::duplicates::DuplicateMode::from_str(mode_str);
        let title_threshold = args
            .get("title_threshold")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.7);
        let semantic_threshold = args
            .get("similarity_threshold")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.85);
        let limit =
            (args.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize).min(MAX_RESULTS);

        let graph = self.graph.read();
        let store = self.acquire_store_read();
        let mut report = crate::batch_ops::duplicates::find_duplicates(
            &graph,
            &store,
            &filters,
            mode,
            title_threshold,
            semantic_threshold,
            &self.pkb_root,
        );
        drop(graph);
        drop(store);

        // Cap the number of returned clusters (output only — the O(n²) pairwise
        // comparison above already ran; `total_clusters`/`total_duplicates` still
        // report the true totals so a caller can tell truncation happened).
        report.clusters.truncate(limit);

        let json = serde_json::to_string(&report).unwrap_or_default();
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }
}

// ===========================================================================

/// Regression coverage: `search`/`task_search` previously had
/// no title-match term at all, so a near-exact title match could sit in the
/// same tight score band as tangential body hits (or lose outright to the
/// PR #406 `type_boost` given to knowledge/memory docs). These tests exercise
/// the exact pure functions (`title_match_boost`, `ranked_score`,
/// `task_search_score`) the handlers call — no ONNX/store round-trip needed,
/// since the dummy test embedder returns zero vectors and would collapse the
/// multiplicative formula to zero regardless of the fix.
#[cfg(test)]
mod title_match_ranking_tests {
    use super::*;
    use crate::vectordb::SearchResult;
    use std::path::PathBuf;

    fn result(title: &str, score: f32, doc_type: Option<&str>) -> SearchResult {
        SearchResult {
            path: PathBuf::new(),
            title: title.to_string(),
            score,
            snippet: String::new(),
            chunk_text: String::new(),
            id: title.to_string(),
            date: None,
            doc_type: doc_type.map(|s| s.to_string()),
            status: None,
            tags: vec![],
            confidence: None,
            chunk_id: None,
            matched_terms: 0,
            modified: None,
        }
    }

    #[test]
    fn title_match_boost_is_max_for_exact_match() {
        let boost = PkbSearchServer::title_match_boost(
            "write reference for Sam Rivera",
            "Write Reference For Sam Rivera",
        );
        assert!(
            (boost - PkbSearchServer::TITLE_BOOST_WEIGHT).abs() < 1e-6,
            "case/whitespace-only differences must still score as an exact match, got {boost}"
        );
    }

    #[test]
    fn title_match_boost_is_zero_for_disjoint_titles() {
        let boost = PkbSearchServer::title_match_boost(
            "write reference for Sam Rivera promotion",
            "Quarterly infrastructure budget review",
        );
        assert_eq!(boost, 0.0, "completely unrelated titles must get no boost");
    }

    #[test]
    fn title_match_boost_is_zero_when_either_side_has_no_content_words() {
        // Only stopwords on the query side after filtering.
        let boost =
            PkbSearchServer::title_match_boost("the a of", "Write Reference For Sam Rivera");
        assert_eq!(boost, 0.0);
    }

    #[test]
    fn title_match_boost_scales_with_partial_overlap() {
        let strong = PkbSearchServer::title_match_boost(
            "write reference for Sam Rivera promotion north state university",
            "Referee report for Dr Samantha Rivera promotion (North State)",
        );
        let weak = PkbSearchServer::title_match_boost(
            "write reference for Sam Rivera promotion north state university",
            "Jodie Siganto Paper Collaboration (2013)",
        );
        assert!(
            strong > weak,
            "a title sharing 'rivera'/'promotion'/'north' must score higher than one sharing nothing relevant (strong={strong}, weak={weak})"
        );
        assert!(strong > 0.0 && strong < PkbSearchServer::TITLE_BOOST_WEIGHT);
        assert_eq!(weak, 0.0);
    }

    /// A near-exact title match must outrank both a type-boosted memory node
    /// with a lower raw score and a less-precisely-titled task with a higher
    /// raw score. Without `title_boost`, the exact-title task falls behind both.
    #[test]
    fn ranked_score_surfaces_near_exact_title_match_ahead_of_type_boosted_and_higher_raw_score_rivals(
    ) {
        let query = "write reference for Sam Rivera promotion north state university";

        let target = result(
            "Write reference for Sam Rivera promotion North State University",
            0.644,
            Some("task"),
        );
        let type_boosted_memory = result(
            "Referee letter draft — Dr Samantha Rivera promotion to Level D (NSU)",
            0.620,
            Some("memory"),
        );
        let higher_raw_score_task = result(
            "Support Samantha Rivera NSU out-of-round promotion",
            0.667,
            Some("task"),
        );

        let target_score = PkbSearchServer::ranked_score(query, &target, 0.0);
        let memory_score = PkbSearchServer::ranked_score(query, &type_boosted_memory, 0.0);
        let rival_score = PkbSearchServer::ranked_score(query, &higher_raw_score_task, 0.0);

        assert!(
            target_score > memory_score,
            "near-exact title match ({target_score}) must outrank the type_boosted memory note ({memory_score})"
        );
        assert!(
            target_score > rival_score,
            "near-exact title match ({target_score}) must outrank the higher-raw-score-but-less-precisely-titled rival ({rival_score})"
        );
    }

    /// PR #406's original purpose must survive this change: absent a title
    /// match, a knowledge/memory-type doc still outranks a same-raw-score task.
    #[test]
    fn ranked_score_preserves_type_boost_when_no_title_match() {
        let query = "quarterly infrastructure budget review";

        let memory_doc = result("Notes on cloud spend patterns", 0.5, Some("memory"));
        let task_doc = result("Fix the flaky deploy pipeline", 0.5, Some("task"));

        let memory_score = PkbSearchServer::ranked_score(query, &memory_doc, 0.0);
        let task_score = PkbSearchServer::ranked_score(query, &task_doc, 0.0);

        assert!(
            memory_score > task_score,
            "absent any title match, type_boost must still surface the memory doc ({memory_score}) over the task ({task_score})"
        );
        // Exactly the pre-existing 15% multiplicative gap — confirms title_boost
        // contributed nothing here (both titles are irrelevant to the query).
        assert!((memory_score - task_score - 0.5 * 0.15).abs() < 1e-5);
    }

    /// `task_search` has its own scoring path (no type_boost — only actionable
    /// types ever reach it) but shared the same missing-title-term root cause.
    /// Confirms `task_search_score` ranks a near-exact title match ahead of a
    /// slightly higher-raw-score rival and an unrelated-title task quoting the
    /// query in its body. Without `title_boost`, the exact-title task falls behind.
    #[test]
    fn task_search_score_surfaces_near_exact_title_match_first() {
        let query = "write reference for Sam Rivera promotion north state university";

        let target = result(
            "Write reference for Sam Rivera promotion North State University",
            0.644,
            Some("task"),
        );
        let higher_raw_score_rival = result(
            "Support Samantha Rivera NSU out-of-round promotion",
            0.667,
            Some("task"),
        );
        let keyword_stuffed_unrelated_title = result(
            "PKB search ranking: no discriminative boost for exact/near-title matches",
            0.656,
            Some("task"),
        );

        let target_score = PkbSearchServer::task_search_score(query, &target);
        let rival_score = PkbSearchServer::task_search_score(query, &higher_raw_score_rival);
        let unrelated_score =
            PkbSearchServer::task_search_score(query, &keyword_stuffed_unrelated_title);

        assert!(
            target_score > rival_score,
            "{target_score} vs {rival_score}"
        );
        assert!(
            target_score > unrelated_score,
            "{target_score} vs {unrelated_score}"
        );
    }

    #[test]
    fn test_ranked_score_deprecation_parity() {
        // C3: Unifying structural priors, proximity boost_id, and title_match_boost
        // preserves near-exact title match superiority and proximity ranking without secondary inflation.
        let query = "write reference for Sam Rivera promotion north state university";

        let target = result(
            "Write reference for Sam Rivera promotion North State University",
            0.644,
            Some("task"),
        );
        let higher_raw_score_task = result(
            "Support Samantha Rivera NSU out-of-round promotion",
            0.667,
            Some("task"),
        );
        let type_boosted_memory = result(
            "Notes on promotion workflows in academic departments",
            0.620,
            Some("memory"),
        );

        // 1. Target with near-exact title match outranks rival and memory doc
        let target_base = PkbSearchServer::ranked_score(query, &target, 0.0);
        let memory_base = PkbSearchServer::ranked_score(query, &type_boosted_memory, 0.0);
        let rival_base = PkbSearchServer::ranked_score(query, &higher_raw_score_task, 0.0);

        let target_final =
            crate::salience::apply_priors_with_floor(target_base as f64, 0.0, 1.0, 1.0);
        let memory_final =
            crate::salience::apply_priors_with_floor(memory_base as f64, 0.0, 1.0, 1.0);
        let rival_final =
            crate::salience::apply_priors_with_floor(rival_base as f64, 0.0, 1.0, 1.0);

        assert!(
            target_final > memory_final,
            "target {target_final} > memory {memory_final}"
        );
        assert!(
            target_final > rival_final,
            "target {target_final} > rival {rival_final}"
        );
        assert!(
            target_final <= 0.990,
            "target {target_final} must not exceed 0.990"
        );

        // 2. Proximity boost strictly increases score without saturating at 1.000
        let boosted_base = PkbSearchServer::ranked_score(query, &target, 0.3);
        let boosted_final =
            crate::salience::apply_priors_with_floor(boosted_base as f64, 0.0, 1.0, 1.0);
        assert!(
            boosted_final > target_final,
            "boosted {boosted_final} > unboosted {target_final}"
        );
        assert!(
            boosted_final <= 0.990,
            "boosted {boosted_final} must not exceed 0.990"
        );
    }
}

/// AC2 for the semantic-search surfaces (`search`, `task_search`): every task/
/// node hit must carry a `status` field in the DEFAULT projection. These methods
/// are exempt from AC1's display-order reordering (their intrinsic sort is semantic
/// relevance — reordering by flow display order would defeat retrieval), but status
/// projection is required regardless. Driven in-process with a dummy embedder so
/// the assertions run without the ONNX model: tasks are created through the real
/// handler (which seeds the vector store), then searched through the real handler.
#[cfg(test)]
mod search_status_projection_tests {
    use super::*;
    use crate::embeddings::{Embedder, EMBEDDING_DIM};
    use crate::graph_store::GraphStore;
    use crate::vectordb::VectorStore;
    use parking_lot::RwLock;
    use std::path::Path;
    use std::sync::Arc;

    fn build_seeded_server(pkb_root: &Path) -> PkbSearchServer {
        std::fs::create_dir_all(pkb_root.join("projects")).unwrap();
        std::fs::write(
            pkb_root.join("polecat.yaml"),
            "projects:\n  p: {}\n  aops: {}\n",
        )
        .unwrap();
        std::fs::write(
            pkb_root.join("projects/p.md"),
            "---\nid: p\ntitle: P\ntype: project\nstatus: active\n---\n\n# P\n",
        )
        .unwrap();

        let store = VectorStore::new(EMBEDDING_DIM);
        let embedder = Embedder::new_dummy();
        let graph = GraphStore::build_from_directory(pkb_root);
        let server = PkbSearchServer::new(
            Arc::new(RwLock::new(store)),
            Arc::new(embedder),
            pkb_root.to_path_buf(),
            pkb_root.join("test-index.bin"),
            Arc::new(RwLock::new(graph)),
        );

        // Create searchable tasks
        for (title, body) in [
            (
                "Alpha widget task",
                "This task is about the alpha widget subsystem and retrieval.",
            ),
            (
                "Beta widget task",
                "This task concerns the beta widget subsystem and retrieval.",
            ),
        ] {
            server
                .handle_create_task(&serde_json::json!({
                    "title": title,
                    "slug": "slug",
                    "body": body,
                    "parent": "p",
                    "project": "p",
                }))
                .expect("create_task");
        }

        // Create a non-task note document (with status: ready in frontmatter to test status suppression)
        let note_path = pkb_root.join("notes").join("widget-note.md");
        std::fs::create_dir_all(note_path.parent().unwrap()).unwrap();
        std::fs::write(
            &note_path,
            "---\nid: note-widget-1\ntitle: \"Widget architecture note\"\ntype: note\nstatus: ready\ntags:\n  - widget\n---\n\nThis note documents the widget architecture and retrieval subsystem.",
        ).unwrap();

        // Create a template document
        let tmpl_path = pkb_root.join("templates").join("widget-tmpl.md");
        std::fs::create_dir_all(tmpl_path.parent().unwrap()).unwrap();
        std::fs::write(
            &tmpl_path,
            "---\nid: tmpl-widget-1\ntitle: \"Widget creation template\"\ntype: template\ntags:\n  - widget\n---\n\nTemplate for creating widget subsystem retrieval components.",
        ).unwrap();

        // Insert into vector store & graph
        let note_doc = crate::pkb::parse_file(&note_path).unwrap();
        let tmpl_doc = crate::pkb::parse_file(&tmpl_path).unwrap();
        let emb = server
            .embedder
            .encode_query("widget architecture note retrieval")
            .unwrap();
        server.store.write().insert_precomputed(
            &note_doc,
            vec![note_doc.body.clone()],
            vec![emb.clone()],
        );
        server
            .store
            .write()
            .insert_precomputed(&tmpl_doc, vec![tmpl_doc.body.clone()], vec![emb]);
        server
            .graph
            .write()
            .replace_node(crate::graph::GraphNode::from_pkb_document(&note_doc));
        server
            .graph
            .write()
            .replace_node(crate::graph::GraphNode::from_pkb_document(&tmpl_doc));

        server
    }

    fn result_text(result: &CallToolResult) -> String {
        result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
            .collect::<String>()
    }

    #[test]
    fn test_task_search_projects_status_on_hits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());

        let result = server
            .handle_task_search(&serde_json::json!({"query": "widget retrieval", "limit": 5}))
            .expect("task_search");
        let text = result_text(&result);

        assert!(
            !text.contains("No tasks found"),
            "seeded tasks should be retrievable; got: {text}"
        );
        // Every hit heading is followed by a Status line in the default projection.
        let hit_count = text.matches("**ID:**").count();
        let status_count = text.matches("**Status:**").count();
        assert!(
            hit_count >= 1,
            "expected at least one hit, got text: {text}"
        );
        assert_eq!(
            status_count, hit_count,
            "every task_search hit must project status (hits={hit_count}, status lines={status_count}). Text:\n{text}"
        );
    }

    #[test]
    fn test_search_projects_status_on_task_hits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());

        let result = server
            .handle_pkb_search(
                &serde_json::json!({"query": "widget retrieval", "type": "task", "limit": 5}),
            )
            .expect("search");
        let text = result_text(&result);

        assert!(
            !text.contains("No results found"),
            "seeded tasks should surface in search; got: {text}"
        );
        // The seeded task nodes carry status=inbox by default — it must be projected for tasks.
        assert!(
            text.contains("**Status:**"),
            "search must project status for task hits. Text:\n{text}"
        );
    }

    #[test]
    fn test_search_type_filter_task_only_returns_no_non_tasks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());

        let result = server
            .handle_pkb_search(&serde_json::json!({"query": "widget", "type": "task", "limit": 10}))
            .expect("search");
        let text = result_text(&result);

        assert!(!text.contains("No results found"));
        assert!(text.contains("**Type:** task"));
        assert!(
            !text.contains("**Type:** note"),
            "task-only search must not return note"
        );
        assert!(
            !text.contains("**Type:** template"),
            "task-only search must not return template"
        );
    }

    #[test]
    fn test_search_type_filter_negation_excludes_tasks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());

        let result = server
            .handle_pkb_search(
                &serde_json::json!({"query": "widget", "type": "!task", "limit": 10}),
            )
            .expect("search");
        let text = result_text(&result);

        assert!(!text.contains("No results found"));
        assert!(
            !text.contains("**Type:** task"),
            "!task search must exclude tasks"
        );
        assert!(text.contains("**Type:** knowledge") || text.contains("**Type:** work"));
    }

    #[test]
    fn test_search_type_filter_template_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());

        let result = server
            .handle_pkb_search(
                &serde_json::json!({"query": "widget", "type": "template", "limit": 10}),
            )
            .expect("search");
        let text = result_text(&result);

        assert!(!text.contains("No results found"));
        assert!(text.contains("**Type:** work"));
        assert!(!text.contains("**Type:** task"));
        assert!(!text.contains("**Type:** knowledge"));
    }

    #[test]
    fn test_search_type_filter_unknown_type_returns_no_results() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());

        let result = server
            .handle_pkb_search(
                &serde_json::json!({"query": "widget", "type": "nonexistent_xyz", "limit": 10}),
            )
            .expect("search");
        let text = result_text(&result);

        assert!(
            text.is_empty(),
            "zero-hit search content[0].text must be empty, got: {text:?}"
        );
        let structured = result
            .structured_content
            .as_ref()
            .expect("structuredContent");
        assert_eq!(structured["total"], 0);
        assert_eq!(structured["results"], serde_json::json!([]));
    }

    #[test]
    fn test_search_without_type_filter_returns_all_types() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());

        let result = server
            .handle_pkb_search(&serde_json::json!({"query": "widget", "limit": 10}))
            .expect("search");
        let text = result_text(&result);

        assert!(!text.contains("No results found"));
        assert!(text.contains("**Type:** task"));
        assert!(text.contains("**Type:** knowledge"));
        assert!(text.contains("**Type:** work"));
    }

    #[test]
    fn test_search_unambiguous_type_label_and_non_task_status_suppression() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());

        let result = server
            .handle_pkb_search(&serde_json::json!({"query": "widget architecture note", "type": "note", "limit": 5}))
            .expect("search");
        let text = result_text(&result);

        assert!(
            text.contains("**Type:** knowledge"),
            "hit must be unambiguously labelled as knowledge"
        );
        // note-widget-1 had status: ready in frontmatter, but must NOT present **Status:** in search results (AC3)
        assert!(
            !text.contains("**Status:**"),
            "non-task note must not present actionable task status: {text}"
        );
    }

    fn seed_extra_doc(server: &PkbSearchServer, id: &str, title: &str, doc_type: &str, body: &str) {
        let pkb_root = &server.pkb_root;
        let doc_path = pkb_root.join(format!("{id}.md"));
        std::fs::write(
            &doc_path,
            format!("---\nid: {id}\ntitle: \"{title}\"\ntype: {doc_type}\n---\n\n{body}"),
        )
        .unwrap();
        let doc = crate::pkb::parse_file(&doc_path).unwrap();
        let emb = server
            .embedder
            .encode_query("widget architecture note retrieval")
            .unwrap();
        server
            .store
            .write()
            .insert_precomputed(&doc, vec![doc.body.clone()], vec![emb]);
        server
            .graph
            .write()
            .replace_node(crate::graph::GraphNode::from_pkb_document(&doc));
    }

    #[test]
    fn test_literal_search_true_total_regex_and_filters() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());
        for i in 0..7 {
            seed_extra_doc(
                &server,
                &format!("lit-{i}"),
                &format!("Literal doc {i}"),
                "knowledge",
                "Intro line.\nThe Zyxwv token appears here.",
            );
        }
        seed_extra_doc(
            &server,
            "lit-other",
            "Other",
            "knowledge",
            "nothing relevant",
        );
        seed_extra_doc(&server, "lit-done", "Done lit", "task", "zyxwv in a task");
        let run = |extra: serde_json::Value| -> serde_json::Value {
            let mut args = serde_json::json!({"query": "zyxwv", "mode": "literal"});
            for (k, v) in extra.as_object().unwrap() {
                args[k] = v.clone();
            }
            let res = server.handle_pkb_search(&args).expect("literal");
            res.structured_content.expect("structured")
        };
        // total is the true match count, independent of limit.
        let a = run(serde_json::json!({"limit": 2}));
        assert_eq!(a["total"], 8);
        assert_eq!(a["showing"], 2);
        assert_eq!(a["has_more"], true);
        let b = run(serde_json::json!({"limit": 100}));
        assert_eq!(b["total"], 8);
        assert_eq!(b["results"][0]["line"], 8);
        assert!(b["results"][0]["snippet"]
            .as_str()
            .unwrap()
            .contains("Zyxwv"));
        // case sensitivity and regex
        assert_eq!(
            run(serde_json::json!({"query": "Zyxwv", "case_sensitive": true}))["total"],
            7
        );
        assert_eq!(
            run(serde_json::json!({"query": "Zy.wv", "regex": true}))["total"],
            8
        );
        // type filter
        assert_eq!(run(serde_json::json!({"type": "task"}))["total"], 1);
        // offset pagination
        assert_eq!(run(serde_json::json!({"offset": 6}))["showing"], 2);
        // bad regex and bad mode error out
        assert!(server
            .handle_pkb_search(&serde_json::json!({"query": "(", "mode": "literal", "regex": true}))
            .is_err());
        assert!(server
            .handle_pkb_search(&serde_json::json!({"query": "x", "mode": "bogus"}))
            .is_err());
    }

    #[test]
    fn test_search_type_filter_note_family_expands_to_knowledge_and_memory() {
        // C5: type: "note" expands to knowledge and memory
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());
        seed_extra_doc(
            &server,
            "knowledge-widget-1",
            "Widget knowledge artifact",
            "knowledge",
            "Widget retrieval knowledge details.",
        );
        seed_extra_doc(
            &server,
            "mem-widget-1",
            "Widget memory entry",
            "memory",
            "Widget retrieval memory details.",
        );

        let result = server
            .handle_pkb_search(&serde_json::json!({"query": "widget", "type": "note", "limit": 10}))
            .expect("search");
        let text = result_text(&result);

        assert!(!text.contains("No results found"));
        assert!(
            text.contains("**Type:** knowledge"),
            "should return normalized knowledge docs: {text}"
        );
        assert!(
            text.contains("note-widget-1"),
            "should return seeded note doc: {text}"
        );
        assert!(
            text.contains("knowledge-widget-1"),
            "should return knowledge doc: {text}"
        );
        assert!(
            text.contains("mem-widget-1"),
            "should return memory doc: {text}"
        );
        assert!(
            !text.contains("**Type:** task"),
            "should not return task: {text}"
        );
        assert!(
            !text.contains("**Type:** work"),
            "should not return template/work: {text}"
        );
    }

    #[test]
    fn test_search_type_filter_actionable_family_expansion() {
        // C6: type: "task" or "actionable" expands to normalized task docs (including legacy epic)
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());
        seed_extra_doc(
            &server,
            "epic-widget-1",
            "Widget epic roadmap",
            "epic",
            "Widget retrieval epic details.",
        );

        // Test type: "task"
        let result_task = server
            .handle_pkb_search(&serde_json::json!({"query": "widget", "type": "task", "limit": 10}))
            .expect("search");
        let text_task = result_text(&result_task);

        assert!(!text_task.contains("No results found"));
        assert!(
            text_task.contains("**Type:** task"),
            "should return task: {text_task}"
        );
        assert!(
            text_task.contains("epic-widget-1"),
            "should return legacy epic normalized to task: {text_task}"
        );
        assert!(
            !text_task.contains("**Type:** knowledge"),
            "should not return knowledge: {text_task}"
        );
        assert!(
            !text_task.contains("**Type:** work"),
            "should not return template/work: {text_task}"
        );

        // Test type: "actionable"
        let result_act = server
            .handle_pkb_search(
                &serde_json::json!({"query": "widget", "type": "actionable", "limit": 10}),
            )
            .expect("search");
        let text_act = result_text(&result_act);

        assert!(!text_act.contains("No results found"));
        assert!(
            text_act.contains("**Type:** task"),
            "should return task: {text_act}"
        );
        assert!(
            text_act.contains("epic-widget-1"),
            "should return legacy epic normalized to task: {text_act}"
        );
        assert!(
            !text_act.contains("**Type:** knowledge"),
            "should not return knowledge: {text_act}"
        );
        assert!(
            !text_act.contains("**Type:** work"),
            "should not return template/work: {text_act}"
        );
    }

    #[test]
    fn test_search_scores_are_discriminating_and_do_not_saturate_at_one() {
        // C1: Calling search across multi-hit topics returns candidates with
        // non-identical, discriminating scores without a 1.000 plateau.
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());

        let result = server
            .handle_pkb_search(&serde_json::json!({
                "query": "widget",
                "format": "json",
                "limit": 10,
            }))
            .expect("search");
        let text = result_text(&result);
        let json_val: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        let hits = json_val["results"].as_array().expect("results array");

        assert!(
            hits.len() >= 3,
            "expected at least 3 hits, got {}",
            hits.len()
        );

        let mut scores = Vec::new();
        for hit in hits {
            let s = hit["score"].as_f64().expect("score as f64");
            // Topical prose query must not saturate at 1.000
            assert!(
                s <= 0.990,
                "hit score {s} for {} exceeds 0.990 soft ceiling",
                hit["id"]
            );
            assert!(s >= 0.0, "hit score must be >= 0.0");
            scores.push(s);
        }

        // Verify discriminating scores: not all top hits have identical scores (no flat plateau)
        let first_score = scores[0];
        let has_distinct = scores
            .iter()
            .skip(1)
            .any(|&s| (s - first_score).abs() > 1e-4);
        assert!(
            has_distinct,
            "top search hits must carry discriminating scores, but all were {first_score}: {:?}",
            scores
        );
    }

    #[test]
    fn test_search_reports_fused_when_reranker_off() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server = build_seeded_server(dir.path());
        let reranker = Arc::new(crate::rerank::CrossEncoderReranker::new(
            crate::rerank::RerankerConfig {
                model_path: None,
                tokenizer_path: None,
                top_n_candidates: 10,
                query_token_cap: 160,
                chunk_token_cap: 352,
                enabled: false,
                tau_h: crate::rerank::DEFAULT_TAU_H,
                tau_cos: crate::rerank::DEFAULT_TAU_COS,
                tau_s: crate::rerank::DEFAULT_TAU_S,
            },
        ));
        server = server.with_reranker(reranker);

        let result = server
            .handle_pkb_search(&serde_json::json!({"query": "widget", "format": "json"}))
            .expect("search must succeed");

        let text = result_text(&result);
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json output");
        assert_eq!(parsed["ranking"], "fused");
        assert_eq!(parsed["reranker_loaded"], false);
    }

    #[test]
    fn test_search_raises_reranker_unavailable_when_configured_on_and_fails_to_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server = build_seeded_server(dir.path());
        let reranker = Arc::new(crate::rerank::CrossEncoderReranker::new(
            crate::rerank::RerankerConfig {
                model_path: Some(PathBuf::from("/nonexistent/model.onnx")),
                tokenizer_path: Some(PathBuf::from("/nonexistent/tokenizer.json")),
                top_n_candidates: 10,
                query_token_cap: 160,
                chunk_token_cap: 352,
                enabled: true,
                tau_h: crate::rerank::DEFAULT_TAU_H,
                tau_cos: crate::rerank::DEFAULT_TAU_COS,
                tau_s: crate::rerank::DEFAULT_TAU_S,
            },
        ));
        server = server.with_reranker(reranker);

        let result = server.handle_pkb_search(&serde_json::json!({"query": "widget"}));
        assert!(
            result.is_err(),
            "search must error when reranker fails to load"
        );
        let err = result.unwrap_err();
        assert_eq!(err.message, "reranker_unavailable");

        let task_result = server.handle_task_search(&serde_json::json!({"query": "widget"}));
        assert!(
            task_result.is_err(),
            "task_search must error when reranker fails to load"
        );
        let err = task_result.unwrap_err();
        assert_eq!(err.message, "reranker_unavailable");
    }

    #[test]
    fn test_embedder_unavailable_returns_typed_error_and_default_search_emits_display_id_and_project(
    ) {
        // 1. Missing real embedder surfaces typed "embedder_unavailable:" across search, task_search, retrieve_memory, hydrate
        let dir = tempfile::tempdir().expect("tempdir");
        let pkb_root = dir.path();
        let store = VectorStore::new(EMBEDDING_DIM);
        let graph = GraphStore::build_from_directory(pkb_root);
        let missing_embedder = Embedder::from_config(crate::embeddings::EmbeddingConfig::for_dir(
            &pkb_root.join("missing-embedder"),
            crate::embeddings::ModelVariant::Fp32,
        ));
        let server_no_emb = PkbSearchServer::new(
            Arc::new(RwLock::new(store)),
            Arc::new(missing_embedder),
            pkb_root.to_path_buf(),
            pkb_root.join("db"),
            Arc::new(RwLock::new(graph)),
        );

        for (name, res) in [
            (
                "search",
                server_no_emb.handle_pkb_search(&serde_json::json!({"query": "widget"})),
            ),
            (
                "task_search",
                server_no_emb.handle_task_search(&serde_json::json!({"query": "widget"})),
            ),
            (
                "retrieve_memory",
                server_no_emb.handle_retrieve_memory(&serde_json::json!({"query": "widget"})),
            ),
            (
                "hydrate",
                server_no_emb.handle_hydrate(&serde_json::json!({"prompt": "widget"})),
            ),
        ] {
            let err = res.expect_err(&format!("{name} must fail"));
            assert_eq!(err.code, ErrorCode::INTERNAL_ERROR, "{name} error code");
            assert!(
                err.message.starts_with("embedder_unavailable:"),
                "{name} must start with embedder_unavailable:, got: {}",
                err.message
            );
        }

        // 2. Default-format search hits emit display_id and project consistently with format="json"
        let dir2 = tempfile::tempdir().expect("tempdir");
        let root2 = dir2.path();
        std::fs::create_dir_all(root2.join("tasks")).unwrap();
        let task_path = root2.join("tasks/task-file-stem.md");
        std::fs::write(
            &task_path,
            "---\nid: canonical-task-id\ntask_id: DISPLAY-42\ntitle: Widget Calibration\ntype: task\nstatus: ready\nproject: mem\n---\n\nCalibrate the widget sensors.\n",
        )
        .unwrap();
        let doc = crate::pkb::parse_file_relative(&task_path, root2).unwrap();
        let mut store2 = VectorStore::new(EMBEDDING_DIM);
        store2.insert_precomputed(&doc, vec![doc.body.clone()], vec![vec![0.0; EMBEDDING_DIM]]);
        let mut graph2 = GraphStore::build_from_directory(root2);
        if let Some(mut node) = graph2.get_node("canonical-task-id").cloned() {
            node.task_id = Some("DISPLAY-42".to_string());
            graph2.replace_node(node);
        }
        let server2 = PkbSearchServer::new(
            Arc::new(RwLock::new(store2)),
            Arc::new(Embedder::new_dummy()),
            root2.to_path_buf(),
            root2.join("db"),
            Arc::new(RwLock::new(graph2)),
        );

        let default_res = server2
            .handle_pkb_search(
                &serde_json::json!({"query": "Widget Calibration", "detail": "snippet"}),
            )
            .expect("default search succeeds");
        let default_sc = default_res.structured_content.expect("structured content");
        let default_hit = &default_sc["results"][0];

        let json_res = server2
            .handle_pkb_search(&serde_json::json!({"query": "Widget Calibration", "detail": "snippet", "format": "json"}))
            .expect("json search succeeds");
        let json_sc = json_res.structured_content.expect("structured content");
        let json_hit = &json_sc["results"][0];

        assert_eq!(default_hit["id"], "DISPLAY-42");
        assert_eq!(json_hit["id"], "DISPLAY-42");
        assert_eq!(default_hit["project"], "mem");
        assert_eq!(json_hit["project"], "mem");
    }

    #[test]
    fn test_search_document_scores_are_invariant_to_frontmatter_confidence() {
        let score_for_confidence = |confidence: f64| -> f64 {
            let dir = tempfile::tempdir().expect("tempdir");
            let pkb_root = dir.path();

            let store = VectorStore::new(EMBEDDING_DIM);
            let embedder = Embedder::new_dummy();
            let graph = GraphStore::build_from_directory(pkb_root);
            let server = PkbSearchServer::new(
                Arc::new(RwLock::new(store)),
                Arc::new(embedder),
                pkb_root.to_path_buf(),
                pkb_root.join("test-index.bin"),
                Arc::new(RwLock::new(graph)),
            );

            let note_path = pkb_root.join("notes").join("note-conf.md");
            std::fs::create_dir_all(note_path.parent().unwrap()).unwrap();
            std::fs::write(
                &note_path,
                format!(
                    "---\nid: note-conf\ntitle: \"Architecture Guide\"\ntype: note\nconfidence: {confidence:.1}\n---\n\nIdentical body text for architecture guide."
                ),
            )
            .unwrap();

            let doc = crate::pkb::parse_file(&note_path).unwrap();
            let emb = server.embedder.encode_query("architecture guide").unwrap();

            server
                .store
                .write()
                .insert_precomputed(&doc, vec![doc.body.clone()], vec![emb]);
            server
                .graph
                .write()
                .replace_node(crate::graph::GraphNode::from_pkb_document(&doc));
            server.rebuild_graph();

            let res = server
                .handle_pkb_search(&serde_json::json!({
                    "query": "architecture guide",
                    "format": "json",
                    "limit": 10,
                }))
                .expect("search");
            let text = result_text(&res);
            let json_val: serde_json::Value = serde_json::from_str(&text).expect("valid json");
            let items = json_val["results"].as_array().expect("results array");
            assert_eq!(items.len(), 1, "expected 1 item, got json: {text}");
            items[0]["score"].as_f64().expect("score")
        };

        let score0 = score_for_confidence(0.0);
        let score1 = score_for_confidence(1.0);
        assert_eq!(
            score0, score1,
            "document scores across search must be invariant to frontmatter confidence; got {score0} vs {score1}"
        );
    }

    #[test]
    fn test_search_fetch_limit_does_not_truncate_at_20_and_single_pass_graph_priors() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());
        let pkb_root = &server.pkb_root;

        // Seed 15 archived templates with heavy keyword repetition so bare BM25 ranks them #1..#15
        // (beyond limit * 2 = 10 for limit = 5).
        for i in 0..15 {
            let id = format!("tmpl_noise_{i:02}");
            let path = pkb_root.join(format!("{id}.md"));
            std::fs::write(
                &path,
                format!(
                    "---\nid: {id}\ntitle: \"Archive Log {i}\"\ntype: template\nstatus: archived\n---\n\nsignal beacon signal beacon signal beacon signal beacon"
                ),
            )
            .unwrap();
            let doc = crate::pkb::parse_file(&path).unwrap();
            let emb = server.embedder.encode_query("signal beacon").unwrap();
            server
                .store
                .write()
                .insert_precomputed(&doc, vec![doc.body.clone()], vec![emb]);
            server
                .graph
                .write()
                .replace_node(crate::graph::GraphNode::from_pkb_document(&doc));
        }

        // Seed a high-value note with single occurrence in body, exact title match, and salience reads
        let target_path = pkb_root.join("signal_doc_target.md");
        std::fs::write(
            &target_path,
            "---\nid: signal_doc_target\ntitle: \"Signal Beacon\"\ntype: note\nstatus: ready\n---\n\nConcise guide to signal beacon.",
        )
        .unwrap();
        let target_doc = crate::pkb::parse_file(&target_path).unwrap();
        let emb = server.embedder.encode_query("signal beacon").unwrap();
        server.store.write().insert_precomputed(
            &target_doc,
            vec![target_doc.body.clone()],
            vec![emb],
        );
        server
            .graph
            .write()
            .replace_node(crate::graph::GraphNode::from_pkb_document(&target_doc));
        for _ in 0..5 {
            server
                .handle_get_document(&serde_json::json!({"id": "signal_doc_target"}))
                .unwrap();
        }

        let res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "signal beacon",
                "limit": 5,
                "tiers": ["all"],
                "floor": 0.0,
                "format": "json",
            }))
            .expect("search");
        let parsed: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
        let results = parsed["results"].as_array().unwrap();
        assert_eq!(results.len(), 5);
        assert_eq!(
            results[0]["id"], "signal_doc_target",
            "signal_doc_target must not be truncated before single-pass priors and must rank #1"
        );
    }

    #[test]
    fn test_search_include_done_neutralizes_done_discount_end_to_end() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());

        for (id, status) in [("doc_alpha", "inbox"), ("doc_beta", "done")] {
            let path = server.pkb_root.join(format!("{id}.md"));
            std::fs::write(
                &path,
                format!(
                    "---\nid: {id}\ntitle: \"Calibration Spec\"\ntype: task\nstatus: {status}\n---\n\nIdentical calibration spec content for testing."
                ),
            )
            .unwrap();
            let doc = crate::pkb::parse_file(&path).unwrap();
            let emb = server.embedder.encode_query("calibration spec").unwrap();
            server
                .store
                .write()
                .insert_precomputed(&doc, vec![doc.body.clone()], vec![emb]);
            server
                .graph
                .write()
                .replace_node(crate::graph::GraphNode::from_pkb_document(&doc));
        }

        // Default include_done=false: inbox (1.00) must beat done (0.60)
        let res_default = server
            .handle_pkb_search(&serde_json::json!({
                "query": "calibration spec",
                "format": "json",
                "limit": 10,
            }))
            .expect("search default");
        let parsed_default: serde_json::Value =
            serde_json::from_str(&result_text(&res_default)).unwrap();
        let hits_default = parsed_default["results"].as_array().unwrap();
        let alpha_def = hits_default
            .iter()
            .find(|r| r["id"] == "doc_alpha")
            .unwrap()["score"]
            .as_f64()
            .unwrap();
        let beta_def = hits_default.iter().find(|r| r["id"] == "doc_beta").unwrap()["score"]
            .as_f64()
            .unwrap();
        assert!(
            alpha_def > beta_def,
            "with include_done=false, inbox ({alpha_def}) must beat done ({beta_def})"
        );

        // include_done=true: done discount neutralized (1.00 == 1.00)
        let res_done = server
            .handle_pkb_search(&serde_json::json!({
                "query": "calibration spec",
                "include_done": true,
                "format": "json",
                "limit": 10,
            }))
            .expect("search include_done");
        let parsed_done: serde_json::Value = serde_json::from_str(&result_text(&res_done)).unwrap();
        let hits_done = parsed_done["results"].as_array().unwrap();
        let alpha_done = hits_done.iter().find(|r| r["id"] == "doc_alpha").unwrap()["score"]
            .as_f64()
            .unwrap();
        let beta_done = hits_done.iter().find(|r| r["id"] == "doc_beta").unwrap()["score"]
            .as_f64()
            .unwrap();
        assert!(
            (alpha_done - beta_done).abs() < 1e-6,
            "with include_done=true, done ({beta_done}) must equal inbox ({alpha_done})"
        );
    }

    #[test]
    fn test_search_emits_reranker_reason_across_all_envelopes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server = build_seeded_server(dir.path());
        let reranker = Arc::new(crate::rerank::CrossEncoderReranker::new(
            crate::rerank::RerankerConfig {
                model_path: None,
                tokenizer_path: None,
                top_n_candidates: 10,
                query_token_cap: 160,
                chunk_token_cap: 352,
                enabled: false,
                tau_h: crate::rerank::DEFAULT_TAU_H,
                tau_cos: crate::rerank::DEFAULT_TAU_COS,
                tau_s: crate::rerank::DEFAULT_TAU_S,
            },
        ));
        server = server.with_reranker(reranker);

        // 1. Zero hits envelope
        let zero_res = server
            .handle_pkb_search(&serde_json::json!({"query": "nonexistent_xyzzy_token_999"}))
            .expect("zero search");
        let zero_sc = zero_res.structured_content.unwrap();
        assert_eq!(zero_sc["reranker_loaded"], false);
        assert_eq!(zero_sc["reranker_reason"], "disabled by configuration");

        // 2. ids_only envelope
        let ids_res = server
            .handle_pkb_search(&serde_json::json!({"query": "widget", "ids_only": true}))
            .expect("ids_only search");
        let ids_sc = ids_res.structured_content.unwrap();
        assert_eq!(ids_sc["reranker_loaded"], false);
        assert_eq!(ids_sc["reranker_reason"], "disabled by configuration");

        // 3. format="json" envelope
        let json_res = server
            .handle_pkb_search(&serde_json::json!({"query": "widget", "format": "json"}))
            .expect("json search");
        let json_sc = json_res.structured_content.unwrap();
        assert_eq!(json_sc["reranker_loaded"], false);
        assert_eq!(json_sc["reranker_reason"], "disabled by configuration");

        // 4. Default markdown format envelope
        let md_res = server
            .handle_pkb_search(&serde_json::json!({"query": "widget"}))
            .expect("default search");
        let md_sc = md_res.structured_content.unwrap();
        assert_eq!(md_sc["reranker_loaded"], false);
        assert_eq!(md_sc["reranker_reason"], "disabled by configuration");

        // 5. attach_reranker_reason omits field when reranker_loaded == true, and
        // CrossEncoderReranker::absent_reason returns "model absent" when enabled but missing.
        let mut loaded_payload = serde_json::json!({"reranker_loaded": true});
        server.attach_reranker_reason(&mut loaded_payload, true);
        assert!(loaded_payload.get("reranker_reason").is_none());

        let absent_reranker =
            crate::rerank::CrossEncoderReranker::new(crate::rerank::RerankerConfig {
                model_path: Some(PathBuf::from("/nonexistent/model.onnx")),
                tokenizer_path: Some(PathBuf::from("/nonexistent/tokenizer.json")),
                top_n_candidates: 10,
                query_token_cap: 160,
                chunk_token_cap: 352,
                enabled: true,
                tau_h: crate::rerank::DEFAULT_TAU_H,
                tau_cos: crate::rerank::DEFAULT_TAU_COS,
                tau_s: crate::rerank::DEFAULT_TAU_S,
            });
        assert_eq!(absent_reranker.absent_reason(), Some("model absent"));
    }

    #[test]
    fn test_search_collapses_repetitive_daily_and_transcript_series_unless_explicitly_filtered() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());
        let emb = server
            .embedder
            .encode_query("quarterly budget review")
            .unwrap();

        let seed_doc = |id: &str, title: &str, doc_type: &str, body: &str| {
            let path = server.pkb_root.join(format!("{id}.md"));
            std::fs::write(
                &path,
                format!("---\nid: {id}\ntitle: \"{title}\"\ntype: {doc_type}\n---\n\n{body}"),
            )
            .unwrap();
            let doc = crate::pkb::parse_file(&path).unwrap();
            let chunks =
                crate::chunker::chunk_document(&doc.title, doc.doc_type.as_deref(), &doc.body);
            let texts: Vec<String> = chunks.into_iter().map(|c| c.text).collect();
            let chunk_embs = vec![emb.clone(); texts.len()];
            server
                .store
                .write()
                .insert_precomputed(&doc, texts, chunk_embs);
            server
                .graph
                .write()
                .replace_node(crate::graph::GraphNode::from_pkb_document(&doc));
        };

        // 4 daily notes and 4 transcripts with high keyword repetition
        for i in 1..=4 {
            seed_doc(
                &format!("daily_{i}"),
                &format!("Daily Log {i}"),
                "daily",
                "quarterly budget review quarterly budget review quarterly budget review",
            );
            seed_doc(
                &format!("transcript_{i}"),
                &format!("Meeting Transcript {i}"),
                "transcript",
                "quarterly budget review quarterly budget review quarterly budget review",
            );
        }
        // 2 canonical knowledge docs with matching topic
        seed_doc(
            "know_budget_1",
            "Quarterly Budget Review Policy",
            "knowledge",
            "Canonical policy for quarterly budget review.",
        );
        seed_doc(
            "task_budget_1",
            "Complete Quarterly Budget Review",
            "task",
            "Actionable task for quarterly budget review.",
        );

        // 1. Search across knowledge + log with limit=6: repetitive log series capped to
        // MAX_REPETITIVE_SERIES_SLOTS (2) + know_budget_1 + task_budget_1 = 4 (unrelated
        // build_seeded_server docs are excluded by the relevance floor).
        let res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "quarterly budget review",
                "tiers": ["knowledge", "log"],
                "limit": 6,
                "format": "json",
            }))
            .expect("unfiltered search");
        let parsed: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
        let hits = parsed["results"].as_array().unwrap();
        assert_eq!(hits.len(), 4, "expected 2 log + knowledge + task: {hits:?}");
        let log_count = hits.iter().filter(|h| h["type"] == "log").count();
        assert!(
            log_count <= crate::ranking::MAX_REPETITIVE_SERIES_SLOTS,
            "log series count {log_count} exceeded MAX_REPETITIVE_SERIES_SLOTS"
        );
        assert!(
            hits.iter().any(|h| h["id"] == "know_budget_1"),
            "canonical knowledge doc must not be crowded out by repetitive log series: {hits:?}"
        );

        // 2. Explicit type="daily": normalizes to log and returns uncollapsed log hits (all 8)
        let daily_res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "quarterly budget review",
                "type": "daily",
                "limit": 10,
                "format": "json",
            }))
            .expect("daily filtered search");
        let daily_parsed: serde_json::Value =
            serde_json::from_str(&result_text(&daily_res)).unwrap();
        let daily_hits = daily_parsed["results"].as_array().unwrap();
        assert_eq!(
            daily_hits.len(),
            8,
            "type=daily must not collapse log series"
        );

        // 3. Explicit type="transcript": normalizes to log and returns uncollapsed log hits (all 8)
        let tr_res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "quarterly budget review",
                "type": "transcript",
                "limit": 10,
                "format": "json",
            }))
            .expect("transcript filtered search");
        let tr_parsed: serde_json::Value = serde_json::from_str(&result_text(&tr_res)).unwrap();
        let tr_hits = tr_parsed["results"].as_array().unwrap();
        assert_eq!(
            tr_hits.len(),
            8,
            "type=transcript must not collapse log series"
        );

        // 4. Exact-ID lookup on a daily note (with log tier enabled) still returns score 1.000
        let exact_daily = server
            .handle_pkb_search(&serde_json::json!({
                "query": "daily_3",
                "tiers": ["knowledge", "log"],
                "limit": 5,
                "format": "json",
            }))
            .expect("exact daily lookup");
        let exact_parsed: serde_json::Value =
            serde_json::from_str(&result_text(&exact_daily)).unwrap();
        let exact_hits = exact_parsed["results"].as_array().unwrap();
        assert_eq!(exact_hits[0]["id"], "daily_3");
        assert_eq!(exact_hits[0]["score"].as_f64().unwrap(), 1.0);
    }

    #[test]
    fn test_search_mcp_aliases_headings_metadata_refresh_and_acronyms_end_to_end() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());

        let path = server.pkb_root.join("notes").join("lfs_guide.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "---\nid: lfs_guide\ntitle: \"Binary Asset Storage\"\ntype: note\naliases:\n  - lfs\n  - 2026J\n---\n\n# Overview\n\n## Alpha Heading\n\nStores large blobs efficiently.\n",
        )
        .unwrap();

        let doc = crate::pkb::parse_file(&path).unwrap();
        let chunks = crate::chunker::chunk_document(&doc.title, doc.doc_type.as_deref(), &doc.body);
        let texts: Vec<String> = chunks.into_iter().map(|c| c.text).collect();
        let emb = server
            .embedder
            .encode_query("binary asset storage")
            .unwrap();
        server
            .store
            .write()
            .insert_precomputed(&doc, texts, vec![emb]);
        server
            .graph
            .write()
            .replace_node(crate::graph::GraphNode::from_pkb_document(&doc));

        // Alias & case-variant queries resolve via MCP search
        for q in ["lfs", "LFS", "2026J", "2026j"] {
            let res = server
                .handle_pkb_search(&serde_json::json!({
                    "query": q,
                    "format": "json",
                    "limit": 5,
                }))
                .expect("alias search");
            let parsed: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
            let hits = parsed["results"].as_array().unwrap();
            assert!(
                !hits.is_empty() && hits[0]["id"] == "lfs_guide",
                "MCP search for {q:?} must rank lfs_guide #1; got {hits:?}"
            );
        }

        // MetadataOnly update via try_upsert_document refreshes BM25 title & aliases immediately
        std::fs::write(
            &path,
            "---\nid: lfs_guide\ntitle: \"Renamed Asset Storage\"\ntype: note\naliases:\n  - 2026N\n---\n\n# Overview\n\n## Alpha Heading\n\nStores large blobs efficiently.\n",
        )
        .unwrap();
        let updated_doc = crate::pkb::parse_file(&path).unwrap();
        server.try_upsert_document(&updated_doc);
        server.rebuild_graph_for_pkb_document(&updated_doc);

        for q in ["Renamed", "2026N", "2026n"] {
            let res = server
                .handle_pkb_search(&serde_json::json!({
                    "query": q,
                    "format": "json",
                    "limit": 5,
                }))
                .expect("updated metadata search");
            let parsed: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
            let hits = parsed["results"].as_array().unwrap();
            assert!(
                !hits.is_empty() && hits[0]["id"] == "lfs_guide",
                "After MetadataOnly edit, MCP search for {q:?} must find lfs_guide; got {hits:?}"
            );
        }
    }

    #[test]
    fn test_pre_pool_tier_privacy_and_superseded_gates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let embedder = Arc::new(crate::embeddings::Embedder::new_dummy());
        let dim = embedder.encode_query("seed").unwrap().len();
        let store = Arc::new(RwLock::new(crate::vectordb::VectorStore::new(dim)));
        let graph = Arc::new(RwLock::new(crate::graph_store::GraphStore::build(
            &[],
            dir.path(),
        )));
        let server = PkbSearchServer::new(
            store,
            embedder,
            dir.path().to_path_buf(),
            dir.path().join("db"),
            graph,
        );
        let pkb_root = &server.pkb_root;

        let seed_doc = |id: &str, extra_fm: &str, body: &str| {
            let path = pkb_root.join(format!("{id}.md"));
            std::fs::write(&path, format!("---\nid: {id}\n{extra_fm}\n---\n\n{body}")).unwrap();
            let doc = crate::pkb::parse_file(&path).unwrap();
            let emb = server
                .embedder
                .encode_query("quantum lattice beacon")
                .unwrap();
            server
                .store
                .write()
                .insert_precomputed(&doc, vec![doc.body.clone()], vec![emb]);
            server
                .graph
                .write()
                .replace_node(crate::graph::GraphNode::from_pkb_document(&doc));
        };

        // Flood >100 archived/log/private/superseded docs with high keyword density so they would
        // exhaust POOL_SIZE_DENSE (100) and POOL_SIZE_LEX (100) if gating happened post-pool!
        for i in 0..105 {
            let body = "quantum lattice beacon quantum lattice beacon quantum lattice beacon";
            match i % 4 {
                0 => seed_doc(
                    &format!("noise-arch-{i:03}"),
                    &format!("title: \"Noise Archive {i}\"\ntype: note\nstatus: archived"),
                    body,
                ),
                1 => seed_doc(
                    &format!("noise-log-{i:03}"),
                    &format!("title: \"Noise Transcript {i}\"\ntype: transcript"),
                    body,
                ),
                2 => seed_doc(
                    &format!("noise-priv-{i:03}"),
                    &format!("title: \"Noise Private {i}\"\ntype: note\ntags: [confidential]"),
                    body,
                ),
                _ => seed_doc(
                    &format!("noise-sup-{i:03}"),
                    &format!("title: \"Noise Superseded {i}\"\ntype: note\nstatus: superseded"),
                    body,
                ),
            }
        }

        // Single valid knowledge note
        seed_doc(
            "valid-kn-001",
            "title: \"Valid Knowledge Lattice\"\ntype: note\nstatus: active",
            "Concise entry mentioning quantum lattice beacon once.",
        );

        // Default search: only valid-kn-001 returns; none of the 105 excluded docs displace it
        let default_res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "quantum lattice beacon",
                "limit": 10,
                "format": "json",
            }))
            .expect("default search");
        let default_json: serde_json::Value =
            serde_json::from_str(&result_text(&default_res)).unwrap();
        let default_ids: Vec<&str> = default_json["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["id"].as_str())
            .collect();
        assert_eq!(default_ids, vec!["valid-kn-001"]);

        // Opt-in tiers: ["archive"] surfaces archived docs under the default floors
        let arch_res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "quantum lattice beacon",
                "limit": 5,
                "tiers": ["archive"],
                "format": "json",
            }))
            .expect("archive search");
        let arch_json: serde_json::Value = serde_json::from_str(&result_text(&arch_res)).unwrap();
        let arch_ids: Vec<&str> = arch_json["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["id"].as_str())
            .collect();
        assert!(!arch_ids.is_empty());
        assert!(arch_ids.iter().all(|id| id.starts_with("noise-arch-")));

        // Opt-in tiers: ["log"] surfaces log docs
        let log_res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "quantum lattice beacon",
                "limit": 5,
                "tiers": ["log"],
                "format": "json",
            }))
            .expect("log search");
        let log_json: serde_json::Value = serde_json::from_str(&result_text(&log_res)).unwrap();
        let log_ids: Vec<&str> = log_json["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["id"].as_str())
            .collect();
        assert!(!log_ids.is_empty());
        assert!(log_ids.iter().all(|id| id.starts_with("noise-log-")));

        // Opt-in include_private: true surfaces private docs
        let priv_res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "quantum lattice beacon",
                "limit": 20,
                "include_private": true,
                "format": "json",
            }))
            .expect("private search");
        let priv_json: serde_json::Value = serde_json::from_str(&result_text(&priv_res)).unwrap();
        let priv_ids: Vec<&str> = priv_json["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["id"].as_str())
            .collect();
        assert!(priv_ids.iter().any(|id| id.starts_with("noise-priv-")));

        // Opt-in include_superseded: true surfaces superseded docs under the default floors
        let sup_res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "quantum lattice beacon",
                "limit": 20,
                "include_superseded": true,
                "format": "json",
            }))
            .expect("superseded search");
        let sup_json: serde_json::Value = serde_json::from_str(&result_text(&sup_res)).unwrap();
        let sup_ids: Vec<&str> = sup_json["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["id"].as_str())
            .collect();
        assert!(sup_ids.iter().any(|id| id.starts_with("noise-sup-")));
    }

    #[test]
    fn test_archive_and_sensitive_folders_hidden_by_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        let embedder = Arc::new(crate::embeddings::Embedder::new_dummy());
        let dim = embedder.encode_query("seed").unwrap().len();
        let store = Arc::new(RwLock::new(crate::vectordb::VectorStore::new(dim)));
        let graph = Arc::new(RwLock::new(crate::graph_store::GraphStore::build(
            &[],
            dir.path(),
        )));
        let server = PkbSearchServer::new(
            store,
            embedder,
            dir.path().to_path_buf(),
            dir.path().join("db"),
            graph,
        );
        let pkb_root = server.pkb_root.clone();

        let seed_doc = |rel: &str, id: &str, extra_fm: &str| {
            let path = pkb_root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                format!("---\nid: {id}\n{extra_fm}\n---\n\nfolder gate marmalade beacon"),
            )
            .unwrap();
            let doc = crate::pkb::parse_file(&path).unwrap();
            let emb = server
                .embedder
                .encode_query("folder gate marmalade beacon")
                .unwrap();
            server
                .store
                .write()
                .insert_precomputed(&doc, vec![doc.body.clone()], vec![emb]);
            server
                .graph
                .write()
                .replace_node(crate::graph::GraphNode::from_pkb_document(&doc));
        };

        seed_doc(
            "notes/visible.md",
            "fold-visible",
            "title: Visible\ntype: note",
        );
        // A file or folder merely containing the word is not an archive folder.
        seed_doc(
            "notes/archive-plan.md",
            "fold-archive-word",
            "title: Archive plan\ntype: note",
        );
        seed_doc(
            "archives-of-war/x.md",
            "fold-archives-word",
            "title: Archives of war\ntype: note",
        );
        seed_doc(
            "archive/daily/2024-01-01.md",
            "fold-arch-daily",
            "title: Old daily\ntype: daily",
        );
        seed_doc(
            "notes/Archived/old.md",
            "fold-archived-nested",
            "title: Old note\ntype: note",
        );
        seed_doc(
            "sensitive/health.md",
            "fold-sensitive",
            "title: Health\ntype: note",
        );
        seed_doc(
            "people/Sensitive/x.md",
            "fold-sensitive-nested",
            "title: Person\ntype: note",
        );

        let ids_for = |extra: serde_json::Value| -> Vec<String> {
            let mut args = serde_json::json!({
                "query": "folder gate marmalade beacon",
                "limit": 20,
                "format": "json",
            });
            for (k, v) in extra.as_object().unwrap() {
                args[k] = v.clone();
            }
            let res = server.handle_pkb_search(&args).expect("search");
            let json: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
            let mut ids: Vec<String> = json["results"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|r| r["id"].as_str().map(String::from))
                .collect();
            ids.sort();
            ids
        };

        assert_eq!(
            ids_for(serde_json::json!({})),
            vec!["fold-archive-word", "fold-archives-word", "fold-visible"]
        );
        assert_eq!(
            ids_for(serde_json::json!({ "tiers": ["archive"] })),
            vec!["fold-arch-daily", "fold-archived-nested"]
        );
        assert_eq!(
            ids_for(serde_json::json!({ "include_private": true })),
            vec![
                "fold-archive-word",
                "fold-archives-word",
                "fold-sensitive",
                "fold-sensitive-nested",
                "fold-visible"
            ]
        );
        assert_eq!(
            ids_for(serde_json::json!({ "tiers": ["all"], "include_private": true })).len(),
            7
        );
    }

    #[test]
    fn test_parse_search_tier_mask_ignores_negated_log_type() {
        let neg = parse_search_tier_mask(&serde_json::json!({}), Some("!transcript")).unwrap();
        assert!(neg.knowledge && !neg.log && !neg.archive);

        let neg_exact =
            parse_search_tier_mask(&serde_json::json!({}), Some("note,!=session-log")).unwrap();
        assert!(neg_exact.knowledge && !neg_exact.log && !neg_exact.archive);

        let pos = parse_search_tier_mask(&serde_json::json!({}), Some("=transcript")).unwrap();
        assert!(pos.knowledge && pos.log && !pos.archive);

        let comp = parse_search_tier_mask(&serde_json::json!({}), Some("!transcript,verbatim-log"))
            .unwrap();
        assert!(comp.knowledge && comp.log && !comp.archive);
    }

    #[test]
    fn test_search_rechecks_fresh_graph_state_for_stale_archived_vector_entry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());
        let path = server.pkb_root.join("notes/stale-arch.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "---\nid: stale-arch\ntitle: \"Stale Active Entry\"\ntype: note\nstatus: active\n---\n\nstale archival canary token",
        )
        .unwrap();
        let active_doc = crate::pkb::parse_file(&path).unwrap();
        let emb = server
            .embedder
            .encode_query("stale archival canary token")
            .unwrap();
        server
            .store
            .write()
            .insert_precomputed(&active_doc, vec![active_doc.body.clone()], vec![emb]);

        std::fs::write(
            &path,
            "---\nid: stale-arch\ntitle: \"Stale Active Entry\"\ntype: note\nstatus: archived\n---\n\nstale archival canary token",
        )
        .unwrap();
        let archived_doc = crate::pkb::parse_file(&path).unwrap();
        server
            .graph
            .write()
            .replace_node(crate::graph::GraphNode::from_pkb_document(&archived_doc));

        let res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "stale archival canary token",
                "format": "json"
            }))
            .unwrap();
        let sc = res.structured_content.unwrap();
        assert_eq!(
            sc["showing"], 0,
            "stale archived vector entry must not leak: {sc}"
        );
    }

    #[test]
    fn test_search_actionable_only_gates_pre_pool() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = build_seeded_server(dir.path());
        let emb = server.embedder.encode_query("prepool target alpha").unwrap();
        for i in 0..5 {
            let p = server.pkb_root.join(format!("notes/noise-{i}.md"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(
                &p,
                format!("---\nid: noise-{i}\ntitle: \"Prepool Noise {i}\"\ntype: knowledge\nstatus: active\n---\n\nprepool target alpha noise"),
            )
            .unwrap();
            let doc = crate::pkb::parse_file(&p).unwrap();
            server
                .store
                .write()
                .insert_precomputed(&doc, vec![doc.body.clone()], vec![emb.clone()]);
            server
                .graph
                .write()
                .replace_node(crate::graph::GraphNode::from_pkb_document(&doc));
        }
        let tp = server.pkb_root.join("tasks/real-task.md");
        std::fs::create_dir_all(tp.parent().unwrap()).unwrap();
        std::fs::write(
            &tp,
            "---\nid: real-task\ntitle: \"Prepool Task Alpha\"\ntype: task\nstatus: ready\n---\n\nprepool target alpha task",
        )
        .unwrap();
        let tdoc = crate::pkb::parse_file(&tp).unwrap();
        server
            .store
            .write()
            .insert_precomputed(&tdoc, vec![tdoc.body.clone()], vec![emb]);
        server
            .graph
            .write()
            .replace_node(crate::graph::GraphNode::from_pkb_document(&tdoc));

        let res = server
            .handle_pkb_search(&serde_json::json!({
                "query": "prepool target alpha",
                "actionable_only": true,
                "limit": 1,
                "format": "json"
            }))
            .unwrap();
        let sc = res.structured_content.unwrap();
        assert_eq!(
            sc["total"], 1,
            "actionable_only must exclude non-tasks pre-pool: {sc}"
        );
        assert_eq!(sc["results"][0]["id"], "real-task");
    }
}
