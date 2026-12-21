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

fn collect_release_artifacts(
    arg_pr_url: Option<&str>,
    arg_branch: Option<&str>,
    arg_issue_url: Option<&str>,
    frontmatter: Option<&JsonValue>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |raw: Option<&str>| {
        if let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            if seen.insert(val.to_string()) {
                out.push(val.to_string());
            }
        }
    };

    push(arg_pr_url);
    push(arg_branch);
    push(arg_issue_url);
    if let Some(fm) = frontmatter {
        for key in ["pr_url", "branch", "issue_url"] {
            push(fm.get(key).and_then(|v| v.as_str()));
        }
    }
    out
}

fn build_release_evidence_block(
    status: &str,
    timestamp: &str,
    summary: &str,
    pr_url: Option<&str>,
    branch: Option<&str>,
    blocker: Option<&str>,
    reason: Option<&str>,
) -> String {
    let mut evidence_block = format!("\n\n## Release: {status}\n\n**{timestamp}**\n\n{}", summary.trim());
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

        let resolved_type = {
            let graph = self.graph.read();
            let node = graph.resolve(id).ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Task not found: {id}")),
                data: None,
            })?;
            node.node_type.clone()
        };

        match resolved_type.as_deref() {
            None | Some("task") => self.claim_task_in_place(id, args),
            Some(other) => Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Failed: claim_task only works on task nodes, got type '{other}' for '{id}'"
                )),
                data: None,
            }),
        }
    }

    /// Claim a regular `type: task` (or untyped) node IN PLACE: set
    /// `status: in_progress`, optionally record `assignee`/`session_id`, and
    /// return the task via get_task.
    pub(crate) fn claim_task_in_place(
        &self,
        id: &str,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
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

        let project = crate::document_crud::validate_project_slug(raw_project).map_err(|e| {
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

    pub(crate) fn preflight_check_cascade_descendants(
        descs: &[(String, PathBuf)],
    ) -> Result<(), McpError> {
        for (desc_id, desc_path) in descs {
            if let Err(e) = crate::document_crud::preflight_check_writable(desc_path) {
                if e.downcast_ref::<crate::document_crud::ValidationError>()
                    .is_some()
                {
                    return Err(Self::write_error_to_mcp(
                        &format!("recursively close child task '{desc_id}'"),
                        e,
                    ));
                }
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Failed: recursively close child task {e} for '{desc_id}'"
                    )),
                    data: None,
                });
            }
        }
        Ok(())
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

        let existing_id_opt = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);

        enum ReleaseTarget {
            Adhoc {
                draft: AdhocTaskDraft,
                artifacts: Vec<String>,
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
                artifacts: Vec<String>,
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
                let artifacts = collect_release_artifacts(pr_url, branch, issue_url, None);
                ReleaseTarget::Adhoc { draft, artifacts }
            }
            Some(ref id) => {
                let graph = self.graph.read();
                let node = graph.resolve(id).ok_or_else(|| McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!("Task not found: {id}")),
                    data: None,
                })?;

                let current_status = node.status.as_deref().unwrap_or("inbox");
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
                        return Err(McpError {
                            code: ErrorCode::INVALID_PARAMS,
                            message: Cow::from(format!(
                                "Releasing \"{id}\" as \"{status}\" requires a non-empty reason. Describe why before releasing.\n\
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

                let disk_status = crate::document_crud::preflight_check_writable(&abs_path)
                    .map_err(|e| Self::write_error_to_mcp("release task", e))?;
                if let Some(ref cur) = disk_status {
                    if matches!(
                        cur.to_ascii_lowercase().as_str(),
                        "done" | "cancelled" | "failed"
                    ) {
                        return Err(McpError {
                            code: ErrorCode::INVALID_PARAMS,
                            message: Cow::from(format!(
                                "Failed: cannot release completed task \"{id}\" (already \"{cur}\").\n\
                                 To update a completed task's fields, use update_task."
                            )),
                            data: None,
                        });
                    }
                }
                if status == "done" && !recursive_close_descs.is_empty() {
                    Self::preflight_check_cascade_descendants(&recursive_close_descs)?;
                }

                let doc = crate::pkb::parse_file_relative(&abs_path, &self.pkb_root)
                    .or_else(|| crate::pkb::parse_file(&abs_path));
                let disk_fm = doc.as_ref().and_then(|d| d.frontmatter.as_ref());
                let artifacts = collect_release_artifacts(pr_url, branch, issue_url, disk_fm);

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

                ReleaseTarget::Existing {
                    id: id.clone(),
                    abs_path,
                    label,
                    node_id,
                    node_type,
                    task_project,
                    task_role,
                    recursive_close_descs,
                    artifacts,
                }
            }
        };

        let mut created_id: Option<String> = None;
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
            ReleaseTarget::Adhoc { draft, artifacts } => {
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

        let evidence_block =
            build_release_evidence_block(status, &now, summary, pr_url, branch, blocker, reason);

        let t = std::time::Instant::now();
        let newly_ready = self.commit_cascade_and_parent_with_rollback(
            &abs_path,
            &recursive_close_descs,
            status,
            || {
                crate::document_crud::update_document(&abs_path, updates)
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
            verdict_id: None,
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
