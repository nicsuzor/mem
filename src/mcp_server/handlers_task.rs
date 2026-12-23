use crate::graph::{is_completed, GraphNode};
use crate::graph_store::GraphStore;
use rmcp::model::*;
use rmcp::ErrorData as McpError;
use serde_json::Value as JsonValue;
use std::borrow::Cow;
use std::collections::HashSet;

use super::{PkbSearchServer, MAX_RESULTS};

/// Parse and validate the `status` filter parameter for `list_tasks`.
/// Supports:
/// - A single status string: `"ready"`
/// - A comma-separated status string: `"ready,in_progress"`
/// - An array of status strings: `["ready", "in_progress"]`
/// - An array of comma-separated status strings: `["ready,in_progress", "review"]`
///
/// Returns `Ok(None)` if status is omitted or null.
/// Returns `Ok(Some(Vec<String>))` with lowercase status strings.
/// Returns `Err(McpError)` with `INVALID_PARAMS` if any status is invalid or type is not string/array of strings.
pub(crate) fn parse_status_filter(
    val: Option<&JsonValue>,
) -> Result<Option<Vec<String>>, McpError> {
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let mut statuses = Vec::new();
    match v {
        JsonValue::String(s) => {
            let s_trimmed = s.trim();
            if s_trimmed.is_empty() {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Invalid status filter \"{s}\". Must be one of the stored status values: {}.",
                        crate::graph::VALID_STATUSES.join(", ")
                    )),
                    data: None,
                });
            }
            for part in s_trimmed.split(',') {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Invalid status filter \"{part}\". Must be one of the stored status values: {}.",
                            crate::graph::VALID_STATUSES.join(", ")
                        )),
                        data: None,
                    });
                }
                let lower = trimmed.to_ascii_lowercase();
                if !crate::graph::is_valid_status(&lower) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Invalid status filter \"{trimmed}\". Must be one of the stored status values: {}.",
                            crate::graph::VALID_STATUSES.join(", ")
                        )),
                        data: None,
                    });
                }
                statuses.push(lower);
            }
        }
        JsonValue::Array(arr) => {
            for item in arr {
                match item {
                    JsonValue::String(s) => {
                        let s_trimmed = s.trim();
                        if s_trimmed.is_empty() {
                            return Err(McpError {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(format!(
                                    "Invalid status filter \"{s}\". Must be one of the stored status values: {}.",
                                    crate::graph::VALID_STATUSES.join(", ")
                                )),
                                data: None,
                            });
                        }
                        for part in s_trimmed.split(',') {
                            let trimmed = part.trim();
                            if trimmed.is_empty() {
                                return Err(McpError {
                                    code: ErrorCode::INVALID_PARAMS,
                                    message: Cow::from(format!(
                                        "Invalid status filter \"{part}\". Must be one of the stored status values: {}.",
                                        crate::graph::VALID_STATUSES.join(", ")
                                    )),
                                    data: None,
                                });
                            }
                            let lower = trimmed.to_ascii_lowercase();
                            if !crate::graph::is_valid_status(&lower) {
                                return Err(McpError {
                                    code: ErrorCode::INVALID_PARAMS,
                                    message: Cow::from(format!(
                                        "Invalid status filter \"{trimmed}\". Must be one of the stored status values: {}.",
                                        crate::graph::VALID_STATUSES.join(", ")
                                    )),
                                    data: None,
                                });
                            }
                            statuses.push(lower);
                        }
                    }
                    _ => {
                        return Err(McpError {
                            code: ErrorCode::INVALID_PARAMS,
                            message: Cow::from(format!(
                                "Invalid status filter element: expected string, got {item}"
                            )),
                            data: None,
                        });
                    }
                }
            }
        }
        _ => {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Invalid status filter type: expected string or array of strings, got {v}"
                )),
                data: None,
            });
        }
    }
    Ok(Some(statuses))
}

pub(crate) const GET_TASK_FIELDS: &[&str] = &[
    "blocked",
    "blocks",
    "blocks_count",
    "body",
    "body_bytes",
    "children",
    "children_count",
    "classification",
    "closes",
    "contributed_by",
    "contributed_by_count",
    "contributes_to",
    "days_until_due",
    "depends_on",
    "display",
    "explanation",
    "flow",
    "frontmatter",
    "goals",
    "id",
    "links_in",
    "links_in_count",
    "links_out",
    "lint_warnings",
    "parent",
    "parse_warnings",
    "project",
    "routes",
    "routes_truncated",
    "salience",
    "soft_blocks",
    "soft_blocks_count",
    "status",
    "subtasks",
    "subtasks_count",
    "title",
    "truncated",
];

pub(crate) const LIST_TASKS_FIELDS: &[&str] = &[
    "alias",
    "aliases",
    "assignee",
    "blocked",
    "body_excerpt",
    "branch",
    "classification",
    "complexity",
    "consequence",
    "created",
    "deadline_class",
    "decision_value",
    "depends_on",
    "due",
    "edge_template",
    "effort",
    "flow",
    "flow_status",
    "gain",
    "goal_type",
    "handled_at",
    "handled_by",
    "id",
    "intent",
    "links",
    "links_in",
    "links_out",
    "loss_averted",
    "modified",
    "node_type",
    "on_cliff",
    "parent",
    "pr_url",
    "project",
    "ready",
    "reason",
    "relationship_summary",
    "release_summary",
    "released_at",
    "severity",
    "status",
    "superseded_by",
    "tags",
    "title",
    "type",
];

pub(crate) const NESTED_TASKS_JSON_FIELDS: &[&str] = &[
    "assignee",
    "blocked",
    "branch",
    "children",
    "complexity",
    "created",
    "decision_value",
    "due",
    "gain",
    "id",
    "intent",
    "is_context",
    "loss_averted",
    "node_type",
    "pr_url",
    "project",
    "status",
    "title",
    "type",
];

