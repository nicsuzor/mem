use crate::graph_store::DEFAULT_DIVERGENCE_THRESHOLD_DAYS;
use rmcp::model::*;
use rmcp::ErrorData as McpError;
use serde_json::Value as JsonValue;
use std::borrow::Cow;
use std::sync::atomic::Ordering;

use super::{
    PkbSearchServer, DRY_RUN_WARNING, GET_BATCH_MAX_IDS, LIST_DEFAULT_LIMIT, LIST_MAX_LIMIT,
    SEARCH_MAX_LIMIT,
};

impl PkbSearchServer {
    pub(crate) fn handle_get_network_metrics(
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

        let graph = self.graph.read();
        graph.get_node(id).ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Node not found: {id}")),
            data: None,
        })?;

        let node_ids: Vec<String> = graph.nodes().map(|n| n.id.clone()).collect();
        let edges = graph.edges();

        let m = crate::metrics::compute_network_metrics(id, &node_ids, edges);

        match m {
            Some(metrics) => {
                let json = serde_json::to_string_pretty(&metrics).unwrap_or_default();
                Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                    "## Network metrics for {id}\n\n```json\n{json}\n```"
                ))]))
            }
            None => Err(McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from("Failed to compute metrics"),
                data: None,
            }),
        }
    }

    pub(crate) fn handle_top_n_by_metric(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();

        if let Some(id) = args.get("id").and_then(|v| v.as_str()) {
            let graph = self.graph.read();
            graph.get_node(id).ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Node not found: {id}")),
                data: None,
            })?;

            let node_ids: Vec<String> = graph.nodes().map(|n| n.id.clone()).collect();
            let edges = graph.edges();

            let m = crate::metrics::compute_network_metrics(id, &node_ids, edges);

            return match m {
                Some(metrics) => {
                    let json = serde_json::to_string_pretty(&metrics).unwrap_or_default();
                    Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                        "## Network metrics for {id}\n\n```json\n{json}\n```"
                    ))]))
                }
                None => Err(McpError {
                    code: ErrorCode::INTERNAL_ERROR,
                    message: Cow::from("Failed to compute metrics"),
                    data: None,
                }),
            };
        }

        let metric = args
            .get("metric")
            .and_then(|v| v.as_str())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Missing required parameter: metric (or id for single-node metrics)",
                ),
                data: None,
            })?;

        let is_valid_metric = matches!(
            metric,
            "pagerank" | "betweenness" | "degree" | "gain" | "loss_averted" | "decision_value"
        );
        if !is_valid_metric {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Invalid metric: must be 'pagerank', 'betweenness', 'degree', 'gain', 'loss_averted', or 'decision_value'",
                ),
                data: None,
            });
        }

        let n = (args.get("n").and_then(|v| v.as_u64()).unwrap_or(10) as usize).min(LIST_MAX_LIMIT);

        let node_type = args.get("node_type").and_then(|v| v.as_str());

        let graph = self.graph.read();
        let mut nodes: Vec<_> = graph
            .nodes()
            .filter(|n| {
                if let Some(nt) = node_type {
                    n.node_type
                        .as_deref()
                        .map(|t| t.eq_ignore_ascii_case(nt))
                        .unwrap_or(false)
                        || n.raw_node_type
                            .as_deref()
                            .map(|t| t.eq_ignore_ascii_case(nt))
                            .unwrap_or(false)
                } else {
                    true
                }
            })
            .collect();

        match metric {
            "pagerank" => {
                nodes.sort_by(|a, b| {
                    b.pagerank
                        .partial_cmp(&a.pagerank)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.id.cmp(&b.id))
                });
            }
            "betweenness" => {
                nodes.sort_by(|a, b| {
                    b.betweenness
                        .partial_cmp(&a.betweenness)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.id.cmp(&b.id))
                });
            }
            "degree" => {
                nodes.sort_by(|a, b| {
                    let deg_a = a.indegree + a.outdegree;
                    let deg_b = b.indegree + b.outdegree;
                    deg_b.cmp(&deg_a).then_with(|| a.id.cmp(&b.id))
                });
            }
            "gain" => {
                nodes.sort_by(|a, b| {
                    let ga = a.flow.as_ref().and_then(|f| f.gain).unwrap_or(0.0);
                    let gb = b.flow.as_ref().and_then(|f| f.gain).unwrap_or(0.0);
                    gb.partial_cmp(&ga)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.id.cmp(&b.id))
                });
            }
            "loss_averted" => {
                nodes.sort_by(|a, b| {
                    let la = a.flow.as_ref().and_then(|f| f.loss_averted).unwrap_or(0.0);
                    let lb = b.flow.as_ref().and_then(|f| f.loss_averted).unwrap_or(0.0);
                    lb.partial_cmp(&la)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.id.cmp(&b.id))
                });
            }
            "decision_value" => {
                nodes.sort_by(|a, b| {
                    let da = a
                        .flow
                        .as_ref()
                        .and_then(|f| f.decision_value)
                        .unwrap_or(0.0);
                    let db = b
                        .flow
                        .as_ref()
                        .and_then(|f| f.decision_value)
                        .unwrap_or(0.0);
                    db.partial_cmp(&da)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.id.cmp(&b.id))
                });
            }
            _ => unreachable!(),
        }

        let top_nodes = nodes.into_iter().take(n);
        let results: Vec<serde_json::Value> = top_nodes
            .map(|n| {
                let val = match metric {
                    "pagerank" => n.pagerank,
                    "betweenness" => n.betweenness,
                    "degree" => (n.indegree + n.outdegree) as f64,
                    "gain" => n.flow.as_ref().and_then(|f| f.gain).unwrap_or(0.0),
                    "loss_averted" => n.flow.as_ref().and_then(|f| f.loss_averted).unwrap_or(0.0),
                    "decision_value" => n
                        .flow
                        .as_ref()
                        .and_then(|f| f.decision_value)
                        .unwrap_or(0.0),
                    _ => 0.0,
                };
                serde_json::json!({
                    "id": n.id,
                    "title": n.label,
                    "metric_value": val,
                })
            })
            .collect();

        let json = serde_json::to_string_pretty(&results).unwrap_or_default();
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    pub(crate) fn handle_batch_update(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        let filters = crate::batch_ops::filters::parse_filter_set(args);
        let updates = args
            .get("updates")
            .and_then(|v| v.as_object())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: updates"),
                data: None,
            })?;

        if updates.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Parameter 'updates' must be a non-empty object"),
                data: None,
            });
        }

        if let Some(body) = updates.get("body").and_then(|v| v.as_str()) {
            self.reject_machine_paths(body, None)?;
        }
        if let Some(content) = updates.get("content").and_then(|v| v.as_str()) {
            self.reject_machine_paths(content, None)?;
        }

        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        if filters.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("At least one filter is required for batch update"),
                data: None,
            });
        }

        let mut updates_obj = updates.clone();
        super::prepare_tool_links_updates(&mut updates_obj)?;

        let graph = self.graph.read();
        // Reject target/goal nodes as structural parents when the batch sets `parent`.
        if let Some(new_parent) = updates.get("parent").and_then(|v| v.as_str()) {
            if !new_parent.trim().is_empty() {
                if let Err(msg) = graph.reject_target_as_parent(new_parent.trim()) {
                    drop(graph);
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(msg),
                        data: None,
                    });
                }
            }
        }
        let updates_val = JsonValue::Object(updates_obj);
        let summary = crate::batch_ops::update::batch_update(
            &graph,
            &self.pkb_root,
            &filters,
            &updates_val,
            dry_run,
        );
        drop(graph);

        if !dry_run && summary.changed > 0 {
            self.finalize_batch(&summary.modified_paths, &summary.removed_paths);
        }

        let json = serde_json::to_string_pretty(&summary).unwrap_or_default();
        if dry_run {
            let msg = format!("{}{}", DRY_RUN_WARNING, json);
            Ok(CallToolResult::success(vec![ContentBlock::text(msg)]))
        } else {
            Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
        }
    }

    pub(crate) fn handle_batch_reparent(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let new_parent = args
            .get("new_parent")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("new_parent is required"),
                data: None,
            })?
            .to_string();

        let filters = crate::batch_ops::filters::parse_filter_set(args);
        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let graph = self.graph.read();
        let summary = crate::batch_ops::reparent::batch_reparent(
            &graph,
            &self.pkb_root,
            &filters,
            &new_parent,
            dry_run,
        );
        drop(graph);

        if !dry_run && summary.changed > 0 {
            self.finalize_batch(&summary.modified_paths, &summary.removed_paths);
        }

        let json = serde_json::to_string_pretty(&summary).unwrap_or_default();
        if dry_run {
            let msg = format!("{}{}", DRY_RUN_WARNING, json);
            Ok(CallToolResult::success(vec![ContentBlock::text(msg)]))
        } else {
            Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
        }
    }

    pub(crate) fn handle_batch_archive(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let filters = crate::batch_ops::filters::parse_filter_set(args);
        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(true); // default true!
        let reason = args.get("reason").and_then(|v| v.as_str());

        if filters.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("At least one filter is required for batch archive"),
                data: None,
            });
        }

        let graph = self.graph.read();
        let summary = crate::batch_ops::update::batch_archive(
            &graph,
            &self.pkb_root,
            &filters,
            reason,
            dry_run,
        );
        drop(graph);

        if !dry_run && summary.changed > 0 {
            self.finalize_batch(&summary.modified_paths, &summary.removed_paths);
        }

        let json = serde_json::to_string_pretty(&summary).unwrap_or_default();
        if dry_run {
            let msg = format!("{}{}", DRY_RUN_WARNING, json);
            Ok(CallToolResult::success(vec![ContentBlock::text(msg)]))
        } else {
            Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
        }
    }

    pub(crate) fn handle_merge_node(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        let canonical_id = args
            .get("canonical_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("canonical_id is required"),
                data: None,
            })?
            .to_string();

        let source_ids: Vec<String> = args
            .get("source_ids")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        if source_ids.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("source_ids must contain at least one ID"),
                data: None,
            });
        }

        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let summary =
            crate::document_crud::merge_node(&self.pkb_root, &source_ids, &canonical_id, dry_run)
                .map_err(|e| McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(format!("merge_node failed: {e}")),
                data: None,
            })?;

        if !dry_run && (summary.nodes_archived > 0 || summary.files_updated > 0) {
            self.finalize_batch(&summary.modified_paths, &[]);
        }

        // Dry-run counters describe changes that did NOT happen. Report them in
        // the conditional, matching `pkb merge-node --dry-run`; the indicative
        // ("1 node(s) archived") reads as a completed write and has already been
        // mistaken for one.
        let mut msg = if dry_run {
            format!(
                "merge_node (dry run): {} file(s) would be updated, {} reference(s) would be \
                 redirected, {} node(s) would be archived — nothing was written",
                summary.files_updated, summary.refs_redirected, summary.nodes_archived,
            )
        } else {
            format!(
                "merge_node: {} files updated, {} references redirected, {} node(s) archived",
                summary.files_updated, summary.refs_redirected, summary.nodes_archived,
            )
        };
        if dry_run {
            msg = format!("{}{}", DRY_RUN_WARNING, msg);
        }
        Ok(CallToolResult::success(vec![ContentBlock::text(msg)]))
    }

    pub fn handle_graph_excalidraw(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let node_id = args.get("node_id").and_then(|v| v.as_str());
        let hops = (args.get("hops").and_then(|v| v.as_u64()).unwrap_or(2) as usize).clamp(1, 5);

        let graph = self.graph.read();
        let (json, _, _) = graph
            .output_excalidraw(node_id, hops)
            .map_err(|e| McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(format!("Failed to export Excalidraw graph: {e}")),
                data: None,
            })?;

        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    pub fn handle_export_graph(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        const EXPORT_GRAPH_INLINE_MAX_NODES: usize = 100;

        self.ensure_graph_fresh();
        let format = args.get("format").and_then(|v| v.as_str()).unwrap_or("dot");
        let focus = args.get("focus").and_then(|v| v.as_str());
        let max_depth = args.get("max_depth").and_then(|v| v.as_u64()).unwrap_or(2) as usize;
        let project = args.get("project").and_then(|v| v.as_str());
        let include_done = args
            .get("include_done")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let allow_full = args
            .get("allow_full")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if !matches!(format, "dot" | "json" | "file") {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Unsupported format: '{format}'. Expected 'dot', 'json', or 'file'."
                )),
                data: None,
            });
        }

        let graph = self.graph.read();
        if format != "file" && !allow_full && focus.is_none() && project.is_none() {
            let candidate_count =
                graph.count_filtered_export_nodes(focus, max_depth, project, include_done);
            if candidate_count > EXPORT_GRAPH_INLINE_MAX_NODES {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Full graph has {candidate_count} nodes (exceeds inline limit of {EXPORT_GRAPH_INLINE_MAX_NODES}). \
                         Pass `focus` or `project` (with `max_depth: 2`) for a bounded subgraph, `allow_full: true` with `format: \"json\"` for compact full-graph inline JSON, or `format: \"file\"` for a full-graph file pointer."
                    )),
                    data: None,
                });
            }
        }

        let salience_map: std::collections::HashMap<String, f64> = {
            let sal = self.salience_store.read();
            graph
                .nodes_map()
                .keys()
                .map(|id| (id.clone(), sal.get_salience(id)))
                .collect()
        };

        match format {
            "dot" => {
                let dot = graph.output_dot(focus, max_depth, project, include_done);
                Ok(CallToolResult::success(vec![ContentBlock::text(dot)]))
            }
            "json" => {
                let (json, _, _) = graph
                    .output_json_filtered_with_options(
                        focus,
                        max_depth,
                        project,
                        include_done,
                        Some(&salience_map),
                        allow_full,
                    )
                    .map_err(|e| McpError {
                        code: ErrorCode::INTERNAL_ERROR,
                        message: Cow::from(format!("Failed to generate graph JSON: {e}")),
                        data: None,
                    })?;
                Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
            }
            "file" => {
                let (json, node_count, edge_count) = graph
                    .output_json_filtered_with_options(
                        focus,
                        max_depth,
                        project,
                        include_done,
                        Some(&salience_map),
                        allow_full,
                    )
                    .map_err(|e| McpError {
                        code: ErrorCode::INTERNAL_ERROR,
                        message: Cow::from(format!("Failed to generate graph JSON: {e}")),
                        data: None,
                    })?;
                drop(graph);

                let ts = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
                let out_path = std::env::temp_dir().join(format!(
                    "pkb_export_{}_{}.json",
                    std::process::id(),
                    ts
                ));
                std::fs::write(&out_path, json.as_bytes()).map_err(|e| McpError {
                    code: ErrorCode::INTERNAL_ERROR,
                    message: Cow::from(format!("Failed to write graph export file: {e}")),
                    data: None,
                })?;

                let ptr = serde_json::json!({
                    "format": "file",
                    "path": out_path.to_string_lossy(),
                    "bytes": json.len(),
                    "node_count": node_count,
                    "edge_count": edge_count,
                });
                let ptr_text = serde_json::to_string(&ptr).unwrap_or_default();
                Ok(Self::structured_result(ptr_text, ptr))
            }
            _ => unreachable!(),
        }
    }

    pub fn handle_diff_excalidraw(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let canvas_str = args
            .get("canvas")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: canvas"),
                data: None,
            })?;

        let canvas = crate::excalidraw::parse_canvas(canvas_str).map_err(|e| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Failed to parse canvas JSON: {e}")),
            data: None,
        })?;

        let base_snapshot = if let Some(base_str) = args.get("base").and_then(|v| v.as_str()) {
            Some(
                crate::excalidraw::parse_base_snapshot(base_str).map_err(|e| McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!("Failed to parse base snapshot: {e}")),
                    data: None,
                })?,
            )
        } else {
            None
        };

        let graph = self.graph.read();
        let diff = crate::excalidraw::diff_canvas(base_snapshot.as_ref(), &graph, &canvas)
            .map_err(|e| McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(format!("Failed to compute diff: {e}")),
                data: None,
            })?;

        let json = serde_json::to_string_pretty(&diff).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to serialize diff: {e}")),
            data: None,
        })?;

        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    pub fn handle_sync_excalidraw(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let canvas_str = args
            .get("canvas")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: canvas"),
                data: None,
            })?;

        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let sync_edge_removals = args
            .get("sync_edge_removals")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let canvas = crate::excalidraw::parse_canvas(canvas_str).map_err(|e| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Failed to parse canvas JSON: {e}")),
            data: None,
        })?;

        let base_snapshot = if let Some(base_str) = args.get("base").and_then(|v| v.as_str()) {
            Some(
                crate::excalidraw::parse_base_snapshot(base_str).map_err(|e| McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!("Failed to parse base snapshot: {e}")),
                    data: None,
                })?,
            )
        } else {
            None
        };

        let diff = {
            let graph = self.graph.read();
            crate::excalidraw::diff_canvas(base_snapshot.as_ref(), &graph, &canvas).map_err(
                |e| McpError {
                    code: ErrorCode::INTERNAL_ERROR,
                    message: Cow::from(format!("Failed to compute diff: {e}")),
                    data: None,
                },
            )?
        };

        if dry_run {
            let res = serde_json::json!({
                "dry_run": true,
                "diff": diff,
                "message": format!(
                    "Dry run: {} added nodes, {} updated nodes, {} canvas-only removals, {} added edges, {} removed edges, {} conflicts",
                    diff.added_nodes.len(),
                    diff.updated_nodes.len(),
                    diff.removed_from_canvas.len(),
                    diff.added_edges.len(),
                    diff.removed_edges.len(),
                    diff.conflicts.len(),
                ),
            });
            let json = serde_json::to_string_pretty(&res).unwrap_or_default();
            return Ok(CallToolResult::success(vec![ContentBlock::text(json)]));
        }

        let report = {
            let mut graph = self.graph.write();
            crate::excalidraw::sync_canvas(&self.pkb_root, &mut graph, &diff, sync_edge_removals)
                .map_err(|e| McpError {
                    code: ErrorCode::INTERNAL_ERROR,
                    message: Cow::from(format!("Failed to sync canvas to disk: {e}")),
                    data: None,
                })?
        };

        // Update vector store and schedule background graph rebuild
        for (_id, path) in &report.created_nodes {
            if let Some(doc) = crate::pkb::parse_file_relative(path, &self.pkb_root) {
                self.freshness
                    .record_internal_upsert(&doc.path, &doc.file_hash);
                self.try_upsert_document(&doc);
            }
        }
        for id in &report.updated_nodes {
            if let Some(node) = self.graph.read().get_node(id) {
                let path = self.pkb_root.join(&node.path);
                if let Some(doc) = crate::pkb::parse_file_relative(&path, &self.pkb_root) {
                    self.freshness
                        .record_internal_upsert(&doc.path, &doc.file_hash);
                    self.try_upsert_document(&doc);
                }
            }
        }
        self.schedule_graph_rebuild();

        let res = serde_json::json!({
            "success": true,
            "created_nodes": report.created_nodes.iter().map(|(id, path)| {
                let filename = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                serde_json::json!({ "id": id, "filename": filename })
            }).collect::<Vec<_>>(),
            "updated_nodes": report.updated_nodes,
            "updated_edges": report.updated_edges,
            "rejected_cycles": report.rejected_cycles,
            "warnings": report.warnings,
        });

        let json = serde_json::to_string_pretty(&res).unwrap_or_default();
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    pub(crate) fn handle_graph_stats(&self, _args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let graph = self.graph.read();
        let stats = crate::batch_ops::stats::graph_stats(&graph);
        drop(graph);

        let json = serde_json::to_string_pretty(&stats).unwrap_or_default();
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    pub(crate) fn handle_detect_weight_divergence(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let threshold_days = args
            .get("threshold_days")
            .and_then(|v| v.as_i64())
            .unwrap_or(DEFAULT_DIVERGENCE_THRESHOLD_DAYS);
        let limit = (args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(LIST_DEFAULT_LIMIT as u64)
            .max(1) as usize)
            .min(LIST_MAX_LIMIT);
        let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

        let graph = self.graph.read();
        let divergences = graph.detect_weight_divergences(threshold_days);
        drop(graph);

        let total = divergences.len();

        if total == 0 {
            let payload = serde_json::json!({
                "threshold_days": threshold_days,
                "total": 0,
                "count": 0,
                "showing": 0,
                "offset": offset,
                "has_more": false,
                "next_offset": JsonValue::Null,
                "divergences": [],
            });
            return Ok(Self::structured_result(
                "No weight divergences detected (high stated weight with revealed inactivity)."
                    .to_string(),
                payload,
            ));
        }

        let page: Vec<_> = divergences.into_iter().skip(offset).take(limit).collect();
        let has_more = offset.saturating_add(page.len()) < total;
        let next_offset: Option<usize> = if has_more {
            Some(offset.saturating_add(page.len()))
        } else {
            None
        };

        let mut out = format!(
            "Detected **{}** weight divergences (showing {}, offset {}, threshold >= {} days).\n\n",
            total,
            page.len(),
            offset,
            threshold_days
        );

        out.push_str("| Source Task | Label | Quantum | Prob | Strength | Target | Inactive | Justification |\n");
        out.push_str("| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |\n");

        for div in &page {
            let label_str = div.label.as_deref().unwrap_or("serves");
            let q_str = div
                .quantum
                .map(|q| format!("{:.2}", q))
                .unwrap_or_else(|| "-".to_string());
            let p_str = div
                .probability
                .map(|p| format!("{:.2}", p))
                .unwrap_or_else(|| "-".to_string());
            let s_str = div
                .strength
                .map(|s| format!("{:.2}", s))
                .unwrap_or_else(|| div.stated_weight.clone());
            out.push_str(&format!(
                "| {} (`{}`) | {} | {} | {} | **{}** | {} (`{}`) | {}d | {} |\n",
                div.source_label,
                div.source_id,
                label_str,
                q_str,
                p_str,
                s_str,
                div.target_label,
                div.target_id,
                div.days_since_interaction,
                div.justification
            ));
        }

        if let Some(next) = next_offset {
            out.push_str(&format!(
                "\n_More results available — pass offset={next} to read the next page._\n"
            ));
        }

        out.push_str("\n\n**Resolution surface:** For each divergence, consider if the contribution weight is still accurate given the lack of recent activity on the source task.");

        let payload = serde_json::json!({
            "threshold_days": threshold_days,
            "total": total,
            "count": page.len(),
            "showing": page.len(),
            "offset": offset,
            "has_more": has_more,
            "next_offset": next_offset,
            "divergences": page,
        });
        Ok(Self::structured_result(out, payload))
    }

    pub(crate) fn handle_batch_merge(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        let canonical = args
            .get("canonical")
            .or_else(|| args.get("canonical_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("canonical (or canonical_id) is required"),
                data: None,
            })?
            .to_string();

        let merge_ids: Vec<String> = args
            .get("merge_ids")
            .or_else(|| args.get("source_ids"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        if merge_ids.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("merge_ids must contain at least one ID"),
                data: None,
            });
        }

        let graph = self.graph.read();
        let summary = crate::batch_ops::duplicates::batch_merge(
            &graph,
            &self.pkb_root,
            &canonical,
            &merge_ids,
            dry_run,
        );
        drop(graph);

        if !dry_run && summary.changed > 0 {
            self.finalize_batch(&summary.modified_paths, &summary.removed_paths);
        }

        let json = serde_json::to_string_pretty(&summary).unwrap_or_default();
        if dry_run {
            let msg = format!("{}{}", DRY_RUN_WARNING, json);
            Ok(CallToolResult::success(vec![ContentBlock::text(msg)]))
        } else {
            Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
        }
    }

    pub(crate) fn handle_batch_create_epics(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let parent = args.get("parent").and_then(|v| v.as_str());
        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let epics: Vec<crate::batch_ops::epics::EpicDef> = args
            .get("epics")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        if epics.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("epics array is required and must not be empty"),
                data: None,
            });
        }

        for epic in &epics {
            if let Some(ref body) = epic.body {
                self.reject_machine_paths(body, None)?;
            }
        }

        let graph = self.graph.read();
        let summary = crate::batch_ops::epics::batch_create_epics(
            &graph,
            &self.pkb_root,
            parent,
            &epics,
            dry_run,
        );
        drop(graph);

        if !dry_run && summary.changed > 0 {
            self.finalize_batch(&summary.modified_paths, &summary.removed_paths);
        }

        let json = serde_json::to_string_pretty(&summary).unwrap_or_default();
        if dry_run {
            let msg = format!("{}{}", DRY_RUN_WARNING, json);
            Ok(CallToolResult::success(vec![ContentBlock::text(msg)]))
        } else {
            Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
        }
    }

    pub(crate) fn handle_get_stats(&self, _args: &JsonValue) -> Result<CallToolResult, McpError> {
        let stats = crate::telemetry::get_stats();
        let json = serde_json::to_string_pretty(&stats).unwrap_or_default();
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    pub(crate) fn handle_status(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        let include_stale_paths = args
            .get("include_stale_paths")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let node_count = self.graph.read().node_count();
        let (disk_file_count, indexed_file_count) = self.index_disk_counts();
        let vector_count = self.store.read().len();
        let last_reindex = self.last_reindex.read().clone();
        let embed_pending_count = self.embed_pending.lock().len();
        let deferred_paths_count = self.deferred_paths.lock().len();
        let queue_depth = embed_pending_count + deferred_paths_count;
        let index_locked = !self.index_lock_available();
        let external_lock_held = self.external_lock_held();
        let save_in_flight = self.save_in_flight.load(Ordering::Relaxed);
        let embed_worker_running = self.embed_worker_running.load(Ordering::Relaxed);
        let graph_rebuild_pending = self.graph_rebuild_pending.load(Ordering::Relaxed)
            || self.graph_rebuild_dirty.load(Ordering::Relaxed);
        let (stale_docs, stale_paths) = if include_stale_paths {
            let stale_report = crate::check_index_staleness_with_stats(&self.pkb_root, &self.store);
            (stale_report.stale_count, Some(stale_report.stale_documents))
        } else {
            (
                crate::check_index_staleness(&self.pkb_root, &self.store),
                None,
            )
        };
        let is_fresh = stale_docs == 0;
        let ghost_count = node_count.saturating_sub(indexed_file_count);
        let unparseable_count = disk_file_count.saturating_sub(indexed_file_count);

        let mut last_reindex_json = serde_json::json!({
            "timestamp": last_reindex.timestamp,
            "outcome": last_reindex.outcome,
        });
        let mut freshness_json = serde_json::json!({
            "is_fresh": is_fresh,
            "stale_documents": stale_docs,
        });
        if let Some(paths) = stale_paths {
            let stale_paths_total = paths.len();
            let stale_paths_truncated = stale_paths_total > LIST_MAX_LIMIT;
            let capped: Vec<String> = paths.into_iter().take(LIST_MAX_LIMIT).collect();
            last_reindex_json["stale_documents"] = serde_json::json!(&capped);
            freshness_json["stale_document_paths"] = serde_json::json!(&capped);
            if stale_paths_truncated {
                last_reindex_json["stale_paths_total"] = serde_json::json!(stale_paths_total);
                last_reindex_json["stale_paths_truncated"] = serde_json::json!(true);
                freshness_json["stale_paths_total"] = serde_json::json!(stale_paths_total);
                freshness_json["stale_paths_truncated"] = serde_json::json!(true);
            }
        }

        let (active_waiters, last_successful_embed_age_ms, max_mutex_hold_ms) =
            self.onnx_liveness_telemetry();

        let info = serde_json::json!({
            "name": env!("CARGO_PKG_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
            "git_hash": env!("BUILD_GIT_HASH"),
            "build_profile": if cfg!(debug_assertions) { "debug" } else { "release" },
            "index": {
                "document_count": indexed_file_count,
                "node_count": node_count,
                "ghost_node_count": ghost_count,
                "disk_file_count": disk_file_count,
                "indexed_file_count": indexed_file_count,
                "unparseable_file_count": unparseable_count,
                "vector_count": vector_count,
                "last_reindex": last_reindex_json
            },
            "queue": {
                "depth": queue_depth,
                "embed_pending": embed_pending_count,
                "deferred_paths": deferred_paths_count,
            },
            "write_state": {
                "index_locked": index_locked,
                "external_lock_held": external_lock_held,
                "save_in_flight": save_in_flight,
                "embed_worker_running": embed_worker_running,
                "graph_rebuild_pending": graph_rebuild_pending,
            },
            "liveness": {
                "active_waiters": active_waiters,
                "last_successful_embed_age_ms": last_successful_embed_age_ms,
                "max_mutex_hold_ms": max_mutex_hold_ms,
            },
            "freshness": freshness_json
        });
        let json = serde_json::to_string(&info).unwrap_or_default();
        Ok(Self::structured_result(json, info))
    }

    pub(crate) fn handle_batch_reclassify(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let filters = crate::batch_ops::filters::parse_filter_set(args);
        let new_type = args
            .get("new_type")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("new_type is required"),
                data: None,
            })?;
        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        if filters.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("At least one filter is required"),
                data: None,
            });
        }

        let graph = self.graph.read();
        let summary = crate::batch_ops::reclassify::batch_reclassify(
            &graph,
            &self.pkb_root,
            &filters,
            new_type,
            dry_run,
        );
        drop(graph);

        if !dry_run && summary.changed > 0 {
            self.finalize_batch(&summary.modified_paths, &summary.removed_paths);
        }

        let json = serde_json::to_string_pretty(&summary).unwrap_or_default();
        Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
    }

    pub(crate) fn handle_refresh_graph(
        &self,
        _args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let (scanned, parsed, node_count) = self.rebuild_graph();
        let skipped = scanned.saturating_sub(parsed);
        let json = serde_json::json!({
            "ok": true,
            "node_count": node_count,
            "scanned_files": scanned,
            "parsed_documents": parsed,
            "unparseable_or_skipped_files": skipped,
            "message": if skipped > 0 {
                format!("Graph index rebuilt from disk. {node_count} nodes loaded ({parsed} valid documents from {scanned} scanned files; {skipped} unparseable or skipped files).")
            } else {
                format!("Graph index rebuilt from disk. {node_count} nodes loaded.")
            }
        });
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&json)
                .expect("infallible: static JSON value with primitive types"),
        )]))
    }

    /// Detect and (optionally) repair orphaned semantic-index entries: an id
    /// returned by `search`/`search_by_tag` whose backing document is absent
    /// from disk. `refresh_graph` cannot fix this — it rebuilds the *graph*
    /// from disk and never touches the vector index, so a stale embedding
    /// for a deleted document survives it and keeps resurfacing in search
    /// with no `get_task`/`get_document`/`update_task` path that can ever
    /// reach it again.
    ///
    /// `dry_run` (default true) only reports; `dry_run: false` purges each
    /// orphan via the same WAL-logged `Remove` + `store.remove` sequence
    /// `try_remove_document` uses for an ordinary delete, then persists.
    pub(crate) fn handle_repair_index_orphans(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let orphans = self.store.read().find_orphaned_entries(&self.pkb_root);

        if orphans.is_empty() {
            let json = serde_json::json!({
                "ok": true,
                "orphan_count": 0,
                "dry_run": dry_run,
                "orphans": [],
                "message": "No orphaned index entries found — every index entry resolves to a file on disk.",
            });
            return Ok(CallToolResult::success(vec![ContentBlock::text(
                serde_json::to_string_pretty(&json).unwrap_or_default(),
            )]));
        }

        let plural = if orphans.len() == 1 { "y" } else { "ies" };

        if dry_run {
            let json = serde_json::json!({
                "ok": true,
                "orphan_count": orphans.len(),
                "dry_run": true,
                "orphans": orphans,
                "message": format!(
                    "{} orphaned index entr{plural} found (index entry present, no backing file on disk). \
                     Call again with dry_run=false to purge.",
                    orphans.len(),
                ),
            });
            return Ok(CallToolResult::success(vec![ContentBlock::text(
                serde_json::to_string_pretty(&json).unwrap_or_default(),
            )]));
        }

        let ids: Vec<String> = orphans.iter().map(|o| o.id.clone()).collect();
        let wal_path = self.wal_path();
        for id in &ids {
            if let Err(e) = crate::vectordb::VectorStore::append_wal_record(
                &wal_path,
                &crate::vectordb::WalRecord::Remove(id.clone()),
            ) {
                tracing::error!(
                    "repair_index_orphans: failed to append remove to WAL for {id}: {e}"
                );
            }
        }
        {
            let mut store = self.store.write();
            for id in &ids {
                store.remove(id);
            }
        }
        self.save_store();

        let json = serde_json::json!({
            "ok": true,
            "orphan_count": orphans.len(),
            "dry_run": false,
            "purged": orphans,
            "message": format!("Purged {} orphaned index entr{plural}.", orphans.len()),
        });
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&json).unwrap_or_default(),
        )]))
    }

    pub(crate) fn handle_apply_consolidation_batch(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let seed_id = args
            .get("seed_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: seed_id"),
                data: None,
            })?;

        let updates_val = args.get("updates").ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from("Missing required parameter: updates"),
            data: None,
        })?;

        let updates: std::collections::HashMap<
            String,
            std::collections::HashMap<String, JsonValue>,
        > = serde_json::from_value(updates_val.clone()).map_err(|e| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Invalid updates format: {}", e)),
            data: None,
        })?;

        if updates.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Parameter 'updates' must be a non-empty object"),
                data: None,
            });
        }

        for node_updates in updates.values() {
            if let Some(body) = node_updates.get("body").and_then(|v| v.as_str()) {
                self.reject_machine_paths(body, None)?;
            }
            if let Some(content) = node_updates.get("content").and_then(|v| v.as_str()) {
                self.reject_machine_paths(content, None)?;
            }
        }

        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let graph = self.graph.read();
        let mut ctx = crate::batch_ops::BatchContext::new(&graph, &self.pkb_root);

        let summary = crate::batch_ops::consolidation::apply_consolidation_batch(
            &mut ctx, seed_id, updates, dry_run,
        )
        .map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to apply consolidation batch: {}", e)),
            data: None,
        })?;

        drop(graph);
        if !dry_run && summary.changed > 0 {
            self.finalize_batch(&summary.modified_paths, &summary.removed_paths);
        }

        let json = serde_json::to_string_pretty(&summary).unwrap_or_default();
        if dry_run {
            let msg = format!("{}{}", DRY_RUN_WARNING, json);
            Ok(CallToolResult::success(vec![ContentBlock::text(msg)]))
        } else {
            Ok(CallToolResult::success(vec![ContentBlock::text(json)]))
        }
    }

    pub(crate) fn handle_get_consolidation_cluster(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let seed_id = args.get("seed_id").and_then(|v| v.as_str());
        let max_nodes = (args
            .get("max_nodes")
            .and_then(|v| v.as_i64())
            .unwrap_or(GET_BATCH_MAX_IDS as i64)
            .max(1) as usize)
            .min(GET_BATCH_MAX_IDS);
        let vector_top_k = (args
            .get("vector_top_k")
            .and_then(|v| v.as_i64())
            .unwrap_or(10)
            .max(1) as usize)
            .min(SEARCH_MAX_LIMIT);

        let graph = self.graph.read();
        let store = self.store.read();

        let cluster = crate::batch_ops::consolidation::get_consolidation_cluster(
            &graph,
            &store,
            seed_id,
            max_nodes,
            vector_top_k,
            &self.pkb_root,
        )
        .map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to get consolidation cluster: {}", e)),
            data: None,
        })?;

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&cluster).unwrap_or_default(),
        )]))
    }

    // =========================================================================
    // CONSOLIDATED TOOLS (Progressive Disclosure)
    // =========================================================================
}

