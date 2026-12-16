use crate::graph_store::GraphStore;
use rmcp::model::*;
use rmcp::ErrorData as McpError;
use serde_json::Value as JsonValue;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use super::PkbSearchServer;

struct AdhocTaskDraft {
    task_id: String,
    title: String,
    project: String,
    body: Option<String>,
}

struct PendingSettlement {
    verifier_url: String,
    verifier_request: crate::verifier::VerifierRequest,
    fail_open: bool,
    abs_path: PathBuf,
    node_id: String,
    task_project: Option<String>,
    task_role: Option<String>,
    release_actor: Option<String>,
    existing_verdict_id: Option<String>,
    recursive_close_descs: Vec<(String, PathBuf)>,
    summary: String,
    pr_url: Option<String>,
    branch: Option<String>,
    blocker: Option<String>,
    reason: Option<String>,
}

#[derive(Clone)]
struct SettlementFallback {
    abs_path: PathBuf,
    node_id: String,
    task_project: Option<String>,
    task_role: Option<String>,
    release_actor: Option<String>,
    artifacts: Vec<String>,
}

impl From<&PendingSettlement> for SettlementFallback {
    fn from(pending: &PendingSettlement) -> Self {
        Self {
            abs_path: pending.abs_path.clone(),
            node_id: pending.node_id.clone(),
            task_project: pending.task_project.clone(),
            task_role: pending.task_role.clone(),
            release_actor: pending.release_actor.clone(),
            artifacts: pending.verifier_request.artifacts.clone(),
        }
    }
}

/// Told to the releasing agent when the check itself could not run, so it is
/// not mistaken for a verdict on the report.
const CHECK_COULD_NOT_RUN: &str = "The completion check could not run. This says nothing about your report; release the task again once the check is back.";

pub(crate) struct VerifiedOutcome {
    pub(crate) verdict_id: String,
    pub(crate) verdict_label: &'static str,
    pub(crate) findings: Vec<String>,
}

fn format_single_line_critique(raw: &str, max_bytes: usize) -> String {
    let compact = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.len() <= max_bytes {
        compact
    } else {
        let budget = max_bytes.saturating_sub(3);
        let end = compact.floor_char_boundary(budget);
        format!("{}...", compact[..end].trim_end())
    }
}

fn build_release_evidence_block(
    status: &str,
    timestamp: &str,
    summary: &str,
    handback: Option<&str>,
    pr_url: Option<&str>,
    branch: Option<&str>,
    blocker: Option<&str>,
    reason: Option<&str>,
) -> String {
    let heading = if status == "settling" {
        "## Handback (settling)".to_string()
    } else {
        format!("## Release: {status}")
    };
    let mut evidence_block = format!("\n\n{heading}\n\n**{timestamp}**\n\n{}", summary.trim());
    if let Some(hb) = handback {
        if !hb.trim().is_empty() && hb.trim() != summary.trim() {
            evidence_block.push_str(&format!("\n\n{}", hb.trim()));
        }
    }
    if let Some(url) = pr_url {
        evidence_block.push_str(&format!("\n\nPR: {url}"));
    }
    if let Some(b) = branch {
        evidence_block.push_str(&format!("\nBranch: {b}"));
    }
    if let Some(blk) = blocker {
        if !blk.trim().is_empty() {
            evidence_block.push_str(&format!("\n\nBlocker: {}", blk.trim()));
        }
    }
    if let Some(r) = reason {
        if !r.trim().is_empty() {
            evidence_block.push_str(&format!("\n\nReason: {}", r.trim()));
        }
    }
    evidence_block.push('\n');
    evidence_block
}

impl PkbSearchServer {
    /// A null `neighborhood` is left out of the reply: clients that check the
    /// reply against the advertised schema (the MCP portal) reject a null where
    /// the schema they cached says object.
    fn drop_null_neighborhood(v: &mut serde_json::Value) {
        if v.get("neighborhood").is_some_and(|n| n.is_null()) {
            if let Some(o) = v.as_object_mut() {
                o.remove("neighborhood");
            }
        }
    }

