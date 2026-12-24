use rmcp::model::*;
use rmcp::ErrorData as McpError;
use serde_json::Value as JsonValue;
use std::borrow::Cow;
use std::sync::atomic::Ordering;

use super::{PkbSearchServer, LIST_MAX_LIMIT};

impl PkbSearchServer {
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
}