#[cfg(test)]
mod batch_finalize_tests {
    use super::*;
    use crate::embeddings::Embedder;
    use crate::graph_store::GraphStore;
    use crate::vectordb::VectorStore;
    use parking_lot::RwLock;
    use serde_json::json;
    use std::path::Path;
    use std::sync::Arc;

    fn build_disk_server(pkb_root: &Path) -> PkbSearchServer {
        std::fs::create_dir_all(pkb_root.join("projects")).unwrap();
        std::fs::write(
            pkb_root.join("polecat.yaml"),
            "projects:\n  test-project: {}\n  p: {}\n  aops: {}\n",
        )
        .unwrap();
        std::fs::write(
            pkb_root.join("projects/test-project.md"),
            "---\nid: test-project\ntitle: Test Project\ntype: project\nstatus: active\n---\n\n\
             # Test Project\n",
        )
        .unwrap();

        let store = VectorStore::new(crate::embeddings::EMBEDDING_DIM);
        let embedder = Embedder::new_dummy();
        let graph = GraphStore::build_from_directory(pkb_root);
        PkbSearchServer::new(
            Arc::new(RwLock::new(store)),
            Arc::new(embedder),
            pkb_root.to_path_buf(),
            pkb_root.join("test-index.bin"),
            Arc::new(RwLock::new(graph)),
        )
    }