    pub(crate) fn handle_claim_task(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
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

        let (resolved_type, is_template) = {
            let graph = self.graph.read();
            let node = graph.resolve(id).ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Task not found: {id}")),
                data: None,
            })?;
            let is_tmpl = node.node_type.as_deref() == Some("template")
                || node
                    .raw_node_type
                    .as_deref()
                    .is_some_and(|r| r.eq_ignore_ascii_case("template"))
                || node
                    .genre
                    .as_deref()
                    .is_some_and(|g| g.eq_ignore_ascii_case("template"));
            (node.node_type.clone(), is_tmpl)
        };

        if is_template {
            return self.claim_template_instance(id);
        }
        match resolved_type.as_deref() {
            None | Some("task") => self.claim_task_in_place(id, args),
            Some(other) => Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Failed: claim_task only works on template or task nodes, got type '{other}' for '{id}' (not 'template' or 'task')"
                )),
                data: None,
            }),
        }
    }

    /// Claim a regular `type: task` (or untyped) node IN PLACE: set
    /// `status: in_progress`, optionally record `assignee`/`session_id`, and
    /// return the task via get_task. No new node is created — this is
    /// distinct from `claim_template_instance`'s datestamped-copy behavior.
    pub(crate) fn claim_task_in_place(
        &self,
        id: &str,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        {
            let graph = self.graph.read();
            if let Some(node) = graph.resolve(id) {
                if node.status.as_deref() == Some("settling") {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Failed: task \"{id}\" is currently settling (release verification in flight) and cannot be claimed until settlement completes."
                        )),
                        data: None,
                    });
                }
            }
        }
        let mut update_args = serde_json::Map::new();
        update_args.insert("id".to_string(), JsonValue::String(id.to_string()));
        let mut updates = args
            .get("updates")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        updates.insert(
            "status".to_string(),
            JsonValue::String("in_progress".to_string()),
        );
        if !updates.contains_key("reason") {
            updates.insert("reason".to_string(), JsonValue::Null);
        }
        if !updates.contains_key("blocker") {
            updates.insert("blocker".to_string(), JsonValue::Null);
        }
        if let Some(assignee) = args.get("assignee").and_then(|v| v.as_str()) {
            updates.insert(
                "assignee".to_string(),
                JsonValue::String(assignee.to_string()),
            );
        }
        // session_id: extracted caller context, legacy arg, or env $AOPS_SESSION_ID (same convention as release_task).
        let session_id = crate::mcp_server::effective_session_id(args)
            .or_else(|| std::env::var("AOPS_SESSION_ID").ok());
        if let Some(sid) = session_id {
            updates.insert("session_id".to_string(), JsonValue::String(sid));
        }
        update_args.insert("updates".to_string(), JsonValue::Object(updates));

        self.handle_update_task(&JsonValue::Object(update_args))?;

        let actor = args
            .get("assignee")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| crate::mcp_server::effective_session_id(args))
            .or_else(|| self.current_actor_opt());
        let (ev_project, ev_role, ev_title, resolved_id) = {
            let g = self.graph.read();
            if let Some(n) = g.resolve(id) {
                (
                    self.resolve_node_project_in_graph(&g, &n.id),
                    n.contact.as_ref().and_then(|c| c.role.clone()),
                    n.label.clone(),
                    n.id.clone(),
                )
            } else {
                (None, None, id.to_string(), id.to_string())
            }
        };
        self.emit_feed_event(crate::event_feed::NewEvent {
            event_type: "task.claimed".to_string(),
            project: ev_project,
            role: ev_role,
            actor,
            task_id: Some(resolved_id.clone()),
            doc_id: None,
            verdict_id: None,
            artifacts: Vec::new(),
            summary: format!("Claimed task {resolved_id}: {ev_title}"),
        });

        // Return the claimed task via get_task, matching claim_task's
        // established return shape (a full task, not update_task's plain
        // confirmation string).
        let get_args = serde_json::json!({ "id": id });
        self.handle_get_task(&get_args).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!(
                "Failed: claim_task update not visible in graph for '{id}': {}. Retry get_task in a moment.",
                e.message,
            )),
            data: None,
        })
    }

    /// Instantiate a `type: template` task.
    ///
    /// Creates a datestamped instance (`<slug>-<YYYYMMDD>-<HHMM>-<host>.md`) and
    /// returns the new task via get_task. The template itself is not modified.
    pub(crate) fn claim_template_instance(&self, id: &str) -> Result<CallToolResult, McpError> {
        // Resolve the node and validate it is a template.
        //
        // The instance's tags are read straight from the template's own
        // frontmatter `tags` field below (see `template_tags`), after `fm` is
        // parsed, so the instance carries exactly the template's declared tags
        // (aops_ad8d9e07).
        let (template_id, template_path, template_label, template_intent, template_assignee) = {
            let graph = self.graph.read();
            let node = graph.resolve(id).ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Task not found: {id}")),
                data: None,
            })?;

            let is_tmpl = node.node_type.as_deref() == Some("template")
                || node
                    .raw_node_type
                    .as_deref()
                    .is_some_and(|r| r.eq_ignore_ascii_case("template"))
                || node
                    .genre
                    .as_deref()
                    .is_some_and(|g| g.eq_ignore_ascii_case("template"));
            if !is_tmpl {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Failed: claim_task only works on template nodes, got type '{}' for '{}'",
                        node.node_type.as_deref().unwrap_or("unknown"),
                        id
                    )),
                    data: None,
                });
            }

            (
                node.id.clone(),
                node.path.clone(),
                node.label.clone(),
                node.intent,
                node.assignee.clone(),
            )
        };

        // Read template file to get body + frontmatter project/parent fields.
        let abs_path = self.abs_path_checked(&template_path, Some(&template_id), None)?;
        let content = std::fs::read_to_string(&abs_path).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to read template file: {e}")),
            data: None,
        })?;

        let matter = gray_matter::Matter::<gray_matter::engine::YAML>::new();
        let parsed = matter.parse(&content);

        let fm: serde_json::Value = parsed
            .data
            .as_ref()
            .and_then(|d| d.deserialize::<serde_json::Value>().ok())
            .unwrap_or(serde_json::Value::Object(serde_json::Map::new()));

        let template_project = fm.get("project").and_then(|v| v.as_str()).map(String::from);
        let template_parent = fm.get("parent").and_then(|v| v.as_str()).map(String::from);

        // Frontmatter tags only (aops_ad8d9e07).
        let template_tags = crate::graph::parse_string_array(&fm, "tags");

        let consequence = fm
            .get("consequence")
            .and_then(|v| v.as_str())
            .map(String::from);

        let contributes_to = fm
            .get("contributes_to")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let depends_on = crate::graph::parse_string_array(&fm, "depends_on");
        let soft_depends_on = crate::graph::parse_string_array(&fm, "soft_depends_on");

        let goal_type = fm
            .get("goal_type")
            .and_then(|v| v.as_str())
            .map(String::from);

        let severity = fm
            .get("severity")
            .and_then(|v| v.as_i64())
            .map(|v| v as i32);

        let stakeholder = fm
            .get("stakeholder")
            .and_then(|v| v.as_str())
            .map(String::from);

        let body = parsed.content.trim().to_string();

        let t_total = std::time::Instant::now();

        let t = std::time::Instant::now();
        // Create the datestamped instance.
        let instance_path = crate::document_crud::claim_template_instance(
            &self.pkb_root,
            crate::document_crud::TemplateInstanceFields {
                template_title: template_label.clone(),
                template_body: body,
                tags: template_tags,
                intent: template_intent,
                project: template_project,
                parent: template_parent,
                consequence,
                contributes_to,
                depends_on,
                soft_depends_on,
                goal_type,
                severity,
                stakeholder,
                template_id: template_id.clone(),
                assignee: template_assignee.clone(),
            },
        )
        .map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to create template instance: {e}")),
            data: None,
        })?;
        let elapsed_write = t.elapsed();
        tracing::debug!(target: "perf::claim_task", phase = "write_file", elapsed_ms = elapsed_write.as_secs_f64() * 1000.0);

        let t = std::time::Instant::now();
        let parsed = crate::pkb::parse_file_relative(&instance_path, &self.pkb_root);
        let elapsed_parse = t.elapsed();
        tracing::debug!(target: "perf::claim_task", phase = "parse", elapsed_ms = elapsed_parse.as_secs_f64() * 1000.0);

        let instance_id = parsed.as_ref().map(|d| d.id()).unwrap_or_else(|| {
            crate::pkb::parse_file(&instance_path)
                .map(|d| d.id())
                .unwrap_or_else(|| crate::pkb::fallback_id(&instance_path))
        });

        // Register instance in the graph.
        let newly_ready = if let Some(ref doc) = parsed {
            let t = std::time::Instant::now();
            let ready = self.rebuild_graph_for_pkb_document_diff(doc);
            let elapsed_graph = t.elapsed();
            tracing::debug!(target: "perf::claim_task", phase = "rebuild_graph_fast", elapsed_ms = elapsed_graph.as_secs_f64() * 1000.0);

            let t = std::time::Instant::now();
            self.try_upsert_document(doc);
            let elapsed_upsert = t.elapsed();
            tracing::debug!(target: "perf::claim_task", phase = "vector_upsert_and_save", elapsed_ms = elapsed_upsert.as_secs_f64() * 1000.0);
            ready
        } else {
            tracing::warn!(
                "Incremental parse failed for {:?}, doing full rebuild",
                instance_path
            );
            let pre_ready = self.snapshot_ready_ids();
            let t = std::time::Instant::now();
            self.rebuild_graph();
            tracing::debug!(target: "perf::claim_task", phase = "rebuild_graph_full", elapsed_ms = t.elapsed().as_secs_f64() * 1000.0);
            self.newly_ready_since(&pre_ready)
        };

        let (ev_project, ev_role, ev_title) = {
            let g = self.graph.read();
            let proj = self.resolve_node_project_in_graph(&g, &instance_id);
            let r = g
                .get_node(&instance_id)
                .and_then(|n| n.contact.as_ref())
                .and_then(|c| c.role.clone());
            let title = g
                .get_node(&instance_id)
                .map(|n| n.label.clone())
                .unwrap_or_else(|| template_label.clone());
            (proj, r, title)
        };
        let claim_actor = template_assignee
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| self.current_actor_opt());
        self.emit_feed_event(crate::event_feed::NewEvent {
            event_type: "task.claimed".to_string(),
            project: ev_project,
            role: ev_role,
            actor: claim_actor,
            task_id: Some(instance_id.clone()),
            doc_id: None,
            verdict_id: None,
            artifacts: Vec::new(),
            summary: format!("Claimed template task {instance_id}: {ev_title}"),
        });
        self.emit_task_ready_events(&newly_ready);

        tracing::debug!(target: "perf::claim_task", phase = "TOTAL", elapsed_ms = t_total.elapsed().as_secs_f64() * 1000.0);

        let get_args = serde_json::json!({ "id": instance_id });
        self.handle_get_task(&get_args).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!(
                "Failed: claim_task instance not visible in graph for '{}' (from template '{}'): {}. Retry get_task in a moment.",
                instance_id, template_id, e.message,
            )),
            data: None,
        })
    }

    // =========================================================================
    // KNOWLEDGE GRAPH TOOLS (4)
    // =========================================================================

    pub(crate) fn build_mutation_neighborhood(
        graph: &GraphStore,
        node_id: &str,
        cascade_closed: usize,
    ) -> serde_json::Value {
        use crate::graph::{is_closed_for_hierarchy, is_completed, GraphNode};

        let Some(node) = graph.get_node(node_id) else {
            return serde_json::Value::Null;
        };

        // Titles are truncated for display at 80 chars on a UTF-8 char boundary.
        let title_of = |n: &GraphNode| -> String {
            let t = n.label.as_str();
            t[..t.floor_char_boundary(80)].to_string()
        };

        let mut neighborhood = serde_json::Map::new();

        // --- parent + siblings (omitted when the task has no parent) ---
        if let Some(parent_id) = node.parent.as_deref() {
            if let Some(parent) = graph.get_node(parent_id) {
                let mut siblings_open = 0usize;
                let mut sample: Vec<serde_json::Value> = Vec::new();
                for child_id in &parent.children {
                    if child_id == node_id {
                        continue;
                    }
                    let Some(child) = graph.get_node(child_id) else {
                        continue;
                    };
                    // archived/done/cancelled all count as closed for hierarchy.
                    if is_closed_for_hierarchy(child.status.as_deref()) {
                        continue;
                    }
                    siblings_open += 1;
                    if sample.len() < 3 {
                        sample.push(serde_json::json!({
                            "id": child_id,
                            "title": title_of(child),
                            "status": child.status,
                        }));
                    }
                }
                let mut parent_obj = serde_json::Map::new();
                parent_obj.insert("id".into(), serde_json::json!(parent_id));
                parent_obj.insert("title".into(), serde_json::json!(title_of(parent)));
                parent_obj.insert("status".into(), serde_json::json!(parent.status));
                parent_obj.insert("siblings_open".into(), serde_json::json!(siblings_open));
                if siblings_open > 0 {
                    parent_obj.insert("siblings_sample".into(), serde_json::Value::Array(sample));
                }
                neighborhood.insert("parent".into(), serde_json::Value::Object(parent_obj));
            }
        }

        // --- children: only when carrying a fact the close did not already imply ---
        let mut children_obj = serde_json::Map::new();
        if cascade_closed > 0 {
            children_obj.insert(
                "closed_by_cascade".into(),
                serde_json::json!(cascade_closed),
            );
        }
        let open_children = node
            .children
            .iter()
            .filter(|c| {
                graph
                    .get_node(c)
                    .is_some_and(|n| !is_closed_for_hierarchy(n.status.as_deref()))
            })
            .count();
        if open_children > 0 {
            children_obj.insert("open".into(), serde_json::json!(open_children));
        }
        if !children_obj.is_empty() {
            neighborhood.insert("children".into(), serde_json::Value::Object(children_obj));
        }

        // --- unblocked: dependents (node.blocks) now clear of all blockers, ≤5 ---
        let mut unblocked: Vec<serde_json::Value> = Vec::new();
        for dep_id in &node.blocks {
            if unblocked.len() >= 5 {
                break;
            }
            let Some(dep) = graph.resolve(dep_id) else {
                continue;
            };
            if !graph.is_blocked(&dep.id) && !is_completed(dep.status.as_deref()) {
                unblocked.push(serde_json::json!({
                    "id": dep.id,
                    "title": title_of(dep),
                }));
            }
        }
        if !unblocked.is_empty() {
            neighborhood.insert("unblocked".into(), serde_json::Value::Array(unblocked));
        }

        if neighborhood.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::Value::Object(neighborhood)
        }
    }

    pub(crate) fn handle_complete_task(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        let evidence =
            Self::require_evidence(args.get("completion_evidence").and_then(|v| v.as_str()))?;

        let pr_url = args.get("pr_url").and_then(|v| v.as_str());

        let graph = self.graph.read();
        let node = graph.resolve(id).ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Task not found: {id}")),
            data: None,
        })?;
        if node.status.as_deref() == Some("settling") {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Failed: task \"{id}\" is currently settling (release verification in flight) and cannot be completed until settlement resolves."
                )),
                data: None,
            });
        }

        let recursive = args
            .get("recursive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        // Collect open descendants before any writes.
        let mut open_descs: Vec<(String, std::path::PathBuf)> = graph
            .open_descendants(&node.id)
            .into_iter()
            .filter_map(|desc_id| {
                graph.get_node(&desc_id).and_then(|n| {
                    self.abs_path_for_node(n, Some(&graph))
                        .ok()
                        .map(|p| (desc_id, p))
                })
            })
            .collect();
        open_descs.sort_by(|a, b| a.0.cmp(&b.0));

        if !open_descs.is_empty() && !recursive {
            let ids: Vec<&str> = open_descs.iter().map(|(id, _)| id.as_str()).collect();
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Cannot close '{}': {} open child task(s) still exist: {}. \
                     Complete or cancel them first, or pass recursive=true to close all descendants.",
                    id,
                    open_descs.len(),
                    ids.join(", ")
                )),
                data: None,
            });
        }

        let abs_path = self.abs_path_for_node(node, Some(&graph))?;
        let label = node.label.clone();
        let node_id = node.id.clone();
        let node_type = node.node_type.as_deref().unwrap_or("task").to_string();
        let task_project = self.resolve_node_project_in_graph(&graph, &node_id);
        let task_role = node
            .contact
            .as_ref()
            .and_then(|c| c.role.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        drop(graph);

        let (verified_outcome, existing_verdict_id, artifacts) = self
            .verify_existing_task_closure(
                &abs_path, &node_id, id, &label, evidence, pr_url, None, None, true,
            )?;
        let verified_verdict_id = verified_outcome.as_ref().map(|o| o.verdict_id.clone());
        let verified_amendments = verified_outcome.as_ref();

        // Number of descendants this close cascades shut (0 unless recursive).
        let cascade_closed = if recursive { open_descs.len() } else { 0 };
        let cascade_descs: &[(String, std::path::PathBuf)] =
            if recursive { &open_descs } else { &[] };

        let t_total = std::time::Instant::now();

        let t = std::time::Instant::now();
        let mut updates = std::collections::HashMap::new();
        updates.insert(
            "status".to_string(),
            serde_json::Value::String("done".to_string()),
        );
        if let Some(url) = pr_url {
            updates.insert(
                "pr_url".to_string(),
                serde_json::Value::String(url.to_string()),
            );
        }
        let amendments = verified_amendments.map(|o| {
            (
                o.verdict_label,
                o.verdict_id.as_str(),
                o.findings.as_slice(),
            )
        });
        let newly_ready = self.commit_cascade_and_parent_with_rollback(
            &abs_path,
            cascade_descs,
            "done",
            false,
            || {
                crate::document_crud::update_document_with_verdict(
                    &abs_path,
                    updates,
                    verified_verdict_id.as_deref(),
                )
                .map_err(|e| Self::write_error_to_mcp("complete task", e))
            },
            || Self::append_evidence(&abs_path, evidence, pr_url, amendments),
        )?;
        let elapsed_write = t.elapsed();
        tracing::debug!(target: "perf::complete_task", phase = "write_and_refresh", elapsed_ms = elapsed_write.as_secs_f64() * 1000.0);

        // Emit task.released before any unblocked task.ready events so causal seq holds.
        let event_verdict_id = verified_verdict_id.clone().or(existing_verdict_id);
        let release_actor =
            crate::mcp_server::effective_session_id(args).or_else(|| self.current_actor_opt());
        self.emit_feed_event(crate::event_feed::NewEvent {
            event_type: "task.released".to_string(),
            project: task_project,
            role: task_role,
            actor: release_actor,
            task_id: Some(node_id.clone()),
            doc_id: None,
            verdict_id: event_verdict_id,
            artifacts,
            summary: format!("Released {node_id} -> done: {}", evidence.trim()),
        });
        self.emit_task_ready_events(&newly_ready);

        tracing::debug!(target: "perf::complete_task", phase = "TOTAL", elapsed_ms = t_total.elapsed().as_secs_f64() * 1000.0);

        // Compute the neighborhood against the post-write graph.
        let neighborhood = {
            let graph = self.graph.read();
            Self::build_mutation_neighborhood(&graph, &node_id, cascade_closed)
        };

        let (node_title, node_modified) = {
            let graph = self.graph.read();
            (
                graph.resolve(id).map(|n| n.label.clone()),
                graph.resolve(id).and_then(|n| n.modified.clone()),
            )
        };
        let new_modified = node_modified.unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
        let title_to_use = node_title.as_deref().unwrap_or(&label);

        let mut response = serde_json::json!({
            "ok": true,
            "id": id,
            "type": node_type,
            "title": title_to_use,
            "status": "done",
            "modified": new_modified,
            "message": format!("Completed {node_type}: {} (`{}`)", title_to_use, id),
            "neighborhood": neighborhood,
        });
        if let Some(ref vid) = verified_verdict_id {
            response["verdict_id"] = serde_json::json!(vid);
        }
        Self::drop_null_neighborhood(&mut response);
        let text = serde_json::to_string(&response).unwrap_or_default();
        Ok(Self::structured_result(text, response))
    }

    /// M3: Semantic attach — search open epics for a confident topic match.
    ///
    /// Confidence basis: BGE-M3 cosine similarity ≥ 0.75 against the session
    /// summary, filtered to `type: epic` with non-terminal status in the vector
    /// store. Score 0.75 is calibrated against real session summaries: on-topic
    /// epics score 0.80+; unrelated epics cluster below 0.60. Fail-safe: any
    /// error or below-threshold result returns `None`, falling through to M2.
    pub(crate) fn find_topic_epic(&self, summary: &str) -> Option<(String, f32, String)> {
        const CONFIDENCE_THRESHOLD: f32 = 0.75;

        let embedding = match self.embedder.encode_query(summary) {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(target: "adhoc_grouping", "M3: embed failed, skipping topic attach: {e}");
                return None;
            }
        };

        // Fetch extra candidates so type-filtering has enough to choose from.
        let candidates =
            self.store
                .read()
                .search(&embedding, 50, &self.pkb_root, None, None, None, None);

        for candidate in &candidates {
            if candidate.score < CONFIDENCE_THRESHOLD {
                break; // sorted descending — everything from here on is below threshold
            }
            let is_container = candidate
                .doc_type
                .as_deref()
                .map(|t| t.eq_ignore_ascii_case("epic") || t.eq_ignore_ascii_case("task"))
                .unwrap_or(false);
            if !is_container {
                continue;
            }
            let status_raw = candidate
                .status
                .as_deref()
                .unwrap_or("inbox")
                .to_ascii_lowercase();
            let canonical_status = crate::graph::resolve_status_alias(&status_raw);
            if matches!(canonical_status, "done" | "cancelled" | "failed") {
                continue;
            }
            if !candidate.id.is_empty() {
                return Some((
                    candidate.id.clone(),
                    candidate.score,
                    candidate.title.clone(),
                ));
            }
        }
        None
    }

    /// M2: Find or create a deterministic per-session epic.
    ///
    /// Epic ID: `adhoc-{md5(session_id)[..8]}` — stable across multiple
    /// `release_task` calls from the same session so all releases from one
    /// session cohere into a single thread. Parented under the ad-hoc sessions
    /// root. Title derives from the first-seen release summary (truncated).
    pub(crate) fn find_or_create_session_epic(
        &self,
        session_id: &str,
        title_hint: &str,
    ) -> Result<String, McpError> {
        let hash = format!("{:x}", md5::compute(session_id.as_bytes()));
        let epic_id = format!("adhoc_{}", &hash[..8]);

        // Fast path: already present in graph
        {
            let graph = self.graph.read();
            if graph.resolve(&epic_id).is_some() {
                tracing::debug!(target: "adhoc_grouping", epic_id = epic_id.as_str(), "M2: reusing existing session epic");
                return Ok(epic_id);
            }
        }

        // Slow path: create the epic
        crate::document_crud::ensure_adhoc_sessions_root(&self.pkb_root).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to ensure adhoc-sessions root: {e}")),
            data: None,
        })?;

        {
            let graph = self.graph.read();
            if graph
                .resolve(crate::document_crud::ADHOC_SESSIONS_ROOT_ID)
                .is_none()
            {
                drop(graph);
                self.rebuild_graph();
            }
        }

        let sid_len = session_id.floor_char_boundary(session_id.len().min(8));
        let short_sid = &session_id[..sid_len];

        // Epic ID is adhoc_{hash8} (14 chars) + '_' + slug + '.md' (3 chars) = 18 chars overhead.
        // MAX_FILENAME_LEN is 80 chars, leaving at most 62 chars for slug.
        // Prefix slug is 'session_{short_sid}' (at most 16 chars) + '_' (1 char) = 17 chars.
        // That leaves 45 chars for hint slug. We truncate hint to at most 40 chars.
        let hint = title_hint.trim();
        let hint_end = hint.floor_char_boundary(hint.len().min(40));
        let truncated = hint[..hint_end].trim_end();
        let title = if truncated.is_empty() {
            format!("Session {short_sid}")
        } else {
            format!("Session {short_sid}: {truncated}")
        };

        let fields = crate::document_crud::TaskFields {
            title,
            id: Some(epic_id.clone()),
            parent: Some(crate::document_crud::ADHOC_SESSIONS_ROOT_ID.to_string()),
            project: Some("adhoc-sessions".to_string()),
            task_type: Some("task".to_string()),
            tags: vec!["adhoc".to_string(), "session-epic".to_string()],
            session_id: Some(session_id.to_string()),
            ..Default::default()
        };

        let path = match crate::document_crud::create_task(&self.pkb_root, fields) {
            Ok(p) => p,
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("already exists") {
                    // Concurrent request created the same epic; reuse it.
                    tracing::debug!(target: "adhoc_grouping", epic_id = epic_id.as_str(), "M2: session epic created concurrently, reusing");
                    return Ok(epic_id);
                }
                return Err(McpError {
                    code: ErrorCode::INTERNAL_ERROR,
                    message: Cow::from(format!("Failed to create session epic: {e}")),
                    data: None,
                });
            }
        };

        if let Some(doc) = crate::pkb::parse_file_relative(&path, &self.pkb_root) {
            self.rebuild_graph_for_pkb_document(&doc);
            self.try_upsert_document(&doc);
        } else {
            self.rebuild_graph();
        }

        tracing::debug!(target: "adhoc_grouping", epic_id = epic_id.as_str(), session_id, "M2: created session epic");
        Ok(epic_id)
    }

    /// Validate and prepare an ad-hoc task in memory without writing to disk or emitting events.
    fn prepare_adhoc_task_draft(&self, args: &JsonValue) -> Result<AdhocTaskDraft, McpError> {
        let raw_project = args
            .get("project")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Missing required parameter: project. Ad-hoc tasks created via release_task require a project parameter for filing (e.g. project=\"project-a\").",
                ),
                data: None,
            })?;

        let body = args.get("body").and_then(|v| v.as_str());
        if let Some(b) = body {
            self.reject_machine_paths(b, None)?;
        }

        let project =
            crate::polecat_config::resolve_project(&self.pkb_root, raw_project).map_err(|e| {
                McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!("Failed to create ad-hoc task: {e}")),
                    data: None,
                }
            })?;

        let summary = args.get("summary").and_then(|v| v.as_str()).unwrap_or("");

        // Dynamically clamp title length based on project prefix length so generated filename
        // stays strictly within MAX_FILENAME_LEN (80 chars).
        // Fixed overhead: prefix (project) + 1 ('_') + 8 (hash) + 1 ('_') + 3 ('.md') = project.len() + 13.
        let max_title_len = crate::document_crud::MAX_FILENAME_LEN
            .saturating_sub(project.len() + 14)
            .clamp(15, 50);

        let mut title = summary.trim().replace('\n', " ");
        if title.len() > max_title_len {
            let end = title.floor_char_boundary(max_title_len);
            let last_space = title[..end].rfind(' ').unwrap_or(end);
            title.truncate(last_space);
        }
        let title_clean = title.trim();
        let title = if title_clean.is_empty() {
            "Ad-hoc Session Task".to_string()
        } else {
            title_clean.to_string()
        };

        let task_id = crate::document_crud::generate_id(&project);

        Ok(AdhocTaskDraft {
            task_id,
            title,
            project,
            body: body.map(String::from),
        })
    }

    fn create_adhoc_task_from_draft(
        &self,
        args: &JsonValue,
        draft: AdhocTaskDraft,
    ) -> Result<String, McpError> {
        self.create_adhoc_task_from_draft_with_status(args, draft, None)
    }

    fn create_adhoc_task_from_draft_with_status(
        &self,
        args: &JsonValue,
        draft: AdhocTaskDraft,
        initial_status: Option<&str>,
    ) -> Result<String, McpError> {
        let summary = args.get("summary").and_then(|v| v.as_str()).unwrap_or("");

        // Ensure adhoc-sessions root exists
        crate::document_crud::ensure_adhoc_sessions_root(&self.pkb_root).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to ensure adhoc-sessions root: {e}")),
            data: None,
        })?;

        // Rebuild graph if adhoc-sessions is missing from memory
        {
            let graph = self.graph.read();
            if graph.resolve("adhoc-sessions").is_none() {
                drop(graph);
                self.rebuild_graph();
            }
        }

        let session_id_storage = crate::mcp_server::effective_session_id(args);
        let session_id_opt = session_id_storage.as_deref();

        // M3 → M2 → root fallback: try topic match, then per-session epic, then root.
        let parent_id = if let Some((epic_id, score, ref epic_title)) =
            self.find_topic_epic(summary)
        {
            tracing::debug!(
                target: "adhoc_grouping",
                routing = "M3",
                score,
                epic_id = epic_id.as_str(),
                epic_title = epic_title.as_str(),
                "M3: attaching session release to topic epic"
            );
            epic_id
        } else if let Some(sid) = session_id_opt {
            let epic_id = self.find_or_create_session_epic(sid, summary)?;
            tracing::debug!(
                target: "adhoc_grouping",
                routing = "M2",
                session_id = sid,
                epic_id = epic_id.as_str(),
                "M2: attaching session release to per-session epic (no confident topic match)"
            );
            epic_id
        } else {
            tracing::debug!(
                target: "adhoc_grouping",
                routing = "fallback",
                "Fallback: no session_id and no confident topic match; parenting to adhoc-sessions root"
            );
            crate::document_crud::ADHOC_SESSIONS_ROOT_ID.to_string()
        };

        let fields = crate::document_crud::TaskFields {
            title: draft.title,
            id: Some(draft.task_id),
            parent: Some(parent_id),
            project: Some(draft.project),
            tags: vec!["adhoc".to_string(), "session-release".to_string()],
            session_id: session_id_opt.map(String::from),
            origin_agent: args
                .get("origin_agent")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
            issue_url: args
                .get("issue_url")
                .and_then(|v| v.as_str())
                .map(String::from),
            release_summary: args
                .get("release_summary")
                .and_then(|v| v.as_str())
                .map(String::from),
            status: initial_status.map(String::from),
            body: draft.body,
            ..Default::default()
        };

        let path =
            crate::document_crud::create_task(&self.pkb_root, fields).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Failed to create ad-hoc task: {e}")),
                data: None,
            })?;

        // Extract ID directly from parsed frontmatter
        let (id, newly_ready) =
            if let Some(doc) = crate::pkb::parse_file_relative(&path, &self.pkb_root) {
                let doc_id = doc.id();
                let ready = self.rebuild_graph_for_pkb_document_diff(&doc);
                self.try_upsert_document(&doc);
                (doc_id, ready)
            } else {
                let pre_ready = self.snapshot_ready_ids();
                self.rebuild_graph();
                let doc_id = crate::pkb::parse_file(&path)
                    .map(|d| d.id())
                    .unwrap_or_else(|| crate::pkb::fallback_id(&path));
                (doc_id, self.newly_ready_since(&pre_ready))
            };
        let (ev_project, ev_role, ev_title) = {
            let g = self.graph.read();
            let proj = self.resolve_node_project_in_graph(&g, &id);
            let r = g
                .get_node(&id)
                .and_then(|n| n.contact.as_ref())
                .and_then(|c| c.role.clone());
            let title = g
                .get_node(&id)
                .map(|n| n.label.clone())
                .unwrap_or_else(|| id.clone());
            (proj, r, title)
        };
        self.emit_feed_event(crate::event_feed::NewEvent {
            event_type: "task.created".to_string(),
            project: ev_project,
            role: ev_role,
            actor: self.current_actor_opt(),
            task_id: Some(id.clone()),
            doc_id: None,
            verdict_id: None,
            artifacts: Vec::new(),
            summary: format!("Created task {id}: {ev_title}"),
        });
        self.emit_task_ready_events(&newly_ready);

        Ok(id)
    }

    /// Write the verifier's critique on the task, the same block a background
    /// remand writes, so a failed synchronous release leaves its reasons on the
    /// task too. Status is not changed.
    fn record_critique_on_task(abs_path: &std::path::Path, label: &str, lines: &[String]) {
        let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let block = format!(
            "\n\n## Verifier Critique\n\n**{now}** — `{label}`\n\n{}\n",
            lines.join("\n\n")
        );
        if let Err(e) =
            crate::document_crud::append_raw_block_unchecked(abs_path, &block, "release_task_rejected")
        {
            tracing::warn!(error = %e, "failed to record verifier critique on task");
        }
    }

    fn run_release_verifier(
        url: &str,
        req: &crate::verifier::VerifierRequest,
        display_id: &str,
        record_to: Option<&std::path::Path>,
    ) -> Result<Option<VerifiedOutcome>, McpError> {
        match crate::verifier::verify_release_with_verdict(
            url,
            req,
            crate::verifier::fail_open_enabled(),
        ) {
            Ok(Some(crate::verifier::VerifierVerdict::Pass {
                verdict_id,
                findings,
                ..
            })) => Ok(Some(VerifiedOutcome {
                verdict_id,
                verdict_label: "PASS",
                findings,
            })),
            Ok(Some(crate::verifier::VerifierVerdict::Amended {
                verdict_id,
                findings,
                ..
            })) => Ok(Some(VerifiedOutcome {
                verdict_id,
                verdict_label: "AMENDED",
                findings,
            })),
            Ok(Some(
                crate::verifier::VerifierVerdict::Revise { .. }
                | crate::verifier::VerifierVerdict::Fail { .. }
                | crate::verifier::VerifierVerdict::Unavailable { .. },
            )) => {
                unreachable!("verify_release_with_verdict maps Revise/Fail/Unavailable to Err")
            }
            Ok(None) => Ok(None),
            Err(crate::verifier::VerifierError::Rejected {
                verdict, findings, ..
            }) => {
                if let Some(p) = record_to {
                    let lines = if findings.is_empty() {
                        vec!["Verifier rejected release without detailed findings.".to_string()]
                    } else {
                        findings.clone()
                    };
                    Self::record_critique_on_task(p, &verdict, &lines);
                }
                let detail = if findings.is_empty() {
                    "no findings provided".to_string()
                } else {
                    findings.join("; ")
                };
                Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Release verification rejected task \"{display_id}\" ({verdict}): {detail}"
                    )),
                    data: None,
                })
            }
            Err(crate::verifier::VerifierError::Unavailable { findings }) => {
                if let Some(p) = record_to {
                    let mut lines = vec![CHECK_COULD_NOT_RUN.to_string()];
                    lines.extend(findings.iter().cloned());
                    Self::record_critique_on_task(p, "UNAVAILABLE", &lines);
                }
                Err(McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(format!(
                    "{} Task \"{display_id}\" was NOT accepted as done. {}",
                    CHECK_COULD_NOT_RUN,
                    findings.join("; ")
                )),
                data: None,
                })
            }
            Err(crate::verifier::VerifierError::TransportOrParse(msg)) => Err(McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(format!(
                    "{CHECK_COULD_NOT_RUN} Task \"{display_id}\" was NOT accepted as done: {msg}"
                )),
                data: None,
            }),
        }
    }

    pub(crate) fn run_verifier_for_doc(
        url: &str,
        doc: Option<&crate::pkb::PkbDocument>,
        node_id: &str,
        display_id: &str,
        label: &str,
        summary: &str,
        artifacts: &[String],
        existing_verdict_id: Option<&str>,
        record_to: Option<&std::path::Path>,
    ) -> Result<Option<VerifiedOutcome>, McpError> {
        let (doc_body, doc_fm) = if let Some(d) = doc {
            (d.body.as_str(), d.frontmatter.as_ref())
        } else {
            ("", None)
        };
        let (ask, acceptance, standard_of_proof) =
            crate::verifier::extract_task_fields(label, doc_body, doc_fm);
        let req = crate::verifier::VerifierRequest {
            task_id: node_id.to_string(),
            ask,
            acceptance,
            standard_of_proof,
            summary: summary.to_string(),
            artifacts: artifacts.to_vec(),
            claims: summary.to_string(),
            provider_override: Some("headless_cli".to_string()),
        };
        if let Some(outcome) = Self::run_release_verifier(url, &req, display_id, record_to)? {
            if let Some(existing) = existing_verdict_id {
                if existing != outcome.verdict_id {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Task \"{display_id}\" already has immutable verdict_id '{existing}' which conflicts with verifier verdict_id '{}'.",
                            outcome.verdict_id
                        )),
                        data: None,
                    });
                }
            }
            return Ok(Some(outcome));
        }
        Ok(None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn verify_existing_task_closure(
        &self,
        abs_path: &std::path::Path,
        node_id: &str,
        display_id: &str,
        label: &str,
        summary: &str,
        arg_pr_url: Option<&str>,
        arg_branch: Option<&str>,
        arg_issue_url: Option<&str>,
        run_verifier: bool,
    ) -> Result<(Option<VerifiedOutcome>, Option<String>, Vec<String>), McpError> {
        crate::document_crud::ensure_not_settling_on_disk(abs_path)
            .map_err(|e| Self::write_error_to_mcp("verify task closure", e))?;
        let doc = crate::pkb::parse_file_relative(abs_path, &self.pkb_root)
            .or_else(|| crate::pkb::parse_file(abs_path));
        let disk_fm = doc.as_ref().and_then(|d| d.frontmatter.as_ref());
        let existing_verdict_id = disk_fm
            .and_then(|fm| fm.get("verdict_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let artifacts =
            crate::verifier::collect_artifacts(arg_pr_url, arg_branch, arg_issue_url, disk_fm);

        let verified_outcome = if run_verifier {
            if let Some(url) = crate::verifier::verifier_url() {
                Self::run_verifier_for_doc(
                    &url,
                    doc.as_ref(),
                    node_id,
                    display_id,
                    label,
                    summary,
                    &artifacts,
                    existing_verdict_id.as_deref(),
                    Some(abs_path),
                )?
            } else {
                None
            }
        } else {
            None
        };

        Ok((verified_outcome, existing_verdict_id, artifacts))
    }

    /// Release a task to a handoff/terminal status with required summary.
    /// Create an ad-hoc task for a session release when no ID is provided.
    #[allow(dead_code)]
    pub(crate) fn create_adhoc_task(&self, args: &JsonValue) -> Result<String, McpError> {
        let draft = self.prepare_adhoc_task_draft(args)?;
        self.create_adhoc_task_from_draft(args, draft)
    }

    fn snapshot_descendants_for_cascade(
        descs: &[(String, PathBuf)],
    ) -> Result<Vec<(PathBuf, Vec<u8>)>, McpError> {
        let mut snapshots = Vec::with_capacity(descs.len());
        for (desc_id, desc_path) in descs {
            let bytes =
                crate::document_crud::with_path_lock(desc_path, || std::fs::read(desc_path))
                    .map_err(|e| McpError {
                        code: ErrorCode::INTERNAL_ERROR,
                        message: Cow::from(format!(
                    "Failed: recursively close child task (snapshot failed: {e}) for '{desc_id}'"
                )),
                        data: None,
                    })?;
            snapshots.push((desc_path.clone(), bytes));
        }
        Ok(snapshots)
    }

    fn restore_file_snapshots(&self, snapshots: &[(PathBuf, Vec<u8>)]) -> Vec<String> {
        let mut failed_restores = Vec::new();
        for (path, original_bytes) in snapshots {
            let write_res = crate::document_crud::with_path_lock(path, || {
                crate::document_crud::atomic_write_bytes(path, original_bytes, "cascade_rollback")
            });
            match write_res {
                Ok(()) => {
                    let _ = self.refresh_doc_in_graph(path);
                }
                Err(err) => {
                    tracing::error!(
                        path = %path.display(),
                        error = %err,
                        "Failed to restore file snapshot during cascade rollback"
                    );
                    failed_restores.push(format!("{}: {err}", path.display()));
                }
            }
        }
        failed_restores
    }

    fn append_rollback_errors_mcp(err: McpError, failed_restores: &[String]) -> McpError {
        if failed_restores.is_empty() {
            err
        } else {
            McpError {
                code: ErrorCode::INTERNAL_ERROR,
                message: Cow::from(format!(
                    "{} (rollback FAILED for: {})",
                    err.message,
                    failed_restores.join("; ")
                )),
                data: err.data,
            }
        }
    }

    fn cascade_close_descendants_disk(
        &self,
        recursive_close_descs: &[(String, PathBuf)],
        target_status: &str,
    ) -> Result<(Vec<(PathBuf, Vec<u8>)>, Vec<crate::pkb::PkbDocument>), McpError> {
        if recursive_close_descs.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }

        let snapshots = Self::snapshot_descendants_for_cascade(recursive_close_descs)?;
        let desc_updates: HashMap<String, serde_json::Value> = [(
            "status".to_string(),
            serde_json::Value::String(target_status.to_string()),
        )]
        .into_iter()
        .collect();

        let mut parsed_descs: Vec<crate::pkb::PkbDocument> =
            Vec::with_capacity(recursive_close_descs.len());
        for (idx, (desc_id, desc_path)) in recursive_close_descs.iter().enumerate() {
            if let Err(e) = crate::document_crud::update_document(desc_path, desc_updates.clone()) {
                let mcp_err = if e
                    .downcast_ref::<crate::document_crud::ValidationError>()
                    .is_some()
                {
                    Self::write_error_to_mcp(
                        &format!("recursively close child task '{desc_id}'"),
                        e,
                    )
                } else {
                    McpError {
                        code: ErrorCode::INTERNAL_ERROR,
                        message: Cow::from(format!(
                            "Failed: recursively close child task {e} for '{desc_id}'"
                        )),
                        data: None,
                    }
                };
                let failed_restores = self.restore_file_snapshots(&snapshots[..idx]);
                return Err(Self::append_rollback_errors_mcp(mcp_err, &failed_restores));
            }
            if let Some(doc) = crate::pkb::parse_file_relative(desc_path, &self.pkb_root) {
                parsed_descs.push(doc);
            }
        }

        Ok((snapshots, parsed_descs))
    }

    fn apply_settled_docs_to_graph_and_store(
        &self,
        mut parsed_descs: Vec<crate::pkb::PkbDocument>,
        parent_abs_path: &std::path::Path,
        expected_desc_count: usize,
    ) -> Vec<String> {
        let parent_doc = crate::pkb::parse_file_relative(parent_abs_path, &self.pkb_root);
        let all_parsed = parent_doc.is_some() && parsed_descs.len() == expected_desc_count;
        if let Some(pdoc) = parent_doc {
            parsed_descs.push(pdoc);
        }
        if all_parsed {
            let newly_ready = self.batch_upsert_and_rebuild_diff(parsed_descs.clone());
            for doc in &parsed_descs {
                self.try_upsert_document(doc);
            }
            newly_ready
        } else {
            tracing::warn!(
                "Incremental parse failed during closure for {:?}, doing full rebuild",
                parent_abs_path
            );
            for doc in &parsed_descs {
                self.freshness
                    .record_internal_upsert(&doc.path, &doc.file_hash);
            }
            let pre_ready = self.snapshot_ready_ids();
            self.rebuild_graph();
            for doc in &parsed_descs {
                self.try_upsert_document(doc);
            }
            self.newly_ready_since(&pre_ready)
        }
    }

    pub(crate) fn commit_cascade_and_parent_with_rollback<FUpdate, FAppend>(
        &self,
        abs_path: &std::path::Path,
        descs: &[(String, PathBuf)],
        desc_target_status: &str,
        require_settling: bool,
        update_parent: FUpdate,
        append_parent: FAppend,
    ) -> Result<Vec<String>, McpError>
    where
        FUpdate: FnOnce() -> Result<(), McpError>,
        FAppend: FnOnce() -> Result<(), McpError>,
    {
        let parsed_descs = crate::document_crud::with_path_lock(
            abs_path,
            || -> Result<Vec<crate::pkb::PkbDocument>, McpError> {
                if require_settling {
                    let disk_status = crate::document_crud::read_status_from_file(abs_path)
                        .map_err(|e| McpError {
                            code: ErrorCode::INTERNAL_ERROR,
                            message: Cow::from(format!(
                                "Failed to inspect task status before settling: {e}"
                            )),
                            data: None,
                        })?;
                    if disk_status.as_deref() != Some("settling") {
                        return Err(McpError {
                            code: ErrorCode::INVALID_PARAMS,
                            message: Cow::from(format!(
                                "Task at {} is no longer in 'settling' status (found {:?}); aborting settlement.",
                                abs_path.display(),
                                disk_status
                            )),
                            data: None,
                        });
                    }
                } else {
                    crate::document_crud::ensure_not_settling_on_disk(abs_path)
                        .map_err(|e| Self::write_error_to_mcp("close task", e))?;
                }

                let parent_snapshot = std::fs::read(abs_path).map_err(|e| McpError {
                    code: ErrorCode::INTERNAL_ERROR,
                    message: Cow::from(format!(
                        "Failed to snapshot task file {} before update: {e}",
                        abs_path.display()
                    )),
                    data: None,
                })?;

                let (desc_snapshots, parsed_descs) =
                    self.cascade_close_descendants_disk(descs, desc_target_status)?;

                if let Err(err) = update_parent() {
                    let failed_restores = self.restore_file_snapshots(&desc_snapshots);
                    return Err(Self::append_rollback_errors_mcp(err, &failed_restores));
                }

                if let Err(err) = append_parent() {
                    let mut to_restore = Vec::with_capacity(desc_snapshots.len() + 1);
                    to_restore.push((abs_path.to_path_buf(), parent_snapshot));
                    to_restore.extend(desc_snapshots);
                    let failed_restores = self.restore_file_snapshots(&to_restore);
                    return Err(Self::append_rollback_errors_mcp(err, &failed_restores));
                }

                Ok(parsed_descs)
            },
        )?;

        Ok(self.apply_settled_docs_to_graph_and_store(parsed_descs, abs_path, descs.len()))
    }

    fn refresh_doc_in_graph(&self, abs_path: &std::path::Path) -> Vec<String> {
        let mut newly_ready = Vec::new();
        let parsed = crate::pkb::parse_file_relative(abs_path, &self.pkb_root);
        if let Some(doc) = parsed {
            self.freshness
                .record_internal_upsert(&doc.path, &doc.file_hash);
            newly_ready.extend(self.rebuild_graph_for_pkb_document_diff(&doc));
            self.try_upsert_document(&doc);
        } else {
            tracing::warn!(
                "Incremental parse failed for {:?}, doing full rebuild",
                abs_path
            );
            let pre_ready = self.snapshot_ready_ids();
            self.rebuild_graph();
            newly_ready.extend(self.newly_ready_since(&pre_ready));
        }
        newly_ready
    }

    fn try_settle_done(
        &self,
        pending: &PendingSettlement,
        verdict_label: &'static str,
        verdict_id: Option<&str>,
        findings: &[String],
        now: &str,
    ) -> Result<(), String> {
        let mut done_updates = HashMap::new();
        done_updates.insert(
            "status".to_string(),
            serde_json::Value::String("done".to_string()),
        );
        done_updates.insert(
            "released_at".to_string(),
            serde_json::Value::String(now.to_string()),
        );
        done_updates.insert("handled_at".to_string(), serde_json::Value::Null);
        done_updates.insert("handled_by".to_string(), serde_json::Value::Null);
        done_updates.insert("reason".to_string(), serde_json::Value::Null);
        done_updates.insert("blocker".to_string(), serde_json::Value::Null);

        let mut evidence_block = build_release_evidence_block(
            "done",
            now,
            &pending.summary,
            None,
            pending.pr_url.as_deref(),
            pending.branch.as_deref(),
            pending.blocker.as_deref(),
            pending.reason.as_deref(),
        );
        if let Some(vid) = verdict_id {
            evidence_block.push_str(&crate::verifier::format_verdict_block(
                now,
                verdict_label,
                vid,
                findings,
            ));
        }

        let newly_ready = self
            .commit_cascade_and_parent_with_rollback(
                &pending.abs_path,
                &pending.recursive_close_descs,
                "done",
                true,
                || {
                    crate::document_crud::update_document_from_settling(
                        &pending.abs_path,
                        done_updates,
                        verdict_id,
                    )
                    .map_err(|e| McpError {
                        code: ErrorCode::INTERNAL_ERROR,
                        message: Cow::from(format!("Failed to settle task to done on disk: {e}")),
                        data: None,
                    })
                },
                || {
                    crate::document_crud::append_raw_block_unchecked(
                        &pending.abs_path,
                        &evidence_block,
                        "release_task_settled",
                    )
                    .map(|_| ())
                    .map_err(|e| McpError {
                        code: ErrorCode::INTERNAL_ERROR,
                        message: Cow::from(format!("Failed to append settled done block: {e}")),
                        data: None,
                    })
                },
            )
            .map_err(|e| e.message.into_owned())?;

        let single_summary = format_single_line_critique(&pending.summary, 200);
        self.emit_feed_event(crate::event_feed::NewEvent {
            event_type: "task.done".to_string(),
            project: pending.task_project.clone(),
            role: pending.task_role.clone(),
            actor: pending.release_actor.clone(),
            task_id: Some(pending.node_id.clone()),
            doc_id: None,
            verdict_id: verdict_id.map(String::from),
            artifacts: pending.verifier_request.artifacts.clone(),
            summary: format!(
                "Settled {} -> done ({verdict_label}): {single_summary}",
                pending.node_id
            ),
        });
        self.emit_task_ready_events(&newly_ready);
        Ok(())
    }

    fn persist_remand_files(
        &self,
        ctx: &SettlementFallback,
        verdict_label: &str,
        critique_lines: &[String],
        now: &str,
    ) -> Result<(), String> {
        let raw_joined = critique_lines.join("; ");
        let max_scalar = crate::document_crud::max_frontmatter_scalar_len();
        let single_line_critique = format_single_line_critique(&raw_joined, max_scalar);

        let mut remand_updates = HashMap::new();
        remand_updates.insert(
            "status".to_string(),
            serde_json::Value::String("in_progress".to_string()),
        );
        remand_updates.insert(
            "reason".to_string(),
            serde_json::Value::String(single_line_critique),
        );
        remand_updates.insert("blocker".to_string(), serde_json::Value::Null);
        remand_updates.insert("handled_at".to_string(), serde_json::Value::Null);
        remand_updates.insert("handled_by".to_string(), serde_json::Value::Null);

        let full_critique = critique_lines.join("\n\n");
        let critique_block = format!(
            "\n\n## Verifier Critique\n\n**{now}** — `{verdict_label}`\n\n{full_critique}\n"
        );

        crate::document_crud::with_path_lock(&ctx.abs_path, || -> Result<(), String> {
            // Leave verdict_id unstamped on remand so subsequent re-release can succeed.
            crate::document_crud::update_document_from_settling(
                &ctx.abs_path,
                remand_updates,
                None,
            )
            .map_err(|e| format!("Failed to revert task from settling to in_progress: {e}"))?;

            crate::document_crud::append_raw_block_unchecked(
                &ctx.abs_path,
                &critique_block,
                "release_task_remanded",
            )
            .map_err(|e| format!("Failed to append verifier critique block: {e}"))?;
            Ok(())
        })?;

        let _ = self.refresh_doc_in_graph(&ctx.abs_path);
        Ok(())
    }

    fn remand_from_settlement_fallback(
        &self,
        ctx: &SettlementFallback,
        verdict_label: &str,
        critique_lines: &[String],
    ) {
        let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let raw_joined = critique_lines.join("; ");
        let event_critique = format_single_line_critique(&raw_joined, 200);

        let summary = match self.persist_remand_files(ctx, verdict_label, critique_lines, &now) {
            Ok(()) => format!(
                "Remanded {} ({verdict_label}): {event_critique}",
                ctx.node_id
            ),
            Err(persist_err) => {
                tracing::error!(
                    task_id = %ctx.node_id,
                    verdict_label,
                    error = %persist_err,
                    "Background settlement remand failed to persist on disk; emitting fallback task.remanded event"
                );
                let _ = self.refresh_doc_in_graph(&ctx.abs_path);
                let err_snippet = format_single_line_critique(&persist_err, 100);
                format!(
                    "Remanded {} ({verdict_label}) [persist error: {err_snippet}]: {event_critique}",
                    ctx.node_id
                )
            }
        };

        self.emit_feed_event(crate::event_feed::NewEvent {
            event_type: "task.remanded".to_string(),
            project: ctx.task_project.clone(),
            role: ctx.task_role.clone(),
            actor: ctx.release_actor.clone(),
            task_id: Some(ctx.node_id.clone()),
            doc_id: None,
            verdict_id: None,
            artifacts: ctx.artifacts.clone(),
            summary,
        });
    }

    fn execute_background_settlement(&self, pending: PendingSettlement) {
        let outcome = crate::verifier::verify_release_with_verdict(
            &pending.verifier_url,
            &pending.verifier_request,
            pending.fail_open,
        );

        let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();

        enum SettlementDecision {
            Done {
                verdict_label: &'static str,
                verdict_id: Option<String>,
                findings: Vec<String>,
            },
            Remand {
                verdict_label: String,
                critique_lines: Vec<String>,
            },
        }

        let decision = match outcome {
            Ok(Some(crate::verifier::VerifierVerdict::Pass {
                verdict_id,
                findings,
                ..
            })) => {
                if let Some(ref existing) = pending.existing_verdict_id {
                    if existing != &verdict_id {
                        SettlementDecision::Remand {
                            verdict_label: "VERDICT_CONFLICT".to_string(),
                            critique_lines: vec![format!(
                                "Immutable verdict_id '{existing}' conflicts with verifier verdict_id '{verdict_id}'."
                            )],
                        }
                    } else {
                        SettlementDecision::Done {
                            verdict_label: "PASS",
                            verdict_id: Some(verdict_id),
                            findings,
                        }
                    }
                } else {
                    SettlementDecision::Done {
                        verdict_label: "PASS",
                        verdict_id: Some(verdict_id),
                        findings,
                    }
                }
            }
            Ok(Some(crate::verifier::VerifierVerdict::Amended {
                verdict_id,
                findings,
                ..
            })) => {
                if let Some(ref existing) = pending.existing_verdict_id {
                    if existing != &verdict_id {
                        SettlementDecision::Remand {
                            verdict_label: "VERDICT_CONFLICT".to_string(),
                            critique_lines: vec![format!(
                                "Immutable verdict_id '{existing}' conflicts with verifier verdict_id '{verdict_id}'."
                            )],
                        }
                    } else {
                        SettlementDecision::Done {
                            verdict_label: "AMENDED",
                            verdict_id: Some(verdict_id),
                            findings,
                        }
                    }
                } else {
                    SettlementDecision::Done {
                        verdict_label: "AMENDED",
                        verdict_id: Some(verdict_id),
                        findings,
                    }
                }
            }
            Ok(Some(
                crate::verifier::VerifierVerdict::Revise { .. }
                | crate::verifier::VerifierVerdict::Fail { .. }
                | crate::verifier::VerifierVerdict::Unavailable { .. },
            )) => {
                unreachable!("verify_release_with_verdict maps Revise/Fail/Unavailable to Err")
            }
            Ok(None) => SettlementDecision::Done {
                verdict_label: "FAIL_OPEN",
                verdict_id: None,
                findings: Vec::new(),
            },
            Err(crate::verifier::VerifierError::Rejected {
                verdict, findings, ..
            }) => SettlementDecision::Remand {
                verdict_label: verdict,
                critique_lines: if findings.is_empty() {
                    vec!["Verifier rejected release without detailed findings.".to_string()]
                } else {
                    findings
                },
            },
            Err(crate::verifier::VerifierError::Unavailable { findings }) => {
                let mut lines = vec![CHECK_COULD_NOT_RUN.to_string()];
                lines.extend(findings);
                SettlementDecision::Remand {
                    verdict_label: "UNAVAILABLE".to_string(),
                    critique_lines: lines,
                }
            }
            Err(crate::verifier::VerifierError::TransportOrParse(msg)) => {
                SettlementDecision::Remand {
                    verdict_label: "UNAVAILABLE".to_string(),
                    critique_lines: vec![CHECK_COULD_NOT_RUN.to_string(), msg],
                }
            }
        };

        let fallback = SettlementFallback::from(&pending);
        match decision {
            SettlementDecision::Done {
                verdict_label,
                verdict_id,
                findings,
            } => {
                if let Err(err_msg) = self.try_settle_done(
                    &pending,
                    verdict_label,
                    verdict_id.as_deref(),
                    &findings,
                    &now,
                ) {
                    tracing::error!(
                        task_id = %pending.node_id,
                        error = %err_msg,
                        "Background settlement Done failed; reverting parent from settling to in_progress"
                    );
                    self.remand_from_settlement_fallback(&fallback, "SETTLEMENT_ERROR", &[err_msg]);
                }
            }
            SettlementDecision::Remand {
                verdict_label,
                critique_lines,
            } => {
                self.remand_from_settlement_fallback(&fallback, &verdict_label, &critique_lines);
            }
        }
    }

    pub(crate) fn handle_release_task(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        let status = args
            .get("status")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Missing required parameter: status. Must be one of: done, review, cancelled, partial, failed.",
                ),
                data: None,
            })?;

        let valid_statuses = ["done", "review", "cancelled", "partial", "failed"];
        if !valid_statuses.contains(&status) {
            let suggestion = match status {
                "complete" | "completed" | "merge_ready" | "merge-ready" => {
                    " Did you mean \"done\"?"
                }
                "cancel" => " Did you mean \"cancelled\"?",
                "fail" | "failure" => " Did you mean \"failed\"?",
                "blocked" => {
                    " \"blocked\" is a computed dependency state, not a task status. To express a blocker, add a depends_on edge to the prerequisite task."
                }
                _ => "",
            };
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Invalid status \"{status}\". Must be one of: done, review, cancelled, partial, failed.{suggestion}\n\
                     For non-terminal updates (intent, tags, assignee), use update_task instead."
                )),
                data: None,
            });
        }

        let summary = args
            .get("summary")
            .and_then(|v| v.as_str())
            .or_else(|| args.get("completion_evidence").and_then(|v| v.as_str()))
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Missing required parameter: summary (or completion_evidence). Describe what was done before releasing this task.\n\
                     Example: release_task(id=\"task-abc\", status=\"done\", summary=\"Implemented X with Y\", pr_url=\"https://...\")",
                ),
                data: None,
            })?;
        if summary.trim().is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "summary cannot be empty. Describe what was done before releasing this task.",
                ),
                data: None,
            });
        }

        let optional_str_param = |key: &str| -> Result<Option<&str>, McpError> {
            match args.get(key) {
                None | Some(JsonValue::Null) => Ok(None),
                Some(JsonValue::String(s)) => Ok(Some(s.as_str())),
                Some(other) => Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Invalid parameter: '{key}' must be a string; got {other}"
                    )),
                    data: None,
                }),
            }
        };

        let wait = match args.get("wait") {
            None | Some(JsonValue::Null) => false,
            Some(JsonValue::Bool(b)) => *b,
            Some(other) => {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Invalid parameter: 'wait' must be a boolean; got {other}"
                    )),
                    data: None,
                });
            }
        };

        let handback = optional_str_param("handback")?;
        let pr_url = optional_str_param("pr_url")?;
        let branch = optional_str_param("branch")?;
        let blocker = optional_str_param("blocker")?;
        let reason = optional_str_param("reason")?;
        let session_id_storage = crate::mcp_server::effective_session_id(args);
        let session_id_arg = match session_id_storage.as_deref() {
            Some(s) => Some(s),
            None => optional_str_param("session_id")?,
        };
        let issue_url = optional_str_param("issue_url")?;
        if args.get("follow_up_tasks").is_some() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "'follow_up_tasks' is no longer supported. The PKB no longer accepts follow-up task input.",
                ),
                data: None,
            });
        }
        let release_summary = optional_str_param("release_summary")?;

        let mut updates = HashMap::new();
        updates.insert(
            "status".to_string(),
            serde_json::Value::String(status.to_string()),
        );
        if let Some(url) = pr_url {
            updates.insert(
                "pr_url".to_string(),
                serde_json::Value::String(url.to_string()),
            );
        }
        if let Some(b) = branch {
            updates.insert(
                "branch".to_string(),
                serde_json::Value::String(b.to_string()),
            );
        }

        let final_session_id = session_id_arg
            .map(|s| s.to_string())
            .or_else(|| std::env::var("AOPS_SESSION_ID").ok());
        if let Some(ref sid) = final_session_id {
            updates.insert(
                "session_id".to_string(),
                serde_json::Value::String(sid.clone()),
            );
        }

        if let Some(url) = issue_url {
            updates.insert(
                "issue_url".to_string(),
                serde_json::Value::String(url.to_string()),
            );
        }

        if let Some(rs) = release_summary {
            updates.insert(
                "release_summary".to_string(),
                serde_json::Value::String(rs.to_string()),
            );
        }

        if let Some(r) = reason {
            if !r.trim().is_empty() {
                updates.insert(
                    "reason".to_string(),
                    serde_json::Value::String(r.trim().to_string()),
                );
            }
        }
        if let Some(b) = blocker {
            if !b.trim().is_empty() {
                updates.insert(
                    "blocker".to_string(),
                    serde_json::Value::String(b.trim().to_string()),
                );
            }
        }

        let max_len = crate::document_crud::max_frontmatter_scalar_len();
        for (key, value) in &updates {
            if key != "title" {
                crate::document_crud::validate_scalar_lengths(key, value, max_len)
                    .map_err(|e| Self::write_error_to_mcp("validate release fields", e))?;
            }
            crate::document_crud::validate_update_field(key, value).map_err(|e| {
                Self::write_error_to_mcp(
                    "validate release fields",
                    anyhow::Error::new(crate::document_crud::ValidationError(e)),
                )
            })?;
        }

        let verifier_url_opt = if status == "done" {
            crate::verifier::verifier_url()
        } else {
            None
        };

        let existing_id_opt = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);

        enum ReleaseTarget {
            Adhoc {
                draft: AdhocTaskDraft,
                artifacts: Vec<String>,
                ask: String,
                acceptance: String,
                standard_of_proof: String,
            },
            Existing {
                id: String,
                abs_path: PathBuf,
                label: String,
                node_id: String,
                node_type: String,
                task_project: Option<String>,
                task_role: Option<String>,
                recursive_close_descs: Vec<(String, PathBuf)>,
                existing_verdict_id: Option<String>,
                artifacts: Vec<String>,
                ask: String,
                acceptance: String,
                standard_of_proof: String,
            },
        }

        let target = match existing_id_opt {
            None => {
                if Self::FAILURE_HANDBACK_STATUSES.contains(&status)
                    && reason.is_none_or(|r| r.trim().is_empty())
                {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Releasing an ad-hoc task as \"{status}\" requires a non-empty reason. Describe why before releasing.\n\
                             Example: release_task(project=\"project-a\", status=\"{status}\", summary=\"...\", reason=\"...\")"
                        )),
                        data: None,
                    });
                }

                let draft = self.prepare_adhoc_task_draft(args)?;
                if status == "done" {
                    if let Some(ref draft_body) = draft.body {
                        let unticked = crate::graph::find_unticked_acceptance_items(draft_body);
                        if !unticked.is_empty() {
                            let items_list: Vec<String> = unticked
                                .iter()
                                .map(|item| format!("  - [ ] {item}"))
                                .collect();
                            return Err(McpError {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(format!(
                                    "Cannot release task \"{}\" as \"done\": {} unticked acceptance item(s) remain:\n{}\n\n\
                                     All acceptance items must be verified and checked (- [x]) before releasing as done.",
                                    draft.task_id,
                                    unticked.len(),
                                    items_list.join("\n")
                                )),
                                data: None,
                            });
                        }
                    }
                }
                let (ask, acceptance, standard_of_proof) = crate::verifier::extract_task_fields(
                    &draft.title,
                    draft.body.as_deref().unwrap_or(""),
                    None,
                );
                let artifacts = crate::verifier::collect_artifacts(pr_url, branch, issue_url, None);
                ReleaseTarget::Adhoc {
                    draft,
                    artifacts,
                    ask,
                    acceptance,
                    standard_of_proof,
                }
            }
            Some(ref id) => {
                let graph = self.graph.read();
                let node = graph.resolve(id).ok_or_else(|| McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!("Task not found: {id}")),
                    data: None,
                })?;

                let current_status = node.status.as_deref().unwrap_or("inbox");
                if current_status == "settling" {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Failed: task \"{id}\" is currently settling (release verification in flight) and cannot be released again until verification resolves."
                        )),
                        data: None,
                    });
                }
                if current_status == "done"
                    || current_status == "cancelled"
                    || current_status == "failed"
                {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Failed: cannot release completed task \"{id}\" (already \"{current_status}\").\n\
                             To update a completed task's fields, use update_task."
                        )),
                        data: None,
                    });
                }

                let recursive_close_descs: Vec<(String, PathBuf)> = if status == "done" {
                    let recursive = args
                        .get("recursive")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let mut open_descs: Vec<(String, PathBuf)> = graph
                        .open_descendants(&node.id)
                        .into_iter()
                        .filter_map(|desc_id| {
                            graph.get_node(&desc_id).and_then(|n| {
                                self.abs_path_for_node(n, Some(&graph))
                                    .ok()
                                    .map(|p| (desc_id, p))
                            })
                        })
                        .collect();
                    open_descs.sort_by(|a, b| a.0.cmp(&b.0));
                    if !open_descs.is_empty() && !recursive {
                        let ids: Vec<&str> = open_descs.iter().map(|(id, _)| id.as_str()).collect();
                        return Err(McpError {
                            code: ErrorCode::INVALID_PARAMS,
                            message: Cow::from(format!(
                                "Cannot release '{}' as '{}': {} open child task(s) still exist: {}. \
                                 Complete or cancel them first, or pass recursive=true to close all descendants.",
                                id, status, open_descs.len(), ids.join(", ")
                            )),
                            data: None,
                        });
                    }
                    if recursive {
                        open_descs
                    } else {
                        vec![]
                    }
                } else {
                    vec![]
                };

                if Self::FAILURE_HANDBACK_STATUSES.contains(&status) {
                    let has_reason = reason.is_some_and(|r| !r.trim().is_empty());
                    if !has_reason {
                        let field_hint = "reason";
                        return Err(McpError {
                            code: ErrorCode::INVALID_PARAMS,
                            message: Cow::from(format!(
                                "Releasing \"{id}\" as \"{status}\" requires a non-empty {field_hint}. Describe why before releasing.\n\
                                 Example: release_task(id=\"{id}\", status=\"{status}\", summary=\"...\", reason=\"...\")"
                            )),
                            data: None,
                        });
                    }
                }

                let abs_path = self.abs_path_for_node(node, Some(&graph))?;
                let label = node.label.clone();
                let node_id = node.id.clone();
                let node_type = node.node_type.as_deref().unwrap_or("task").to_string();
                let task_project = self.resolve_node_project_in_graph(&graph, &node_id);
                let task_role = node
                    .contact
                    .as_ref()
                    .and_then(|c| c.role.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                drop(graph);

                let doc = crate::pkb::parse_file_relative(&abs_path, &self.pkb_root)
                    .or_else(|| crate::pkb::parse_file(&abs_path));
                let disk_fm = doc.as_ref().and_then(|d| d.frontmatter.as_ref());
                let existing_verdict_id = disk_fm
                    .and_then(|fm| fm.get("verdict_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let artifacts =
                    crate::verifier::collect_artifacts(pr_url, branch, issue_url, disk_fm);

                if status == "done" {
                    if let Some(ref doc) = doc {
                        let unticked = crate::graph::find_unticked_acceptance_items(&doc.body);
                        if !unticked.is_empty() {
                            let items_list: Vec<String> = unticked
                                .iter()
                                .map(|item| format!("  - [ ] {item}"))
                                .collect();
                            return Err(McpError {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(format!(
                                    "Cannot release task \"{id}\" as \"done\": {} unticked acceptance item(s) remain:\n{}\n\n\
                                     All acceptance items must be verified and checked (- [x]) before releasing as done.",
                                    unticked.len(),
                                    items_list.join("\n")
                                )),
                                data: None,
                            });
                        }
                    }
                }

                let (doc_body, doc_fm) = if let Some(ref d) = doc {
                    (d.body.as_str(), d.frontmatter.as_ref())
                } else {
                    ("", None)
                };
                let (ask, acceptance, standard_of_proof) =
                    crate::verifier::extract_task_fields(&label, doc_body, doc_fm);

                ReleaseTarget::Existing {
                    id: id.clone(),
                    abs_path,
                    label,
                    node_id,
                    node_type,
                    task_project,
                    task_role,
                    recursive_close_descs,
                    existing_verdict_id,
                    artifacts,
                    ask,
                    acceptance,
                    standard_of_proof,
                }
            }
        };

        // Handbacks are natural-language Argdown, read by the judge as written;
        // there is no format gate.
        let validated_claims: Option<String> = if verifier_url_opt.is_some() {
            Some(
                handback
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(summary)
                    .to_string(),
            )
        } else {
            None
        };

        let mut created_id: Option<String> = None;
        let mut preverified_outcome: Option<VerifiedOutcome> = None;

        if let Some(verifier_url) = verifier_url_opt {
            let (task_id_for_req, ask, acceptance, sop, artifacts, existing_vid, display_id) =
                match &target {
                    ReleaseTarget::Adhoc {
                        draft,
                        artifacts,
                        ask,
                        acceptance,
                        standard_of_proof,
                    } => (
                        draft.task_id.clone(),
                        ask.clone(),
                        acceptance.clone(),
                        standard_of_proof.clone(),
                        artifacts.clone(),
                        None,
                        draft.task_id.clone(),
                    ),
                    ReleaseTarget::Existing {
                        id,
                        node_id,
                        artifacts,
                        ask,
                        acceptance,
                        standard_of_proof,
                        existing_verdict_id,
                        ..
                    } => (
                        node_id.clone(),
                        ask.clone(),
                        acceptance.clone(),
                        standard_of_proof.clone(),
                        artifacts.clone(),
                        existing_verdict_id.clone(),
                        id.clone(),
                    ),
                };

            let verifier_req = crate::verifier::VerifierRequest {
                task_id: task_id_for_req,
                ask,
                acceptance,
                standard_of_proof: sop,
                summary: summary.to_string(),
                artifacts: artifacts.clone(),
                claims: validated_claims.unwrap_or_else(|| summary.to_string()),
                provider_override: Some("headless_cli".to_string()),
            };

            if wait {
                if let ReleaseTarget::Existing { ref abs_path, .. } = target {
                    crate::document_crud::ensure_not_settling_on_disk(abs_path)
                        .map_err(|e| Self::write_error_to_mcp("release task", e))?;
                }
                if let Some(outcome) =
                    Self::run_release_verifier(
                        &verifier_url,
                        &verifier_req,
                        &display_id,
                        match &target {
                            ReleaseTarget::Existing { abs_path, .. } => Some(abs_path.as_path()),
                            ReleaseTarget::Adhoc { .. } => None,
                        },
                    )?
                {
                    if let Some(ref existing) = existing_vid {
                        if existing != &outcome.verdict_id {
                            return Err(McpError {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(format!(
                                    "Task \"{display_id}\" already has immutable verdict_id '{existing}' which conflicts with verifier verdict_id '{}'.",
                                    outcome.verdict_id
                                )),
                                data: None,
                            });
                        }
                    }
                    preverified_outcome = Some(outcome);
                }
            } else {
                let (
                    id_str,
                    abs_path,
                    label,
                    node_id,
                    node_type,
                    task_project,
                    task_role,
                    recursive_close_descs,
                    existing_verdict_id,
                ) = match target {
                    ReleaseTarget::Adhoc { draft, .. } => {
                        let nid = self.create_adhoc_task_from_draft_with_status(
                            args,
                            draft,
                            Some("in_progress"),
                        )?;
                        created_id = Some(nid.clone());
                        let graph = self.graph.read();
                        let node = graph.resolve(&nid).ok_or_else(|| McpError {
                            code: ErrorCode::INTERNAL_ERROR,
                            message: Cow::from(format!("Created ad-hoc task not found: {nid}")),
                            data: None,
                        })?;
                        let abs_path = self.abs_path_for_node(node, Some(&graph))?;
                        let label = node.label.clone();
                        let node_id = node.id.clone();
                        let node_type = node.node_type.as_deref().unwrap_or("task").to_string();
                        let task_project = self.resolve_node_project_in_graph(&graph, &node_id);
                        let task_role = node
                            .contact
                            .as_ref()
                            .and_then(|c| c.role.as_deref())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(String::from);
                        (
                            nid,
                            abs_path,
                            label,
                            node_id,
                            node_type,
                            task_project,
                            task_role,
                            Vec::new(),
                            None,
                        )
                    }
                    ReleaseTarget::Existing {
                        id,
                        abs_path,
                        label,
                        node_id,
                        node_type,
                        task_project,
                        task_role,
                        recursive_close_descs,
                        existing_verdict_id,
                        ..
                    } => (
                        id,
                        abs_path,
                        label,
                        node_id,
                        node_type,
                        task_project,
                        task_role,
                        recursive_close_descs,
                        existing_verdict_id,
                    ),
                };

                let mut settling_updates = updates;
                settling_updates.insert(
                    "status".to_string(),
                    serde_json::Value::String("settling".to_string()),
                );
                settling_updates.insert("handled_at".to_string(), serde_json::Value::Null);
                settling_updates.insert("handled_by".to_string(), serde_json::Value::Null);
                settling_updates.insert("reason".to_string(), serde_json::Value::Null);
                settling_updates.insert("blocker".to_string(), serde_json::Value::Null);

                let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
                let handback_block = build_release_evidence_block(
                    "settling", &now, summary, handback, pr_url, branch, blocker, reason,
                );

                crate::document_crud::with_path_lock(&abs_path, || -> Result<(), McpError> {
                    let disk_status = crate::document_crud::read_status_from_file(&abs_path)
                        .map_err(|e| Self::write_error_to_mcp("inspect task status", e))?;
                    if let Some(ref cur) = disk_status {
                        if cur == "settling" {
                            return Err(McpError {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(format!(
                                    "Failed: task \"{id_str}\" is currently settling (release verification in flight) and cannot be released again until verification resolves."
                                )),
                                data: None,
                            });
                        }
                        if matches!(cur.as_str(), "done" | "cancelled" | "failed") {
                            return Err(McpError {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(format!(
                                    "Failed: cannot release completed task \"{id_str}\" (already \"{cur}\").\n\
                                     To update a completed task's fields, use update_task."
                                )),
                                data: None,
                            });
                        }
                    }

                    crate::document_crud::update_document_with_verdict_allow_internal(
                        &abs_path,
                        settling_updates,
                        None,
                    )
                    .map_err(|e| Self::write_error_to_mcp("transition task to settling", e))?;

                    if let Err(append_err) = crate::document_crud::append_raw_block_unchecked(
                        &abs_path,
                        &handback_block,
                        "release_task_settling",
                    ) {
                        let rollback_status =
                            disk_status.unwrap_or_else(|| "in_progress".to_string());
                        let mut rollback_updates = HashMap::new();
                        rollback_updates.insert(
                            "status".to_string(),
                            serde_json::Value::String(rollback_status),
                        );
                        if let Err(rb_err) = crate::document_crud::update_document_from_settling(
                            &abs_path,
                            rollback_updates,
                            None,
                        ) {
                            tracing::error!(
                                task_id = %node_id,
                                error = %rb_err,
                                "Failed to roll back settling status after handback append failure"
                            );
                        }
                        return Err(Self::write_error_to_mcp(
                            "persist release handback",
                            append_err,
                        ));
                    }
                    Ok(())
                })?;

                let _ = self.refresh_doc_in_graph(&abs_path);

                let neighborhood = {
                    let graph = self.graph.read();
                    Self::build_mutation_neighborhood(&graph, &node_id, 0)
                };
                let new_modified = {
                    let graph = self.graph.read();
                    graph
                        .resolve(&id_str)
                        .and_then(|n| n.modified.clone())
                        .unwrap_or_else(|| chrono::Utc::now().to_rfc3339())
                };

                let pending = PendingSettlement {
                    verifier_url,
                    verifier_request: verifier_req,
                    fail_open: crate::verifier::fail_open_enabled(),
                    abs_path,
                    node_id: node_id.clone(),
                    task_project,
                    task_role,
                    release_actor: final_session_id.or_else(|| self.current_actor_opt()),
                    existing_verdict_id,
                    recursive_close_descs,
                    summary: summary.to_string(),
                    pr_url: pr_url.map(String::from),
                    branch: branch.map(String::from),
                    blocker: blocker.map(String::from),
                    reason: reason.map(String::from),
                };
                let fallback = SettlementFallback::from(&pending);

                let server_bg = self.clone();
                let server_fallback = self.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let join_res = PkbSearchServer::spawn_blocking_with_trace(move || {
                            server_bg.execute_background_settlement(pending);
                        })
                        .await;
                        if let Err(join_err) = join_res {
                            tracing::error!(
                                task_id = %fallback.node_id,
                                error = %join_err,
                                "Background settlement blocking task panicked or was cancelled; remanding task from settling"
                            );
                            let msg = format!("Background settlement worker failed: {join_err}");
                            let srv_remand = server_fallback.clone();
                            let fb_remand = fallback.clone();
                            let msg_clone = msg.clone();
                            let remand_res = PkbSearchServer::spawn_blocking_with_trace(move || {
                                srv_remand.remand_from_settlement_fallback(
                                    &fb_remand,
                                    "WORKER_FAILURE",
                                    &[msg_clone],
                                );
                            })
                            .await;
                            if remand_res.is_err() {
                                server_fallback.remand_from_settlement_fallback(
                                    &fallback,
                                    "WORKER_FAILURE",
                                    &[msg],
                                );
                            }
                        }
                    });
                } else {
                    let fb_spawn = fallback.clone();
                    let srv_fb_spawn = server_fallback.clone();
                    if let Err(spawn_err) = std::thread::Builder::new()
                        .name(format!("release-settle-{}", fallback.node_id))
                        .spawn(move || {
                            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                server_bg.execute_background_settlement(pending);
                            }));
                            if let Err(panic_payload) = res {
                                let panic_msg =
                                    if let Some(s) = panic_payload.downcast_ref::<&str>() {
                                        (*s).to_string()
                                    } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                                        s.clone()
                                    } else {
                                        "unknown panic".to_string()
                                    };
                                tracing::error!(
                                    task_id = %fb_spawn.node_id,
                                    panic = %panic_msg,
                                    "Background settlement thread panicked; remanding task from settling"
                                );
                                srv_fb_spawn.remand_from_settlement_fallback(
                                    &fb_spawn,
                                    "WORKER_PANIC",
                                    &[format!(
                                        "Background settlement worker panicked: {panic_msg}"
                                    )],
                                );
                            }
                        })
                    {
                        tracing::error!(
                            task_id = %fallback.node_id,
                            error = %spawn_err,
                            "Failed to spawn background settlement thread; remanding task from settling"
                        );
                        server_fallback.remand_from_settlement_fallback(
                            &fallback,
                            "SPAWN_FAILURE",
                            &[format!(
                                "Failed to spawn background release verification thread: {spawn_err}"
                            )],
                        );
                        return Err(McpError {
                            code: ErrorCode::INTERNAL_ERROR,
                            message: Cow::from(format!(
                                "Failed to start background release verification worker: {spawn_err}"
                            )),
                            data: None,
                        });
                    }
                }

                let response_text =
                    format!("Accepted {node_type}: {} → settling (`{}`)", label, id_str);
                let mut json = serde_json::json!({
                    "ok": true,
                    "id": id_str,
                    "type": node_type,
                    "title": label,
                    "status": "settling",
                    "accepted": true,
                    "http_status": 202,
                    "modified": new_modified,
                    "message": response_text,
                    "neighborhood": neighborhood,
                });
                if let Some(nid) = created_id {
                    json["created_id"] = serde_json::json!(nid);
                }
                Self::drop_null_neighborhood(&mut json);
                let text = serde_json::to_string(&json).unwrap_or_default();
                return Ok(Self::structured_result(text, json));
            }
        }

        let (
            id_str,
            abs_path,
            label,
            node_id,
            node_type,
            task_project,
            task_role,
            recursive_close_descs,
            artifacts,
        ) = match target {
            ReleaseTarget::Adhoc {
                draft, artifacts, ..
            } => {
                let nid = self.create_adhoc_task_from_draft(args, draft)?;
                created_id = Some(nid.clone());
                let graph = self.graph.read();
                let node = graph.resolve(&nid).ok_or_else(|| McpError {
                    code: ErrorCode::INTERNAL_ERROR,
                    message: Cow::from(format!("Created ad-hoc task not found: {nid}")),
                    data: None,
                })?;
                let abs_path = self.abs_path_for_node(node, Some(&graph))?;
                let label = node.label.clone();
                let node_id = node.id.clone();
                let node_type = node.node_type.as_deref().unwrap_or("task").to_string();
                let task_project = self.resolve_node_project_in_graph(&graph, &node_id);
                let task_role = node
                    .contact
                    .as_ref()
                    .and_then(|c| c.role.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                (
                    nid,
                    abs_path,
                    label,
                    node_id,
                    node_type,
                    task_project,
                    task_role,
                    Vec::new(),
                    artifacts,
                )
            }
            ReleaseTarget::Existing {
                id,
                abs_path,
                label,
                node_id,
                node_type,
                task_project,
                task_role,
                recursive_close_descs,
                artifacts,
                ..
            } => (
                id,
                abs_path,
                label,
                node_id,
                node_type,
                task_project,
                task_role,
                recursive_close_descs,
                artifacts,
            ),
        };
        let id = id_str.as_str();
        let release_verdict_id: Option<String> =
            preverified_outcome.as_ref().map(|o| o.verdict_id.clone());
        let preverified_amendments = preverified_outcome.as_ref();

        let t_total = std::time::Instant::now();
        let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        updates.insert(
            "released_at".to_string(),
            serde_json::Value::String(now.clone()),
        );
        updates.insert("handled_at".to_string(), serde_json::Value::Null);
        updates.insert("handled_by".to_string(), serde_json::Value::Null);
        if status == "done" {
            updates.insert("reason".to_string(), serde_json::Value::Null);
            updates.insert("blocker".to_string(), serde_json::Value::Null);
        }

        let mut evidence_block = build_release_evidence_block(
            status, &now, summary, handback, pr_url, branch, blocker, reason,
        );
        if let Some(outcome) = preverified_amendments {
            evidence_block.push_str(&crate::verifier::format_verdict_block(
                &now,
                outcome.verdict_label,
                &outcome.verdict_id,
                &outcome.findings,
            ));
        }

        let t = std::time::Instant::now();
        let newly_ready = self.commit_cascade_and_parent_with_rollback(
            &abs_path,
            &recursive_close_descs,
            status,
            false,
            || {
                crate::document_crud::update_document_with_verdict(
                    &abs_path,
                    updates,
                    release_verdict_id.as_deref(),
                )
                .map_err(|e| Self::write_error_to_mcp("update task", e))
            },
            || {
                crate::document_crud::append_raw_block_unchecked(
                    &abs_path,
                    &evidence_block,
                    "release_task",
                )
                .map(|_| ())
                .map_err(|e| Self::write_error_to_mcp("append release evidence", e))
            },
        )?;
        let elapsed_write = t.elapsed();
        tracing::debug!(target: "perf::release_task", phase = "write_and_refresh", elapsed_ms = elapsed_write.as_secs_f64() * 1000.0);

        let release_actor = final_session_id.or_else(|| self.current_actor_opt());
        self.emit_feed_event(crate::event_feed::NewEvent {
            event_type: "task.released".to_string(),
            project: task_project,
            role: task_role,
            actor: release_actor,
            task_id: Some(node_id.clone()),
            doc_id: None,
            verdict_id: release_verdict_id.clone(),
            artifacts,
            summary: format!("Released {node_id} -> {status}: {}", summary.trim()),
        });
        self.emit_task_ready_events(&newly_ready);

        tracing::debug!(target: "perf::release_task", phase = "TOTAL", elapsed_ms = t_total.elapsed().as_secs_f64() * 1000.0);

        let mut warnings = Vec::new();
        if (status == "cancelled" || status == "review" || status == "failed")
            && reason.is_none_or(|r| r.trim().is_empty())
        {
            warnings.push("WARNING: No reason provided. Future you will want to know why.");
        }

        let mut response_text = format!("Released {node_type}: {} → {} (`{}`)", label, status, id);
        for w in &warnings {
            response_text.push_str(&format!("\n{w}"));
        }

        let cascade_closed = recursive_close_descs.len();
        let neighborhood = {
            let graph = self.graph.read();
            Self::build_mutation_neighborhood(&graph, &node_id, cascade_closed)
        };

        let node_modified = {
            let graph = self.graph.read();
            graph.resolve(id).and_then(|n| n.modified.clone())
        };
        let new_modified = node_modified.unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
        let mut json = serde_json::json!({
            "ok": true,
            "id": id,
            "type": node_type,
            "title": label,
            "status": status,
            "modified": new_modified,
            "message": response_text,
            "neighborhood": neighborhood,
        });
        if let Some(nid) = created_id {
            json["created_id"] = serde_json::json!(nid);
        }
        if let Some(ref vid) = release_verdict_id {
            json["verdict_id"] = serde_json::json!(vid);
        }
        Self::drop_null_neighborhood(&mut json);
        let text = serde_json::to_string(&json).unwrap_or_default();
        Ok(Self::structured_result(text, json))
    }

    // =========================================================================
    // NEW TOOLS: Memory CRUD, decompose, dependency tree, children
    // =========================================================================

    pub(crate) fn handle_decompose_task(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let parent_id = args
            .get("parent_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: parent_id"),
                data: None,
            })?;

        let subtasks = args
            .get("subtasks")
            .and_then(|v| v.as_array())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: subtasks (array)"),
                data: None,
            })?;

        if subtasks.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("subtasks array cannot be empty"),
                data: None,
            });
        }

        let is_dashboard = super::is_dashboard_client(args);
        for subtask in subtasks {
            if let Some(body) = subtask.get("body").and_then(|v| v.as_str()) {
                self.reject_machine_paths(body, None)?;
            }
            if let Some(links_val) = subtask.get("links") {
                let mut links_clone = links_val.clone();
                super::process_tool_links(&mut links_clone, is_dashboard)?;
                crate::graph::validate_links_value(&links_clone).map_err(|e| McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(e),
                    data: None,
                })?;
            }
        }

        let (project_prefix, parent_project) = {
            let graph = self.graph.read();
            match graph.resolve(parent_id) {
                None => {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!("Parent task not found: {parent_id}")),
                        data: None,
                    });
                }
                Some(node) => {
                    if node.path.as_os_str().is_empty() {
                        return Err(Self::ghost_node_error(&node.id, Some(&graph)));
                    }
                    if node.task_id.is_none() {
                        return Err(McpError {
                            code: ErrorCode::INVALID_PARAMS,
                            message: Cow::from(format!(
                                "Parent ID must refer to a task node, but `{parent_id}` is not a task"
                            )),
                            data: None,
                        });
                    }
                    // Targets carry a task_id (from the `id` frontmatter) but are not
                    // structural parents — reject decomposing work under them.
                    if let Err(msg) = graph.reject_target_as_parent(parent_id) {
                        return Err(McpError {
                            code: ErrorCode::INVALID_PARAMS,
                            message: Cow::from(msg),
                            data: None,
                        });
                    }
                    let prefix = node.node_type.clone().unwrap_or_else(|| "task".to_string());
                    // Read parent's raw frontmatter `project` field so subtasks can inherit it.
                    // GraphNode.project is a computed ancestor label, not the frontmatter value.
                    let parent_project = crate::pkb::parse_file_relative(
                        &self.abs_path_for_node(node, Some(&graph))?,
                        &self.pkb_root,
                    )
                    .and_then(|doc| doc.frontmatter)
                    .and_then(|fm| fm.get("project").and_then(|v| v.as_str()).map(String::from))
                    .or_else(|| node.project.clone());
                    (prefix, parent_project)
                }
            }
        };

        // parent_project is Option<String>; subtasks inherit it when present, otherwise
        // project is graph-derived at read time (compute_project_field via ancestor chain).

        // First pass: assign IDs to all subtasks and build title map for cross-references
        let mut subtask_ids: Vec<String> = Vec::with_capacity(subtasks.len());
        let mut title_to_id: HashMap<String, String> = HashMap::new();
        let mut seen_ids: HashSet<String> = HashSet::new();
        for subtask in subtasks {
            let title = subtask
                .get("title")
                .and_then(|v| v.as_str())
                .ok_or_else(|| McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Each subtask must have a 'title'"),
                    data: None,
                })?;

            let title_lower = title.to_lowercase();
            if title_to_id.contains_key(&title_lower) {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Duplicate subtask title: '{}'. Sibling titles must be unique for cross-referencing.",
                        Self::brief_subject(title)
                    )),
                    data: None,
                });
            }

            let id = subtask
                .get("id")
                .and_then(|v| v.as_str())
                .map(crate::document_crud::sanitize_explicit_id)
                .unwrap_or_else(|| crate::graph::create_id(&project_prefix));

            if !seen_ids.insert(id.clone()) {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Duplicate subtask ID: '{}'. Subtask IDs must be unique within a batch.",
                        id
                    )),
                    data: None,
                });
            }

            subtask_ids.push(id.clone());
            title_to_id.insert(title_lower, id);
        }

        let mut unresolvable = Vec::new();
        {
            let graph = self.graph.read();
            for subtask in subtasks.iter() {
                if let Some(deps) = subtask.get("depends_on").and_then(|v| v.as_array()) {
                    for dep_val in deps {
                        if let Some(dep) = dep_val.as_str() {
                            if let Some(rest) = dep.strip_prefix('$') {
                                if let Ok(idx) = rest.parse::<usize>() {
                                    if idx == 0 || idx > subtask_ids.len() {
                                        unresolvable.push(dep.to_string());
                                    }
                                } else {
                                    unresolvable.push(dep.to_string());
                                }
                            } else if !title_to_id.contains_key(&dep.to_lowercase())
                                && graph.resolve(dep).is_none()
                            {
                                unresolvable.push(dep.to_string());
                            }
                        }
                    }
                }
            }
        }
        if !unresolvable.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: std::borrow::Cow::from(format!(
                    "Unresolvable sibling references in decompose_task: {:?}",
                    unresolvable
                )),
                data: None,
            });
        }

        let mut created: Vec<(String, String, PathBuf)> = Vec::new();
        let mut severity_warning = false;

        // Pre-resolve dependencies and check for hard dependency cycles across all subtasks
        let mut resolved_deps_per_subtask: Vec<Vec<String>> = Vec::with_capacity(subtasks.len());
        let mut proposed_edges: Vec<(String, String)> = Vec::new();

        for (i, subtask) in subtasks.iter().enumerate() {
            let mut depends_on: Vec<String> = subtask
                .get("depends_on")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();

            for dep in depends_on.iter_mut() {
                if dep.starts_with('$') {
                    if let Ok(idx) = dep[1..].parse::<usize>() {
                        if idx > 0 && idx <= subtask_ids.len() {
                            *dep = subtask_ids[idx - 1].clone();
                        }
                    }
                } else if let Some(sid) = title_to_id.get(&dep.to_lowercase()) {
                    *dep = sid.clone();
                }
            }

            proposed_edges.push((subtask_ids[i].clone(), parent_id.to_string()));
            for dep in &depends_on {
                proposed_edges.push((subtask_ids[i].clone(), dep.clone()));
            }

            resolved_deps_per_subtask.push(depends_on);
        }

        {
            let graph = self.graph.read();
            let edges_refs: Vec<(&str, &str)> = proposed_edges
                .iter()
                .map(|(f, t)| (f.as_str(), t.as_str()))
                .collect();
            if let Err(msg) = graph.would_create_hard_cycle_edges(&edges_refs) {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Circular dependency detected in decompose_task: {msg}"
                    )),
                    data: None,
                });
            }
        }

        // Second pass: create tasks with resolved dependencies
        for (i, subtask) in subtasks.iter().enumerate() {
            let title = subtask.get("title").and_then(|v| v.as_str()).unwrap(); // validated in first pass
            let depends_on = std::mem::take(&mut resolved_deps_per_subtask[i]);

            let fields = crate::document_crud::TaskFields {
                title: title.to_string(),
                id: Some(subtask_ids[i].clone()),
                slug: None,
                parent: Some(parent_id.to_string()),
                intent: subtask
                    .get("intent")
                    .or_else(|| subtask.get("priority"))
                    .and_then(|v| v.as_i64())
                    .map(|v| v as i32),
                tags: subtask
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
                depends_on,
                soft_depends_on: Vec::new(),
                assignee: subtask
                    .get("assignee")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                origin_agent: subtask
                    .get("origin_agent")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from),
                complexity: subtask
                    .get("complexity")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                body: subtask
                    .get("body")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                stakeholder: subtask
                    .get("stakeholder")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                waiting_since: subtask
                    .get("waiting_since")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                due: subtask
                    .get("due")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                effort: subtask
                    .get("effort")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                consequence: subtask
                    .get("consequence")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                dir: None,
                project: subtask
                    .get("project")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .or_else(|| parent_project.clone()),
                role: subtask
                    .get("role")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from),
                task_type: subtask
                    .get("type")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                status: subtask
                    .get("status")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                severity: {
                    let is_target = subtask.get("type").and_then(|v| v.as_str()) == Some("target");
                    let mut sev = subtask
                        .get("severity")
                        .and_then(|v| v.as_i64())
                        .map(|v| v as i32);
                    if !is_target && sev.unwrap_or(0) != 0 {
                        sev = Some(0);
                        severity_warning = true;
                    }
                    sev
                },
                goal_type: subtask
                    .get("goal_type")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                session_id: None,
                issue_url: None,
                release_summary: None,
                contributes_to: vec![],
                links: subtask
                    .get("links")
                    .cloned()
                    .map(|mut l| {
                        let _ = super::process_tool_links(&mut l, is_dashboard);
                        l.as_array().cloned().unwrap_or_default()
                    })
                    .unwrap_or_default(),
                worth: None,
                deadline_class: None,
                classification: subtask
                    .get("classification")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                filename: None,
            };

            let path = crate::document_crud::create_task(&self.pkb_root, fields).map_err(|e| {
                let code = if e
                    .downcast_ref::<crate::document_crud::ValidationError>()
                    .is_some()
                {
                    ErrorCode::INVALID_PARAMS
                } else {
                    ErrorCode::INTERNAL_ERROR
                };
                McpError {
                    code,
                    message: Cow::from(format!(
                        "Failed: subtask {e} for '{}'",
                        Self::brief_subject(title)
                    )),
                    data: None,
                }
            })?;

            let doc = crate::pkb::parse_file_relative(&path, &self.pkb_root);
            let id_str = doc.as_ref().map(|d| d.id()).unwrap_or_else(|| {
                crate::pkb::parse_file(&path)
                    .map(|d| d.id())
                    .unwrap_or_else(|| crate::pkb::fallback_id(&path))
            });
            let filename = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            created.push((id_str, filename, path));
        }

        let mut docs = Vec::new();
        let mut failed = false;
        for (_id_str, _filename, path) in &created {
            if let Some(doc) = crate::pkb::parse_file_relative(path, &self.pkb_root) {
                docs.push(doc);
            } else {
                tracing::warn!(
                    "Incremental parse failed for {:?}, doing full rebuild",
                    path
                );
                failed = true;
            }
        }

        let pre_ready = self.snapshot_ready_ids();
        let mut newly_ready = if !docs.is_empty() {
            self.batch_upsert_and_rebuild_diff(docs)
        } else {
            Vec::new()
        };

        if failed {
            self.rebuild_graph();
            newly_ready = self.newly_ready_since(&pre_ready);
        }

        for (id_str, _filename, _path) in &created {
            let (ev_project, ev_role, ev_title) = {
                let g = self.graph.read();
                let proj = self.resolve_node_project_in_graph(&g, id_str);
                let r = g
                    .get_node(id_str)
                    .and_then(|n| n.contact.as_ref())
                    .and_then(|c| c.role.clone());
                let title = g
                    .get_node(id_str)
                    .map(|n| n.label.clone())
                    .unwrap_or_else(|| id_str.clone());
                (proj, r, title)
            };
            self.emit_feed_event(crate::event_feed::NewEvent {
                event_type: "task.created".to_string(),
                project: ev_project,
                role: ev_role,
                actor: self.current_actor_opt(),
                task_id: Some(id_str.clone()),
                doc_id: None,
                verdict_id: None,
                artifacts: Vec::new(),
                summary: format!("Created subtask {id_str}: {ev_title}"),
            });
        }
        self.emit_task_ready_events(&newly_ready);

        let mut output = format!(
            "**Created {} subtasks under `{parent_id}`:**\n\n",
            created.len()
        );
        for (id_str, filename, _path) in &created {
            output.push_str(&format!("- `{id_str}` — `{filename}`\n"));
        }

        if severity_warning {
            output.push_str("\nWarning: severity ignored for one or more non-target nodes.\n");
        }

        let created_ids: Vec<String> = created.iter().map(|(id, _, _)| id.clone()).collect();
        let subtasks_payload: Vec<JsonValue> = created
            .iter()
            .map(|(id_str, filename, path)| {
                serde_json::json!({
                    "id": id_str,
                    "filename": filename,
                    "path": path.to_string_lossy(),
                })
            })
            .collect();
        let payload = serde_json::json!({
            "parent_id": parent_id,
            "subtasks": subtasks_payload,
            "created_ids": created_ids,
            "message": output,
        });
        Ok(Self::structured_result(output, payload))
    }
}