impl PkbSearchServer {
    pub(crate) fn handle_create_task(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        if args.get("path").is_some() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "The 'path' parameter is no longer supported. Please use 'dir' instead.",
                ),
                data: None,
            });
        }

        let is_target = args
            .get("type")
            .and_then(|v| v.as_str())
            .map(crate::graph::normalize_node_type)
            == Some("target");

        if let Some(obj) = args.as_object() {
            let extra: &[&str] = if is_target {
                &[
                    "slug",
                    "task_title",
                    "id",
                    "filename",
                    "dir",
                    "session_id",
                    "allow_missing_parent",
                    "force",
                    "severity",
                ]
            } else {
                &[
                    "slug",
                    "task_title",
                    "id",
                    "filename",
                    "dir",
                    "session_id",
                    "allow_missing_parent",
                    "force",
                ]
            };
            crate::document_crud::check_task_keys(obj.iter(), extra).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            })?;
        }

        let slug = super::parse_and_validate_slug(args)?;

        let filename = args
            .get("filename")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        // Accept `title` (preferred) or `task_title` (alias — some skill docs use this name)
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .or_else(|| args.get("task_title").and_then(|v| v.as_str()))
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: title"),
                data: None,
            })?;

        let project = args
            .get("project")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let role = match args.get("role") {
            None | Some(JsonValue::Null) => None,
            Some(v) => v
                .as_str()
                .map(|s| {
                    let t = s.trim();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    }
                })
                .ok_or_else(|| McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Parameter 'role' must be a string."),
                    data: None,
                })?,
        };
        if let Some(obj) = args.as_object() {
            let received: Vec<&str> = obj.keys().map(|s| s.as_str()).collect();
            tracing::debug!(
                target: "pkb::create_task",
                title = %title,
                received_keys = ?received,
                "create_task invocation"
            );
        }

        let severity = super::parse_target_severity_arg(args, is_target)?;

        if let Some(body) = args.get("body").and_then(|v| v.as_str()) {
            self.reject_machine_paths(body, None)?;
        }

        let links_opt = super::prepare_tool_links_create(args)?;
        if let Some(worth_val) = args.get("worth") {
            crate::graph::validate_worth_value(worth_val).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            })?;
        }
        if let Some(dc_val) = args.get("deadline_class") {
            crate::graph::validate_deadline_class_value(dc_val).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            })?;
        }
        if let Some(ct_val) = args.get("contributes_to") {
            crate::graph::validate_contributes_to_value(ct_val).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            })?;
        }

        let fields = crate::document_crud::TaskFields {
            title: title.to_string(),
            id: args.get("id").and_then(|v| v.as_str()).map(String::from),
            filename,
            slug: Some(slug),
            parent: args
                .get("parent")
                .and_then(|v| v.as_str())
                .map(String::from),
            intent: args
                .get("intent")
                .or_else(|| args.get("priority"))
                .and_then(|v| v.as_i64())
                .map(|v| v as i32),
            tags: args
                .get("tags")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            depends_on: args
                .get("depends_on")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            soft_depends_on: args
                .get("soft_depends_on")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            assignee: args
                .get("assignee")
                .and_then(|v| v.as_str())
                .map(String::from),
            complexity: args
                .get("complexity")
                .and_then(|v| v.as_str())
                .map(String::from),
            effort: args
                .get("effort")
                .and_then(|v| v.as_str())
                .map(String::from),
            consequence: args
                .get("consequence")
                .and_then(|v| v.as_str())
                .map(String::from),
            severity,
            goal_type: args
                .get("goal_type")
                .and_then(|v| v.as_str())
                .map(String::from),
            body: args.get("body").and_then(|v| v.as_str()).map(String::from),
            stakeholder: args
                .get("stakeholder")
                .and_then(|v| v.as_str())
                .map(String::from),
            waiting_since: args
                .get("waiting_since")
                .and_then(|v| v.as_str())
                .map(String::from),
            due: args.get("due").and_then(|v| v.as_str()).map(String::from),
            project: project.clone(),
            role: role.clone(),
            dir: args.get("dir").and_then(|v| v.as_str()).map(String::from),
            task_type: args.get("type").and_then(|v| v.as_str()).map(String::from),
            status: args
                .get("status")
                .and_then(|v| v.as_str())
                .map(String::from),
            session_id: None,
            issue_url: args
                .get("issue_url")
                .and_then(|v| v.as_str())
                .map(String::from),
            release_summary: args
                .get("release_summary")
                .and_then(|v| v.as_str())
                .map(String::from),
            contributes_to: args
                .get("contributes_to")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default(),
            links: links_opt
                .as_ref()
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default(),
            worth: args.get("worth").cloned(),
            deadline_class: args
                .get("deadline_class")
                .and_then(|v| v.as_str())
                .map(String::from),
            classification: args
                .get("classification")
                .and_then(|v| v.as_str())
                .map(String::from),
        };

        // Hierarchy validation: tasks can be root-level (epic collapsed into task)
        // or parented. Goals/targets are strategic and out-of-tree (never parented).
        let task_type_str = fields.task_type.as_deref().unwrap_or("task");
        if !matches!(task_type_str, "task" | "target") {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Invalid task type: {}. Must be one of: task, target.",
                    task_type_str
                )),
                data: None,
            });
        }
        let root_able = matches!(task_type_str, "target" | "task");
        if fields.parent.is_none() && !root_able {
            // Semantic search for candidate parents so agents can immediately see options.
            let suggested_parents: Option<serde_json::Value> = if !fields.title.is_empty() {
                match self.embedder.encode_query(&fields.title) {
                    Ok(query_embedding) => {
                        let candidates = {
                            let store = self.store.read();
                            store.search(
                                &query_embedding,
                                50,
                                &self.pkb_root,
                                None,
                                None,
                                None,
                                None,
                            )
                        };
                        let mut suggestions: Vec<serde_json::Value> = Vec::new();
                        for r in candidates {
                            if suggestions.len() >= 5 {
                                break;
                            }
                            if matches!(r.doc_type.as_deref(), Some("epic") | Some("task")) {
                                suggestions.push(serde_json::json!({
                                    "id": r.id,
                                    "title": r.title,
                                    "type": r.doc_type,
                                    "score": r.score,
                                }));
                            }
                        }
                        if suggestions.is_empty() {
                            None
                        } else {
                            Some(serde_json::json!({ "suggested_parents": suggestions }))
                        }
                    }
                    Err(_) => None,
                }
            } else {
                None
            };

            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Missing required parameter: parent. Tasks must have a parent node. \
                     Only target, learn, and task types can be root-level. \
                     Example: create_task(title=\"...\", parent=\"item-12345678\").",
                ),
                data: suggested_parents,
            });
        }

        // Validate parent exists and is open. Caller can override with flags:
        //   allow_missing_parent=true  — downgrade missing parent to a warning
        //   force=true                 — allow creating under a closed parent
        {
            let allow_missing = args
                .get("allow_missing_parent")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            let graph = self.graph.read();
            if let Some(ref parent_id) = fields.parent {
                match graph.resolve(parent_id) {
                    None => {
                        if allow_missing {
                            tracing::warn!(
                                "create_task: parent '{}' not found in PKB; proceeding because allow_missing_parent=true",
                                parent_id
                            );
                        } else {
                            return Err(McpError {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(format!(
                                    "Parent '{}' not found in PKB. Create the parent node first, fix the ID, or pass allow_missing_parent=true to override.",
                                    parent_id
                                )),
                                data: None,
                            });
                        }
                    }
                    Some(parent_node) => {
                        // Reject target/goal nodes as structural parents (targets are
                        // black holes — link via contributes_to, never parent).
                        if let Err(msg) = graph.reject_target_as_parent(parent_id) {
                            return Err(McpError {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(msg),
                                data: None,
                            });
                        }
                        if let Err(msg) =
                            graph.reject_non_task_child_of_task(parent_id, task_type_str)
                        {
                            return Err(McpError {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(msg),
                                data: None,
                            });
                        }
                        // Reject closed parents unless caller opts in with force=true.
                        let parent_status = parent_node.status.as_deref().unwrap_or("");
                        if crate::graph::is_closed_for_hierarchy(parent_node.status.as_deref())
                            && !force
                        {
                            return Err(McpError {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(format!(
                                    "Parent '{}' is closed (status: {}). Cannot add tasks under a closed parent. \
                                     Pass force=true to override.",
                                    parent_id, parent_status
                                )),
                                data: None,
                            });
                        }

                        // Reject parent/child cycles. Only relevant when an explicit `id`
                        // is supplied (an auto-generated id cannot already be a parent).
                        if let Some(ref child_id) = fields.id {
                            if let Err(msg) = graph.would_create_parent_cycle(child_id, parent_id) {
                                return Err(McpError {
                                    code: ErrorCode::INVALID_PARAMS,
                                    message: Cow::from(msg),
                                    data: None,
                                });
                            }
                        }
                    }
                }
            }
        }

        // Reject hard dependency cycles for explicit id and depends_on.
        if let Some(ref child_id) = fields.id {
            let graph = self.graph.read();
            for dep in &fields.depends_on {
                if let Err(msg) = graph.would_create_hard_cycle(child_id, dep) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(msg),
                        data: None,
                    });
                }
            }
        }

        if fields.id.is_some() {
            let (explicit_id, target_path) =
                crate::document_crud::preview_task_path(&self.pkb_root, &fields).map_err(|e| {
                    McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(e.to_string()),
                        data: None,
                    }
                })?;
            self.check_create_duplicate_id(Some(&explicit_id), &target_path)?;
        }

        let t_total = std::time::Instant::now();

        let t = std::time::Instant::now();
        let path = crate::document_crud::create_task(&self.pkb_root, fields).map_err(|e| {
            let msg = e.to_string();
            let code = if e
                .downcast_ref::<crate::document_crud::ValidationError>()
                .is_some()
                || msg.contains("is too long")
            {
                ErrorCode::INVALID_PARAMS
            } else {
                ErrorCode::INTERNAL_ERROR
            };
            McpError {
                code,
                message: Cow::from(format!("Failed to create task: {msg}")),
                data: None,
            }
        })?;
        let elapsed_write = t.elapsed();
        tracing::debug!(target: "perf::create_task", phase = "write_file", elapsed_ms = elapsed_write.as_secs_f64() * 1000.0);

        let t = std::time::Instant::now();
        let parsed = crate::pkb::parse_file_relative(&path, &self.pkb_root);
        let elapsed_parse = t.elapsed();
        tracing::debug!(target: "perf::create_task", phase = "parse", elapsed_ms = elapsed_parse.as_secs_f64() * 1000.0);

        // Extract ID directly from parsed frontmatter (or fallback to reading the file on disk),
        // never guess via regex on filename stems which can misidentify slug fragments as IDs.
        let task_id = parsed.as_ref().map(|d| d.id()).unwrap_or_else(|| {
            crate::pkb::parse_file(&path)
                .map(|d| d.id())
                .or_else(|| {
                    std::fs::read_to_string(&path).ok().and_then(|content| {
                        for line in content.lines() {
                            let trimmed = line.trim();
                            if let Some(rest) = trimmed.strip_prefix("id:") {
                                let id = rest.trim().trim_matches('"').trim_matches('\'').trim();
                                if !id.is_empty() {
                                    return Some(id.to_string());
                                }
                            }
                            if trimmed == "---" && !line.starts_with("---") {
                                break;
                            }
                        }
                        None
                    })
                })
                .unwrap_or_else(|| crate::pkb::fallback_id(&path))
        });

        // Incremental graph update for the new file
        let newly_ready = if let Some(doc) = parsed {
            let t = std::time::Instant::now();
            let ready = self.rebuild_graph_for_pkb_document_diff(&doc);
            let elapsed_graph = t.elapsed();
            tracing::debug!(target: "perf::create_task", phase = "rebuild_graph_fast", elapsed_ms = elapsed_graph.as_secs_f64() * 1000.0);

            let t = std::time::Instant::now();
            self.try_upsert_document(&doc);
            let elapsed_upsert = t.elapsed();
            tracing::debug!(target: "perf::create_task", phase = "vector_upsert_and_save", elapsed_ms = elapsed_upsert.as_secs_f64() * 1000.0);
            ready
        } else {
            tracing::warn!(
                "Incremental parse failed for {:?}, doing full rebuild",
                path
            );
            let pre_ready = self.snapshot_ready_ids();
            let t = std::time::Instant::now();
            self.rebuild_graph();
            tracing::debug!(target: "perf::create_task", phase = "rebuild_graph_full", elapsed_ms = t.elapsed().as_secs_f64() * 1000.0);
            self.newly_ready_since(&pre_ready)
        };

        let (ev_project, ev_role) = {
            let g = self.graph.read();
            let proj = self
                .resolve_node_project_in_graph(&g, &task_id)
                .or_else(|| self.canonicalize_project_opt(project.as_deref()));
            let r = g
                .get_node(&task_id)
                .and_then(|n| n.contact.as_ref())
                .and_then(|c| c.role.clone())
                .filter(|s| !s.trim().is_empty())
                .or(role);
            (proj, r)
        };
        self.emit_feed_event(crate::event_feed::NewEvent {
            event_type: "task.created".to_string(),
            project: ev_project,
            role: ev_role,
            actor: self.current_actor_opt(),
            task_id: Some(task_id.clone()),
            doc_id: None,
            verdict_id: None,
            artifacts: Vec::new(),
            summary: format!("Created task {}: {}", task_id, title),
        });
        self.emit_task_ready_events(&newly_ready);

        tracing::debug!(target: "perf::create_task", phase = "TOTAL", elapsed_ms = t_total.elapsed().as_secs_f64() * 1000.0);

        // Return structured JSON matching get_task shape. If the post-create graph
        // lookup fails (graph rebuild raced or the file landed in an un-scanned
        // location), fail loudly with the file path — silently returning null
        // frontmatter (the original 2026-04-30 regression mode) hides the bug.
        let get_args = serde_json::json!({ "id": task_id });
        let mut res = self.handle_get_task(&get_args).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!(
                "Failed: create_task node not yet visible in graph for '{task_id}': {}. The file is on disk — retry get_task in a moment.",
                e.message,
            )),
            data: None,
        })?;
        let lint_warnings =
            self.collect_post_mutation_lint_warnings(&[(task_id.clone(), path.clone())]);
        if !lint_warnings.is_empty() {
            let warn_suffix = Self::format_lint_warnings_sentence(&lint_warnings);
            if let Some(ref mut sc) = res.structured_content {
                Self::attach_lint_warnings_to_payload(sc, &lint_warnings);
                let json = serde_json::to_string(sc).unwrap_or_default();
                res.content = vec![ContentBlock::text(json)];
            } else if let Some(first) = res.content.first().and_then(|c| c.as_text()) {
                let updated = format!("{}{}", first.text, warn_suffix);
                res.content = vec![ContentBlock::text(updated)];
            }
        }
        Ok(res)
    }

    /// Claim a task node.
    ///
    /// Routes to one of two strategies based on the resolved node's type:
    ///   - `type: template` -> instantiate a datestamped copy (unchanged
    ///     behavior; see `claim_template_instance` below).
    ///   - `type: task` (or untyped, which this codebase's own conventions
    ///     treat as `task` — see the `unwrap_or_else(|| "task".to_string())`
    ///     prefix computation elsewhere in this file) -> claim IN PLACE: set
    ///     `status: in_progress` (+ optional `assignee`/`session_id`), no new
    ///     node created.
    ///   - anything else (epic, project, goal, target, ...) -> reject.
    ///
    /// The in-place path restores pre-regression behavior: `claim_task` used
    /// to work on regular task nodes before the template feature was added
    /// as a special case; a later change tightened the type gate to reject
    /// *all* non-template nodes instead of falling through to the original
    /// in-place claim.
    pub(crate) fn handle_get_task(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        if let Some(raw_detail) = args.get("detail") {
            const VALID_TASK_DETAILS: &[&str] = &["metadata", "summary", "full"];
            if let Some(d) = raw_detail.as_str() {
                if !VALID_TASK_DETAILS.contains(&d.to_ascii_lowercase().as_str()) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Invalid detail '{d}'. Valid values: metadata, summary, full"
                        )),
                        data: None,
                    });
                }
            } else {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Invalid detail. Valid values: metadata, summary, full"),
                    data: None,
                });
            }
        }
        super::parse_and_validate_fields_param(args, "get_task", GET_TASK_FIELDS)?;

        if let Some(id_array) = args.get("ids").and_then(|v| v.as_array()) {
            let mut items = Vec::new();
            let mut not_found = Vec::new();
            let mut timed_out = Vec::new();
            let budget_ms = args.get("budget_ms").and_then(|v| v.as_u64());
            let start = std::time::Instant::now();

            for (idx, id_val) in id_array.iter().enumerate() {
                let id_str = id_val.as_str().unwrap_or_default();
                if let Some(b) = budget_ms {
                    if start.elapsed().as_millis() as u64 >= b {
                        for rem in &id_array[idx..] {
                            let s = rem.as_str().unwrap_or_default();
                            timed_out.push(serde_json::json!(s));
                        }
                        break;
                    }
                }
                let mut single_args = args.clone();
                if let Some(obj) = single_args.as_object_mut() {
                    obj.remove("ids");
                    obj.insert("id".to_string(), serde_json::json!(id_str));
                }
                match self.handle_get_task_single(&single_args) {
                    Ok(res) => {
                        if let Some(val) = res.structured_content {
                            items.push(val);
                        } else if let Some(first) = res.content.first().and_then(|c| c.as_text()) {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&first.text) {
                                items.push(v);
                            }
                        }
                    }
                    Err(_) => {
                        not_found.push(serde_json::json!(id_str));
                    }
                }
            }
            let mut res_obj = serde_json::json!({
                "items": items,
                "not_found": not_found,
            });
            if budget_ms.is_some() || !timed_out.is_empty() {
                res_obj["timed_out"] = serde_json::json!(timed_out);
            }
            let text = serde_json::to_string(&res_obj).unwrap_or_default();
            return Ok(Self::structured_result(text, res_obj));
        }

        self.handle_get_task_single(args)
    }

    pub(crate) fn handle_get_task_status(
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
        let node = graph.resolve(id).ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Task not found: {id}")),
            data: None,
        })?;

        let status_str = node.status.as_deref().unwrap_or("unknown");
        let ready = graph.is_ready(&node.id);
        let blocked = graph.is_blocked(&node.id);

        let mut res = serde_json::json!({
            "id": node.id,
            "status": status_str,
            "ready": ready,
            "blocked": blocked,
        });
        if let Some(ref a) = node.assignee {
            res["assignee"] = serde_json::json!(a);
        }

        let text = serde_json::to_string(&res).unwrap_or_default();
        Ok(Self::structured_result(text, res))
    }

    pub(crate) fn handle_get_task_single(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        if let Some(raw_detail) = args.get("detail") {
            const VALID_TASK_DETAILS: &[&str] = &["metadata", "summary", "full"];
            if let Some(d) = raw_detail.as_str() {
                if !VALID_TASK_DETAILS.contains(&d.to_ascii_lowercase().as_str()) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Invalid detail '{d}'. Valid values: metadata, summary, full"
                        )),
                        data: None,
                    });
                }
            } else {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Invalid detail. Valid values: metadata, summary, full"),
                    data: None,
                });
            }
        }
        let fields_filter =
            super::parse_and_validate_fields_param(args, "get_task", GET_TASK_FIELDS)?;
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        // Resolve ID to graph node (supports exact ID, filename stem, title)
        let graph = self.graph.read();
        let node = graph.resolve(id).ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Task not found: {id}")),
            data: None,
        })?;
        let abs_path = self.abs_path_for_node(node, Some(&graph))?;
        let cached_status = node.status.clone();
        drop(graph);

        if !abs_path.exists() {
            return Err(McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(format!("Task file not found on disk for ID '{id}'")),
                data: None,
            });
        }

        // The resolved path can exist but be a directory, not a file —
        // a document/directory name collision. Left unchecked, the read below
        // fails with a bare EISDIR ("Is a directory (os error 21)") that names
        // neither the id nor the collision. Name it explicitly instead.
        if abs_path.is_dir() {
            let rel = abs_path
                .strip_prefix(&self.pkb_root)
                .unwrap_or(&abs_path)
                .display();
            return Err(McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(format!(
                    "Failed: document/directory name collision — '{id}' resolves to directory '{rel}'. \
                     There is no file to read for this id. Rename or remove the \
                     colliding directory, or repair the index entry for '{id}'."
                )),
                data: None,
            });
        }

        // Self-heal (AC3): a by-id read must return the state
        // actually on disk, not a cached status that a prior write's
        // in-place patch failed to land (same-process race) or that this
        // process never observed (a write from another `pkb mcp` process).
        // Reparse the file — cheap, single document — and compare `status`
        // against the cached node. On a mismatch, patch the in-memory graph
        // in place before building the response, so the response and every
        // subsequent read in this process are consistent with disk.
        if let Some(fresh_doc) = crate::pkb::parse_file_relative(&abs_path, &self.pkb_root) {
            if fresh_doc.status.as_deref() != cached_status.as_deref() {
                tracing::warn!(
                    id = %id,
                    cached_status = ?cached_status,
                    disk_status = ?fresh_doc.status,
                    "get_task: served-graph status disagreed with disk; self-healing in place"
                );
                self.rebuild_graph_for_pkb_document(&fresh_doc);
            }
        }

        // Re-resolve after the possible self-heal above so every field built
        // below (including `node.status`) reflects disk, not the pre-heal copy.
        let graph = self.graph.read();
        let node = graph.resolve(id).ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Task not found: {id}")),
            data: None,
        })?;

        let content = std::fs::read_to_string(&abs_path).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to read task file: {e}")),
            data: None,
        })?;

        // Parse YAML frontmatter
        let matter = gray_matter::Matter::<gray_matter::engine::YAML>::new();
        let parsed = matter.parse(&content);

        let mut frontmatter = parsed
            .data
            .as_ref()
            .and_then(|d| d.deserialize::<JsonValue>().ok())
            .unwrap_or(JsonValue::Object(serde_json::Map::new()));

        if let Some(obj) = frontmatter.as_object_mut() {
            if !obj.contains_key("project") {
                if let Some(ref proj) = node.project {
                    obj.insert("project".to_string(), serde_json::json!(proj));
                }
            }
        }

        let body = parsed.content.trim().to_string();

        // Build relationship context from graph
        let resolve_ref = |rid: &str| -> serde_json::Value {
            if let Some(n) = graph.resolve(rid) {
                serde_json::json!({
                    "id": n.id,
                    "title": n.label,
                    "status": n.status,
                })
            } else {
                serde_json::json!({ "id": rid })
            }
        };

        let depends_on: Vec<serde_json::Value> =
            node.depends_on.iter().map(|d| resolve_ref(d)).collect();
        let blocks: Vec<serde_json::Value> = node.blocks.iter().map(|b| resolve_ref(b)).collect();
        let soft_blocks: Vec<serde_json::Value> =
            node.soft_blocks.iter().map(|b| resolve_ref(b)).collect();
        // Children carry the claiming session/agent identity too (D1: display-only,
        // soft — reviewer-vs-executor separation visible on reads, never enforced).
        // This covers the common decompose_task case (child node_type "task"),
        // distinct from the `node.subtasks` list below (node_type "subtask").
        let children: Vec<serde_json::Value> = node
            .children
            .iter()
            .map(|c| {
                if let Some(n) = graph.resolve(c) {
                    serde_json::json!({
                        "id": n.id,
                        "title": n.label,
                        "status": n.status,
                        "assignee": n.assignee,
                    })
                } else {
                    serde_json::json!({ "id": c })
                }
            })
            .collect();
        let closes: Vec<serde_json::Value> = node.closes.iter().map(|c| resolve_ref(c)).collect();
        let parent = node.parent.as_ref().map(|p| resolve_ref(p));

        // Build subtask list and inject a checklist section into the body
        let subtask_nodes: Vec<serde_json::Value> = node
            .subtasks
            .iter()
            .map(|sid| {
                if let Some(n) = graph.resolve(sid) {
                    serde_json::json!({
                        "id": n.id,
                        "title": n.label,
                        "status": n.status,
                        // Display-only session/agent identity (D1: soft, non-blocking —
                        // reviewer-vs-executor separation visible on reads, never enforced).
                        "assignee": n.assignee,
                    })
                } else {
                    serde_json::json!({ "id": sid })
                }
            })
            .collect();

        // Sort subtasks by numeric suffix so they appear in order
        let mut subtask_nodes_sorted = subtask_nodes;
        subtask_nodes_sorted.sort_by(|a, b| {
            let parse_n = |v: &serde_json::Value| -> u32 {
                v.get("id")
                    .and_then(|id| id.as_str())
                    .and_then(|id| id.rsplit('.').next())
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0)
            };
            parse_n(a).cmp(&parse_n(b))
        });

        let include_fan_in = args
            .get("include_fan_in")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let detail = args.get("detail").and_then(|v| v.as_str());
        let max_bytes = args
            .get("max_bytes")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        let include_routes = args
            .get("include_routes")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let metadata_only = args
            .get("metadata_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || detail == Some("metadata");
        let is_lean_detail = metadata_only || detail == Some("summary");
        let wants_field = |k: &str| -> bool {
            !is_lean_detail || fields_filter.as_ref().is_some_and(|f| f.contains(k))
        };
        let wants_fan_in = |k: &str| -> bool {
            (include_fan_in && !is_lean_detail)
                || fields_filter.as_ref().is_some_and(|f| f.contains(k))
        };

        let body = if wants_fan_in("subtasks") && !subtask_nodes_sorted.is_empty() {
            let mut checklist = String::from("\n\n## Subtasks\n\n");
            for st in &subtask_nodes_sorted {
                let done = crate::graph::is_completed(st.get("status").and_then(|s| s.as_str()));
                let check = if done { "x" } else { " " };
                let title = st
                    .get("title")
                    .and_then(|t| t.as_str())
                    .unwrap_or("<untitled>");
                let id = st.get("id").and_then(|i| i.as_str()).unwrap_or("");
                checklist.push_str(&format!("- [{check}] **{id}**: {title}\n"));
            }
            format!("{body}{checklist}")
        } else {
            body
        };

        let (body, truncated, total_bytes) = if detail == Some("summary") {
            let limit = max_bytes.unwrap_or(300).min(300);
            let (exc, was_cut) = Self::excerpt_body(&body, limit);
            let total = body.len();
            (exc, was_cut, total)
        } else {
            Self::truncate_body_with_info(body, max_bytes)
        };

        // Compute deadline metadata
        let today = chrono::Utc::now().date_naive();
        let days_until_due: Option<i64> = node.due.as_deref().and_then(|due| {
            let len = std::cmp::min(10, due.len());
            chrono::NaiveDate::parse_from_str(&due[..due.floor_char_boundary(len)], "%Y-%m-%d")
                .ok()
                .map(|due_date| (due_date - today).num_days())
        });

        if fields_filter.is_some() {
            crate::otel::call_metrics::CallMetrics::record_fields_projected(true);
        }

        let contributes_to: Vec<serde_json::Value> = if wants_field("contributes_to") {
            node.contributes_to
                .iter()
                .map(|c| {
                    let mut res = serde_json::to_value(c).unwrap_or_else(|_| serde_json::json!({}));
                    let target_id = c.resolved_to.as_deref().unwrap_or(&c.to);
                    if let Some(n) = graph.resolve(target_id) {
                        if let Some(obj) = res.as_object_mut() {
                            obj.insert("title".to_string(), serde_json::json!(n.label));
                            if let Some(ref s) = n.status {
                                obj.insert("status".to_string(), serde_json::json!(s));
                            }
                        }
                    }
                    res
                })
                .collect()
        } else {
            Vec::new()
        };

        let buffer_days = crate::display_rank::DISPLAY_CLIFF_BUFFER_DAYS;
        let eff = crate::display_rank::resolve_effort_days(node.effort.as_deref());
        let mapped_deadline_class = node.deadline_class.map(|dc| match dc {
            crate::graph::DeadlineClass::Fake => crate::display_rank::DeadlineClass::Fake,
            crate::graph::DeadlineClass::Soft => crate::display_rank::DeadlineClass::Soft,
            crate::graph::DeadlineClass::Hard => crate::display_rank::DeadlineClass::Hard,
        });
        let due_date = node
            .due
            .as_deref()
            .and_then(crate::display_rank::parse_due_date);
        let display = crate::display_rank::TaskDisplay::new(
            graph.is_ready(&node.id),
            graph.is_blocked(&node.id),
            due_date,
            mapped_deadline_class,
            eff,
            today,
            buffer_days,
        );

        let node_flow = if include_routes || wants_field("flow") {
            let mut nf = node.flow.clone();
            if let Some(ref mut flow) = nf {
                if flow.flow_status == crate::flow::FlowStatus::Ok {
                    let is_stale = {
                        let store = self.store.read();
                        if store.is_empty() {
                            false
                        } else {
                            let mut nodes_to_check = vec![node];
                            for link in graph.links_out(&node.id) {
                                if let Some(to) = &link.to {
                                    if let Some(target_node) = graph.resolve(to) {
                                        nodes_to_check.push(target_node);
                                    }
                                }
                            }
                            nodes_to_check.iter().any(|chk| {
                                if chk.path.as_os_str().is_empty() {
                                    return false;
                                }
                                let abs_path = if chk.path.is_absolute() {
                                    chk.path.clone()
                                } else {
                                    self.pkb_root.join(&chk.path)
                                };
                                let Ok(meta) = abs_path.metadata() else {
                                    return false;
                                };
                                let Some(disk_stamp) =
                                    crate::vectordb::FileStamp::from_metadata(&meta)
                                else {
                                    return false;
                                };
                                let rel_path = if chk.path.is_relative() {
                                    chk.path.as_path()
                                } else if let Ok(stripped) = chk.path.strip_prefix(&self.pkb_root) {
                                    stripped
                                } else {
                                    chk.path.as_path()
                                };
                                if let Some(stored_stamp) = store.get_stamp(rel_path) {
                                    disk_stamp != stored_stamp
                                } else if let Some(doc) =
                                    crate::pkb::parse_file_relative(&abs_path, &self.pkb_root)
                                {
                                    store.needs_update(&doc.id(), &doc.file_hash)
                                } else {
                                    false
                                }
                            })
                        }
                    };

                    if is_stale {
                        flow.flow_status = crate::flow::FlowStatus::Stale;
                    } else if graph.has_disagreeing_inputs(node) {
                        flow.flow_status = crate::flow::FlowStatus::DisagreeingInputs;
                    }
                }
            }
            nf
        } else {
            None
        };

        let links_in_all = graph.links_in(&node.id);
        let mut result = serde_json::json!({
            "id": node.task_id.as_deref().unwrap_or(&node.id),
            "title": node.label,
            "status": node.status,
            "project": node.project,
            "classification": node.classification,
            "depends_on": depends_on,
            "parent": parent,
            "blocked": graph.is_blocked(&node.id),
            "days_until_due": days_until_due,
            "display": display,
            "truncated": truncated,
            "body_bytes": total_bytes,
            "salience": self.salience_store.write().record_access(&node.id, crate::salience::AccessType::McpRetrieval),
        });
        if wants_field("links_in_count") {
            result["links_in_count"] = serde_json::json!(links_in_all.len());
        }
        if wants_field("children_count") {
            result["children_count"] = serde_json::json!(children.len());
        }
        if wants_field("subtasks_count") {
            result["subtasks_count"] = serde_json::json!(subtask_nodes_sorted.len());
        }
        if wants_field("blocks_count") {
            result["blocks_count"] = serde_json::json!(blocks.len());
        }
        if wants_field("soft_blocks_count") {
            result["soft_blocks_count"] = serde_json::json!(soft_blocks.len());
        }
        if wants_field("contributed_by_count") {
            result["contributed_by_count"] = serde_json::json!(node.contributed_by.len());
        }
        if wants_fan_in("blocks") {
            result["blocks"] = serde_json::json!(blocks);
        }
        if wants_fan_in("soft_blocks") {
            result["soft_blocks"] = serde_json::json!(soft_blocks);
        }
        if wants_fan_in("children") {
            result["children"] = serde_json::json!(children);
        }
        if wants_field("frontmatter") {
            result["frontmatter"] = frontmatter;
        }
        if wants_fan_in("subtasks") {
            result["subtasks"] = serde_json::json!(subtask_nodes_sorted);
        }
        if wants_field("closes") {
            result["closes"] = serde_json::json!(closes);
        }
        if wants_field("goals") {
            result["goals"] = serde_json::json!(node.goals);
        }
        if wants_field("contributes_to") {
            result["contributes_to"] = serde_json::json!(contributes_to);
        }
        if wants_fan_in("contributed_by") {
            result["contributed_by"] = serde_json::json!(node.contributed_by);
        }
        if wants_field("parse_warnings") {
            result["parse_warnings"] = serde_json::json!(node.parse_warnings);
        }
        if wants_field("links_out") {
            result["links_out"] = serde_json::json!(graph.links_out(&node.id));
        }
        if wants_fan_in("links_in") {
            result["links_in"] = serde_json::json!(links_in_all);
        }
        if wants_field("flow") {
            result["flow"] = serde_json::json!(node_flow);
        }

        if include_routes {
            if let Some((routes, truncated, explanation)) = graph.routes_for_node(&node.id) {
                let routes_map: std::collections::BTreeMap<String, Vec<crate::flow::Route>> =
                    routes.into_iter().map(|(t, tr)| (t, tr.routes)).collect();
                result["routes"] =
                    serde_json::to_value(&routes_map).unwrap_or(serde_json::json!({}));
                result["routes_truncated"] = serde_json::json!(truncated);
                let final_explanation = if let Some(ref flow) = node_flow {
                    if flow.flow_status == crate::flow::FlowStatus::DisagreeingInputs
                        && explanation.contains("serves no priced targets")
                    {
                        format!(
                            "{} inputs disagree with reported edges: serves edge present but not propagated",
                            node.id
                        )
                    } else if flow.flow_status == crate::flow::FlowStatus::Stale
                        && explanation.contains("serves no priced targets")
                    {
                        format!(
                            "{} flow inputs are stale: index has unindexed modifications",
                            node.id
                        )
                    } else {
                        explanation
                    }
                } else {
                    explanation
                };
                result["explanation"] = serde_json::json!(final_explanation);
            } else {
                result["routes"] = serde_json::json!({});
                result["routes_truncated"] = serde_json::json!(false);
                result["explanation"] = serde_json::json!("");
            }
        }

        if !metadata_only {
            result["body"] = serde_json::json!(body);
        }

        if let Some(ref filter) = fields_filter {
            if let Some(map) = result.as_object_mut() {
                map.retain(|k, _| filter.contains(k));
            }
        }

        Self::prune_null_and_empty(&mut result);
        Self::enforce_item_max_bytes(
            &mut result,
            max_bytes,
            fields_filter
                .as_ref()
                .is_none_or(|f| f.contains("truncated")),
        );

        let json = serde_json::to_string(&result).unwrap_or_default();
        Ok(Self::structured_result(json, result))
    }

    // =========================================================================
    // MEMORY + DELETE + COMPLETE TOOLS (4)
    // =========================================================================

    pub(crate) fn handle_get_dependency_tree(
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

        let direction = args
            .get("direction")
            .and_then(|v| v.as_str())
            .unwrap_or("upstream");
        let format = args
            .get("format")
            .and_then(|v| v.as_str())
            .unwrap_or("markdown");
        let recursive = args
            .get("recursive")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        // Bounds traversal depth so a densely-linked graph can't return an
        // unbounded tree. MAX_RESULTS is not the right cap here (this bounds
        // hops, not row count) so it just gets a sane ceiling of its own.
        let max_depth =
            (args.get("max_depth").and_then(|v| v.as_u64()).unwrap_or(10) as usize).min(1000);

        let graph = self.graph.read();
        let node = graph.resolve(id).ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Task not found: {id}")),
            data: None,
        })?;
        let node_id = node.id.clone();
        let node_label = node.label.clone();

        let is_children = direction.eq_ignore_ascii_case("children")
            || direction.eq_ignore_ascii_case("subtasks");
        let tree: Vec<(String, usize)> = if is_children {
            if recursive {
                let mut res = Vec::new();
                fn collect_children(
                    g: &GraphStore,
                    nid: &str,
                    depth: usize,
                    max: usize,
                    out: &mut Vec<(String, usize)>,
                ) {
                    if depth > max {
                        return;
                    }
                    if let Some(n) = g.get_node(nid) {
                        for c in &n.children {
                            out.push((c.clone(), depth));
                            collect_children(g, c, depth + 1, max, out);
                        }
                    }
                }
                collect_children(&graph, &node_id, 1, max_depth, &mut res);
                res
            } else {
                node.children.iter().map(|c| (c.clone(), 1)).collect()
            }
        } else if direction.eq_ignore_ascii_case("downstream") {
            graph.blocks_tree_bounded(&node_id, max_depth)
        } else {
            graph.dependency_tree_bounded(&node_id, max_depth)
        };

        if format.eq_ignore_ascii_case("json") {
            let tree_json: Vec<serde_json::Value> = tree
                .iter()
                .map(|(dep_id, depth)| {
                    let dep_node = graph.resolve(dep_id);
                    let label = dep_node.map(|n| n.label.as_str()).unwrap_or("?");
                    let (status, gain, loss_averted) = if let Some(n) = dep_node {
                        (
                            n.status.as_deref().unwrap_or("?"),
                            n.flow.as_ref().and_then(|f| f.gain),
                            n.flow.as_ref().and_then(|f| f.loss_averted),
                        )
                    } else {
                        ("?", None, None)
                    };
                    serde_json::json!({
                        "id": dep_id,
                        "depth": depth,
                        "title": label,
                        "status": status,
                        "gain": gain,
                        "loss_averted": loss_averted,
                    })
                })
                .collect();
            let payload = serde_json::json!({
                "id": id,
                "direction": direction,
                "tree": tree_json,
            });
            let json_str = serde_json::to_string(&payload).unwrap_or_default();
            return Ok(CallToolResult::success(vec![ContentBlock::text(json_str)]));
        }

        if tree.is_empty() {
            let dir_label = if is_children {
                "children"
            } else if direction.eq_ignore_ascii_case("downstream") {
                "downstream"
            } else {
                "upstream"
            };
            return Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                "No {dir_label} dependencies for `{id}` ({node_label})."
            ))]));
        }

        let dir_label = if is_children {
            "Children"
        } else if direction.eq_ignore_ascii_case("downstream") {
            "Downstream (blocks)"
        } else {
            "Upstream (depends on)"
        };
        let mut output = format!("## {dir_label} tree for `{id}` ({node_label})\n\n");

        for (dep_id, depth) in &tree {
            let indent = "  ".repeat(*depth);
            let dep_node = graph.resolve(dep_id);
            let label = dep_node.map(|n| n.label.as_str()).unwrap_or("?");
            let status = dep_node.and_then(|n| n.status.as_deref()).unwrap_or("?");
            output.push_str(&format!("{indent}- `{dep_id}` [{status}] {label}\n"));
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(output)]))
    }

    pub(crate) fn handle_get_task_children(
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
        let recursive = args
            .get("recursive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        // Caps how many child rows get *printed* when recursive=true (a deep
        // epic subtree could otherwise dump thousands of rows). The
        // completion summary (`total`/`done_count`) still walks the whole
        // subtree so the counts stay accurate even when printing is capped.
        let limit =
            (args.get("limit").and_then(|v| v.as_u64()).unwrap_or(200) as usize).min(MAX_RESULTS);

        let graph = self.graph.read();
        let node = graph.resolve(id).ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Task not found: {id}")),
            data: None,
        })?;
        let node_id = node.id.clone();
        let node_label = node.label.clone();

        if node.children.is_empty() {
            return Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                "No children for `{id}` ({node_label})."
            ))]));
        }

        let mut output = format!("## Children of `{id}` ({node_label})\n\n");

        fn collect_children(
            graph: &GraphStore,
            parent_id: &str,
            recursive: bool,
            depth: usize,
            limit: usize,
            output: &mut String,
            total: &mut usize,
            done: &mut usize,
            printed: &mut usize,
        ) {
            if let Some(node) = graph.get_node(parent_id) {
                for child_id in &node.children {
                    if let Some(child) = graph.get_node(child_id) {
                        *total += 1;
                        let is_done = is_completed(child.status.as_deref());
                        if is_done {
                            *done += 1;
                        }
                        if *printed < limit {
                            let indent = "  ".repeat(depth);
                            let status = child.status.as_deref().unwrap_or("-");
                            let pri = child.intent.map(|p| format!("P{p} ")).unwrap_or_default();
                            let cid = child.task_id.as_deref().unwrap_or(&child.id);
                            // Display-only session/agent identity (D1: soft, non-blocking —
                            // reviewer-vs-executor separation visible on reads, never enforced).
                            let who = child
                                .assignee
                                .as_deref()
                                .map(|a| format!(" (@{a})"))
                                .unwrap_or_default();
                            output.push_str(&format!(
                                "{indent}- `{cid}` [{status}] {pri}{}{who}\n",
                                child.label
                            ));
                            *printed += 1;
                        }
                        if recursive && !child.children.is_empty() {
                            collect_children(
                                graph,
                                &child.id,
                                recursive,
                                depth + 1,
                                limit,
                                output,
                                total,
                                done,
                                printed,
                            );
                        }
                    }
                }
            }
        }

        let mut total = 0usize;
        let mut done_count = 0usize;
        let mut printed = 0usize;
        collect_children(
            &graph,
            &node_id,
            recursive,
            0,
            limit,
            &mut output,
            &mut total,
            &mut done_count,
            &mut printed,
        );

        if total > printed {
            output.push_str(&format!(
                "\n…[truncated, showing {printed} of {total} children — pass a higher `limit` to see more]\n"
            ));
        }
        output.push_str(&format!("\n**Summary:** {done_count}/{total} complete\n"));

        Ok(CallToolResult::success(vec![ContentBlock::text(output)]))
    }

    pub(crate) fn handle_nested_tasks(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        let mut obj = match args.as_object() {
            Some(map) => map.clone(),
            None => serde_json::Map::new(),
        };
        obj.insert("nested".to_string(), serde_json::json!(true));
        if !obj.contains_key("format") {
            obj.insert("format".to_string(), serde_json::json!("ascii_tree"));
        }
        self.handle_list_tasks(&JsonValue::Object(obj))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_list_task_json_row(
        &self,
        graph: &crate::graph_store::GraphStore,
        t: &crate::graph::GraphNode,
        today: chrono::NaiveDate,
        buffer_days: i64,
        wants_rel_summary: bool,
        wants_body_excerpt: bool,
        include_superseded_by: bool,
        fields_filter: Option<&HashSet<String>>,
    ) -> serde_json::Value {
        let flow = t.flow.as_ref();
        let eff = crate::display_rank::resolve_effort_days(t.effort.as_deref());
        let mapped_deadline_class = t.deadline_class.map(|dc| match dc {
            crate::graph::DeadlineClass::Fake => crate::display_rank::DeadlineClass::Fake,
            crate::graph::DeadlineClass::Soft => crate::display_rank::DeadlineClass::Soft,
            crate::graph::DeadlineClass::Hard => crate::display_rank::DeadlineClass::Hard,
        });
        let due_date = t
            .due
            .as_deref()
            .and_then(crate::display_rank::parse_due_date);
        let on_cliff = crate::display_rank::is_on_cliff(
            due_date,
            mapped_deadline_class,
            eff,
            today,
            buffer_days,
        );
        let mut obj = serde_json::json!({
            "id": t.task_id.as_deref().unwrap_or(&t.id),
            "title": t.label,
            "status": t.status.as_deref().unwrap_or("unknown"),
            "gain": flow.and_then(|f| f.gain),
            "loss_averted": flow.and_then(|f| f.loss_averted),
            "decision_value": flow.and_then(|f| f.decision_value),
            "flow_status": flow.map(|f| f.flow_status).unwrap_or(crate::flow::FlowStatus::Ok),
            "ready": graph.is_ready(&t.id),
            "blocked": graph.is_blocked(&t.id),
            "on_cliff": on_cliff,
            "due": t.due,
            "deadline_class": t.deadline_class,
            "effort": t.effort,
            "classification": t.classification,
            "complexity": t.complexity,
            "intent": t.intent.unwrap_or(4),
            "project": t.project,
            "assignee": t.assignee,
            "created": t.created,
            "modified": t.modified,
            "released_at": t.released_at,
            "handled_at": t.handled_at,
            "handled_by": t.handled_by,
            "pr_url": t.pr_url,
            "branch": t.branch,
            "release_summary": t.release_summary,
            "reason": t.reason,
            "tags": t.tags,
            "parent": t.parent,
            "depends_on": t.depends_on,
            "type": t.node_type,
            "node_type": t.node_type,
            "consequence": t.consequence,
            "severity": t.severity,
            "goal_type": t.goal_type,
            "edge_template": t.edge_template,
        });

        if wants_rel_summary {
            let resolve_ref = |rid: &str| -> serde_json::Value {
                if let Some(n) = graph.resolve(rid) {
                    serde_json::json!({
                        "id": n.id,
                        "title": n.label,
                        "status": n.status,
                    })
                } else {
                    serde_json::json!({ "id": rid })
                }
            };
            let rel_summary = serde_json::json!({
                "parent": t.parent.as_ref().map(|p| resolve_ref(p)),
                "depends_on": t.depends_on.iter().map(|d| resolve_ref(d)).collect::<Vec<_>>(),
                "blocks": t.blocks.iter().map(|b| resolve_ref(b)).collect::<Vec<_>>(),
                "children": t.children.iter().map(|c| resolve_ref(c)).collect::<Vec<_>>(),
                "subtasks": t.subtasks.iter().map(|s| resolve_ref(s)).collect::<Vec<_>>(),
                "blocked": graph.is_blocked(&t.id),
            });
            if let Some(map) = obj.as_object_mut() {
                map.insert("relationship_summary".to_string(), rel_summary);
            }
        }

        if wants_body_excerpt {
            let excerpt = if let Ok(abs_path) = self.abs_path_for_node(t, Some(graph)) {
                if abs_path.is_file() {
                    if let Ok(content) = std::fs::read_to_string(&abs_path) {
                        let matter = gray_matter::Matter::<gray_matter::engine::YAML>::new();
                        let parsed = matter.parse(&content);
                        let body_text = parsed.content.trim();
                        let mut chars = body_text.chars();
                        let exc: String = chars.by_ref().take(300).collect();
                        if chars.next().is_some() {
                            format!("{exc}...")
                        } else {
                            exc
                        }
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            if let Some(map) = obj.as_object_mut() {
                map.insert("body_excerpt".to_string(), serde_json::json!(excerpt));
            }
        }

        if include_superseded_by || fields_filter.is_some_and(|f| f.contains("superseded_by")) {
            if let Some(map) = obj.as_object_mut() {
                map.insert(
                    "superseded_by".to_string(),
                    serde_json::Value::Array(
                        t.superseded_by
                            .iter()
                            .cloned()
                            .map(serde_json::Value::String)
                            .collect(),
                    ),
                );
            }
        }
        if let Some(filter) = fields_filter {
            if let Some(map) = obj.as_object_mut() {
                if filter.contains("flow") {
                    map.insert("flow".to_string(), serde_json::json!(flow));
                }
                if filter.contains("links") {
                    map.insert("links".to_string(), serde_json::json!(t.links));
                }
                if filter.contains("links_in") {
                    map.insert(
                        "links_in".to_string(),
                        serde_json::json!(graph.links_in(&t.id)),
                    );
                }
                if filter.contains("links_out") {
                    map.insert(
                        "links_out".to_string(),
                        serde_json::json!(graph.links_out(&t.id)),
                    );
                }
                if filter.contains("alias") || filter.contains("aliases") {
                    let mut exact: HashSet<String> = HashSet::new();
                    exact.insert(t.id.to_lowercase());
                    if let Some(ref tid) = t.task_id {
                        exact.insert(tid.to_lowercase());
                    }
                    if let Some(ref pl) = t.permalink {
                        exact.insert(pl.to_lowercase());
                    }
                    let aliases: Vec<&String> = t
                        .permalinks
                        .iter()
                        .filter(|p| !exact.contains(*p))
                        .collect();
                    if filter.contains("alias") {
                        map.insert("alias".to_string(), serde_json::json!(aliases));
                    }
                    if filter.contains("aliases") {
                        map.insert("aliases".to_string(), serde_json::json!(aliases));
                    }
                }
                map.retain(|k, _| filter.contains(k));
            }
        }
        obj
    }

    pub(crate) fn handle_list_tasks(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        let status_filter = parse_status_filter(args.get("status"))?;
        let intent = args
            .get("intent")
            .or_else(|| args.get("priority"))
            .and_then(|v| v.as_i64())
            .map(|v| v as i32);
        let severity = args
            .get("severity")
            .and_then(|v| v.as_i64())
            .map(|v| v as i32);
        let goal_type = args.get("goal_type").and_then(|v| v.as_str());
        let assignee = args.get("assignee").and_then(|v| v.as_str());
        let doc_type = args.get("type").and_then(|v| v.as_str());
        let title_contains = args.get("title_contains").and_then(|v| v.as_str());
        let complexity = args.get("complexity").and_then(|v| v.as_str());
        let gain_gte = args.get("gain_gte").and_then(|v| v.as_f64());
        let loss_averted_gte = args.get("loss_averted_gte").and_then(|v| v.as_f64());
        let task_sort = match args.get("sort").filter(|v| !v.is_null()) {
            None => crate::display_rank::TaskSort::Default,
            Some(v) => {
                let Some(s) = v.as_str() else {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(
                            "Invalid 'sort' parameter: expected string. Allowed values: default, gain, loss_averted, decision_value, gain_per_effort, loss_averted_per_effort, due, id, released_at_desc.",
                        ),
                        data: None,
                    });
                };
                match s {
                    "default" | "gain" | "loss_averted" | "decision_value"
                    | "gain_per_effort" | "loss_averted_per_effort" | "due" | "id"
                    | "released_at_desc" => crate::display_rank::TaskSort::from_str_loose(s)
                        .unwrap_or(crate::display_rank::TaskSort::Default),
                    other => {
                        return Err(McpError {
                            code: ErrorCode::INVALID_PARAMS,
                            message: Cow::from(format!(
                                "Invalid value '{other}' for parameter 'sort'. Allowed values: default, gain, loss_averted, decision_value, gain_per_effort, loss_averted_per_effort, due, id, released_at_desc."
                            )),
                            data: None,
                        });
                    }
                }
            }
        };
        let project = args.get("project").and_then(|v| v.as_str());
        let parent_filter = args
            .get("parent")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let tags: Vec<String> = args
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let has_superseded_by = args.get("has_superseded_by").and_then(|v| v.as_bool());
        let limit =
            (args.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize).min(MAX_RESULTS);
        let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let date_filter = crate::date_filter::DateFilter::from_args(args)?;
        let released_since =
            crate::date_filter::DateFilter::parse_since_arg(args, "released_since")?;
        let unhandled_only = match args.get("unhandled") {
            None | Some(JsonValue::Null) => false,
            Some(JsonValue::Bool(b)) => *b,
            Some(other) => {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Invalid 'unhandled' parameter: expected boolean, found {other}"
                    )),
                    data: None,
                });
            }
        };
        let include_subtasks = args
            .get("include_subtasks")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        // By default hide done/cancelled tasks — callers looking for work don't
        // want completed items cluttering the list. Matches task_search default.
        // Pass `include_done=true` to opt back in. When an explicit `status`
        // filter is provided (or a release-feed filter such as `released_since`
        // or `unhandled: true` without an explicit `include_done: false`), this
        // gate is skipped so released terminal tasks are returned.
        let explicit_include_done = args
            .get("include_done")
            .and_then(|v| v.as_bool())
            .or_else(|| args.get("include_closed").and_then(|v| v.as_bool()));
        let default_fmt = if args.get("fields").is_some() || args.get("budget_ms").is_some() {
            "json"
        } else {
            "markdown"
        };
        let format = super::validate_format_param(
            args,
            &[
                "markdown",
                "json",
                "tree",
                "ascii_tree",
                "nested_json",
                "json_tree",
            ],
            default_fmt,
        )?;
        let view_is_tree = match args.get("view").filter(|v| !v.is_null()) {
            None => false,
            Some(v) => match v.as_str() {
                Some("flat") => false,
                Some("tree") => true,
                Some(other) => {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Invalid value '{other}' for parameter 'view'. Allowed values: flat, tree."
                        )),
                        data: None,
                    });
                }
                None => {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(
                            "Invalid 'view' parameter: expected string. Allowed values: flat, tree.",
                        ),
                        data: None,
                    });
                }
            },
        };
        let nested = args
            .get("nested")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || view_is_tree;

        let is_ascii_tree = format.eq_ignore_ascii_case("tree")
            || format.eq_ignore_ascii_case("ascii_tree")
            || (nested
                && (format.eq_ignore_ascii_case("markdown")
                    || format.eq_ignore_ascii_case("tree")
                    || format.eq_ignore_ascii_case("ascii_tree")));

        let is_nested_json = format.eq_ignore_ascii_case("nested_json")
            || format.eq_ignore_ascii_case("json_tree")
            || (nested && format.eq_ignore_ascii_case("json"));

        let budget_ms = args.get("budget_ms").and_then(|v| v.as_u64());

        let allowed_fields = if is_nested_json {
            NESTED_TASKS_JSON_FIELDS
        } else {
            LIST_TASKS_FIELDS
        };
        let fields_filter =
            super::parse_and_validate_fields_param(args, "list_tasks", allowed_fields)?;

        // Before taking the graph read lock below: ensure_graph_fresh takes its
        // own locks internally, and parking_lot's RwLock is not safe to
        // read-lock reentrantly on the same thread (AC2).
        self.ensure_graph_fresh();

        let graph = self.graph.read();

        // Retained only to choose which markdown rendering template / empty
        // message to use below — no longer used to select a computed task set.
        let is_ready = status_filter
            .as_ref()
            .map(|statuses| statuses.len() == 1 && statuses[0] == "ready")
            .unwrap_or(false);
        let is_blocked = status_filter
            .as_ref()
            .map(|statuses| statuses.len() == 1 && statuses[0] == "blocked")
            .unwrap_or(false);

        // Hide terminal tasks by default unless explicitly requested via status or include_done
        let is_explicit_closed_status = status_filter
            .as_ref()
            .map(|statuses| {
                statuses.iter().any(|s| {
                    let canonical = crate::graph::resolve_status_alias(s);
                    canonical == "done"
                        || canonical == "cancelled"
                        || canonical == "failed"
                        || canonical == "archived"
                })
            })
            .unwrap_or(false);
        let query_include_done = match explicit_include_done {
            Some(b) => b || is_explicit_closed_status,
            None => is_explicit_closed_status || released_since.is_some() || unhandled_only,
        };

        let base_nodes: Vec<&crate::graph::GraphNode> = if doc_type.is_some() {
            graph.all_nodes_with_id(query_include_done)
        } else {
            graph.actionable_tasks(query_include_done)
        };

        let mut tasks: Vec<_> = base_nodes.into_iter().collect();
        if let Some(ref statuses) = status_filter {
            tasks.retain(|t| {
                t.status
                    .as_deref()
                    .map(|st| statuses.iter().any(|s| st.eq_ignore_ascii_case(s)))
                    .unwrap_or(false)
            });
        }

        if !query_include_done {
            tasks.retain(|t| {
                t.status
                    .as_deref()
                    .map(|s| {
                        let canonical = crate::graph::resolve_status_alias(s);
                        canonical != "done"
                            && canonical != "cancelled"
                            && canonical != "failed"
                            && canonical != "archived"
                    })
                    .unwrap_or(true)
            });
        }

        if let Some(pri) = intent {
            tasks.retain(|t| t.intent.unwrap_or(4) <= pri);
        }
        if let Some(min_gain) = gain_gte {
            tasks.retain(|t| t.flow.as_ref().and_then(|f| f.gain).unwrap_or(0.0) >= min_gain);
        }
        if let Some(min_loss) = loss_averted_gte {
            tasks.retain(|t| {
                t.flow.as_ref().and_then(|f| f.loss_averted).unwrap_or(0.0) >= min_loss
            });
        }
        if let Some(sev) = severity {
            tasks.retain(|t| t.severity == Some(sev));
        }
        if let Some(gt) = goal_type {
            tasks.retain(|t| {
                t.goal_type
                    .as_deref()
                    .map(|g| g.eq_ignore_ascii_case(gt))
                    .unwrap_or(false)
            });
        }
        if let Some(a) = assignee {
            tasks.retain(|t| {
                t.assignee
                    .as_deref()
                    .map(|ag| ag.eq_ignore_ascii_case(a))
                    .unwrap_or(false)
            });
        }
        if let Some(p) = project {
            // Resolve the filter value through the polecat.yaml registry so an
            // alias (e.g. `ao`) matches tasks stored with the canonical slug.
            // Deliberate read-path tradeoff: a missing OR malformed registry
            // degrades to literal matching (`.ok().flatten()`) rather than
            // failing the whole list_tasks call — searches should stay usable
            // when the registry is broken; the write paths stay fail-fast.
            let resolved_slug = crate::polecat_config::PolecatRegistry::load(&self.pkb_root)
                .ok()
                .flatten()
                .and_then(|reg| reg.resolve(p));

            tasks.retain(|t| {
                t.project
                    .as_deref()
                    .map(|pr| {
                        if let Some(ref slug) = resolved_slug {
                            pr.eq_ignore_ascii_case(slug) || pr.eq_ignore_ascii_case(p)
                        } else {
                            pr.eq_ignore_ascii_case(p)
                        }
                    })
                    .unwrap_or(false)
            });
        }
        if let Some(par_raw) = parent_filter {
            let resolved_par = graph
                .resolve(par_raw)
                .map(|n| n.id.clone())
                .unwrap_or_else(|| par_raw.to_string());
            tasks.retain(|t| {
                t.parent.as_deref().is_some_and(|p| {
                    p.eq_ignore_ascii_case(&resolved_par) || p.eq_ignore_ascii_case(par_raw)
                }) || t.parent_raw.as_deref().is_some_and(|p| {
                    p.eq_ignore_ascii_case(&resolved_par) || p.eq_ignore_ascii_case(par_raw)
                })
            });
        }
        if let Some(dt) = doc_type {
            tasks.retain(|t| {
                t.node_type
                    .as_deref()
                    .map(|d| d.eq_ignore_ascii_case(dt))
                    .unwrap_or(false)
                    || t.raw_node_type
                        .as_deref()
                        .map(|d| d.eq_ignore_ascii_case(dt))
                        .unwrap_or(false)
            });
        }
        if let Some(needle) = title_contains {
            let needle_lower = needle.to_lowercase();
            tasks.retain(|t| t.label.to_lowercase().contains(&needle_lower));
        }
        if let Some(c) = complexity {
            tasks.retain(|t| {
                t.complexity
                    .as_deref()
                    .map(|cx| cx.eq_ignore_ascii_case(c))
                    .unwrap_or(false)
            });
        }
        if !tags.is_empty() {
            tasks.retain(|t| {
                tags.iter()
                    .all(|want| t.tags.iter().any(|have| have.eq_ignore_ascii_case(want)))
            });
        }

        if let Some(want_superseded) = has_superseded_by {
            tasks.retain(|t| t.superseded_by.is_empty() != want_superseded);
        }

        // Date filters on modified. Tasks with no modified date (or unparseable)
        // are excluded when any date filter is active.
        if date_filter.is_active() {
            tasks.retain(|t| date_filter.matches(t.modified.as_deref()));
        }

        // Release-feed filters: `released_since` matches `released_at >= bound`
        // (excluding unreleased or unparseable tasks); `unhandled: true` retains
        // only released tasks that have not yet been marked `handled_at`.
        if let Some(since_ts) = released_since {
            tasks.retain(|t| {
                t.released_at
                    .as_deref()
                    .and_then(crate::date_filter::parse_modified_instant)
                    .is_some_and(|ts| ts >= since_ts)
            });
        }
        if unhandled_only {
            tasks.retain(|t| t.released_at.is_some() && t.handled_at.is_none());
        }

        let explicitly_wants_target = doc_type
            .map(|dt| dt.eq_ignore_ascii_case("target"))
            .unwrap_or(false);

        if !explicitly_wants_target {
            tasks.retain(|t| {
                !t.node_type
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("target"))
            });
        }

        if !include_subtasks {
            tasks.retain(|t| {
                t.node_type.as_deref() != Some("subtask")
                    && t.raw_node_type.as_deref() != Some("subtask")
            });
        }

        if tasks.is_empty() {
            let label = if is_ready {
                "No ready tasks found."
            } else if is_blocked {
                "No blocked tasks."
            } else {
                "No tasks found matching filters."
            };
            let zero = serde_json::json!({
                "total": 0,
                "showing": 0,
                "offset": offset,
                "has_more": false,
                "next_offset": serde_json::Value::Null,
                "tasks": [],
            });
            return Ok(Self::structured_result(label.to_string(), zero));
        }

        // Ordering (AC1/AC6): flow display order (`display_cmp`), or the
        // explicit `sort` key when given. Applied before truncation so the
        // top-`limit` rows are the head of the display order, and applied to
        // every path (default / ready / blocked / filtered) since they all
        // funnel into `tasks`. Shares the same comparator as the CLI `list`
        // default for parity.
        let today = chrono::Utc::now().date_naive();
        let buffer_days = crate::display_rank::DISPLAY_CLIFF_BUFFER_DAYS;
        GraphStore::sort_by_display_with_sort(&mut tasks, task_sort, today, buffer_days);

        let total = tasks.len();
        let tasks: Vec<_> = tasks.into_iter().skip(offset).take(limit).collect();
        let has_more = offset + tasks.len() < total;
        let next_offset = if has_more {
            serde_json::json!(offset + tasks.len())
        } else {
            serde_json::Value::Null
        };

        if is_nested_json {
            let json_tasks = crate::graph_display::build_nested_task_json(&graph, &tasks);
            let mut tasks_val = serde_json::to_value(&json_tasks).unwrap_or(serde_json::json!([]));
            fn ensure_type_field(val: &mut serde_json::Value) {
                if let Some(map) = val.as_object_mut() {
                    if let Some(children) = map.get_mut("children") {
                        if let Some(arr) = children.as_array_mut() {
                            for child in arr {
                                ensure_type_field(child);
                            }
                        }
                    }
                    if !map.contains_key("type") {
                        let nt = map
                            .get("node_type")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        map.insert("type".to_string(), nt);
                    }
                }
            }
            if let Some(arr) = tasks_val.as_array_mut() {
                for node in arr {
                    ensure_type_field(node);
                }
            }
            if let Some(ref filter) = fields_filter {
                fn apply_fields_filter(val: &mut serde_json::Value, filter: &HashSet<String>) {
                    if let Some(map) = val.as_object_mut() {
                        if let Some(children) = map.get_mut("children") {
                            if let Some(arr) = children.as_array_mut() {
                                for child in arr {
                                    apply_fields_filter(child, filter);
                                }
                            }
                        }
                        map.retain(|k, _| k == "children" || filter.contains(k));
                    }
                }
                if let Some(arr) = tasks_val.as_array_mut() {
                    for node in arr {
                        apply_fields_filter(node, filter);
                    }
                }
            }
            let tree_lines =
                crate::graph_display::render_nested_task_ascii_tree(&graph, &tasks, 100, true);
            let tree_str = tree_lines.join("\n");
            let result = serde_json::json!({
                "total": total,
                "showing": tasks.len(),
                "offset": offset,
                "has_more": has_more,
                "next_offset": next_offset,
                "tasks": tasks_val,
                "tree": tree_str,
            });
            let text = serde_json::to_string(&result).unwrap_or_default();
            return Ok(Self::structured_result(text, result));
        }

        if is_ascii_tree {
            let tree_lines =
                crate::graph_display::render_nested_task_ascii_tree(&graph, &tasks, 100, true);
            let mut out = tree_lines.join("\n");
            let count_label = if total != tasks.len() {
                format!("\n\n  {} tasks (showing {})", total, tasks.len())
            } else {
                format!("\n\n  {} tasks", total)
            };
            out.push_str(&count_label);
            let task_rows: Vec<serde_json::Value> = if let Some(ref filter) = fields_filter {
                tasks
                    .iter()
                    .map(|t| {
                        self.build_list_task_json_row(
                            &graph,
                            t,
                            today,
                            buffer_days,
                            filter.contains("relationship_summary"),
                            filter.contains("body_excerpt"),
                            has_superseded_by.is_some(),
                            Some(filter),
                        )
                    })
                    .collect()
            } else {
                tasks
                    .iter()
                    .map(|t| {
                        serde_json::json!({
                            "id": t.task_id.as_deref().unwrap_or(&t.id),
                            "title": t.label,
                            "status": t.status,
                        })
                    })
                    .collect()
            };
            let payload = serde_json::json!({
                "total": total,
                "showing": tasks.len(),
                "offset": offset,
                "has_more": has_more,
                "next_offset": next_offset,
                "tasks": task_rows,
                "tree": out,
            });
            return Ok(Self::structured_result(out, payload));
        }

        // JSON output mode
        if format.eq_ignore_ascii_case("json") {
            let start_time = std::time::Instant::now();
            let mut timed_out: Vec<String> = Vec::new();

            let wants_body_excerpt = fields_filter
                .as_ref()
                .map(|f| f.contains("body_excerpt"))
                .unwrap_or(false);
            let wants_rel_summary = fields_filter
                .as_ref()
                .map(|f| f.contains("relationship_summary"))
                .unwrap_or(true);

            let mut json_tasks: Vec<serde_json::Value> = Vec::new();
            for (idx, t) in tasks.iter().enumerate() {
                if let Some(b) = budget_ms {
                    if start_time.elapsed().as_millis() as u64 >= b {
                        for rem in &tasks[idx..] {
                            let rem_id = rem.task_id.as_deref().unwrap_or(&rem.id);
                            timed_out.push(rem_id.to_string());
                        }
                        break;
                    }
                }

                let obj = self.build_list_task_json_row(
                    &graph,
                    t,
                    today,
                    buffer_days,
                    wants_rel_summary,
                    wants_body_excerpt,
                    has_superseded_by.is_some(),
                    fields_filter.as_ref(),
                );
                json_tasks.push(obj);
            }

            let showing = json_tasks.len();
            let has_more = offset + showing < total;
            let next_offset = if has_more {
                serde_json::json!(offset + showing)
            } else {
                serde_json::Value::Null
            };

            let mut result = serde_json::json!({
                "total": total,
                "showing": showing,
                "offset": offset,
                "has_more": has_more,
                "next_offset": next_offset,
                "tasks": json_tasks,
            });
            if budget_ms.is_some() || !timed_out.is_empty() {
                result["timed_out"] = serde_json::json!(timed_out);
            }
            let text = serde_json::to_string(&result).unwrap_or_default();
            return Ok(Self::structured_result(text, result));
        }

        let start_time = std::time::Instant::now();
        let mut timed_out: Vec<String> = Vec::new();
        let mut active_tasks: Vec<&crate::graph::GraphNode> = Vec::with_capacity(tasks.len());
        for (idx, t) in tasks.iter().enumerate() {
            if let Some(b) = budget_ms {
                if start_time.elapsed().as_millis() as u64 >= b {
                    for rem in &tasks[idx..] {
                        let rem_id = rem.task_id.as_deref().unwrap_or(&rem.id);
                        timed_out.push(rem_id.to_string());
                    }
                    break;
                }
            }
            active_tasks.push(*t);
        }
        let tasks = active_tasks;
        let showing = tasks.len();
        let has_more = offset + showing < total;
        let next_offset = if has_more {
            serde_json::json!(offset + showing)
        } else {
            serde_json::Value::Null
        };

        let task_rows: Vec<serde_json::Value> = tasks
            .iter()
            .map(|t| {
                if let Some(ref filter) = fields_filter {
                    return self.build_list_task_json_row(
                        &graph,
                        t,
                        today,
                        buffer_days,
                        filter.contains("relationship_summary"),
                        filter.contains("body_excerpt"),
                        has_superseded_by.is_some(),
                        Some(filter),
                    );
                }
                let mut row = serde_json::json!({
                    "id": t.task_id.as_deref().unwrap_or(&t.id),
                    "title": t.label,
                    "status": t.status,
                });
                if let Some(map) = row.as_object_mut() {
                    if let Some(ref v) = t.created {
                        map.insert("created".to_string(), serde_json::json!(v));
                    }
                    if let Some(ref v) = t.released_at {
                        map.insert("released_at".to_string(), serde_json::json!(v));
                    }
                    if let Some(ref v) = t.handled_at {
                        map.insert("handled_at".to_string(), serde_json::json!(v));
                    }
                    if let Some(ref v) = t.handled_by {
                        map.insert("handled_by".to_string(), serde_json::json!(v));
                    }
                    if let Some(ref v) = t.pr_url {
                        map.insert("pr_url".to_string(), serde_json::json!(v));
                    }
                    if let Some(ref v) = t.branch {
                        map.insert("branch".to_string(), serde_json::json!(v));
                    }
                    if let Some(ref v) = t.release_summary {
                        map.insert("release_summary".to_string(), serde_json::json!(v));
                    }
                    if let Some(ref v) = t.reason {
                        map.insert("reason".to_string(), serde_json::json!(v));
                    }
                }
                row
            })
            .collect();

        let output = if let Some(ref filter) = fields_filter {
            let mut cols: Vec<&str> = LIST_TASKS_FIELDS
                .iter()
                .copied()
                .filter(|f| filter.contains(*f))
                .collect();
            cols.sort_unstable();
            let esc_cell = |s: &str| -> String {
                s.replace('\r', "")
                    .replace('\n', " ")
                    .replace('|', "\\|")
                    .trim()
                    .to_string()
            };
            let mut out = format!("**{total} tasks** (showing {showing})\n\n");
            out.push_str(&format!("| {} |\n", cols.join(" | ")));
            out.push_str(&format!(
                "|{}|\n",
                cols.iter().map(|_| "---").collect::<Vec<_>>().join("|")
            ));
            for row in &task_rows {
                let cells: Vec<String> = cols
                    .iter()
                    .map(|col| match row.get(*col) {
                        None | Some(serde_json::Value::Null) => "-".to_string(),
                        Some(serde_json::Value::String(s)) => esc_cell(s),
                        Some(serde_json::Value::Array(arr)) => esc_cell(
                            &arr.iter()
                                .map(|v| match v {
                                    serde_json::Value::String(s) => s.clone(),
                                    other => other.to_string(),
                                })
                                .collect::<Vec<_>>()
                                .join(", "),
                        ),
                        Some(other) => esc_cell(&other.to_string()),
                    })
                    .collect();
                out.push_str(&format!("| {} |\n", cells.join(" | ")));
            }
            out
        } else if is_blocked {
            // Blocked view: heading per task with blocker details
            let mut out = format!("**{total} blocked tasks** (showing {})\n\n", tasks.len());
            for t in &tasks {
                let id = t.task_id.as_deref().unwrap_or(&t.id);
                out.push_str(&format!("### {} — {}\n", id, t.label));
                out.push_str(&format!(
                    "**Status:** {}\n",
                    t.status.as_deref().unwrap_or("-")
                ));
                if has_superseded_by.is_some() && !t.superseded_by.is_empty() {
                    out.push_str(&format!(
                        "**Superseded by:** {}\n",
                        t.superseded_by.join(", ")
                    ));
                }
                if !t.depends_on.is_empty() {
                    out.push_str("**Blocked by:**\n");
                    for dep in &t.depends_on {
                        let dep_node = graph.resolve(dep);
                        let dep_label = dep_node.map(|n| n.label.as_str()).unwrap_or("?");
                        let dep_status = dep_node.and_then(|n| n.status.as_deref()).unwrap_or("?");
                        out.push_str(&format!("- `{}` [{}] {}\n", dep, dep_status, dep_label));
                    }
                }
                if t.status.as_deref() == Some("blocked") {
                    out.push_str("**Note:** explicitly blocked\n");
                }
                out.push('\n');
            }
            out
        } else if is_ready {
            let mut out = format!(
                "**{total} ready tasks** (showing {}, sorted by display_cmp)\n\n",
                tasks.len()
            );
            let today = chrono::Utc::now().date_naive();
            let buffer_days = crate::display_rank::DISPLAY_CLIFF_BUFFER_DAYS;
            if has_superseded_by.is_some() {
                out.push_str("| # | ID | Status | Pri | Gain | Loss Averted | Decision | Due | Cliff | Superseded By | Title |\n|---|---|---|---|---|---|---|---|---|---|---|\n");
            } else {
                out.push_str("| # | ID | Status | Pri | Gain | Loss Averted | Decision | Due | Cliff | Title |\n|---|---|---|---|---|---|---|---|---|---|\n");
            }
            for (i, t) in tasks.iter().enumerate() {
                let id = t.task_id.as_deref().unwrap_or(&t.id);
                let flow = t.flow.as_ref();
                let gain_str = flow
                    .and_then(|f| f.gain)
                    .map(|v| format!("{:.2}", v))
                    .unwrap_or_else(|| "-".to_string());
                let loss_str = flow
                    .and_then(|f| f.loss_averted)
                    .map(|v| format!("{:.2}", v))
                    .unwrap_or_else(|| "-".to_string());
                let dec_str = flow
                    .and_then(|f| f.decision_value)
                    .map(|v| format!("{:.2}", v))
                    .unwrap_or_else(|| "-".to_string());

                let eff = crate::display_rank::resolve_effort_days(t.effort.as_deref());
                let mapped_deadline_class = t.deadline_class.map(|dc| match dc {
                    crate::graph::DeadlineClass::Fake => crate::display_rank::DeadlineClass::Fake,
                    crate::graph::DeadlineClass::Soft => crate::display_rank::DeadlineClass::Soft,
                    crate::graph::DeadlineClass::Hard => crate::display_rank::DeadlineClass::Hard,
                });
                let due_date = t
                    .due
                    .as_deref()
                    .and_then(crate::display_rank::parse_due_date);
                let on_cliff = crate::display_rank::is_on_cliff(
                    due_date,
                    mapped_deadline_class,
                    eff,
                    today,
                    buffer_days,
                );
                let cliff_str = if on_cliff { "yes" } else { "-" };

                let due_str = t
                    .due
                    .as_deref()
                    .map(|due| {
                        let len = std::cmp::min(10, due.len());
                        let class_suffix = match t.deadline_class {
                            Some(crate::graph::DeadlineClass::Hard) => " (hard)",
                            Some(crate::graph::DeadlineClass::Soft) => " (soft)",
                            Some(crate::graph::DeadlineClass::Fake) => " (fake)",
                            None => "",
                        };
                        chrono::NaiveDate::parse_from_str(
                            &due[..due.floor_char_boundary(len)],
                            "%Y-%m-%d",
                        )
                        .ok()
                        .map(|due_date| {
                            let d = (due_date - today).num_days();
                            if d < 0 {
                                format!("{}d overdue{}", -d, class_suffix)
                            } else if d == 0 {
                                format!("today{}", class_suffix)
                            } else {
                                format!("{}d{}", d, class_suffix)
                            }
                        })
                        .unwrap_or_else(|| {
                            format!("{}{}", &due[..due.floor_char_boundary(len)], class_suffix)
                        })
                    })
                    .unwrap_or_else(|| "-".to_string());

                if has_superseded_by.is_some() {
                    let superseded_str = if t.superseded_by.is_empty() {
                        "-".to_string()
                    } else {
                        t.superseded_by.join(", ")
                    };
                    out.push_str(&format!(
                        "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                        i + 1,
                        id,
                        t.status.as_deref().unwrap_or("-"),
                        t.intent.unwrap_or(4),
                        gain_str,
                        loss_str,
                        dec_str,
                        due_str,
                        cliff_str,
                        superseded_str,
                        t.label
                    ));
                } else {
                    out.push_str(&format!(
                        "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                        i + 1,
                        id,
                        t.status.as_deref().unwrap_or("-"),
                        t.intent.unwrap_or(4),
                        gain_str,
                        loss_str,
                        dec_str,
                        due_str,
                        cliff_str,
                        t.label
                    ));
                }
            }
            out
        } else {
            // Default view: standard table (or release-feed table when querying releases)
            let is_release_feed = task_sort == crate::display_rank::TaskSort::ReleasedAtDesc
                || released_since.is_some()
                || unhandled_only;
            let esc_cell = |s: &str| -> String {
                s.replace('\r', "")
                    .replace('\n', " ")
                    .replace('|', "\\|")
                    .trim()
                    .to_string()
            };
            if is_release_feed {
                let mut out = format!(
                    "**{total} tasks** (showing {})\n\n| # | ID | Status | Released At | Handled | PR / Branch | Summary / Reason | Title |\n|---|---|---|---|---|---|---|---|\n",
                    tasks.len()
                );
                for (i, t) in tasks.iter().enumerate() {
                    let id = t.task_id.as_deref().unwrap_or(&t.id);
                    let status_str = t.status.as_deref().unwrap_or("-");
                    let released_str = t.released_at.as_deref().unwrap_or("-");
                    let handled_str = match (t.handled_at.as_deref(), t.handled_by.as_deref()) {
                        (Some(at), Some(by)) => format!("{} ({})", esc_cell(at), esc_cell(by)),
                        (Some(at), None) => esc_cell(at),
                        (None, Some(by)) => esc_cell(by),
                        (None, None) => "-".to_string(),
                    };
                    let pr_branch_str = match (t.pr_url.as_deref(), t.branch.as_deref()) {
                        (Some(pr), Some(br)) => format!("{} ({})", esc_cell(pr), esc_cell(br)),
                        (Some(pr), None) => esc_cell(pr),
                        (None, Some(br)) => esc_cell(br),
                        (None, None) => "-".to_string(),
                    };
                    let summary_reason_str =
                        match (t.release_summary.as_deref(), t.reason.as_deref()) {
                            (Some(rs), Some(r)) => {
                                format!("{}; reason: {}", esc_cell(rs), esc_cell(r))
                            }
                            (Some(rs), None) => esc_cell(rs),
                            (None, Some(r)) => esc_cell(r),
                            (None, None) => "-".to_string(),
                        };
                    out.push_str(&format!(
                        "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
                        i + 1,
                        id,
                        status_str,
                        esc_cell(released_str),
                        handled_str,
                        pr_branch_str,
                        summary_reason_str,
                        esc_cell(&t.label)
                    ));
                }
                out
            } else {
                let mut out = if has_superseded_by.is_some() {
                    format!(
                        "**{total} tasks** (showing {})\n\n| # | ID | Pri | Status | Superseded By | Title |\n|---|---|---|---|---|---|\n",
                        tasks.len()
                    )
                } else {
                    format!(
                        "**{total} tasks** (showing {})\n\n| # | ID | Pri | Status | Title |\n|---|---|---|---|---|\n",
                        tasks.len()
                    )
                };
                for (i, t) in tasks.iter().enumerate() {
                    let id = t.task_id.as_deref().unwrap_or(&t.id);
                    let pri = t.intent.unwrap_or(4);
                    let status_str = t.status.as_deref().unwrap_or("-");
                    if has_superseded_by.is_some() {
                        let superseded_str = if t.superseded_by.is_empty() {
                            "-".to_string()
                        } else {
                            t.superseded_by.join(", ")
                        };
                        out.push_str(&format!(
                            "| {} | {} | {} | {} | {} | {} |\n",
                            i + 1,
                            id,
                            pri,
                            status_str,
                            superseded_str,
                            t.label
                        ));
                    } else {
                        out.push_str(&format!(
                            "| {} | {} | {} | {} | {} |\n",
                            i + 1,
                            id,
                            pri,
                            status_str,
                            t.label
                        ));
                    }
                }
                out
            }
        };

        let mut payload = serde_json::json!({
            "total": total,
            "showing": showing,
            "offset": offset,
            "has_more": has_more,
            "next_offset": next_offset,
            "tasks": task_rows,
        });
        if budget_ms.is_some() || !timed_out.is_empty() {
            payload["timed_out"] = serde_json::json!(timed_out);
        }
        Ok(Self::structured_result(output, payload))
    }

    pub(crate) fn handle_update_task(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        if args.get("path").is_some() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "The 'path' parameter is no longer supported. Please use 'id' instead.",
                ),
                data: None,
            });
        }

        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        let (mut path, mut canonical_id, node_type, initial_status) = {
            let graph = self.graph.read();
            let node = graph.resolve(id).ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Document not found: {id}")),
                data: None,
            })?;
            (
                self.abs_path_for_node(node, Some(&graph))?,
                node.id.clone(),
                node.node_type.clone(),
                node.status.clone(),
            )
        };

        // Accept three forms for convenience:
        //   1. Flat:   {"id": "...", "status": "done"}
        //   2. Nested: {"id": "...", "updates": {"status": "done"}}
        //   3. Mixed:  {"id": "...", "status": "done", "updates": {"branch": null}}
        // In mixed calls, top-level and nested fields are merged. If a field is
        // specified at both levels with conflicting values, reject the call naming
        // the conflicting fields.
        const ROUTING_KEYS: &[&str] = &[
            "id",
            "updates",
            "recursive",
            "unparent",
            "force",
            "allow_missing_parent",
            "session_id",
            "_baggage_session_id",
            "_client",
            "_meta",
            "_session",
        ];
        let top_level_fields: serde_json::Map<String, serde_json::Value> = args
            .as_object()
            .map(|obj| {
                obj.iter()
                    .filter(|(k, _)| !ROUTING_KEYS.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let nested_updates = match args.get("updates") {
            Some(serde_json::Value::Object(map)) => Some(map),
            Some(serde_json::Value::Null) | None => None,
            Some(_) => {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Invalid parameter: 'updates' must be an object."),
                    data: None,
                });
            }
        };

        let mut updates = if let Some(nested) = nested_updates {
            let mut conflicts: Vec<String> = Vec::new();
            for (k, top_val) in &top_level_fields {
                if let Some(nested_val) = nested.get(k) {
                    if top_val != nested_val {
                        conflicts.push(k.clone());
                    }
                }
            }
            if !conflicts.is_empty() {
                conflicts.sort();
                let fields_str = conflicts
                    .iter()
                    .map(|f| format!("'{f}'"))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Conflicting values for field(s) {fields_str} provided at both top level and in `updates` map. Specify each field in only one location or ensure values match."
                    )),
                    data: None,
                });
            }
            let mut merged = top_level_fields;
            for (k, v) in nested {
                merged.insert(k.clone(), v.clone());
            }
            merged
        } else {
            top_level_fields
        };

        // Bug 2: `unparent` is a routing directive, never a
        // frontmatter field. Accept it from EITHER the top-level args or the
        // nested `updates` object, strip it so it can never be written to the
        // document, and translate it into a `parent: null` removal. Previously:
        //   - top-level `unparent=true` was filtered out by ROUTING_KEYS, so
        //     `updates` was empty -> "No fields to update".
        //   - nested `{unparent: true}` fell through to the writer and persisted
        //     a junk `unparent: true` key while leaving `parent` in place.
        let unparent_flag = args
            .get("unparent")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || updates
                .get("unparent")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        updates.remove("unparent");
        if unparent_flag {
            updates.insert("parent".to_string(), serde_json::Value::Null);
        }

        if updates.contains_key("verdict_id") {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Field 'verdict_id' is immutable and can only be stamped by release_task.",
                ),
                data: None,
            });
        }
        if updates.contains_key("verdict_history") {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Field 'verdict_history' is immutable and managed only by the server.",
                ),
                data: None,
            });
        }

        for (k, v) in &updates {
            crate::document_crud::validate_update_field(k, v).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            })?;
        }

        let effective_type = updates
            .get("type")
            .and_then(|v| v.as_str())
            .or(node_type.as_deref())
            .map(crate::graph::normalize_node_type);
        let extra_keys: &[&str] = if effective_type == Some("target") {
            &["completion_evidence", "evidence", "severity"]
        } else {
            &["completion_evidence", "evidence"]
        };
        crate::document_crud::check_task_keys(updates.iter(), extra_keys).map_err(|e| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(e),
            data: None,
        })?;

        if updates.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "No fields to update. Pass fields either nested as `updates: {status: \"done\"}` or flat as top-level params (e.g. status=\"done\").",
                ),
                data: None,
            });
        }

        if initial_status.as_deref() == Some("settling") {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Failed: task \"{id}\" is currently settling (release verification in flight); task cannot be mutated until settlement completes."
                )),
                data: None,
            });
        }

        // Shim for converting non-task notes into tasks when `type: "task"` is provided
        if let Some(new_type) = updates.get("type").and_then(|v| v.as_str()) {
            let current_type = node_type.as_deref().unwrap_or("");
            if !crate::graph::TASK_TYPES.contains(&current_type)
                && crate::graph::TASK_TYPES.contains(&new_type)
            {
                let mut conv_args = serde_json::Map::new();
                conv_args.insert("id".to_string(), serde_json::json!(id));
                conv_args.insert("type".to_string(), serde_json::json!(new_type));
                if let Some(t) = updates.get("title").and_then(|v| v.as_str()) {
                    conv_args.insert("title".to_string(), serde_json::json!(t));
                }
                if let Some(s) = updates.get("status").and_then(|v| v.as_str()) {
                    conv_args.insert("status".to_string(), serde_json::json!(s));
                }
                if let Some(d) = args.get("dir").and_then(|v| v.as_str()) {
                    conv_args.insert("dir".to_string(), serde_json::json!(d));
                }
                let res = self.handle_convert_document(&serde_json::Value::Object(conv_args))?;
                updates.remove("type");
                updates.remove("title");
                updates.remove("status");
                if updates.is_empty() {
                    return Ok(res);
                }
                let (new_path, new_canonical_id) = {
                    let graph = self.graph.read();
                    let node = graph.resolve(id).ok_or_else(|| McpError {
                        code: ErrorCode::INTERNAL_ERROR,
                        message: Cow::from(format!("Document not found after conversion: {id}")),
                        data: None,
                    })?;
                    (self.abs_path_for_node(node, Some(&graph))?, node.id.clone())
                };
                path = new_path;
                canonical_id = new_canonical_id;
            }
        }

        // Validate + canonicalize a project change against polecat.yaml before
        // it reaches disk. `null` is an explicit "remove project" and passes
        // through untouched.
        if let Some(v) = updates.get("project") {
            if let Some(raw) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                let canonical = crate::polecat_config::resolve_project(&self.pkb_root, raw)
                    .map_err(|e| McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!("{e:#}")),
                        data: None,
                    })?;
                updates.insert("project".to_string(), serde_json::Value::String(canonical));
            }
        }

        super::prepare_tool_links_updates(&mut updates)?;
        if let Some(worth_val) = updates.get("worth") {
            crate::graph::validate_worth_value(worth_val).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            })?;
        }
        if let Some(dc_val) = updates.get("deadline_class") {
            crate::graph::validate_deadline_class_value(dc_val).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            })?;
        }
        if let Some(ct_val) = updates.get("contributes_to") {
            crate::graph::validate_contributes_to_value(ct_val).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            })?;
        }

        // Validate parent change: reject if the new parent does not exist
        // AND reject if the change would create a cycle.
        if let Some(new_parent_val) = updates.get("parent") {
            // Treat null / empty string as "clear parent"
            let new_parent = new_parent_val.as_str().unwrap_or("").trim();
            if new_parent.is_empty() {
                let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
                if !unparent_flag && !force {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: std::borrow::Cow::from(
                            "To remove a task's parent, pass unparent=true explicitly.",
                        ),
                        data: None,
                    });
                }
            } else {
                let allow_missing = args
                    .get("allow_missing_parent")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let graph = self.graph.read();
                // 1. Existence check
                if graph.resolve(new_parent).is_none() {
                    if allow_missing {
                        tracing::warn!(
                            "update_task: parent '{}' not found in PKB; proceeding because allow_missing_parent=true",
                            new_parent
                        );
                    } else {
                        return Err(McpError {
                            code: ErrorCode::INVALID_PARAMS,
                            message: Cow::from(format!(
                                "Parent '{}' not found in PKB. Create the parent first, fix the ID, or pass allow_missing_parent=true.",
                                new_parent
                            )),
                            data: None,
                        });
                    }
                }
                // 2. Reject target/goal nodes as structural parents.
                if let Err(msg) = graph.reject_target_as_parent(new_parent) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(msg),
                        data: None,
                    });
                }
                let effective_type = updates
                    .get("type")
                    .and_then(|v| v.as_str())
                    .or(node_type.as_deref())
                    .unwrap_or("task");
                if let Err(msg) = graph.reject_non_task_child_of_task(new_parent, effective_type) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(msg),
                        data: None,
                    });
                }
                // 3. Cycle check (pre-existing)
                if let Err(msg) = graph.would_create_parent_cycle(id, new_parent) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(msg),
                        data: None,
                    });
                }
            }
        } else if let Some(new_type) = updates.get("type").and_then(|v| v.as_str()) {
            let graph = self.graph.read();
            if let Some(existing_parent) = graph.resolve(id).and_then(|n| n.parent.as_deref()) {
                if let Err(msg) = graph.reject_non_task_child_of_task(existing_parent, new_type) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(msg),
                        data: None,
                    });
                }
            }
        }

        // reject a `supersedes:` value naming an id that does
        // not resolve — the same referential-integrity gap already closed
        // for `parent:` above. Accepts a scalar, a comma-joined string, or a
        // YAML sequence (matching `depends_on`'s parsing convention); every
        // named target must exist.
        if let Some(supersedes_val) = updates.get("supersedes") {
            let targets = crate::graph::parse_string_array(
                &serde_json::json!({ "supersedes": supersedes_val.clone() }),
                "supersedes",
            );
            let graph = self.graph.read();
            let unresolved: Vec<String> = targets
                .iter()
                .filter(|t| graph.resolve(t).is_none())
                .cloned()
                .collect();
            if !unresolved.is_empty() {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "supersedes target(s) not found in PKB: {}. Create the target(s) first or fix the id(s).",
                        unresolved.join(", ")
                    )),
                    data: None,
                });
            }
        }

        // Reject hard dependency cycles when updating depends_on or _add_depends_on.
        if let Some(deps_val) = updates
            .get("depends_on")
            .or_else(|| updates.get("_add_depends_on"))
        {
            let targets = crate::graph::parse_string_array(
                &serde_json::json!({ "depends_on": deps_val.clone() }),
                "depends_on",
            );
            let graph = self.graph.read();
            for dep in &targets {
                if let Err(msg) = graph.would_create_hard_cycle(id, dep) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(msg),
                        data: None,
                    });
                }
            }
        }

        // Validate status, open-children constraints, and completion_evidence before any writes.
        let new_status = updates
            .get("status")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        if initial_status.as_deref() == Some("settling") {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Failed: task \"{id}\" is currently settling (release verification in flight); task cannot be mutated until settlement completes."
                )),
                data: None,
            });
        }
        let setting_done = new_status
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case("done"))
            .unwrap_or(false);

        let mut recursive_close_descs: Vec<(String, std::path::PathBuf)> = Vec::new();
        let mut closed_desc_status: Option<String> = None;
        if let Some(ref ns) = new_status {
            if !crate::graph::is_valid_status(ns) {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Invalid status \"{ns}\". Must be one of: {}.",
                        crate::graph::VALID_STATUSES.join(", ")
                    )),
                    data: None,
                });
            }
            if crate::graph::is_closed_for_hierarchy(Some(ns)) {
                let recursive = args
                    .get("recursive")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut open_descs: Vec<(String, std::path::PathBuf)> = {
                    let graph = self.graph.read();
                    graph
                        .open_descendants(&canonical_id)
                        .into_iter()
                        .filter_map(|desc_id| {
                            graph.get_node(&desc_id).and_then(|n| {
                                self.abs_path_for_node(n, Some(&graph))
                                    .ok()
                                    .map(|p| (desc_id, p))
                            })
                        })
                        .collect()
                };
                open_descs.sort_by(|a, b| a.0.cmp(&b.0));
                if !open_descs.is_empty() && !recursive {
                    let ids: Vec<&str> = open_descs.iter().map(|(id, _)| id.as_str()).collect();
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Cannot set '{}' to '{}': {} open child task(s) still exist: {}. \
                             Complete or cancel them first, or pass recursive=true to close all descendants.",
                            id,
                            ns,
                            open_descs.len(),
                            ids.join(", ")
                        )),
                        data: None,
                    });
                }
                if recursive && !open_descs.is_empty() {
                    recursive_close_descs = open_descs;
                    closed_desc_status = Some(ns.clone());
                }
            }
        }

        let is_deterministic = crate::mcp_server::is_deterministic_caller_active();

        // When setting status to "done", require completion_evidence for non-deterministic callers.
        if setting_done && !is_deterministic {
            let evidence = updates
                .get("completion_evidence")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !evidence.chars().any(|c| !c.is_whitespace()) {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "completion_evidence is required when setting status to done. Describe what was done before completing this task. \
                         Example: update_task(id=\"{id}\", status=\"done\", completion_evidence=\"...\") or prefer release_task(id=\"{id}\", status=\"done\", summary=\"...\")."
                    )),
                    data: None,
                });
            }
        }

        // Build update map, filtering out completion_evidence (stored in body, not frontmatter).
        // The "body" key is intentionally passed through: update_document() routes it to the
        // markdown body section instead of frontmatter (see FRONTMATTER_EXCLUDED_KEYS).
        let evidence_text = updates
            .get("completion_evidence")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let pr_url_text = updates
            .get("pr_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let branch_text = updates
            .get("branch")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let issue_url_text = updates
            .get("issue_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let (update_map, was_already_done) = crate::document_crud::with_path_lock(&path, || {
            let doc =
                crate::pkb::parse_file_relative(&path, &self.pkb_root).ok_or_else(|| McpError {
                    code: ErrorCode::INTERNAL_ERROR,
                    message: Cow::from(format!("Failed to parse task file at {}", path.display())),
                    data: None,
                })?;
            let disk_node = crate::graph::GraphNode::from_pkb_document(&doc);
            if disk_node.status.as_deref() == Some("settling") {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Failed: task \"{id}\" is currently settling (release verification in flight); task cannot be mutated until settlement completes."
                    )),
                    data: None,
                });
            }
            let already_done = disk_node
                .status
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("done"));
            let mut filtered_updates = serde_json::Map::new();
            for (k, v) in &updates {
                if k != "completion_evidence" {
                    filtered_updates.insert(k.clone(), v.clone());
                }
            }
            let map =
                crate::document_crud::expand_special_update_keys(&disk_node, &filtered_updates)
                    .map_err(|e| McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: std::borrow::Cow::from(format!("Invalid updates: {e}")),
                        data: None,
                    })?;
            Ok((map, already_done))
        })?;

        if update_map.is_empty() {
            let (node_title, node_type, node_status, node_modified) = {
                let graph = self.graph.read();
                if let Some(node) = graph.resolve(id) {
                    (
                        Some(node.label.clone()),
                        node.node_type.clone(),
                        node.status.clone(),
                        node.modified.clone(),
                    )
                } else {
                    (None, None, None, None)
                }
            };
            let doc_type = node_type.as_deref().unwrap_or("task");
            let type_title = Self::capitalize_first(doc_type);
            let msg = format!("{type_title} {id} unchanged (no modifications)");
            let mut summary_obj = serde_json::json!({
                "id": id,
                "type": doc_type,
                "modified": node_modified.unwrap_or_else(|| chrono::Utc::now().to_rfc3339()),
                "message": msg,
            });
            if let Some(t) = node_title {
                summary_obj["title"] = serde_json::json!(t);
            }
            if let Some(s) = node_status {
                summary_obj["status"] = serde_json::json!(s);
            }
            return Ok(Self::structured_result(msg, summary_obj));
        }

        // Per-phase timing for write-path perf investigation.
        // Emitted at debug; set RUST_LOG=mem::mcp_server=debug to observe.
        let t_total = std::time::Instant::now();

        if let Some(body) = update_map.get("body").and_then(|v| v.as_str()) {
            let existing_body = std::fs::read_to_string(&path)
                .map(|s| crate::document_crud::extract_body_content(&s).to_string())
                .unwrap_or_default();
            self.reject_machine_paths(body, Some(&existing_body))?;
        }

        let closing_as_done = setting_done && !was_already_done;
        let verifier_configured =
            closing_as_done && !is_deterministic && crate::verifier::verifier_url().is_some();
        let (verified_outcome, release_artifacts) = if verifier_configured {
            let max_len = crate::document_crud::max_frontmatter_scalar_len();
            for (k, v) in &update_map {
                if k != "title"
                    && !crate::document_crud::FRONTMATTER_EXCLUDED_KEYS.contains(&k.as_str())
                {
                    crate::document_crud::validate_scalar_lengths(k, v, max_len)
                        .map_err(|e| Self::write_error_to_mcp("validate update fields", e))?;
                }
            }
            if !recursive_close_descs.is_empty() {
                Self::preflight_check_cascade_descendants(&recursive_close_descs)?;
            }
            self.verify_existing_task_closure(
                &path,
                id,
                evidence_text.as_deref().unwrap_or(""),
                pr_url_text.as_deref(),
                branch_text.as_deref(),
                issue_url_text.as_deref(),
                true,
            )?
        } else {
            (None, Vec::new())
        };
        let verified_verdict_id = verified_outcome.as_ref().map(|o| o.verdict_id.clone());

        let t = std::time::Instant::now();
        let newly_ready = self.commit_cascade_and_parent_with_rollback(
            &path,
            &recursive_close_descs,
            closed_desc_status.as_deref().unwrap_or("done"),
            false,
            || {
                crate::document_crud::update_document_with_verdict(
                    &path,
                    update_map,
                    verified_verdict_id.as_deref(),
                )
                .map_err(|e| Self::write_error_to_mcp("update task", e))
            },
        )?;
        let elapsed_write = t.elapsed();
        tracing::debug!(target: "perf::update_task", phase = "write_and_refresh", elapsed_ms = elapsed_write.as_secs_f64() * 1000.0);

        if verifier_configured || (closing_as_done && is_deterministic) {
            let (task_project, task_role) = {
                let graph = self.graph.read();
                let project = self.resolve_node_project_in_graph(&graph, &canonical_id);
                let role = graph
                    .get_node(&canonical_id)
                    .and_then(|n| n.contact.as_ref())
                    .and_then(|c| c.role.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                (project, role)
            };
            let release_actor =
                crate::mcp_server::effective_session_id(args).or_else(|| self.current_actor_opt());
            let event_verdict_id = verified_verdict_id.clone();
            let evidence_summary = evidence_text.as_deref().map(str::trim).unwrap_or("");
            let release_summary = if evidence_summary.is_empty() {
                format!("Released {canonical_id} -> done")
            } else {
                format!("Released {canonical_id} -> done: {evidence_summary}")
            };
            self.emit_feed_event(crate::event_feed::NewEvent {
                event_type: "task.released".to_string(),
                project: task_project,
                role: task_role,
                actor: release_actor,
                task_id: Some(canonical_id.clone()),
                doc_id: None,
                verdict_id: event_verdict_id,
                artifacts: release_artifacts,
                summary: release_summary,
            });
        }
        self.emit_task_ready_events(&newly_ready);

        tracing::debug!(target: "perf::update_task", phase = "TOTAL", elapsed_ms = t_total.elapsed().as_secs_f64() * 1000.0);

        let (node_title, node_type, node_status, node_modified) = {
            let graph = self.graph.read();
            if let Some(node) = graph.resolve(id) {
                (
                    Some(node.label.clone()),
                    node.node_type.clone(),
                    node.status.clone(),
                    node.modified.clone(),
                )
            } else {
                (None, None, None, None)
            }
        };
        let doc_type = node_type.as_deref().unwrap_or("task");
        let type_title = Self::capitalize_first(doc_type);

        // Soft warning if setting a terminal status via update_task instead of release_task.
        // Only emit release_task hint if doc_type is "task" (mem #801).
        let terminal_statuses = ["done", "review", "cancelled", "partial", "failed"];
        let hint = if doc_type == "task" {
            updates
                .get("status")
                .and_then(|v| v.as_str())
                .filter(|s| terminal_statuses.contains(s))
                .map(|s| {
                    format!(
                    "\nHINT: Use release_task(id=\"...\", status=\"{s}\", summary=\"...\") instead of \
                     update_task for status transitions. release_task captures work history."
                )
                })
                .unwrap_or_default()
        } else {
            String::new()
        };

        let new_modified = node_modified.unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
        let lint_warnings =
            self.collect_post_mutation_lint_warnings(&[(canonical_id.clone(), path.clone())]);
        let mut msg = format!("{type_title} updated: `{id}`{hint}");
        msg.push_str(&Self::format_lint_warnings_sentence(&lint_warnings));
        let mut summary_obj = serde_json::json!({
            "id": id,
            "type": doc_type,
            "modified": new_modified,
            "message": msg,
        });
        if let Some(t) = node_title {
            summary_obj["title"] = serde_json::json!(t);
        }
        if let Some(s) = node_status {
            summary_obj["status"] = serde_json::json!(s);
        }
        if let Some(ref vid) = verified_verdict_id {
            summary_obj["verdict_id"] = serde_json::json!(vid);
        }
        Self::attach_lint_warnings_to_payload(&mut summary_obj, &lint_warnings);
        Ok(Self::structured_result(msg, summary_obj))
    }

    // =========================================================================
    // BATCH OPERATIONS
    // =========================================================================

    pub(crate) fn handle_task_summary(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        if let Some(obj) = args.as_object() {
            let unsupported: Vec<&str> = obj
                .keys()
                .filter(|k| {
                    !matches!(
                        k.as_str(),
                        "project"
                            | "session_id"
                            | "_baggage_session_id"
                            | "_client"
                            | "_meta"
                            | "_session"
                    )
                })
                .map(|k| k.as_str())
                .collect();
            if !unsupported.is_empty() {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Unsupported parameter(s) for task_summary: {}. task_summary only accepts 'project'. Use list_tasks for other filters (e.g. status, priority, type).",
                        unsupported.join(", ")
                    )),
                    data: None,
                });
            }
        }

        if let Some(v) = args.get("project") {
            if !v.is_string() && !v.is_null() {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Invalid parameter: 'project' must be a string."),
                    data: None,
                });
            }
        }

        let project = args
            .get("project")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());

        let resolved_slug = project.and_then(|p| {
            crate::polecat_config::PolecatRegistry::load(&self.pkb_root)
                .ok()
                .flatten()
                .and_then(|reg| reg.resolve(p))
        });

        // Before the graph read lock below — see ensure_graph_fresh's use in
        // list_tasks on parking_lot RwLock reentrancy (AC2).
        self.ensure_graph_fresh();

        let graph = self.graph.read();
        let ready = graph.ready_tasks();
        let blocked = graph.blocked_tasks();
        let all_tasks = graph.all_tasks();

        let matches_project = |node_proj: Option<&str>| -> bool {
            if let Some(p) = project {
                node_proj
                    .map(|pr| {
                        if let Some(ref slug) = resolved_slug {
                            pr.eq_ignore_ascii_case(slug) || pr.eq_ignore_ascii_case(p)
                        } else {
                            pr.eq_ignore_ascii_case(p)
                        }
                    })
                    .unwrap_or(false)
            } else {
                true
            }
        };

        let ready: Vec<&GraphNode> = if project.is_some() {
            ready
                .into_iter()
                .filter(|t| matches_project(t.project.as_deref()))
                .collect()
        } else {
            ready
        };

        let blocked: Vec<&GraphNode> = if project.is_some() {
            blocked
                .into_iter()
                .filter(|t| matches_project(t.project.as_deref()))
                .collect()
        } else {
            blocked
        };

        let all_tasks: Vec<&GraphNode> = if project.is_some() {
            all_tasks
                .into_iter()
                .filter(|t| matches_project(t.project.as_deref()))
                .collect()
        } else {
            all_tasks
        };

        let mut by_intent: std::collections::HashMap<i32, usize> = std::collections::HashMap::new();
        for task in &ready {
            let p = task.intent.unwrap_or(4);
            *by_intent.entry(p).or_insert(0) += 1;
        }

        // Compute deadline counts across all tasks (scoped to project if provided)
        let today = chrono::Utc::now().date_naive();
        let mut overdue: usize = 0;
        let mut due_today: usize = 0;
        let mut due_this_week: usize = 0;
        for task in &all_tasks {
            if let Some(ref due) = task.due {
                let len = std::cmp::min(10, due.len());
                if let Ok(due_date) = chrono::NaiveDate::parse_from_str(
                    &due[..due.floor_char_boundary(len)],
                    "%Y-%m-%d",
                ) {
                    let days_until = (due_date - today).num_days();
                    if days_until < 0 {
                        overdue += 1;
                    } else if days_until == 0 {
                        due_today += 1;
                    } else if days_until <= 7 {
                        due_this_week += 1;
                    }
                }
            }
        }

        let buffer_days = crate::display_rank::DISPLAY_CLIFF_BUFFER_DAYS;
        let mut on_cliff: usize = 0;
        let mut carrying_worth: usize = 0;
        let mut at_zero: usize = 0;
        let mut flow_status_error: usize = 0;

        for task in &all_tasks {
            let eff = crate::display_rank::resolve_effort_days(task.effort.as_deref());
            let mapped_deadline_class = task.deadline_class.map(|dc| match dc {
                crate::graph::DeadlineClass::Fake => crate::display_rank::DeadlineClass::Fake,
                crate::graph::DeadlineClass::Soft => crate::display_rank::DeadlineClass::Soft,
                crate::graph::DeadlineClass::Hard => crate::display_rank::DeadlineClass::Hard,
            });
            let due_date = task
                .due
                .as_deref()
                .and_then(crate::display_rank::parse_due_date);
            if crate::display_rank::is_on_cliff(
                due_date,
                mapped_deadline_class,
                eff,
                today,
                buffer_days,
            ) {
                on_cliff += 1;
            }

            if let Some(ref flow) = task.flow {
                if flow.flow_status != crate::flow::FlowStatus::Ok {
                    flow_status_error += 1;
                } else {
                    let g = flow.gain.unwrap_or(0.0);
                    let l = flow.loss_averted.unwrap_or(0.0);
                    if g > 0.0 || l > 0.0 {
                        carrying_worth += 1;
                    } else {
                        at_zero += 1;
                    }
                }
            } else if task.worth.is_some() {
                carrying_worth += 1;
            } else {
                at_zero += 1;
            }
        }

        let summary = serde_json::json!({
            "ready": ready.len(),
            "blocked": blocked.len(),
            "on_cliff": on_cliff,
            "carrying_worth": carrying_worth,
            "at_zero": at_zero,
            "flow_status_error": flow_status_error,
            "by_intent": {
                "p0": by_intent.get(&0).copied().unwrap_or(0),
                "p1": by_intent.get(&1).copied().unwrap_or(0),
                "p2": by_intent.get(&2).copied().unwrap_or(0),
                "p3": by_intent.get(&3).copied().unwrap_or(0),
            },
            "deadlines": {
                "overdue": overdue,
                "due_today": due_today,
                "due_this_week": due_this_week,
            }
        });

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string(&summary).unwrap_or_default(),
        )]))
    }
}