    /// After a `batch_update` mutates frontmatter, the in-memory vector
    /// store entries must reflect the new values — search/list_documents
    /// otherwise return stale fields. This was the correctness bug fixed
    /// by the batch finalize pipeline.
    #[test]
    fn test_batch_update_refreshes_vector_store_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkb_root = dir.path();
        let server = build_disk_server(pkb_root);

        // Create three tasks under the project. Each call goes through the
        // create + try_upsert_document path, which seeds the vector store.
        for i in 1..=3 {
            let args = json!({
                "title": format!("Task {i}"),
                "slug": format!("task-{i}"),
                "parent": "test-project",
                "project": "test-project",
                "status": "ready",
            });
            server
                .handle_create_task(&args)
                .unwrap_or_else(|e| panic!("create_task {i} failed: {e:?}"));
        }

        // Snapshot the store: pick the freshly created tasks (status=active).
        let pre: std::collections::HashMap<String, Option<String>> = {
            let s = server.store.read();
            s.documents()
                .filter_map(|(_path, e)| {
                    if !e.id.is_empty() {
                        Some((e.id.clone(), e.status.clone()))
                    } else {
                        None
                    }
                })
                .collect()
        };
        let task_ids: Vec<String> = pre
            .iter()
            .filter(|(_, status)| status.as_deref() == Some("ready"))
            .filter(|(id, _)| id.starts_with("test_project_"))
            .map(|(id, _)| id.clone())
            .collect();
        assert_eq!(
            task_ids.len(),
            3,
            "expected 3 ready task entries; got {pre:?}"
        );

        // Run a batch update that flips status to "blocked". Note:
        // a bare status="review" write is rejected — carry a blocker so
        // this exercises the batch-update path, not the guard.
        let args = json!({
            "ids": task_ids,
            "updates": { "status": "in_progress", "blocker": "test fixture: awaiting upstream" },
            "dry_run": false
        });
        let result = server.handle_batch_update(&args).expect("batch_update");
        let text = result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect::<String>();
        assert!(
            text.contains("\"changed\": 3"),
            "expected 3 changes; got: {text}"
        );

        // The fix: store entries should reflect the new status.
        let post: std::collections::HashMap<String, Option<String>> = {
            let s = server.store.read();
            s.documents()
                .filter_map(|(_path, e)| {
                    if !e.id.is_empty() {
                        Some((e.id.clone(), e.status.clone()))
                    } else {
                        None
                    }
                })
                .collect()
        };
        for id in &task_ids {
            let status = post
                .get(id)
                .unwrap_or_else(|| panic!("entry {id} missing after batch_update"));
            assert_eq!(
                status.as_deref(),
                Some("in_progress"),
                "entry {id} should carry status=in_progress in vector store; got {status:?}"
            );
        }
    }

    /// Agent-set `intent` (or legacy `priority`) via `batch_update` is accepted
    /// under Nic's standing delegation to agents (specs/pkb-rules.md §6.3) — the range check (`is_valid_intent`)
    /// still applies, but there is no longer an authority guard.
    #[test]
    fn test_batch_update_accepts_agent_intent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkb_root = dir.path();
        let server = build_disk_server(pkb_root);

        let create_args = json!({
            "title": "Batch Intent Task",
            "slug": "batch-intent-task",
            "parent": "test-project",
            "project": "test-project",
            "status": "ready",
        });
        server
            .handle_create_task(&create_args)
            .expect("create_task failed");

        let args = json!({
            "parent": "test-project",
            "updates": { "intent": 0 },
            "dry_run": false
        });
        server
            .handle_batch_update(&args)
            .expect("agent-supplied intent via batch_update should be accepted");

        let graph = server.graph.read();
        let node = graph
            .resolve("Batch Intent Task")
            .expect("task should exist");
        assert_eq!(
            node.intent,
            Some(0),
            "intent must have been written to the graph"
        );
    }

    use crate::batch_ops::tree_snapshot;

    fn response_text(result: &CallToolResult) -> String {
        result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect::<String>()
    }

    /// Three linked tasks under `test-project`: `t3` carries a wikilink to `t2`,
    /// so a merge with `t2` as the source has both a reference to redirect and a
    /// node to archive — i.e. real writes to decline.
    fn seed_linked_tasks(pkb_root: &Path, server: &PkbSearchServer) {
        for (id, body) in [("t1", ""), ("t2", ""), ("t3", "See [[t2]].\n")] {
            std::fs::write(
                pkb_root.join(format!("{id}.md")),
                format!(
                    "---\nid: {id}\ntitle: Task {id}\ntype: task\nstatus: active\n\
                     parent: test-project\n---\n\n{body}"
                ),
            )
            .unwrap();
        }
        let mut graph = server.graph.write();
        *graph = GraphStore::build_from_directory(pkb_root);
    }

    #[test]
    fn test_batch_and_merge_dry_run_write_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkb_root = dir.path();
        let server = build_disk_server(pkb_root);

        // Create tasks to update
        let task_ids = vec!["t1".to_string(), "t2".to_string()];
        for id in &task_ids {
            std::fs::write(
                pkb_root.join(format!("{}.md", id)),
                format!("---\nid: {}\ntitle: Task {}\ntype: task\nstatus: active\nparent: test-project\n---\n", id, id),
            )
            .unwrap();
        }
        // Force graph rebuild
        {
            let mut graph = server.graph.write();
            *graph = GraphStore::build_from_directory(pkb_root);
        }

        // A dry run must leave every byte on disk untouched. Asserting only on the
        // response text passes even when the write happens — that is exactly how a
        // dry-run regression shipped before (see the `--dry-run` sync defect).
        let before = tree_snapshot(pkb_root);
        assert!(
            !before.is_empty(),
            "snapshot helper found no files — the disk assertions below would be vacuous"
        );

        // Run batch update as dry-run
        let args = json!({
            "ids": task_ids,
            "updates": { "status": "in_progress" },
            "dry_run": true
        });
        let result = server.handle_batch_update(&args).expect("batch_update");
        let text = result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect::<String>();
        assert!(
            text.contains("Pass dry_run=false to execute"),
            "expected dry-run warning in: {text}"
        );
        assert!(
            text.contains("\"dry_run\": true"),
            "expected dry_run: true in JSON: {text}"
        );
        assert_eq!(
            tree_snapshot(pkb_root),
            before,
            "batch_update dry run modified files on disk"
        );

        // Run merge_node as dry-run
        let merge_args = json!({
            "canonical_id": "t1",
            "source_ids": ["t2"],
            "dry_run": true
        });
        let merge_result = server.handle_merge_node(&merge_args).expect("merge_node");
        let merge_text = merge_result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect::<String>();
        assert!(
            merge_text.contains("Pass dry_run=false to execute"),
            "expected dry-run warning in: {merge_text}"
        );
        assert_eq!(
            tree_snapshot(pkb_root),
            before,
            "merge_node dry run modified files on disk"
        );
        // The counters describe changes that did not happen, so they must not read
        // as completed writes.
        assert!(
            merge_text.contains("would be archived"),
            "dry-run counters must be phrased in the conditional: {merge_text}"
        );
        let src = std::fs::read_to_string(pkb_root.join("t2.md")).expect("t2.md");
        assert!(
            !src.contains("superseded_by"),
            "merge_node dry run archived the source node: {src}"
        );
    }

    /// Every MCP handler that takes a `dry_run` parameter, driven through both
    /// branches on its own fixture.
    ///
    /// Each case asserts two things, and the second is what makes the first
    /// worth anything:
    ///
    /// 1. with `dry_run: true`, every byte under the PKB root is unchanged;
    /// 2. the *same call* with `dry_run: false` changes something.
    ///
    /// Without (2) a dry-run test passes trivially whenever the operation
    /// matched nothing — and a test that cannot tell "declined to write" from
    /// "had nothing to write" cannot tell either of them from "wrote". That was
    /// the gap: the response text said no write had happened, and nothing
    /// checked. Response text is asserted here too, but only after disk.
    #[test]
    fn test_every_dry_run_gated_handler_writes_nothing() {
        type Handler = fn(&PkbSearchServer, &JsonValue) -> Result<CallToolResult, McpError>;

        // (label, handler, args without `dry_run`, substring the dry-run response must carry)
        let cases: Vec<(&str, Handler, JsonValue, &str)> = vec![
            (
                "batch_update",
                PkbSearchServer::handle_batch_update,
                json!({ "ids": ["t1", "t2"], "updates": { "status": "in_progress", "blocker": "dry-run cover" } }),
                "\"dry_run\": true",
            ),
            (
                "batch_archive",
                PkbSearchServer::handle_batch_archive,
                json!({ "ids": ["t1", "t2"], "reason": "dry-run cover" }),
                "\"dry_run\": true",
            ),
            (
                "batch_reparent",
                PkbSearchServer::handle_batch_reparent,
                json!({ "ids": ["t2"], "new_parent": "t1" }),
                "\"dry_run\": true",
            ),
            (
                "batch_reclassify",
                PkbSearchServer::handle_batch_reclassify,
                json!({ "ids": ["t2"], "new_type": "knowledge" }),
                "\"dry_run\": true",
            ),
            (
                "batch_merge",
                PkbSearchServer::handle_batch_merge,
                json!({ "canonical": "t1", "merge_ids": ["t2"] }),
                "\"dry_run\": true",
            ),
            (
                "batch_create_epics",
                PkbSearchServer::handle_batch_create_epics,
                json!({
                    "parent": "test-project",
                    "epics": [{ "title": "Epic E", "task_ids": ["t1", "t2"] }]
                }),
                "\"dry_run\": true",
            ),
            (
                "merge_node",
                PkbSearchServer::handle_merge_node,
                json!({ "canonical_id": "t1", "source_ids": ["t2"] }),
                "nothing was written",
            ),
            (
                "apply_consolidation_batch",
                PkbSearchServer::handle_apply_consolidation_batch,
                json!({ "seed_id": "t1", "updates": { "t1": { "status": "done" }, "t2": { "status": "in_progress", "blocker": "dry-run cover" } } }),
                "\"dry_run\": true",
            ),
        ];

        for (label, handler, base, marker) in cases {
            let dir = tempfile::tempdir().expect("tempdir");
            let pkb_root = dir.path();
            let server = build_disk_server(pkb_root);
            seed_linked_tasks(pkb_root, &server);

            let before = tree_snapshot(pkb_root);
            assert!(
                before.len() >= 4,
                "{label}: fixture is missing files, so the disk assertions below \
                 would be vacuous; snapshot held {}",
                before.len()
            );

            let mut dry_args = base.clone();
            dry_args["dry_run"] = json!(true);
            let dry = handler(&server, &dry_args)
                .unwrap_or_else(|e| panic!("{label} dry run returned an error: {e:?}"));

            assert_eq!(
                tree_snapshot(pkb_root),
                before,
                "{label} with dry_run=true modified files on disk"
            );

            let dry_text = response_text(&dry);
            assert!(
                dry_text.contains(marker),
                "{label} dry-run response is missing {marker:?}: {dry_text}"
            );

            // Vacuity guard: prove the operation had a write to decline.
            let mut live_args = base;
            live_args["dry_run"] = json!(false);
            handler(&server, &live_args)
                .unwrap_or_else(|e| panic!("{label} live run returned an error: {e:?}"));

            assert_ne!(
                tree_snapshot(pkb_root),
                before,
                "{label} wrote nothing even with dry_run=false — the dry_run=true \
                 assertion above proved nothing about the gate"
            );
        }
    }

    // ── batch_merge must record the merge via the canonical
    // node's own `supersedes` list, not a hand-written `superseded_by` on
    // the merged-away source (superseded_by is a computed reverse index).

    #[test]
    fn test_batch_merge_records_supersedes_on_canonical_not_superseded_by_on_source() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkb_root = dir.path();
        let server = build_disk_server(pkb_root);

        std::fs::write(
            pkb_root.join("task-canon.md"),
            "---\nid: task-canon\ntitle: Canonical\ntype: task\nstatus: ready\nparent: test-project\n---\n\n# Canonical\n",
        )
        .unwrap();
        std::fs::write(
            pkb_root.join("task-dup.md"),
            "---\nid: task-dup\ntitle: Duplicate\ntype: task\nstatus: ready\nparent: test-project\n---\n\n# Duplicate\n",
        )
        .unwrap();
        {
            let mut graph = server.graph.write();
            *graph = GraphStore::build_from_directory(pkb_root);
        }

        server
            .handle_batch_merge(&json!({
                "canonical": "task-canon",
                "merge_ids": ["task-dup"],
                "dry_run": false,
            }))
            .unwrap_or_else(|e| panic!("batch_merge failed: {e:?}"));

        let canon_disk = std::fs::read_to_string(pkb_root.join("task-canon.md")).unwrap();
        assert!(
            canon_disk.contains("supersedes") && canon_disk.contains("task-dup"),
            "canonical must record the merge via its own supersedes list, got:\n{canon_disk}"
        );

        // merged source must be deleted outright (specs/pkb-rules.md §3.3)
        assert!(
            !pkb_root.join("task-dup.md").exists(),
            "merged-away source must be deleted outright, got file still on disk"
        );

        let rebuilt = GraphStore::build_from_directory(pkb_root);
        assert!(
            rebuilt.get_node("task-dup").is_none(),
            "task-dup should not be in graph"
        );

        // Re-running the same merge is idempotent: skipped cleanly.
        {
            let mut graph = server.graph.write();
            *graph = GraphStore::build_from_directory(pkb_root);
        }
        let res = server
            .handle_batch_merge(&json!({
                "canonical": "task-canon",
                "merge_ids": ["task-dup"],
                "dry_run": false,
            }))
            .unwrap_or_else(|e| panic!("second batch_merge failed: {e:?}"));
        let res_text = res.content[0].as_text().unwrap().text.clone();
        assert!(
            res_text.contains("\"skipped\": 1"),
            "re-running merge should skip already-merged source: {res_text}"
        );
    }

    #[test]
    fn test_batch_merge_deletes_duplicate_and_rewrites_all_inbound_edges() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkb_root = dir.path();
        let server = build_disk_server(pkb_root);

        std::fs::write(
            pkb_root.join("task-canon.md"),
            "---\nid: task-canon\ntitle: Canonical\ntype: task\nstatus: ready\nparent: test-project\n---\n\n# Canonical\n",
        )
        .unwrap();
        std::fs::write(
            pkb_root.join("task-dup.md"),
            "---\nid: task-dup\ntitle: Duplicate\ntype: task\nstatus: ready\nparent: test-project\n---\n\n# Duplicate\n",
        )
        .unwrap();
        std::fs::write(
            pkb_root.join("task-child.md"),
            "---\nid: task-child\ntitle: Child\ntype: task\nstatus: ready\nparent: task-dup\n---\n\n# Child\n",
        )
        .unwrap();
        std::fs::write(
            pkb_root.join("task-dep.md"),
            "---\nid: task-dep\ntitle: Dep\ntype: task\nstatus: ready\ndepends_on:\n  - task-dup\n---\n\n# Dep\n",
        )
        .unwrap();
        std::fs::write(
            pkb_root.join("task-sdep.md"),
            "---\nid: task-sdep\ntitle: SDep\ntype: task\nstatus: ready\nsoft_depends_on:\n  - task-dup\n---\n\n# SDep\n",
        )
        .unwrap();
        std::fs::write(
            pkb_root.join("task-block.md"),
            "---\nid: task-block\ntitle: Block\ntype: task\nstatus: ready\nblocks:\n  - task-dup\n---\n\n# Block\n",
        )
        .unwrap();
        std::fs::write(
            pkb_root.join("task-sblock.md"),
            "---\nid: task-sblock\ntitle: SBlock\ntype: task\nstatus: ready\nsoft_blocks:\n  - task-dup\n---\n\n# SBlock\n",
        )
        .unwrap();
        std::fs::write(
            pkb_root.join("task-close.md"),
            "---\nid: task-close\ntitle: Close\ntype: task\nstatus: ready\ncloses:\n  - task-dup\n---\n\n# Close\n",
        )
        .unwrap();
        std::fs::write(
            pkb_root.join("task-super.md"),
            "---\nid: task-super\ntitle: Super\ntype: task\nstatus: ready\nsupersedes:\n  - task-dup\n---\n\n# Super\n",
        )
        .unwrap();

        {
            let mut graph = server.graph.write();
            *graph = GraphStore::build_from_directory(pkb_root);
        }

        server
            .handle_batch_merge(&json!({
                "canonical": "task-canon",
                "merge_ids": ["task-dup"],
                "dry_run": false,
            }))
            .unwrap_or_else(|e| panic!("batch_merge failed: {e:?}"));

        // 1. Duplicate file must be deleted outright (specs/pkb-rules.md §3.3)
        assert!(
            !pkb_root.join("task-dup.md").exists(),
            "duplicate file must NOT exist on disk after batch_merge"
        );

        // 2. Canonical must record supersedes
        let canon_disk = std::fs::read_to_string(pkb_root.join("task-canon.md")).unwrap();
        assert!(
            canon_disk.contains("supersedes") && canon_disk.contains("task-dup"),
            "canonical must record the merge via its own supersedes list, got:\n{canon_disk}"
        );

        // 3. Every edge that pointed at task-dup now points at task-canon
        let child_disk = std::fs::read_to_string(pkb_root.join("task-child.md")).unwrap();
        assert!(
            child_disk.contains("parent: task-canon"),
            "child parent not rewritten: {child_disk}"
        );
        assert!(
            !child_disk.contains("task-dup"),
            "child still references duplicate: {child_disk}"
        );

        let dep_disk = std::fs::read_to_string(pkb_root.join("task-dep.md")).unwrap();
        assert!(
            dep_disk.contains("task-canon"),
            "dep not rewritten: {dep_disk}"
        );
        assert!(
            !dep_disk.contains("task-dup"),
            "dep still references duplicate: {dep_disk}"
        );

        let sdep_disk = std::fs::read_to_string(pkb_root.join("task-sdep.md")).unwrap();
        assert!(
            sdep_disk.contains("task-canon"),
            "sdep not rewritten: {sdep_disk}"
        );
        assert!(
            !sdep_disk.contains("task-dup"),
            "sdep still references duplicate: {sdep_disk}"
        );

        let block_disk = std::fs::read_to_string(pkb_root.join("task-block.md")).unwrap();
        assert!(
            block_disk.contains("task-canon"),
            "blocks not rewritten: {block_disk}"
        );
        assert!(
            !block_disk.contains("task-dup"),
            "blocks still references duplicate: {block_disk}"
        );

        let sblock_disk = std::fs::read_to_string(pkb_root.join("task-sblock.md")).unwrap();
        assert!(
            sblock_disk.contains("task-canon"),
            "soft_blocks not rewritten: {sblock_disk}"
        );
        assert!(
            !sblock_disk.contains("task-dup"),
            "soft_blocks still references duplicate: {sblock_disk}"
        );

        let close_disk = std::fs::read_to_string(pkb_root.join("task-close.md")).unwrap();
        assert!(
            close_disk.contains("task-canon"),
            "closes not rewritten: {close_disk}"
        );
        assert!(
            !close_disk.contains("task-dup"),
            "closes still references duplicate: {close_disk}"
        );

        let super_disk = std::fs::read_to_string(pkb_root.join("task-super.md")).unwrap();
        assert!(
            super_disk.contains("task-canon"),
            "supersedes not rewritten: {super_disk}"
        );
        assert!(
            !super_disk.contains("task-dup"),
            "supersedes still references duplicate: {super_disk}"
        );

        // 4. In the rebuilt GraphStore, task-dup is absent and no edge points to it
        let rebuilt = GraphStore::build_from_directory(pkb_root);
        assert!(
            rebuilt.get_node("task-dup").is_none(),
            "task-dup should not be in graph"
        );
        for edge in rebuilt.edges() {
            assert_ne!(
                edge.target, "task-dup",
                "found edge pointing at deleted task-dup: {edge:?}"
            );
        }
    }

    #[test]
    fn test_lint_and_index_resolution_pass_with_deleted_duplicate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkb_root = dir.path();

        // Canonical task that supersedes a deleted duplicate
        std::fs::write(
            pkb_root.join("task-canon.md"),
            "---\nid: task-canon\ntitle: Canonical Task\ntype: task\nstatus: ready\nsupersedes:\n  - task-dup-deleted\n---\n\n# Canonical\n",
        )
        .unwrap();

        // A dependent task pointing to canonical
        std::fs::write(
            pkb_root.join("task-dep.md"),
            "---\nid: task-dep\ntitle: Dependent Task\ntype: task\nstatus: ready\ndepends_on:\n  - task-canon\n---\n\n# Dep\n",
        )
        .unwrap();

        // 1. Lint check: lint_directory must NOT report ref-broken-dep on supersedes of deleted duplicate
        let (results, _) = crate::lint::lint_directory(pkb_root, false, true);
        for res in &results {
            for diag in &res.diagnostics {
                assert_ne!(
                    diag.rule, "ref-broken-dep",
                    "lint must not fail on deleted supersedes duplicate: {:?}",
                    diag.message
                );
            }
        }

        // 2. Index resolution: GraphStore builds cleanly and resolves canonical
        let graph = GraphStore::build_from_directory(pkb_root);
        let canon = graph.get_node("task-canon").expect("task-canon in graph");
        assert_eq!(canon.supersedes, vec!["task-dup-deleted".to_string()]);
        assert!(
            graph.get_node("task-dup-deleted").is_none(),
            "deleted duplicate must not be in graph"
        );
        let dep = graph.get_node("task-dep").expect("task-dep in graph");
        assert_eq!(dep.depends_on, vec!["task-canon".to_string()]);
    }
}
