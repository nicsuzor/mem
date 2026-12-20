use super::*;

#[test]
fn test_partial_status_release_and_list_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    write_test_polecat_yaml(root);

    let graph = GraphStore::build(&[], root);
    let store = VectorStore::new(3);
    let embedder = Embedder::new_dummy();
    let db_path = root.join("db");
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    // helper: pull the JSON object out of a handler result and read a field
    let id_from = |res: &CallToolResult| -> String {
        let text = res
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
            .collect::<String>();
        let val: serde_json::Value = serde_json::from_str(&text)
            .unwrap_or_else(|_| panic!("create_task should return JSON, got: {text}"));
        val.get("id").and_then(|v| v.as_str()).unwrap().to_string()
    };

    // 1. create the task that will be released `partial`
    let partial_id = id_from(
        &server
            .handle_create_task(&json!({
                "title": "Partial round-trip task",
                "slug": "partial-round-trip-task",
                "type": "task",
                "project": "proj-partial",
                "parent": "proj-partial",
                "allow_missing_parent": true,
            }))
            .unwrap(),
    );

    // 2. create a control task that stays open (must NOT leak into the filter)
    let control_id = id_from(
        &server
            .handle_create_task(&json!({
                "title": "Control open task",
                "slug": "control-open-task",
                "type": "task",
                "project": "proj-partial",
                "parent": "proj-partial",
                "allow_missing_parent": true,
            }))
            .unwrap(),
    );

    // 3. release the first task as `partial` — must be accepted, not rejected
    let released = server
            .handle_release_task(&json!({
                "id": partial_id,
                "status": "partial",
                "summary": "Shipped a clean scope-seam slice; remainder tracked in a live follow-up.",
                "reason": "Remainder scoped out for a follow-up task; not needed for this round-trip check.",
            }))
            .expect("release_task(status=\"partial\") must be accepted");
    let released_text = released
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        released_text.contains("partial"),
        "release response should confirm the partial transition: {released_text}"
    );

    // 4. list_tasks(status="partial") must contain the partial task …
    let listed = server
        .handle_list_tasks(&json!({"status": "partial", "format": "json"}))
        .unwrap();
    let ids = extract_task_ids(&listed);
    assert!(
        ids.contains(&partial_id),
        "partial task {partial_id} must appear in status=partial filter, got {ids:?}"
    );
    // … and NOT the still-open control — proving the filter is real, not match-all.
    assert!(
        !ids.contains(&control_id),
        "non-partial control {control_id} must NOT appear in status=partial filter \
             (guards against the old alias/match-everything behaviour), got {ids:?}"
    );
}

// ── create_task: project required ──

#[test]
fn test_create_task_severity_coercion() {
    let server = build_test_server();
    std::fs::create_dir_all("/tmp/test-pkb-project/targets").unwrap();
    std::fs::create_dir_all("/tmp/test-pkb-project/tasks").unwrap();
    // 1. Create a target task with severity
    let res_target = server
        .handle_create_task(&json!({
            "title": "target with sev",
            "slug": "target-with-sev",
            "type": "target",
            "severity": 3,
            "project": "proj-alpha"
        }))
        .unwrap();
    let target_text = res_target
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let target_val: serde_json::Value = serde_json::from_str(&target_text).unwrap();
    let target_id = target_val.get("id").unwrap().as_str().unwrap().to_string();

    let get_target = server.handle_get_task(&json!({"id": target_id})).unwrap();
    let get_target_text = get_target
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        get_target_text.contains("\"severity\": 3") || get_target_text.contains("\"severity\":3"),
        "Target node should retain severity. text: {}",
        get_target_text
    );

    // 2. Create a standard task with severity
    let res_task = server
        .handle_create_task(&json!({
            "title": "task with sev",
            "slug": "task-with-sev",
            "type": "task",
            "severity": 3,
            "project": "proj-alpha",
            "parent": "proj-alpha"
        }))
        .unwrap();

    let mut has_warning = false;
    let mut task_json_text = String::new();
    for c in &res_task.content {
        if let Some(t) = c.as_text() {
            if t.text.contains("severity ignored: not a target node") {
                has_warning = true;
            } else if t.text.trim().starts_with('{') {
                task_json_text = t.text.clone();
            }
        }
    }
    assert!(
        has_warning,
        "Standard task should return a warning about severity coercion"
    );

    let task_val: serde_json::Value = serde_json::from_str(&task_json_text).unwrap();
    let task_id = task_val.get("id").unwrap().as_str().unwrap().to_string();
    let get_task = server.handle_get_task(&json!({"id": task_id})).unwrap();
    let get_task_text = get_task
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        !get_task_text.contains("\"severity\": 3") && !get_task_text.contains("\"severity\":3"),
        "Standard task should coerce severity to 0 or null"
    );
}

#[test]
fn test_decompose_task_severity_coercion() {
    let server = build_test_server();
    std::fs::create_dir_all("/tmp/test-pkb-project/tasks").unwrap();

    // Create a real parent task so it has a project field and exists on disk
    let parent_res = server
        .handle_create_task(&json!({
            "title": "Parent Task for Decompose",
            "slug": "parent-task-for-decompose",
            "type": "task",
            "project": "proj-alpha",
            "parent": "proj-alpha"
        }))
        .unwrap();

    let mut parent_id = String::new();
    for c in &parent_res.content {
        if let Some(t) = c.as_text() {
            if t.text.trim().starts_with('{') {
                let parent_val: serde_json::Value = serde_json::from_str(&t.text).unwrap();
                parent_id = parent_val.get("id").unwrap().as_str().unwrap().to_string();
            }
        }
    }

    let subtasks = json!([
        {
            "title": "Subtask Target Sev",
            "type": "target",
            "severity": 3
        },
        {
            "title": "Subtask Sev",
            "type": "task",
            "severity": 3
        }
    ]);

    let res = server
        .handle_decompose_task(&json!({
            "parent_id": parent_id,
            "subtasks": subtasks
        }))
        .unwrap();

    let res_text = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        res_text.contains("severity ignored for one or more non-target nodes"),
        "Should have warning"
    );

    let graph = server.graph.read();

    let target_node = graph.resolve("Subtask Target Sev").unwrap();
    assert_eq!(target_node.severity, Some(3));

    let subtask_node = graph.resolve("Subtask Sev").unwrap();
    assert_eq!(subtask_node.severity, Some(0)); // Coerced to 0
}

#[test]
fn test_decompose_task_accepts_agent_intent() {
    // Agent-set subtask intent is accepted under Nic's standing delegation
    // (specs/pkb-rules.md §6.3).
    let server = build_test_server();
    std::fs::create_dir_all("/tmp/test-pkb-project/tasks").unwrap();

    let parent_res = server
        .handle_create_task(&json!({
            "title": "Parent Task for Decompose Intent",
            "slug": "parent-decompose-intent",
            "type": "task",
            "project": "proj-alpha",
            "parent": "proj-alpha"
        }))
        .unwrap();

    let mut parent_id = String::new();
    for c in &parent_res.content {
        if let Some(t) = c.as_text() {
            if t.text.trim().starts_with('{') {
                let parent_val: serde_json::Value = serde_json::from_str(&t.text).unwrap();
                parent_id = parent_val.get("id").unwrap().as_str().unwrap().to_string();
            }
        }
    }

    let subtasks = json!([
        { "title": "Subtask With Intent", "type": "task", "intent": 1 }
    ]);

    server
        .handle_decompose_task(&json!({
            "parent_id": parent_id,
            "subtasks": subtasks
        }))
        .expect("agent-supplied subtask intent via decompose_task should be accepted");

    let graph = server.graph.read();
    let node = graph
        .resolve("Subtask With Intent")
        .expect("subtask must have been created");
    assert_eq!(
        node.intent,
        Some(1),
        "subtask intent must have been written"
    );
}

// ── soft session-identity display on subtasks (D1, display-only) ──

#[test]
fn test_subtask_identity_visible_on_get_task_and_children() {
    let server = build_test_server();
    std::fs::create_dir_all("/tmp/test-pkb-project/tasks").unwrap();

    let parent_res = server
        .handle_create_task(&json!({
            "title": "Parent Epic for Identity Display",
            "slug": "parent-identity-display",
            "type": "task",
            "project": "proj-alpha",
            "parent": "proj-alpha"
        }))
        .unwrap();
    let mut parent_id = String::new();
    for c in &parent_res.content {
        if let Some(t) = c.as_text() {
            if t.text.trim().starts_with('{') {
                let v: serde_json::Value = serde_json::from_str(&t.text).unwrap();
                parent_id = v.get("id").unwrap().as_str().unwrap().to_string();
            }
        }
    }
    assert!(
        !parent_id.is_empty(),
        "parent task should have been created"
    );

    // Decompose into an executor subtask and a reviewer subtask, each
    // claimed by a distinct session/agent identity via `assignee`.
    let subtasks = json!([
        { "title": "Executor Subtask", "type": "task", "assignee": "session-executor-A" },
        { "title": "Reviewer Subtask", "type": "task", "assignee": "session-reviewer-B" }
    ]);
    server
        .handle_decompose_task(&json!({
            "parent_id": parent_id,
            "subtasks": subtasks
        }))
        .unwrap();

    // AC1: identity visible on get_task's child-task listing (decompose_task's
    // default node_type "task" lands in `children`, not the separate
    // node_type=="subtask" `subtasks` array).
    let get_res = server.handle_get_task(&json!({"id": parent_id})).unwrap();
    let get_text = get_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let get_val: serde_json::Value = serde_json::from_str(&get_text).unwrap();
    let subtask_list = get_val
        .get("children")
        .and_then(|s| s.as_array())
        .expect("children array should be present");
    assert_eq!(subtask_list.len(), 2);
    let assignees: Vec<Option<&str>> = subtask_list
        .iter()
        .map(|s| s.get("assignee").and_then(|a| a.as_str()))
        .collect();
    assert!(
        assignees.contains(&Some("session-executor-A")),
        "get_task children should surface executor identity, got: {get_text}"
    );
    assert!(
        assignees.contains(&Some("session-reviewer-B")),
        "get_task children should surface reviewer identity, got: {get_text}"
    );

    // AC1 (continued): identity also visible on get_task_children listing.
    let children_res = server
        .handle_get_task_children(&json!({"id": parent_id}))
        .unwrap();
    let children_text = children_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        children_text.contains("(@session-executor-A)"),
        "get_task_children should display executor identity, got: {children_text}"
    );
    assert!(
        children_text.contains("(@session-reviewer-B)"),
        "get_task_children should display reviewer identity, got: {children_text}"
    );

    // AC2: zero blocking behaviour — a review subtask claimed by the SAME
    // identity as the executor must still release cleanly (D1: display
    // only, never a hard gate on identity match).
    let reviewer_task_id = subtask_list
        .iter()
        .find(|s| s.get("title").and_then(|t| t.as_str()) == Some("Reviewer Subtask"))
        .and_then(|s| s.get("id"))
        .and_then(|i| i.as_str())
        .unwrap()
        .to_string();

    // Re-claim the reviewer subtask under the *same* identity that owns
    // the executor subtask, simulating a reviewer==executor collision.
    server
        .handle_update_task(&json!({
            "id": reviewer_task_id,
            "updates": { "assignee": "session-executor-A" }
        }))
        .unwrap();

    let release_res = server.handle_release_task(&json!({
        "id": reviewer_task_id,
        "status": "done",
        "summary": "same-identity release should not be blocked (D1)"
    }));
    assert!(
        release_res.is_ok(),
        "same-identity review subtask must still release cleanly under D1: {release_res:?}"
    );
    let release_res = release_res.unwrap();
    assert!(
        !release_res.is_error.unwrap_or(false),
        "release_task should not return an error result for same-identity release"
    );
}

#[test]
fn test_create_task_allows_missing_project() {
    let server = build_test_server();
    let result = server
        .handle_create_task(&json!({
            "title": "no project",
            "slug": "no-project",
            "parent": "proj-alpha"
        }))
        .expect("missing project should be allowed when parent resolves project");
    assert!(!result.is_error.unwrap_or(false));
}

#[test]
fn test_create_task_allows_blank_project() {
    let server = build_test_server();
    let result = server
        .handle_create_task(&json!({
            "title": "blank project",
            "slug": "blank-project",
            "parent": "proj-alpha",
            "project": "   "
        }))
        .expect("blank project should be allowed when parent resolves project");
    assert!(!result.is_error.unwrap_or(false));
}

#[test]
fn test_create_task_schema_does_not_require_project() {
    let tools = PkbSearchServer::get_all_tools();
    let create = tools
        .iter()
        .find(|t| t.name.as_ref() == "create_task")
        .expect("create_task tool should exist");
    let schema = serde_json::to_string(&create.input_schema).unwrap();
    assert!(
        schema.contains("\"project\""),
        "create_task schema should include project field"
    );
    assert!(
        !schema.contains("\"required\":[\"title\",\"project\"]")
            && !schema.contains("\"required\": [\"title\", \"project\"]"),
        "create_task should not mark project required, got: {schema}"
    );
}

// ── update_task: parent cycle rejection ──

#[test]
fn test_update_task_rejects_self_parent() {
    let server = build_test_server();
    let err = server
        .handle_update_task(&json!({
            "id": "task-a1",
            "parent": "task-a1"
        }))
        .expect_err("self-parent should be rejected");
    let msg = format!("{}", err.message);
    assert!(
        msg.to_lowercase().contains("cycle") || msg.to_lowercase().contains("own parent"),
        "error should mention cycle/own-parent, got: {msg}"
    );
}

// ── update_task: agent-set intent under Nic's standing delegation (specs/pkb-rules.md §6.3) ──

#[test]
fn test_update_task_accepts_agent_intent_nested() {
    let server = build_test_server();
    std::fs::create_dir_all("/tmp/test-pkb-project/tasks").unwrap();
    server
        .handle_create_task(&json!({
            "title": "Update Intent Nested Task",
            "slug": "update-intent-nested",
            "type": "task",
            "project": "proj-alpha",
            "parent": "proj-alpha",
        }))
        .expect("create_task failed");

    server
        .handle_update_task(&json!({
            "id": "Update Intent Nested Task",
            "updates": { "intent": 1 }
        }))
        .expect("agent-supplied intent via update_task should be accepted");

    let graph = server.graph.read();
    let node = graph.resolve("Update Intent Nested Task").unwrap();
    assert_eq!(
        node.intent,
        Some(1),
        "intent must have been written to the graph"
    );
}

#[test]
fn test_update_task_accepts_agent_intent_flat() {
    let server = build_test_server();
    std::fs::create_dir_all("/tmp/test-pkb-project/tasks").unwrap();
    server
        .handle_create_task(&json!({
            "title": "Update Intent Flat Task",
            "slug": "update-intent-flat",
            "type": "task",
            "project": "proj-alpha",
            "parent": "proj-alpha",
        }))
        .expect("create_task failed");

    server
        .handle_update_task(&json!({
            "id": "Update Intent Flat Task",
            "intent": 0
        }))
        .expect("agent-supplied intent via update_task (flat form) should be accepted");

    let graph = server.graph.read();
    let node = graph.resolve("Update Intent Flat Task").unwrap();
    assert_eq!(
        node.intent,
        Some(0),
        "intent must have been written to the graph"
    );
}

#[test]
fn test_update_task_rejects_descendant_parent() {
    // proj-alpha is parent of task-a1. Setting proj-alpha's parent to
    // task-a1 would create a cycle proj-alpha → task-a1 → proj-alpha.
    let server = build_test_server();
    let err = server
        .handle_update_task(&json!({
            "id": "proj-alpha",
            "parent": "task-a1"
        }))
        .expect_err("descendant parent should be rejected");
    let msg = format!("{}", err.message);
    assert!(
        msg.to_lowercase().contains("cycle") || msg.to_lowercase().contains("circular"),
        "error should mention cycle/circular, got: {msg}"
    );
}

// ── Bug 2: unparent removes parent, never writes junk ──

/// Build a server backed by a real temp directory with the given
/// `<relative-path>, <full-file-contents>` task files on disk, so
/// handle_update_task can actually read and rewrite them.
pub(crate) fn build_disk_backed_server(
    files: &[(&str, &str)],
) -> (tempfile::TempDir, PkbSearchServer) {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    write_test_polecat_yaml(&root);
    for (rel, contents) in files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
    }
    let docs: Vec<PkbDocument> = crate::pkb::scan_directory(&root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, &root))
        .collect();
    let graph = GraphStore::build(&docs, &root);
    let store = VectorStore::new(3);
    let embedder = Embedder::new_dummy();
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.clone(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    );
    (tmp, server)
}

#[test]
fn test_update_task_unparent_top_level_removes_parent_no_junk() {
    let (tmp, server) = build_disk_backed_server(&[
            ("tasks/task-child.md", "---\nid: task-child\ntitle: Child\ntype: task\nstatus: ready\nparent: task-parent\n---\n\n# Child\n"),
            ("tasks/task-parent.md", "---\nid: task-parent\ntitle: Parent\ntype: task\nstatus: ready\n---\n\n# Parent\n"),
        ]);

    // Top-level form: was previously rejected with "No fields to update".
    server
        .handle_update_task(&json!({"id": "task-child", "unparent": true}))
        .expect("unparent=true should succeed");

    let content = std::fs::read_to_string(tmp.path().join("tasks/task-child.md")).unwrap();
    assert!(
        !content.contains("parent:"),
        "parent key must be gone, got:\n{content}"
    );
    assert!(
        !content.contains("unparent"),
        "unparent must never be persisted, got:\n{content}"
    );
    // Round-trip: the rest of the frontmatter survives.
    assert!(
        content.contains("id: task-child"),
        "id preserved:\n{content}"
    );
    assert!(
        content.contains("title: Child"),
        "title preserved:\n{content}"
    );
    assert!(content.contains("type: task"), "type preserved:\n{content}");
}

#[test]
fn test_update_task_unparent_nested_form_removes_parent_no_junk() {
    let (tmp, server) = build_disk_backed_server(&[
            ("tasks/task-child.md", "---\nid: task-child\ntitle: Child\ntype: task\nstatus: ready\nparent: task-parent\n---\n\n# Child\n"),
            ("tasks/task-parent.md", "---\nid: task-parent\ntitle: Parent\ntype: task\nstatus: ready\n---\n\n# Parent\n"),
        ]);

    // Nested form: previously wrote a literal `unparent: true` frontmatter
    // key and left `parent` in place.
    server
        .handle_update_task(&json!({"id": "task-child", "updates": {"unparent": true}}))
        .expect("nested unparent should succeed");

    let content = std::fs::read_to_string(tmp.path().join("tasks/task-child.md")).unwrap();
    assert!(
        !content.contains("parent:"),
        "parent key must be gone, got:\n{content}"
    );
    assert!(
        !content.contains("unparent"),
        "unparent must never be persisted, got:\n{content}"
    );
    assert!(
        content.contains("id: task-child"),
        "id preserved:\n{content}"
    );
}

#[test]
fn test_update_task_bare_parent_null_still_requires_unparent_flag() {
    let (_tmp, server) = build_disk_backed_server(&[
            ("tasks/task-child.md", "---\nid: task-child\ntitle: Child\ntype: task\nstatus: ready\nparent: task-parent\n---\n\n# Child\n"),
            ("tasks/task-parent.md", "---\nid: task-parent\ntitle: Parent\ntype: task\nstatus: ready\n---\n\n# Parent\n"),
        ]);

    // Setting parent:null WITHOUT the unparent flag must still be rejected
    // (guards against accidental parent clearing).
    let err = server
        .handle_update_task(&json!({"id": "task-child", "updates": {"parent": null}}))
        .expect_err("bare parent:null should require explicit unparent");
    let msg = format!("{}", err.message);
    assert!(
        msg.to_lowercase().contains("unparent"),
        "error should direct caller to pass unparent=true, got: {msg}"
    );
}

// ── task_search: schema advertises include_done ──

// ── Closed-parent validation ──────────────────────────────

#[test]
fn test_create_task_rejects_closed_parent() {
    // The test graph has task-a3 with status=done.
    // Creating a child under a done parent should be rejected.
    let server = build_test_server();
    let err = server
        .handle_create_task(&json!({
            "title": "child of done parent",
            "slug": "child-of-done-parent",
            "project": "test",
            "parent": "task-a3"
        }))
        .expect_err("should reject create under done parent");
    let msg = err.message.to_string();
    assert!(
        msg.to_lowercase().contains("closed") || msg.contains("done"),
        "error should mention closed/done status; got: {msg}"
    );
    assert!(
        matches!(err.code, ErrorCode::INVALID_PARAMS),
        "should be INVALID_PARAMS, got: {:?}",
        err.code
    );
}

#[test]
fn test_create_task_allows_force_override_for_closed_parent() {
    // With force=true, creating under a done parent should not be rejected by
    // the graph validation. It will still fail on disk I/O (test server has
    // no real pkb_root), but must NOT fail on the closed-parent check.
    let server = build_test_server();
    let result = server.handle_create_task(&json!({
        "title": "child of done parent with force",
        "slug": "child-of-done-parent-force",
        "project": "test",
        "parent": "task-a3",
        "force": true
    }));
    // The test server's pkb_root (/tmp/test-pkb-project) likely does not have
    // real dirs, so we expect an error — but it must be a disk/IO error, NOT
    // the closed-parent error.
    match result {
        Ok(_) => { /* if disk happens to succeed, that's fine */ }
        Err(e) => {
            let msg = e.message.to_string();
            assert!(
                !msg.to_lowercase().contains("closed"),
                "force=true should bypass the closed-parent check; got: {msg}"
            );
        }
    }
}

// ── Open-children validation ──────────────────────────────

/// Regression test:
///
/// Scenario: oldParent has exactly one open child. Agent reparents the child
/// to newParent. The close-gate must immediately reflect the reparent so that
/// `complete_task(oldParent)` succeeds without waiting for the Tier-2 rebuild.
///
/// Before the fix, `upsert_node_in_place` updated the child's `parent` field
/// but left `oldParent.children` stale; `open_descendants(oldParent)` still
/// found the child, causing `complete_task` to reject with "open children".
#[test]
fn test_reparent_only_child_then_complete_old_parent_succeeds() {
    let (tmp, server) = build_disk_backed_server(&[
            (
                "tasks/old-parent.md",
                "---\nid: old-parent\ntitle: Old Parent\ntype: task\nstatus: ready\n---\n\n# Old Parent\n",
            ),
            (
                "tasks/new-parent.md",
                "---\nid: new-parent\ntitle: New Parent\ntype: task\nstatus: ready\n---\n\n# New Parent\n",
            ),
            (
                "tasks/only-child.md",
                "---\nid: only-child\ntitle: Only Child\ntype: task\nstatus: ready\nparent: old-parent\n---\n\n# Only Child\n",
            ),
        ]);

    // Step 1: reparent the only child to new-parent.
    server
        .handle_update_task(&json!({
            "id": "only-child",
            "parent": "new-parent",
            "allow_missing_parent": false
        }))
        .expect("reparent should succeed");

    // Step 2: disk must reflect the new parent.
    let child_content = std::fs::read_to_string(tmp.path().join("tasks/only-child.md")).unwrap();
    assert!(
        child_content.contains("parent: new-parent"),
        "child's frontmatter must have new-parent on disk; got:\n{child_content}"
    );
    assert!(
        !child_content.contains("parent: old-parent"),
        "child must no longer reference old-parent on disk; got:\n{child_content}"
    );
    // modified must be bumped on every update.
    assert!(
        child_content.contains("modified:"),
        "modified timestamp must be present; got:\n{child_content}"
    );

    // Step 3: old-parent now has zero open children — complete_task must succeed.
    server
        .handle_complete_task(&json!({
            "id": "old-parent",
            "completion_evidence": "all children reparented"
        }))
        .expect("complete_task(old-parent) must succeed after its only child was reparented out");
}

#[test]
fn test_template_child_does_not_block_parent_completion() {
    let (_tmp, server) = build_disk_backed_server(&[
            (
                "tasks/parent-task.md",
                "---\nid: parent-task\ntitle: Parent Task\ntype: task\nstatus: ready\n---\n\n# Parent Task\n",
            ),
            (
                "tasks/child-template.md",
                "---\nid: child-template\ntitle: Child Template\ntype: template\nstatus: ready\nparent: parent-task\n---\n\n# Child Template\n",
            ),
        ]);

    // Completing parent-task must succeed despite child-template being open,
    // because templates are perpetual definitions excluded from open_descendants.
    server
        .handle_complete_task(&json!({
            "id": "parent-task",
            "completion_evidence": "work is finished; template child is a perpetual definition"
        }))
        .expect("complete_task(parent-task) must succeed with a template child");
}

// ── Mutation neighborhood (specs/mutation-neighborhood.md) ────────────────

#[test]
fn test_mutation_neighborhood_shape() {
    // Graph:
    //   epic-x ── children: task-c (done, the closed task),
    //             s1/s2/s3/s4 (open), s-arch (archived), s-done (done)
    //   task-c blocks task-d (active, only dep is task-c → now unblocked)
    //          and task-e (active, also depends on s1 which is open → still blocked)
    let docs = vec![
        make_doc("e.md", "Epic X", "epic", "active", "epic-x", None, &[]),
        make_doc(
            "c.md",
            "Closed task",
            "task",
            "done",
            "task-c",
            Some("epic-x"),
            &[],
        ),
        make_doc(
            "s1.md",
            "Sibling 1",
            "task",
            "active",
            "task-s1",
            Some("epic-x"),
            &[],
        ),
        make_doc(
            "s2.md",
            "Sibling 2",
            "task",
            "active",
            "task-s2",
            Some("epic-x"),
            &[],
        ),
        make_doc(
            "s3.md",
            "Sibling 3",
            "task",
            "active",
            "task-s3",
            Some("epic-x"),
            &[],
        ),
        make_doc(
            "s4.md",
            "Sibling 4",
            "task",
            "active",
            "task-s4",
            Some("epic-x"),
            &[],
        ),
        make_doc(
            "sa.md",
            "Archived sib",
            "task",
            "archived",
            "task-sa",
            Some("epic-x"),
            &[],
        ),
        make_doc(
            "sd.md",
            "Done sib",
            "task",
            "done",
            "task-sd",
            Some("epic-x"),
            &[],
        ),
        make_doc(
            "d.md",
            "Dependent D",
            "task",
            "active",
            "task-d",
            None,
            &["task-c"],
        ),
        make_doc(
            "ee.md",
            "Dependent E",
            "task",
            "active",
            "task-e",
            None,
            &["task-c", "task-s1"],
        ),
        // A bare leaf with no parent and no dependents.
        make_doc(
            "lone.md",
            "Lone leaf",
            "task",
            "done",
            "task-lone",
            None,
            &[],
        ),
    ];
    let graph = GraphStore::build(&docs, Path::new("/tmp/test-pkb-nbhd"));

    let n = PkbSearchServer::build_mutation_neighborhood(&graph, "task-c", 0);

    // parent present with sibling counts; archived + done excluded from open.
    let parent = &n["parent"];
    assert_eq!(parent["id"], "epic-x");
    assert_eq!(
        parent["siblings_open"], 4,
        "s1..s4 are the only open siblings (archived/done excluded): {n}"
    );
    // siblings_sample capped at 3.
    assert_eq!(
        parent["siblings_sample"].as_array().unwrap().len(),
        3,
        "siblings_sample must cap at 3: {n}"
    );

    // unblocked: task-d cleared (only dep was task-c), task-e still blocked by task-s1.
    let unblocked: Vec<&str> = n["unblocked"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap())
        .collect();
    assert!(
        unblocked.contains(&"task-d"),
        "task-d must be unblocked: {n}"
    );
    assert!(
        !unblocked.contains(&"task-e"),
        "task-e is still blocked by open task-s1 and must NOT appear: {n}"
    );

    // task-c has no open children and no cascade → children omitted.
    assert!(
        n.get("children").is_none(),
        "children must be omitted for a clean close: {n}"
    );

    // Omit-when-empty: a lone leaf returns null.
    let empty = PkbSearchServer::build_mutation_neighborhood(&graph, "task-lone", 0);
    assert!(
        empty.is_null(),
        "lone leaf must yield null neighborhood: {empty}"
    );
}

#[test]
fn test_mutation_neighborhood_cascade_count() {
    // A recursive close reports closed_by_cascade and omits parent when none.
    let docs = vec![make_doc(
        "p.md",
        "Parent task",
        "task",
        "done",
        "task-p",
        None,
        &[],
    )];
    let graph = GraphStore::build(&docs, Path::new("/tmp/test-pkb-nbhd2"));
    let n = PkbSearchServer::build_mutation_neighborhood(&graph, "task-p", 3);
    assert_eq!(
        n["children"]["closed_by_cascade"], 3,
        "cascade count surfaced: {n}"
    );
    assert!(n.get("parent").is_none(), "no parent → parent omitted: {n}");
}

#[test]
fn test_complete_task_returns_neighborhood_end_to_end() {
    // Full write path: epic-z parents z1 + z2; z2 depends on z1.
    // Completing z1 should return a JSON envelope whose neighborhood names
    // the parent and reports z2 as newly unblocked.
    let (tmp, server) = build_disk_backed_server(&[
            ("e.md", "---\nid: epic-z\ntitle: Epic Z\ntype: epic\nstatus: active\n---\n\n# Epic Z\n"),
            ("z1.md", "---\nid: task-z1\ntitle: Task Z1\ntype: task\nstatus: ready\nparent: epic-z\n---\n\n# Z1\n"),
            ("z2.md", "---\nid: task-z2\ntitle: Task Z2\ntype: task\nstatus: ready\nparent: epic-z\ndepends_on: [task-z1]\n---\n\n# Z2\n"),
        ]);

    let res = server
        .handle_complete_task(&json!({
            "id": "task-z1",
            "completion_evidence": "Implemented Z1 in the test fixture.",
        }))
        .expect("complete_task should succeed for a leaf task");
    let text = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let v: serde_json::Value = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("response must be JSON: {e}\n{text}"));

    assert_eq!(v["ok"], true, "envelope ok flag: {v}");
    assert_eq!(v["status"], "done", "status: {v}");
    assert_eq!(
        v["neighborhood"]["parent"]["id"], "epic-z",
        "parent surfaced: {v}"
    );
    let unblocked: Vec<&str> = v["neighborhood"]["unblocked"]
        .as_array()
        .map(|a| a.iter().filter_map(|o| o["id"].as_str()).collect())
        .unwrap_or_default();
    assert!(
        unblocked.contains(&"task-z2"),
        "z2 should be unblocked once z1 closes: {v}"
    );
    drop(tmp);
}

#[test]
fn test_complete_task_rejects_with_open_children() {
    // proj-alpha has children: task-a1 (active), task-a2 (active), task-a3 (done).
    // Completing proj-alpha without recursive=true should fail.
    let server = build_test_server();
    let err = server
        .handle_complete_task(&json!({
            "id": "proj-alpha",
            "completion_evidence": "done"
        }))
        .expect_err("should reject complete when open children exist");
    let msg = err.message.to_string();
    assert!(
        msg.to_lowercase().contains("open child") || msg.to_lowercase().contains("children"),
        "error should mention open children; got: {msg}"
    );
    assert!(
        matches!(err.code, ErrorCode::INVALID_PARAMS),
        "should be INVALID_PARAMS, got: {:?}",
        err.code
    );
}

// ── release_task failure-reason-mandatory gate
//  specs/enforcement/evidence-contract.md. Releasing to
// a handback status (blocked/cancelled/review/partial) requires a
// non-empty `reason` (or `blocker`, for `blocked`).

#[test]
fn test_release_task_cancelled_review_partial_without_reason_are_rejected() {
    for status in ["cancelled", "review", "partial"] {
        let (_tmp, server) = build_disk_backed_server(&[(
                "tasks/task-new.md",
                "---\nid: task-new\ntitle: New task\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# New task\n",
            )]);
        let err = server
            .handle_release_task(&json!({
                "id": "task-new",
                "status": status,
                "summary": format!("Releasing as {status} with no reason given."),
            }))
            .expect_err(&format!("{status} with no reason must be rejected"));
        assert!(
            matches!(err.code, ErrorCode::INVALID_PARAMS),
            "status={status}: should be INVALID_PARAMS, got: {:?}",
            err.code
        );
        assert!(
            err.message.to_lowercase().contains("reason"),
            "status={status}: error should mention reason requirement; got: {}",
            err.message
        );

        // ... and accepted once a reason is given.
        let (_tmp2, server2) = build_disk_backed_server(&[(
                "tasks/task-new.md",
                "---\nid: task-new\ntitle: New task\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# New task\n",
            )]);
        let res = server2
            .handle_release_task(&json!({
                "id": "task-new",
                "status": status,
                "summary": format!("Releasing as {status} with a reason."),
                "reason": "declared explicitly for this test",
            }))
            .unwrap_or_else(|e| panic!("{status} with a reason must be accepted: {e:?}"));
        assert!(
            !res.is_error.unwrap_or(false),
            "status={status}: should not error: {res:?}"
        );
    }
}

#[test]
fn test_release_task_success_status_unaffected_by_reason_gate() {
    // done is not a handback status — no reason/blocker
    // is required, only `summary` (unchanged behavior).
    let status = "done";
    let (_tmp, server) = build_disk_backed_server(&[(
            "tasks/task-new.md",
            "---\nid: task-new\ntitle: New task\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# New task\n",
        )]);
    let res = server
        .handle_release_task(&json!({
            "id": "task-new",
            "status": status,
            "summary": "Shipped cleanly.",
        }))
        .unwrap_or_else(|e| panic!("status={status} success path must be unaffected: {e:?}"));
    assert!(
        !res.is_error.unwrap_or(false),
        "status={status}: should not error: {res:?}"
    );
}

#[test]
fn test_release_task_refused_when_acceptance_items_unticked_and_allowed_when_ticked() {
    let (tmp, server) = build_disk_backed_server(&[(
            "tasks/task-ac-gate.md",
            "---\nid: task-ac-gate\ntitle: Gate AC Task\ntype: task\nstatus: in_progress\ncreated: 2026-10-12T00:00:00+00:00\n---\n\n## Goal\nImplement feature\n\n## Acceptance\n- [ ] A test shows release to done refused for a task with an unticked acceptance item and allowed once all are ticked; command and output recorded.\n- [ ] The release refusal names the unticked items; output quoted.\n\n## Instructions\n1. Run tests\n",
        )]);

    // 1. Release to done must be refused while items are unticked
    let err = server
        .handle_release_task(&json!({
            "id": "task-ac-gate",
            "status": "done",
            "summary": "Premature done release attempt",
        }))
        .expect_err("release_task(status=done) must be refused when acceptance items are unticked");

    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    let err_msg = err.message.to_string();
    assert!(
        err_msg.contains("Cannot release task \"task-ac-gate\" as \"done\""),
        "Error message should mention inability to release as done: {err_msg}"
    );
    assert!(
            err_msg.contains("A test shows release to done refused for a task with an unticked acceptance item and allowed once all are ticked; command and output recorded."),
            "Error message should name the first unticked item: {err_msg}"
        );
    assert!(
        err_msg.contains("The release refusal names the unticked items; output quoted."),
        "Error message should name the second unticked item: {err_msg}"
    );

    // 2. Updating checkboxes to ticked (- [x]) allows release to done
    let task_file = tmp.path().join("tasks/task-ac-gate.md");
    let ticked_content = "---\nid: task-ac-gate\ntitle: Gate AC Task\ntype: task\nstatus: in_progress\ncreated: 2026-10-12T00:00:00+00:00\n---\n\n## Goal\nImplement feature\n\n## Acceptance\n- [x] A test shows release to done refused for a task with an unticked acceptance item and allowed once all are ticked; command and output recorded.\n- [x] The release refusal names the unticked items; output quoted.\n\n## Instructions\n1. Run tests\n";
    std::fs::write(&task_file, ticked_content).unwrap();

    let res = server
        .handle_release_task(&json!({
            "id": "task-ac-gate",
            "status": "done",
            "summary": "Completed and verified with all criteria ticked.",
        }))
        .expect("release_task(status=done) must succeed once all items are ticked");

    assert!(!res.is_error.unwrap_or(false));
}

#[test]
fn test_release_task_handback_statuses_allowed_with_unticked_acceptance_items() {
    for status in ["partial", "review", "cancelled"] {
        let (_tmp, server) = build_disk_backed_server(&[(
                "tasks/task-handback.md",
                "---\nid: task-handback\ntitle: Handback Task\ntype: task\nstatus: in_progress\ncreated: 2026-10-12T00:00:00+00:00\n---\n\n## Acceptance\n- [ ] Remaining item\n",
            )]);

        let res = server
            .handle_release_task(&json!({
                "id": "task-handback",
                "status": status,
                "summary": format!("Handback release as {status}."),
                "reason": "Blocker or partial progress documented.",
            }))
            .expect(&format!("release as {status} should succeed with reason"));

        assert!(!res.is_error.unwrap_or(false));
    }
}

#[test]
fn test_release_task_checkboxes_outside_acceptance_ignored() {
    let (_tmp, server) = build_disk_backed_server(&[(
            "tasks/task-instruction-boxes.md",
            "---\nid: task-instruction-boxes\ntitle: Instruction Boxes Task\ntype: task\nstatus: in_progress\ncreated: 2026-10-12T00:00:00+00:00\n---\n\n## Goal\nDo thing\n\n## Instructions\n- [ ] Step 1 checklist\n- [ ] Step 2 checklist\n",
        )]);

    let res = server
        .handle_release_task(&json!({
            "id": "task-instruction-boxes",
            "status": "done",
            "summary": "Done release with checkboxes only in instructions.",
        }))
        .expect(
            "release_task(status=done) should succeed when checkboxes are only in instructions",
        );

    assert!(!res.is_error.unwrap_or(false));
}

#[test]
fn test_release_task_missing_created() {
    // No `created` frontmatter at all — fail-closed.
    let (_tmp, server) = build_disk_backed_server(&[(
            "tasks/task-nocreated.md",
            "---\nid: task-nocreated\ntitle: No created field\ntype: task\nstatus: ready\n---\n\n# No created field\n",
        )]);
    let err = server
        .handle_release_task(&json!({
            "id": "task-nocreated",
            "status": "in_progress",
            "summary": "No created field, no reason given.",
        }))
        .expect_err("missing `created` must fail closed");
    assert!(
        matches!(err.code, ErrorCode::INVALID_PARAMS),
        "should be INVALID_PARAMS, got: {:?}",
        err.code
    );
}

#[test]
fn test_update_task_rejects_closing_with_open_children() {
    // proj-alpha has active children; setting its status to done should be rejected.
    let server = build_test_server();
    let err = server
        .handle_update_task(&json!({
            "id": "proj-alpha",
            "status": "done",
            "completion_evidence": "done"
        }))
        .expect_err("should reject status=done when open children exist");
    let msg = err.message.to_string();
    assert!(
        msg.to_lowercase().contains("open child") || msg.to_lowercase().contains("children"),
        "error should mention open children; got: {msg}"
    );
    assert!(
        matches!(err.code, ErrorCode::INVALID_PARAMS),
        "should be INVALID_PARAMS, got: {:?}",
        err.code
    );
}

#[test]
fn test_update_task_allows_cancelled_without_children_check() {
    // task-g1 has no children — closing it should not be blocked.
    // (Will fail on disk I/O since test server has no real files, but
    // must NOT fail on the open-children guard.)
    let server = build_test_server();
    let result = server.handle_update_task(&json!({
        "id": "task-g1",
        "status": "cancelled"
    }));
    match result {
        Ok(_) => { /* success is fine */ }
        Err(e) => {
            let msg = e.message.to_string();
            assert!(
                !msg.to_lowercase().contains("open child"),
                "task with no children should not trigger open-children guard; got: {msg}"
            );
        }
    }
}

#[test]
fn test_update_task_allows_closed_status_with_recursive() {
    // proj-alpha has open children but recursive=true should bypass the block.
    // Will still fail on disk I/O, but must NOT fail on the open-children guard.
    let server = build_test_server();
    let result = server.handle_update_task(&json!({
        "id": "proj-alpha",
        "status": "cancelled",
        "recursive": true
    }));
    match result {
        Ok(_) => { /* success is fine */ }
        Err(e) => {
            let msg = e.message.to_string();
            assert!(
                !msg.to_lowercase().contains("open child"),
                "recursive=true should bypass the open-children guard; got: {msg}"
            );
        }
    }
}

// ── release_task rejects terminal status (done) when task has open subtasks
#[test]
fn test_release_task_rejects_done_with_open_children() {
    let (_tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-parent.md",
                "---\nid: task-parent\ntitle: Parent\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Parent\n",
            ),
            (
                "tasks/task-child.md",
                "---\nid: task-child\ntitle: Child\ntype: task\nstatus: ready\nparent: task-parent\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Child\n",
            ),
        ]);

    let terminal_status = "done";
    let err = server
        .handle_release_task(&json!({
            "id": "task-parent",
            "status": terminal_status,
            "summary": format!("Attempting to release parent as {terminal_status}"),
        }))
        .expect_err(&format!(
            "{terminal_status} must be rejected when child is open"
        ));

    assert!(
        matches!(err.code, ErrorCode::INVALID_PARAMS),
        "status={terminal_status}: should be INVALID_PARAMS, got: {:?}",
        err.code
    );
    let msg = err.message.to_string();
    assert!(
        msg.contains("open child task(s)") && msg.contains("task-child"),
        "status={terminal_status}: error should name open child ID 'task-child'; got: {msg}"
    );
}

#[test]
fn test_release_task_allows_blocked_and_cancelled_with_open_children() {
    let (_tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-parent.md",
                "---\nid: task-parent\ntitle: Parent\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Parent\n",
            ),
            (
                "tasks/task-child.md",
                "---\nid: task-child\ntitle: Child\ntype: task\nstatus: ready\nparent: task-parent\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Child\n",
            ),
        ]);

    // blocked must succeed regardless of open children (with blocker or reason)
    let res_blocked = server
        .handle_release_task(&json!({
            "id": "task-parent",
            "status": "review",
            "summary": "Escalating as review.",
            "reason": "waiting on external decision",
        }))
        .expect("release_task(status=review) with open children must succeed");
    assert!(!res_blocked.is_error.unwrap_or(false));

    // cancelled must succeed regardless of open children (with reason)
    let (_tmp2, server2) = build_disk_backed_server(&[
            (
                "tasks/task-parent2.md",
                "---\nid: task-parent2\ntitle: Parent 2\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Parent 2\n",
            ),
            (
                "tasks/task-child2.md",
                "---\nid: task-child2\ntitle: Child 2\ntype: task\nstatus: ready\nparent: task-parent2\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Child 2\n",
            ),
        ]);
    let res_cancelled = server2
        .handle_release_task(&json!({
            "id": "task-parent2",
            "status": "cancelled",
            "summary": "Cancelling parent.",
            "reason": "project direction pivoted",
        }))
        .expect("release_task(status=cancelled) with open children must succeed");
    assert!(!res_cancelled.is_error.unwrap_or(false));
}

#[test]
fn test_release_task_succeeds_once_children_closed_or_with_recursive() {
    let (_tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-parent.md",
                "---\nid: task-parent\ntitle: Parent\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Parent\n",
            ),
            (
                "tasks/task-child.md",
                "---\nid: task-child\ntitle: Child\ntype: task\nstatus: ready\nparent: task-parent\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Child\n",
            ),
        ]);

    // First leg: parent release is refused
    server
        .handle_release_task(&json!({
            "id": "task-parent",
            "status": "done",
            "summary": "Trying done while child open",
        }))
        .expect_err("must be refused while child is open");

    // Close the child task
    server
        .handle_release_task(&json!({
            "id": "task-child",
            "status": "done",
            "summary": "Child completed cleanly.",
        }))
        .expect("closing child must succeed");

    // Second leg: same parent release now succeeds
    let res = server
        .handle_release_task(&json!({
            "id": "task-parent",
            "status": "done",
            "summary": "Parent now completed cleanly.",
        }))
        .expect("parent release must succeed once child is closed");
    assert!(!res.is_error.unwrap_or(false));

    // Also test recursive=true cascade
    let (_tmp3, server3) = build_disk_backed_server(&[
            (
                "tasks/task-p3.md",
                "---\nid: task-p3\ntitle: Parent 3\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Parent 3\n",
            ),
            (
                "tasks/task-c3.md",
                "---\nid: task-c3\ntitle: Child 3\ntype: task\nstatus: ready\nparent: task-p3\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Child 3\n",
            ),
        ]);
    let res_rec = server3
        .handle_release_task(&json!({
            "id": "task-p3",
            "status": "done",
            "summary": "Releasing parent and cascading to children.",
            "recursive": true,
        }))
        .expect("recursive=true must cascade close open children");
    assert!(!res_rec.is_error.unwrap_or(false));
}

/// refresh_graph must reflect new files written to disk after server startup.
#[test]
fn test_refresh_graph_reflects_disk_changes() {
    let (tmp, server) = build_disk_backed_server(&[(
        "tasks/initial.md",
        "---\nid: initial-task\ntitle: Initial Task\ntype: task\nstatus: ready\n---\n\n# Initial\n",
    )]);

    // new-task is not yet on disk — must be absent from graph.
    assert!(
        server.graph.read().get_node("new-task").is_none(),
        "new-task must not be in graph before disk write"
    );

    // Write a new file to disk without going through the server mutation path.
    std::fs::write(
        tmp.path().join("tasks/new-task.md"),
        "---\nid: new-task\ntitle: New Task\ntype: task\nstatus: ready\n---\n\n# New\n",
    )
    .unwrap();

    // Graph is still stale — in-memory index hasn't been told about the new file.
    assert!(
        server.graph.read().get_node("new-task").is_none(),
        "new-task must not be in graph before refresh_graph"
    );

    // Call refresh_graph — should scan disk and load new-task.
    let result = server
        .handle_refresh_graph(&json!({}))
        .expect("refresh_graph must succeed");
    let text: String = result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();

    // After refresh, new-task must be in the graph.
    assert!(
        server.graph.read().get_node("new-task").is_some(),
        "new-task must be in graph after refresh_graph; response: {text}"
    );

    // Response JSON: ok=true, node_count positive.
    let parsed: serde_json::Value =
        serde_json::from_str(&text).expect("response must be valid JSON");
    assert_eq!(parsed["ok"], true, "response ok must be true: {text}");
    assert_eq!(
        parsed["node_count"].as_u64().unwrap_or(0),
        2,
        "node_count must be exactly 2 (initial-task + new-task): {text}"
    );
}

#[test]
fn test_mcp_add_and_delete_observations() {
    let (tmp, server) = build_disk_backed_server(&[(
            "tasks/test-task.md",
            "---\nid: test-task\nmodified: '2026-08-01T00:00:00Z'\ntitle: Test Task\ntype: task\nstatus: in_progress\n---\n\n# Header\n\n## Observations\n- obs 1\n",
        )]);

    // 1. Add observations via MCP dispatch
    let add_res = server
        .dispatch_tool_sync(
            "add_observations",
            &json!({
                "id": "test-task",
                "lines": ["obs 2", "- obs 3"],
                "section": "Observations",
                "expected_modified": "2026-08-01T00:00:00Z"
            }),
        )
        .expect("add_observations must succeed");

    let add_text: String = add_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let add_json: serde_json::Value = serde_json::from_str(&add_text).unwrap();
    assert_eq!(add_json["ok"], true);
    assert_eq!(add_json["added_count"], 2);
    let new_mod = add_json["modified"].as_str().unwrap();

    let disk_content = std::fs::read_to_string(tmp.path().join("tasks/test-task.md")).unwrap();
    assert!(disk_content.contains("- obs 1\n- obs 2\n- obs 3"));

    // 2. Delete observation via MCP dispatch
    let del_res = server
        .dispatch_tool_sync(
            "delete_observations",
            &json!({
                "id": "test-task",
                "selectors": ["obs 2"],
                "expected_modified": new_mod
            }),
        )
        .expect("delete_observations must succeed");

    let del_text: String = del_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let del_json: serde_json::Value = serde_json::from_str(&del_text).unwrap();
    assert_eq!(del_json["ok"], true);
    assert_eq!(del_json["deleted_count"], 1);

    let final_disk = std::fs::read_to_string(tmp.path().join("tasks/test-task.md")).unwrap();
    assert!(final_disk.contains("- obs 1\n- obs 3"));
    assert!(!final_disk.contains("obs 2"));
}

#[test]
fn test_mcp_delete_observations_not_found() {
    let (_tmp, server) = build_disk_backed_server(&[(
            "tasks/test-task.md",
            "---\nid: test-task\ntitle: Test Task\ntype: task\nstatus: in_progress\n---\n\n# Header\n\n## Observations\n- obs 1\n",
        )]);

    let err = server
        .dispatch_tool_sync(
            "delete_observations",
            &json!({
                "id": "test-task",
                "selectors": ["nonexistent"]
            }),
        )
        .unwrap_err();

    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(err.message.contains("nonexistent"));
    let data = err.data.unwrap();
    assert_eq!(data["error_type"], "selector_not_found");
    assert_eq!(data["selector"], "nonexistent");
}

#[test]
fn test_mcp_observations_stale_write() {
    let (_tmp, server) = build_disk_backed_server(&[(
            "tasks/test-task.md",
            "---\nid: test-task\nmodified: '2026-08-01T00:00:00Z'\ntitle: Test Task\ntype: task\nstatus: in_progress\n---\n\n## Observations\n",
        )]);

    let err = server
        .dispatch_tool_sync(
            "add_observations",
            &json!({
                "id": "test-task",
                "lines": ["obs 1"],
                "expected_modified": "2026-07-01T00:00:00Z"
            }),
        )
        .unwrap_err();

    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(err.message.contains("Stale write rejected"));
    assert!(err
        .message
        .contains("supersedes or contradicts your premise"));
    let data = err.data.unwrap();
    assert_eq!(data["error_type"], "stale_write");
}

#[test]
fn test_edit_body_mcp_flow() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

    let task_file = root.join("tasks").join("task-target.md");
    std::fs::write(
            &task_file,
            "---\nid: task-target\nmodified: '2026-01-01T00:00:00Z'\ntitle: Target Task\ntype: task\nstatus: inbox\n---\n\nFirst line.\nSecond line.\nThird line.\n",
        ).unwrap();

    let doc = crate::pkb::parse_file_relative(&task_file, root).unwrap();
    let graph = GraphStore::build(&[doc], root);
    let store = VectorStore::new(3);
    let embedder = Embedder::new_dummy();
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        root.join("db.bin"),
        Arc::new(RwLock::new(graph)),
    );

    // 1. Dry run
    let dry_diff = "```diff\n@@ ... @@\n-Second line.\n+Changed second line.\n```";
    let dry_res = server
        .dispatch_tool_sync(
            "edit_body",
            &serde_json::json!({
                "id": "task-target",
                "diff": dry_diff,
                "dry_run": true,
                "expected_modified": "2026-01-01T00:00:00Z"
            }),
        )
        .expect("dry run should succeed");
    let dry_text: String = dry_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(dry_text.contains("\"dry_run\":true"));
    let disk_text = std::fs::read_to_string(&task_file).unwrap();
    assert!(disk_text.contains("Second line."));

    // 2. Real application via "edit_body"
    let real_diff = "```diff\n@@ ... @@\n-Second line.\n+Replaced second line.\n```";
    let res = server
        .dispatch_tool_sync(
            "edit_body",
            &serde_json::json!({
                "id": "task-target",
                "diff": real_diff,
                "expected_modified": "2026-01-01T00:00:00Z"
            }),
        )
        .expect("real edit should succeed");
    let res_text: String = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(res_text.contains("\"ok\":true"));
    let updated_disk = std::fs::read_to_string(&task_file).unwrap();
    assert!(updated_disk.contains("Replaced second line."));
    assert!(!updated_disk.contains("Second line."));
    assert!(updated_disk.contains("status: inbox"));

    // 3. Stale write rejection
    let stale_diff = "```diff\n@@ ... @@\n-Third line.\n+Stale third line.\n```";
    let stale_res = server.dispatch_tool_sync(
        "edit_body",
        &serde_json::json!({
            "id": "task-target",
            "diff": stale_diff,
            "expected_modified": "2026-01-01T00:00:00Z"
        }),
    );
    let stale_err = stale_res.unwrap_err();
    assert!(stale_err.message.contains("Stale write rejected"));

    // 4. Non-matching diff failure
    let nomatch_diff = "```diff\n@@ ... @@\n-Nonexistent line.\n+Failure line.\n```";
    let nomatch_res = server.dispatch_tool_sync(
        "edit_body",
        &serde_json::json!({
            "id": "task-target",
            "diff": nomatch_diff
        }),
    );
    let nomatch_err = nomatch_res.unwrap_err();
    assert!(nomatch_err.message.contains("diff_application_failed"));
}

// ── `status: "blocked"` is a stored-vs-computed collision
// unless it carries new information (a blocker/reason). A bare hand-write
// (no blocker, no reason) duplicates what `depends_on` + the computed
// `blocked` boolean already say and goes stale silently — reject it at
// the shared write path (document_crud::update_document), which both
// `update_task` and `release_task` funnel through.

#[test]
fn test_update_document_rejects_manual_blocked_boolean() {
    // Pre-existing guard — reconfirmed still active after
    // the status=blocked gate was added alongside it.
    let (_tmp, server) = build_disk_backed_server(&[(
            "tasks/task-new.md",
            "---\nid: task-new\ntitle: New task\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# New task\n",
        )]);
    let err = server
        .handle_update_task(&json!({"id": "task-new", "updates": {"blocked": true}}))
        .expect_err("manual 'blocked' boolean must be rejected");
    assert!(err
        .message
        .to_lowercase()
        .contains("reserved computed keyword"));
}

// ── release_task must persist the exact status it reports,
// and must persist `reason`/`blocker` to frontmatter (not just prose).

#[test]
fn test_release_task_reported_status_matches_persisted_status() {
    for status in ["cancelled", "review", "partial", "done"] {
        let (tmp, server) = build_disk_backed_server(&[(
                "tasks/task-new.md",
                "---\nid: task-new\ntitle: New task\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# New task\n",
            )]);
        let mut args = json!({
            "id": "task-new",
            "status": status,
            "summary": format!("Releasing as {status}."),
        });
        if status == "cancelled" || status == "review" || status == "partial" {
            args["reason"] = json!("declared explicitly for this test");
        }
        if status == "done" {
            args["completion_evidence"] = json!("evidence for this test");
        }
        let res = server
            .handle_release_task(&args)
            .unwrap_or_else(|e| panic!("release to {status} should succeed: {e:?}"));
        let res_text: String = res
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
            .collect();
        let reported: serde_json::Value = serde_json::from_str(&res_text)
            .unwrap_or_else(|_| panic!("release_task should return JSON, got: {res_text}"));
        let reported_status = reported.get("status").and_then(|v| v.as_str()).unwrap();
        assert_eq!(
            reported_status, status,
            "reported status must equal the requested status"
        );

        let disk = std::fs::read_to_string(tmp.path().join("tasks/task-new.md")).unwrap();
        assert!(
            disk.contains(&format!("status: {status}")),
            "status={status}: persisted frontmatter must match reported status, got:\n{disk}"
        );

        let get_res = server
            .handle_get_task(&json!({"id": "task-new"}))
            .expect("get_task should succeed");
        let get_text: String = get_res
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
            .collect();
        let get_json: serde_json::Value = serde_json::from_str(&get_text).unwrap();
        assert_eq!(
            get_json
                .get("frontmatter")
                .and_then(|f| f.get("status"))
                .and_then(|v| v.as_str()),
            Some(status),
            "status={status}: get_task must read back the same status release_task reported"
        );
    }
}

#[test]
fn test_setting_merge_ready_is_rejected() {
    let (_tmp, server) = build_disk_backed_server(&[(
            "tasks/task-test.md",
            "---\nid: task-test\ntitle: Test task\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Test task\n",
        )]);

    // 1. release_task with merge_ready must be rejected
    let err_release = server
        .handle_release_task(&json!({
            "id": "task-test",
            "status": "merge_ready",
            "summary": "Attempting to release as merge_ready",
        }))
        .expect_err("release_task with status=merge_ready must be rejected");
    assert_eq!(err_release.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err_release
            .message
            .contains("Invalid status \"merge_ready\""),
        "unexpected error message: {}",
        err_release.message
    );

    // 2. update_task with merge_ready must be rejected
    let err_update = server
        .handle_update_task(&json!({
            "id": "task-test",
            "updates": { "status": "merge_ready" }
        }))
        .expect_err("update_task with status=merge_ready must be rejected");
    assert_eq!(err_update.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err_update
            .message
            .contains("Invalid status \"merge_ready\""),
        "unexpected error message: {}",
        err_update.message
    );

    // 3. create_task with merge_ready must be rejected
    let err_create = server
        .handle_create_task(&json!({
            "title": "New task with merge_ready",
            "slug": "merge-ready-task",
            "parent": "task-test",
            "status": "merge_ready",
        }))
        .expect_err("create_task with status=merge_ready must be rejected");
    assert!(
        err_create.message.contains("Invalid status: merge_ready"),
        "unexpected error message: {}",
        err_create.message
    );
}

#[test]
fn test_release_task_persists_reason_and_blocker_to_frontmatter() {
    let (tmp, server) = build_disk_backed_server(&[(
            "tasks/task-new.md",
            "---\nid: task-new\ntitle: New task\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# New task\n",
        )]);
    server
        .handle_release_task(&json!({
            "id": "task-new",
            "status": "cancelled",
            "summary": "Cancelling.",
            "reason": "Duplicate of task-other, filed concurrently.",
        }))
        .expect("release to cancelled with a reason must succeed");
    let disk = std::fs::read_to_string(tmp.path().join("tasks/task-new.md")).unwrap();
    assert!(
        disk.contains("reason: Duplicate of task-other, filed concurrently."),
        "reason must be persisted to frontmatter, not just prose evidence, got:\n{disk}"
    );

    let (tmp2, server2) = build_disk_backed_server(&[(
            "tasks/task-blk.md",
            "---\nid: task-blk\ntitle: Blk task\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Blk task\n",
        )]);
    server2
        .handle_release_task(&json!({
            "id": "task-blk",
            "status": "review",
            "summary": "Blocked.",
            "reason": "waiting on external API access",
            "blocker": "waiting on external API access",
        }))
        .expect("release to review with a blocker must succeed");
    let disk2 = std::fs::read_to_string(tmp2.path().join("tasks/task-blk.md")).unwrap();
    assert!(
        disk2.contains("blocker: waiting on external API access"),
        "blocker must be persisted to frontmatter, not just prose evidence, got:\n{disk2}"
    );
}

// ── list_tasks(status=<S>) must filter strictly on the
// node's stored frontmatter status, never a computed set.

#[test]
fn test_list_tasks_status_ready_excludes_stored_inbox_and_queued() {
    let (_tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-ready.md",
                "---\nid: task-ready\ntitle: Ready\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Ready\n",
            ),
            (
                "tasks/task-inbox.md",
                "---\nid: task-inbox\ntitle: Inbox\ntype: task\nstatus: inbox\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Inbox\n",
            ),
            (
                "tasks/task-queued.md",
                "---\nid: task-queued\ntitle: Queued\ntype: task\nstatus: queued\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Queued\n",
            ),
        ]);
    let result = server
        .handle_list_tasks(&json!({"status": "ready", "format": "json"}))
        .unwrap();
    let ids: Vec<String> = extract_task_objects(&result)
        .iter()
        .filter_map(|t| t.get("id").and_then(|v| v.as_str()).map(String::from))
        .collect();
    assert!(ids.contains(&"task-ready".to_string()), "got: {ids:?}");
    assert!(
        !ids.contains(&"task-inbox".to_string()),
        "status=\"ready\" must not admit stored inbox; got: {ids:?}"
    );
    assert!(
        !ids.contains(&"task-queued".to_string()),
        "status=\"ready\" must not admit stored queued; got: {ids:?}"
    );
}

// ── a node with stored status: ready, at least one child,
// and all depends_on targets closed (non-leaf unblocked stored-ready)
// is reachable by status="ready" (and has blocked: false in JSON output).

#[test]
fn test_list_tasks_status_ready_includes_unblocked_non_leaf_node() {
    let (_tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-dep-closed.md",
                "---\nid: task-dep-closed\ntitle: Closed Dependency\ntype: task\nstatus: done\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Closed Dependency\n",
            ),
            (
                "tasks/task-parent-ready.md",
                "---\nid: task-parent-ready\ntitle: Parent Ready Task\ntype: task\nstatus: ready\ndepends_on: [task-dep-closed]\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Parent Ready Task\n",
            ),
            (
                "tasks/task-child.md",
                "---\nid: task-child\ntitle: Child Task\ntype: task\nstatus: queued\nparent: task-parent-ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Child Task\n",
            ),
        ]);

    let result = server
        .handle_list_tasks(&json!({"status": "ready", "format": "json"}))
        .unwrap();
    let tasks = extract_task_objects(&result);
    let parent = tasks
        .iter()
        .find(|t| t.get("id").and_then(|v| v.as_str()) == Some("task-parent-ready"))
        .expect("unblocked non-leaf stored-ready node must be returned by status=\"ready\"");

    assert_eq!(
        parent.get("status").and_then(|v| v.as_str()),
        Some("ready"),
        "task-parent-ready status must be ready"
    );
    assert_eq!(
        parent.get("blocked").and_then(|v| v.as_bool()),
        Some(false),
        "unblocked task-parent-ready must have blocked: false"
    );

    // Also test markdown output format returns the non-leaf ready task
    let res_md = server
        .handle_list_tasks(&json!({"status": "ready", "format": "markdown"}))
        .unwrap();
    let md_text = res_md
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
            md_text.contains("task-parent-ready"),
            "markdown status=\"ready\" output must include unblocked non-leaf task-parent-ready: {md_text}"
        );
}

#[test]
fn test_list_tasks_status_archived_is_accepted_and_not_aliased_to_done() {
    let (_tmp, server) = build_disk_backed_server(&[
        (
            "tasks/task-done.md",
            "---\nid: task-done\ntitle: Done\ntype: task\nstatus: done\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Done\n",
        ),
        (
            "tasks/task-archived.md",
            "---\nid: task-archived\ntitle: Archived\ntype: task\nstatus: archived\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Archived\n",
        ),
    ]);
    let res = server
        .handle_list_tasks(&json!({"status": "archived", "format": "json"}))
        .expect("status=\"archived\" is a valid status and must succeed");
    let ids = extract_task_ids(&res);
    assert_eq!(ids, vec!["task-archived"]);
}

#[test]
fn test_list_tasks_per_status_totals_disjoint_and_sum_correctly() {
    let (_tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-r.md",
                "---\nid: task-r\ntitle: R\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# R\n",
            ),
            (
                "tasks/task-q.md",
                "---\nid: task-q\ntitle: Q\ntype: task\nstatus: queued\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Q\n",
            ),
            (
                "tasks/task-ip.md",
                "---\nid: task-ip\ntitle: IP\ntype: task\nstatus: in_progress\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# IP\n",
            ),
            (
                "tasks/task-b.md",
                "---\nid: task-b\ntitle: B\ntype: task\nstatus: review\nreason: x\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# B\n",
            ),
        ]);
    let mut total = 0usize;
    for status in ["ready", "queued", "in_progress", "review"] {
        let result = server
            .handle_list_tasks(&json!({"status": status, "format": "json"}))
            .unwrap();
        total += extract_task_objects(&result).len();
    }
    assert_eq!(
        total, 4,
        "disjoint per-status totals across the 5-leg spine must sum to exactly the \
             4 fixture tasks stored under those statuses (no overlap, no leak)"
    );
}

// ── supersedes/superseded_by referential integrity ──

#[test]
fn test_update_task_rejects_dangling_supersedes_target() {
    let (_tmp, server) = build_disk_backed_server(&[(
            "tasks/task-new.md",
            "---\nid: task-new\ntitle: New task\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# New task\n",
        )]);
    let err = server
        .handle_update_task(
            &json!({"id": "task-new", "updates": {"supersedes": "task-does-not-exist"}}),
        )
        .expect_err("a supersedes target that does not resolve must be rejected");
    assert!(
        matches!(err.code, ErrorCode::INVALID_PARAMS),
        "got: {:?}",
        err.code
    );
    assert!(
        err.message.contains("task-does-not-exist"),
        "error should name the unresolved target; got: {}",
        err.message
    );
}

#[test]
fn test_update_task_accepts_supersedes_with_existing_target() {
    let (tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-new.md",
                "---\nid: task-new\ntitle: New task\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# New task\n",
            ),
            (
                "tasks/task-old.md",
                "---\nid: task-old\ntitle: Old task\ntype: task\nstatus: done\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Old task\n",
            ),
        ]);
    server
        .handle_update_task(&json!({"id": "task-new", "updates": {"supersedes": "task-old"}}))
        .expect("a supersedes target that resolves must be accepted");
    let disk = std::fs::read_to_string(tmp.path().join("tasks/task-new.md")).unwrap();
    assert!(disk.contains("supersedes"));
    assert!(disk.contains("task-old"));
}

#[test]
fn test_update_task_rejects_manual_superseded_by_write() {
    // superseded_by is a computed reverse index of supersedes — never a
    // second hand-written field (mirrors the
    // pre-existing 'blocked' guard).
    let (_tmp, server) = build_disk_backed_server(&[(
            "tasks/task-new.md",
            "---\nid: task-new\ntitle: New task\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# New task\n",
        )]);
    let err = server
        .handle_update_task(&json!({"id": "task-new", "updates": {"superseded_by": "task-other"}}))
        .expect_err("manual 'superseded_by' write must be rejected");
    assert!(
        err.message
            .to_lowercase()
            .contains("reserved computed keyword"),
        "got: {}",
        err.message
    );
}

#[test]
fn test_supersedes_comma_joined_string_form_parses_as_multiple_targets() {
    // The cited defect: `supersedes: "id1,id2,id3"` inside a single quoted
    // scalar must not be stored/read as one id with commas in it — split
    // via the same parse_string_array convention already used by
    // depends_on/soft_depends_on/etc.
    let (_tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-new.md",
                "---\nid: task-new\ntitle: New task\ntype: task\nstatus: ready\nsupersedes: \"task-old-1,task-old-2\"\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# New task\n",
            ),
            (
                "tasks/task-old-1.md",
                "---\nid: task-old-1\ntitle: Old 1\ntype: task\nstatus: done\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Old 1\n",
            ),
            (
                "tasks/task-old-2.md",
                "---\nid: task-old-2\ntitle: Old 2\ntype: task\nstatus: done\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Old 2\n",
            ),
        ]);
    // Both old tasks must show task-new in their computed superseded_by.
    for old_id in ["task-old-1", "task-old-2"] {
        let res = server
            .handle_list_tasks(&json!({
                "has_superseded_by": true,
                "include_done": true,
                "format": "json"
            }))
            .unwrap();
        let objs = extract_task_objects(&res);
        let row = objs
            .iter()
            .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(old_id))
            .unwrap_or_else(|| {
                panic!("{old_id} should be in has_superseded_by=true set, got {objs:?}")
            });
        let arr: Vec<&str> = row
            .get("superseded_by")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        assert_eq!(arr, vec!["task-new"], "for {old_id}, got {arr:?}");
    }
}

#[test]
fn test_merge_node_records_supersedes_on_canonical_not_superseded_by_on_source() {
    let (tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-canon.md",
                "---\nid: task-canon\ntitle: Canonical\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Canonical\n",
            ),
            (
                "tasks/task-dup.md",
                "---\nid: task-dup\ntitle: Duplicate\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\n# Duplicate\n",
            ),
        ]);
    server
        .handle_merge_node(&json!({
            "canonical_id": "task-canon",
            "source_ids": ["task-dup"],
            "dry_run": false,
        }))
        .expect("merge_node should succeed");

    let canon_disk = std::fs::read_to_string(tmp.path().join("tasks/task-canon.md")).unwrap();
    assert!(
        canon_disk.contains("supersedes"),
        "canonical node must record the merge via its own supersedes list, got:\n{canon_disk}"
    );
    let dup_disk = std::fs::read_to_string(tmp.path().join("tasks/task-dup.md")).unwrap();
    assert!(
        !dup_disk.contains("superseded_by"),
        "source node must NOT carry a hand-written superseded_by, got:\n{dup_disk}"
    );
    assert!(dup_disk.contains("status: done"));

    // The reverse index must resolve via the graph (computed, not stored).
    let res = server
        .handle_list_tasks(
            &json!({"has_superseded_by": true, "include_done": true, "format": "json"}),
        )
        .unwrap();
    let objs = extract_task_objects(&res);
    let row = objs
        .iter()
        .find(|t| t.get("id").and_then(|v| v.as_str()) == Some("task-dup"))
        .expect("task-dup should show up with computed superseded_by");
    let arr: Vec<&str> = row
        .get("superseded_by")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    assert_eq!(arr, vec!["task-canon"]);
}

// ── `update_body` is a read-modify-write with no CAS by
// default; PR #492 added an *optional* `expected_modified` precondition.
// Reproduce both the fixed path (CAS supplied → stale write rejected,
// content preserved) and the still-reachable gap (CAS omitted → silent
// last-write-wins), matching the git-forensics-verified 6208→4597→5147
// clobber this defect was filed against.

#[test]
fn test_update_body_concurrent_writers_stale_write_rejected_with_cas() {
    let (tmp, server) = build_disk_backed_server(&[(
            "tasks/task-race.md",
            "---\nid: task-race\ntitle: Race\ntype: task\nstatus: ready\nmodified: '2026-08-18T22:50:03Z'\ncreated: 2026-07-23T10:00:00+00:00\n---\n\nOriginal body.\n",
        )]);
    let path = tmp.path().join("tasks/task-race.md");

    // Both "writers" read the same snapshot (modified=T0).
    let t0 = "2026-08-18T22:50:03Z";

    // Writer B (the appender in the real incident) writes first and wins.
    server
        .handle_update_body(&json!({
            "id": "task-race",
            "new_body": "Original body.\n\nWriter B's trailer.",
            "expected_modified": t0,
        }))
        .expect("writer B's write against a fresh snapshot must succeed");
    let after_b = std::fs::read_to_string(&path).unwrap();
    assert!(after_b.contains("Writer B's trailer."));

    // Writer A (the "condensing" edit in the incident) still holds the
    // stale T0 snapshot and must be rejected, not silently overwrite B.
    let err = server
        .handle_update_body(&json!({
            "id": "task-race",
            "new_body": "Original body, condensed by writer A.",
            "expected_modified": t0,
        }))
        .expect_err("a stale snapshot must be rejected, not silently applied");
    assert_eq!(
        err.data
            .as_ref()
            .and_then(|d| d.get("error_type"))
            .and_then(|v| v.as_str()),
        Some("stale_write"),
        "failure must be specifically distinguishable as a stale write, got: {err:?}"
    );
    assert!(
        err.message.contains("halt rather than overwriting"),
        "stale_write message must warn against overwriting a conflicting revision, got: {}",
        err.message
    );

    // Writer B's content must survive on disk — the whole point of the guard.
    let final_disk = std::fs::read_to_string(&path).unwrap();
    assert!(
        final_disk.contains("Writer B's trailer."),
        "writer A's stale write must not have destroyed writer B's content, got:\n{final_disk}"
    );
}

#[test]
fn test_update_body_without_expected_modified_still_last_write_wins() {
    // Documents the residual, deliberately-unresolved gap: `expected_modified`
    // is optional (PR #492), so a caller that omits it still silently
    // clobbers a concurrent writer's content, unconditionally.
    let (tmp, server) = build_disk_backed_server(&[(
            "tasks/task-race2.md",
            "---\nid: task-race2\ntitle: Race2\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\nOriginal body.\n",
        )]);
    let path = tmp.path().join("tasks/task-race2.md");

    server
        .handle_update_body(&json!({
            "id": "task-race2",
            "new_body": "Original body.\n\nWriter B's trailer.",
        }))
        .expect("writer B's write must succeed");

    // Writer A, with no expected_modified, clobbers B's write unconditionally.
    server
        .handle_update_body(&json!({
            "id": "task-race2",
            "new_body": "Original body, condensed by writer A.",
        }))
        .expect("writer A's write without a CAS token is still accepted (known gap)");

    let final_disk = std::fs::read_to_string(&path).unwrap();
    assert!(
        !final_disk.contains("Writer B's trailer."),
        "documents the known gap: omitting expected_modified still silently \
             destroys a concurrent writer's content"
    );
}

// ── concurrent field write and body write to same node ──

#[test]
fn test_concurrent_field_and_body_writes_to_same_node_both_survive() {
    let (tmp, server) = build_disk_backed_server(&[(
        "tasks/task-concurrent-fb.md",
        "---\nid: task-concurrent-fb\ntitle: Concurrent Field Body\ntype: task\nstatus: ready\nrepo: old/repo\ntags: []\n---\n\nInitial body.\n",
    )]);
    let path = tmp.path().join("tasks/task-concurrent-fb.md");
    let server = Arc::new(server);

    // Across multiple iterations, field updates and body updates issued in parallel
    // must both land; neither write may lose the other's changes.
    for iter in 0..25 {
        std::fs::write(
            &path,
            format!("---\nid: task-concurrent-fb\ntitle: Concurrent Field Body\ntype: task\nstatus: ready\nrepo: old/repo\ntags: []\n---\n\nInitial body {iter}.\n"),
        ).unwrap();
        server.handle_refresh_graph(&json!({})).unwrap();

        let barrier = Arc::new(std::sync::Barrier::new(2));

        let server1 = Arc::clone(&server);
        let b1 = Arc::clone(&barrier);
        let repo_val = format!("nicsuzor/mem_{iter}");
        let tag_val = format!("tag_{iter}");
        let repo_val_clone = repo_val.clone();
        let tag_val_clone = tag_val.clone();
        let h1 = std::thread::spawn(move || {
            b1.wait();
            server1.handle_update_task(&json!({
                "id": "task-concurrent-fb",
                "status": "in_progress",
                "repo": repo_val_clone,
                "tags": [tag_val_clone],
            }))
        });

        let server2 = Arc::clone(&server);
        let b2 = Arc::clone(&barrier);
        let body_val = format!("## Updated Body {iter}\n\nConcurrent body content.\n");
        let h2 = std::thread::spawn(move || {
            b2.wait();
            server2.handle_update_body(&json!({
                "id": "task-concurrent-fb",
                "new_body": body_val,
            }))
        });

        let res1 = h1.join().unwrap();
        let res2 = h2.join().unwrap();
        assert!(res1.is_ok(), "update_task must succeed: {res1:?}");
        assert!(res2.is_ok(), "update_body must succeed: {res2:?}");

        let disk_content = std::fs::read_to_string(&path).unwrap();
        assert!(
            disk_content.contains("status: in_progress")
                || disk_content.contains("status: 'in_progress'"),
            "Field update 'status' was lost in iteration {iter}!\nActual content:\n{disk_content}"
        );
        assert!(
            disk_content.contains(&format!("repo: nicsuzor/mem_{iter}"))
                || disk_content.contains(&format!("repo: 'nicsuzor/mem_{iter}'")),
            "Field update 'repo' was lost in iteration {iter}!\nActual content:\n{disk_content}"
        );
        assert!(
            disk_content.contains(&format!("tag_{iter}")),
            "Field update 'tags' was lost in iteration {iter}!\nActual content:\n{disk_content}"
        );
        assert!(
            disk_content.contains(&format!("## Updated Body {iter}")),
            "Body update was lost in iteration {iter}!\nActual content:\n{disk_content}"
        );

        // Verify read-back via server public interface
        let task_res = server
            .handle_get_task(&json!({"id": "task-concurrent-fb"}))
            .unwrap();
        let task_text = &task_res.content[0].as_text().unwrap().text;
        let task_json: serde_json::Value = serde_json::from_str(task_text).unwrap();
        assert_eq!(task_json["status"], "in_progress");
        assert_eq!(task_json["frontmatter"]["repo"], repo_val);
        assert_eq!(task_json["frontmatter"]["tags"][0], tag_val);

        let doc_res = server
            .handle_get_document(&json!({"id": "task-concurrent-fb"}))
            .unwrap();
        let doc_text = &doc_res.content[0].as_text().unwrap().text;
        assert!(
            doc_text.contains(&format!("## Updated Body {iter}")),
            "get_document must reflect updated body in iteration {iter}"
        );
    }
}

#[test]
fn test_update_body_with_get_document_wrapper_does_not_duplicate_frontmatter() {
    let (tmp, server) = build_disk_backed_server(&[(
            "tasks/task-ac4.md",
            "---\nid: task-ac4\ntitle: AC4 Task\ntype: task\nstatus: ready\nmodified: 2026-08-31T01:37:26.529977728+00:00\ncreated: 2026-08-31T01:37:26.529977728+00:00\n---\n\nInitial body.\n",
        )]);
    let path = tmp.path().join("tasks/task-ac4.md");

    // Simulate an agent that read via get_document and submits the full text
    let get_doc_payload = "\
## AC4 Task\n\n\
---\n\
id: task-ac4\n\
title: AC4 Task\n\
type: task\n\
status: ready\n\
modified: 2026-08-31T01:37:26.529977728+00:00\n\
created: 2026-08-31T01:37:26.529977728+00:00\n\
---\n\n\
WRITER-B-FRESH-MARKER\n\
read_timestamp_utc: 2026-08-31T01:38:00.370857830Z\n";

    let res = server
        .handle_update_body(&json!({
            "id": "task-ac4",
            "new_body": get_doc_payload,
        }))
        .expect("update_body must succeed");

    assert!(res.is_error.is_none() || res.is_error == Some(false));

    let disk_content = std::fs::read_to_string(&path).unwrap();
    let delimiter_count = disk_content.lines().filter(|l| l.trim() == "---").count();
    assert_eq!(
            delimiter_count, 2,
            "must contain exactly one frontmatter block (2 delimiter lines), but found {delimiter_count}.\nDisk content:\n{disk_content}"
        );
    assert!(
        !disk_content.contains("## AC4 Task\n\n---"),
        "must not contain duplicated frontmatter header in body.\nDisk content:\n{disk_content}"
    );
    assert!(
        disk_content.contains("WRITER-B-FRESH-MARKER"),
        "must contain intended body content.\nDisk content:\n{disk_content}"
    );

    // Immediate get_document read back must have clean body
    let get_doc = server
        .handle_get_document(&json!({"id": "task-ac4"}))
        .unwrap();
    let get_doc_text = get_doc
        .content
        .first()
        .and_then(|c| c.as_text())
        .unwrap()
        .text
        .clone();
    let get_doc_delim_count = get_doc_text.lines().filter(|l| l.trim() == "---").count();
    assert_eq!(
        get_doc_delim_count, 2,
        "get_document must reflect exactly one frontmatter block.\nGot:\n{get_doc_text}"
    );
}

#[test]
fn test_update_body_rejects_missing_null_empty_or_whitespace_new_body() {
    let (tmp, server) = build_disk_backed_server(&[(
            "tasks/task-empty-body.md",
            "---\nid: task-empty-body\ntitle: Empty Body Test\ntype: task\nstatus: ready\nmodified: 2026-08-31T01:37:26Z\n---\n\nExisting body that must not be wiped.\n",
        )]);
    let path = tmp.path().join("tasks/task-empty-body.md");

    // 1. Missing new_body argument entirely
    let err = server
        .handle_update_body(&json!({
            "id": "task-empty-body",
        }))
        .expect_err("update_body must reject missing new_body parameter");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("Missing required parameter: new_body"),
        "error message must cite missing new_body: {}",
        err.message
    );

    // 2. Explicit null new_body
    let err = server
        .handle_update_body(&json!({
            "id": "task-empty-body",
            "new_body": null,
        }))
        .expect_err("update_body must reject null new_body");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("Missing required parameter: new_body"),
        "error message must cite missing new_body: {}",
        err.message
    );

    // 3. Empty string new_body
    let err = server
        .handle_update_body(&json!({
            "id": "task-empty-body",
            "new_body": "",
        }))
        .expect_err("update_body must reject empty string new_body");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("cannot be empty"),
        "error message must explain new_body cannot be empty: {}",
        err.message
    );

    // 4. Whitespace-only new_body
    let err = server
        .handle_update_body(&json!({
            "id": "task-empty-body",
            "new_body": "   \n\t\r\n  ",
        }))
        .expect_err("update_body must reject whitespace-only new_body");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("cannot be empty"),
        "error message must explain new_body cannot be empty: {}",
        err.message
    );

    // 5. Missing / empty id parameter
    let err = server
        .handle_update_body(&json!({
            "new_body": "valid body",
        }))
        .expect_err("update_body must reject missing id");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(err.message.contains("Missing required parameter: id"));

    let err = server
        .handle_update_body(&json!({
            "id": "   ",
            "new_body": "valid body",
        }))
        .expect_err("update_body must reject whitespace id");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(err.message.contains("Missing required parameter: id"));

    // Verify disk content was completely preserved and not wiped
    let on_disk = std::fs::read_to_string(&path).unwrap();
    assert!(
        on_disk.contains("Existing body that must not be wiped."),
        "file body must be intact after rejected calls; actual:\n{on_disk}"
    );
}

// ── `since=`/`before=` compare the UTC calendar date of
// `modified`, not a local one. Pin that explicitly: a task modified late
// in the UTC day (which is still "yesterday" in a UTC+ timezone at local
// morning) must be excluded by since=<the UTC date + 1>, matching the
// documented UTC semantics rather than silently using local dates.

#[test]
fn test_list_tasks_since_before_compare_utc_calendar_date_of_modified() {
    let (_tmp, server) = build_disk_backed_server(&[(
            "tasks/task-late-utc.md",
            "---\nid: task-late-utc\ntitle: Late UTC\ntype: task\nstatus: ready\nmodified: '2026-08-17T23:00:00Z'\ncreated: 2026-08-17T23:00:00+00:00\n---\n\n# Late UTC\n",
        )]);

    // since=2026-08-17 (the UTC date) must include it.
    let res = server
        .handle_list_tasks(&json!({"since": "2026-08-17", "format": "json"}))
        .unwrap();
    let ids: Vec<String> = extract_task_objects(&res)
        .iter()
        .filter_map(|t| t.get("id").and_then(|v| v.as_str()).map(String::from))
        .collect();
    assert!(
        ids.contains(&"task-late-utc".to_string()),
        "since=2026-08-17 (the UTC date of modified) must include the task, got {ids:?}"
    );

    // since=2026-08-18 (one day past the UTC date) must exclude it, even
    // though 2026-08-17T23:00:00Z is already 2026-08-18 local in any
    // timezone ahead of UTC (e.g. Brisbane, UTC+10) — the comparison is
    // against the UTC date, documented explicitly in the tool schema.
    let res2 = server
        .handle_list_tasks(&json!({"since": "2026-08-18", "format": "json"}))
        .unwrap();
    let ids2: Vec<String> = extract_task_objects(&res2)
        .iter()
        .filter_map(|t| t.get("id").and_then(|v| v.as_str()).map(String::from))
        .collect();
    assert!(
            !ids2.contains(&"task-late-utc".to_string()),
            "since=2026-08-18 must exclude a task whose UTC modified date is still 2026-08-17, got {ids2:?}"
        );
}

#[test]
fn test_mcp_endpoints_never_disclose_server_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::create_dir_all(root.join("memories")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    write_test_polecat_yaml(root);

    let graph = GraphStore::build(&[], root);
    let store = VectorStore::new(3);
    let embedder = Embedder::new_dummy();
    let db_path = root.join("db.bin");
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    let root_str = root.to_str().unwrap();

    // 1. handle_create_document
    let create_doc_res = server
        .handle_create_document(&json!({
            "title": "Doc Without Path Leak",
            "slug": "doc-no-leak",
            "type": "knowledge",
            "body": "Body content"
        }))
        .unwrap();
    let doc_text: String = create_doc_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(doc_text.starts_with("Knowledge created: "));
    assert!(!doc_text.contains(root_str), "Must not leak root path");
    assert!(
        !doc_text.contains(".md"),
        "Must not leak file extension in path"
    );

    // 2. handle_create_memory
    let create_mem_res = server
        .handle_create_memory(&json!({
            "title": "Memory Without Path Leak",
            "slug": "mem-no-leak",
            "body": "Memory body"
        }))
        .unwrap();
    let mem_text: String = create_mem_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(mem_text.starts_with("Memory created: "));
    assert!(!mem_text.contains(root_str), "Must not leak root path");
    assert!(
        !mem_text.contains(".md"),
        "Must not leak file extension in path"
    );

    // 3. handle_delete_document
    // First create a doc to delete
    let _del_target_res = server
        .handle_create_document(&json!({
            "title": "Doc To Delete",
            "slug": "doc-to-delete",
            "type": "knowledge",
            "id": "note-todelete"
        }))
        .unwrap();
    let del_res = server
        .handle_delete_document(&json!({
            "id": "note-todelete"
        }))
        .unwrap();
    let del_text: String = del_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert_eq!(
        del_text,
        "Deleted knowledge: Doc To Delete (`note-todelete`)"
    );
    assert!(!del_text.contains(root_str), "Must not leak root path");

    // 4. handle_decompose_task
    let parent_res = server
        .handle_create_task(&json!({
            "title": "Parent For Decompose",
            "slug": "parent-for-decompose",
            "type": "task",
            "project": "proj-alpha",
            "parent": "proj-alpha",
            "allow_missing_parent": true,
        }))
        .unwrap();
    let parent_text: String = parent_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let parent_val: serde_json::Value = serde_json::from_str(&parent_text).unwrap();
    let parent_id = parent_val.get("id").unwrap().as_str().unwrap();

    let decomp_res = server
        .handle_decompose_task(&json!({
            "parent_id": parent_id,
            "subtasks": [
                { "title": "Subtask 1", "type": "task" },
                { "title": "Subtask 2", "type": "task" }
            ]
        }))
        .unwrap();
    let decomp_text: String = decomp_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(!decomp_text.contains(root_str), "Must not leak root path");
    assert!(!decomp_text.contains(".md"), "Must not leak .md extension");

    // 5. handle_sync_excalidraw created_nodes output shape
    let dummy_canvas = json!({
        "type": "excalidraw",
        "version": 2,
        "source": "https://excalidraw.com",
        "elements": [],
        "appState": { "viewBackgroundColor": "#ffffff", "gridSize": null },
        "files": {}
    });
    let sync_res = server
        .handle_sync_excalidraw(&json!({
            "canvas": dummy_canvas.to_string(),
            "dry_run": false
        }))
        .unwrap();
    let sync_text: String = sync_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(!sync_text.contains(root_str), "Must not leak root path");
    assert!(
        !sync_text.contains("\"path\":"),
        "Must not leak path key in created_nodes"
    );

    // 6. get_document file not found error does not leak path
    let get_doc_err = server
        .handle_get_document(&json!({ "id": "non-existent-id" }))
        .unwrap_err();
    assert!(!get_doc_err.message.contains(root_str));
    assert!(!get_doc_err.message.contains("/"));

    // 7. get_task file not found error does not leak path
    let get_task_err = server
        .handle_get_task(&json!({ "id": "non-existent-task" }))
        .unwrap_err();
    assert!(!get_task_err.message.contains(root_str));
    assert!(!get_task_err.message.contains("/"));
}

#[test]
fn test_update_task_empty_updates_returns_unchanged_and_does_not_modify_file() {
    let (tmp, server) = build_disk_backed_server(&[(
            "tasks/noop-task.md",
            "---\nid: noop-task\ntitle: Noop Task\ntype: task\nstatus: ready\nassignee: alice\nmodified: \"2026-08-30T10:00:00Z\"\nlast_modified: \"2026-08-30T10:00:00Z\"\n---\n\n# Body\n",
        )]);

    let file_path = tmp.path().join("tasks/noop-task.md");
    let before_content = std::fs::read_to_string(&file_path).unwrap();

    let res = server
        .handle_update_task(&json!({
            "id": "noop-task",
            "status": "ready",
            "assignee": "alice",
        }))
        .unwrap();

    let text = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        text.contains("unchanged"),
        "empty expansion update should report unchanged, got: {text}"
    );

    let after_content = std::fs::read_to_string(&file_path).unwrap();
    assert_eq!(
        before_content, after_content,
        "file on disk must NOT be rewritten or modified when expansion is empty"
    );
}

#[test]
fn test_update_task_noop_evaluated_against_disk_not_stale_index() {
    let (tmp, server) = build_disk_backed_server(&[(
        "tasks/stale-index-task.md",
        "---\nid: stale-index-task\ntitle: Stale Task\ntype: task\nstatus: ready\n---\n\n# Body\n",
    )]);

    // Artificially corrupt in-memory graph index to believe status is already "done"
    {
        let mut g = server.graph.write();
        if let Some(mut node) = g.get_node("stale-index-task").cloned() {
            node.status = Some("done".to_string());
            g.replace_node(node);
        }
    }

    // Now call update_task with status="done" and completion_evidence.
    // Because on disk the status is actually "ready", this is NOT a no-op against disk.
    let res = server
        .handle_update_task(&json!({
            "id": "stale-index-task",
            "status": "done",
            "completion_evidence": "Completed work verified on disk",
        }))
        .expect("update_task should succeed and write to disk despite stale in-memory graph");

    let text = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(text.contains("updated"), "must report updated, got: {text}");

    let file_path = tmp.path().join("tasks/stale-index-task.md");
    let content = std::fs::read_to_string(&file_path).unwrap();
    assert!(
        content.contains("status: done"),
        "file on disk must have status: done written"
    );
}

#[test]
fn test_recursive_close_failure_is_propagated_as_error() {
    let (tmp, server) = build_disk_backed_server(&[
            (
                "tasks/parent-task.md",
                "---\nid: parent-task\ntitle: Parent\ntype: task\nstatus: ready\n---\n\n# Parent\n",
            ),
            (
                "tasks/child-task.md",
                "---\nid: child-task\ntitle: Child\ntype: task\nstatus: ready\nparent: parent-task\n---\n\n# Child\n",
            ),
        ]);

    // Remove child file from disk so that child update_document fails
    let child_path = tmp.path().join("tasks/child-task.md");
    std::fs::remove_file(&child_path).unwrap();

    // Attempting recursive complete_task must FAIL and propagate error, not claim success
    let err = server
        .handle_complete_task(&json!({
            "id": "parent-task",
            "completion_evidence": "Parent done",
            "recursive": true,
        }))
        .unwrap_err();

    assert!(
        err.message.contains("child task") || err.message.contains("child-task"),
        "error must mention failure to recursively close child: {}",
        err.message
    );
}

#[test]
fn test_hard_cycle_rejected_on_update_task() {
    let (_tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-a.md",
                "---\nid: task-a\ntitle: Task A\ntype: task\nstatus: ready\ndepends_on: [task-b]\n---\n\n# Task A\n",
            ),
            (
                "tasks/task-b.md",
                "---\nid: task-b\ntitle: Task B\ntype: task\nstatus: ready\n---\n\n# Task B\n",
            ),
        ]);

    // Attempting to make task-b depend on task-a creates a hard cycle task-a -> task-b -> task-a
    let err = server
        .handle_update_task(&json!({
            "id": "task-b",
            "depends_on": ["task-a"],
        }))
        .unwrap_err();

    assert!(
        err.message.contains("circular dependency cycle"),
        "error message should explain cycle rejection: {}",
        err.message
    );
}

#[test]
fn test_hard_cycle_rejected_on_create_task() {
    let (_tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-a.md",
                "---\nid: task-a\ntitle: Task A\ntype: task\nstatus: ready\ndepends_on: [task-b]\n---\n\n# Task A\n",
            ),
        ]);

    // Attempting to create task-b with depends_on: ["task-a"] when task-a depends on task-b
    let err = server
        .handle_create_task(&json!({
            "id": "task-b",
            "title": "Task B",
            "slug": "task-b",
            "type": "task",
            "parent": "task-a",
            "allow_missing_parent": true,
            "depends_on": ["task-a"],
        }))
        .unwrap_err();

    assert!(
        err.message.contains("circular"),
        "error message should explain cycle rejection: {}",
        err.message
    );
}

#[test]
fn test_classification_field_create_get_list_update_roundtrip() {
    let (_tmp, server) = build_disk_backed_server(&[]);

    // 1. Create task with classification: "bug"
    let create_res = server
        .handle_create_task(&json!({
            "id": "task-bug-1",
            "title": "Fix critical race condition",
            "slug": "fix-critical-race",
            "type": "task",
            "parent": "epic-root",
            "classification": "bug",
            "allow_missing_parent": true,
        }))
        .unwrap();

    let create_text = create_res.content[0].as_text().unwrap().text.clone();
    assert!(create_text.contains("task-bug-1"));

    // 2. get_task must return classification
    let get_res = server
        .handle_get_task(&json!({ "id": "task-bug-1" }))
        .unwrap();
    let get_text = get_res.content[0].as_text().unwrap().text.clone();
    let get_json: serde_json::Value = serde_json::from_str(&get_text).unwrap();
    assert_eq!(get_json["classification"], "bug");

    // 3. list_tasks must return classification
    let list_res = server
        .handle_list_tasks(&json!({ "format": "json" }))
        .unwrap();
    let list_text = list_res.content[0].as_text().unwrap().text.clone();
    let list_json: serde_json::Value = serde_json::from_str(&list_text).unwrap();
    let found = list_json["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "task-bug-1")
        .expect("created task should be in list_tasks");
    assert_eq!(found["classification"], "bug");

    // 4. update_task with classification: "spike"
    server
        .handle_update_task(&json!({
            "id": "task-bug-1",
            "classification": "spike",
        }))
        .unwrap();

    let get_res2 = server
        .handle_get_task(&json!({ "id": "task-bug-1" }))
        .unwrap();
    let get_text2 = get_res2.content[0].as_text().unwrap().text.clone();
    let get_json2: serde_json::Value = serde_json::from_str(&get_text2).unwrap();
    assert_eq!(get_json2["classification"], "spike");
}

#[test]
fn test_hard_cycle_rejected_on_decompose_task() {
    let (_tmp, server) = build_disk_backed_server(&[
            (
                "tasks/epic-parent.md",
                "---\nid: epic-parent\ntitle: Epic Parent\ntype: epic\nstatus: ready\n---\n\n# Epic Parent\n",
            ),
        ]);

    // Subtasks forming a cycle among themselves ($1 depends on $2, $2 depends on $1)
    let err = server
        .handle_decompose_task(&json!({
            "parent_id": "epic-parent",
            "subtasks": [
                { "title": "Subtask 1", "depends_on": ["$2"] },
                { "title": "Subtask 2", "depends_on": ["$1"] },
            ]
        }))
        .unwrap_err();

    assert!(
        err.message.contains("Circular dependency detected") || err.message.contains("circular"),
        "error should indicate cycle rejection: {}",
        err.message
    );
}

#[test]
fn test_hard_cycle_rejected_on_batch_merge() {
    let (tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-a.md",
                "---\nid: task-a\ntitle: Task A\ntype: task\nstatus: ready\ndepends_on: [task-b]\n---\n\n# Task A\n",
            ),
            (
                "tasks/task-b.md",
                "---\nid: task-b\ntitle: Task B\ntype: task\nstatus: ready\n---\n\n# Task B\n",
            ),
            (
                "tasks/task-c.md",
                "---\nid: task-c\ntitle: Task C\ntype: task\nstatus: ready\ndepends_on: [task-a]\n---\n\n# Task C\n",
            ),
        ]);

    // Merging task-c into task-b would give task-b a dependency on task-a.
    // But task-a already depends on task-b, which would create a cycle: task-b -> task-a -> task-b.
    let graph = server.graph.read();
    let summary = crate::batch_ops::duplicates::batch_merge(
        &graph,
        tmp.path(),
        "task-b",
        &["task-c".to_string()],
        false,
    );

    assert!(
        !summary.errors.is_empty(),
        "batch_merge should fail with cycle error"
    );
    assert!(
        summary.errors[0]
            .error
            .contains("circular dependency cycle")
            || summary.errors[0].error.contains("DAG"),
        "error should explain DAG cycle: {}",
        summary.errors[0].error
    );
    // A rejected merge must write nothing: the source keeps its status.
    let c_disk = std::fs::read_to_string(tmp.path().join("tasks/task-c.md")).unwrap();
    assert!(
        c_disk.contains("status: ready"),
        "rejected merge must not archive the source, got:\n{c_disk}"
    );
}

#[test]
fn test_hard_cycle_rejected_on_batch_create_epics() {
    let (tmp, server) = build_disk_backed_server(&[
            (
                "tasks/task-root.md",
                "---\nid: task-root\ntitle: Root Task\ntype: task\nstatus: ready\ndepends_on: [task-child]\n---\n\n# Root Task\n",
            ),
            (
                "tasks/task-child.md",
                "---\nid: task-child\ntitle: Child Task\ntype: task\nstatus: ready\n---\n\n# Child Task\n",
            ),
        ]);

    // Creating an epic under task-root that reparents task-child would mean:
    // task-child -> epic -> task-root.
    // But task-root depends on task-child, creating cycle: task-root -> task-child -> epic -> task-root.
    let graph = server.graph.read();
    let summary = crate::batch_ops::epics::batch_create_epics(
        &graph,
        tmp.path(),
        Some("task-root"),
        &[crate::batch_ops::epics::EpicDef {
            title: "Cycle Epic".to_string(),
            task_ids: vec!["task-child".to_string()],
            intent: None,
            id: Some("epic-cycle".to_string()),
            depends_on: vec![],
            body: None,
        }],
        false,
    );

    assert!(
        !summary.errors.is_empty(),
        "batch_create_epics should fail with cycle error"
    );
    assert!(
        summary.errors[0]
            .error
            .contains("circular dependency cycle")
            || summary.errors[0].error.contains("DAG"),
        "error should explain DAG cycle: {}",
        summary.errors[0].error
    );
}

#[test]
fn test_adhoc_release_with_uuid_session_id_and_long_summary_succeeds() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    write_test_polecat_yaml(root);

    let graph = GraphStore::build(&[], root);
    let store = VectorStore::new(3);
    let embedder = Embedder::new_dummy();
    let db_path = root.join("db");
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    let session_id = "00000000-0000-4000-8000-000000000001";
    let summary = "This is an extensive release summary for an ad-hoc session that implements important feature work and verifies everything end to end";
    let res = server.handle_release_task(&json!({
        "project": "adhoc-sessions",
        "session_id": session_id,
        "status": "done",
        "summary": summary,
        "completion_evidence": "All tests passed and verified",
    }));

    assert!(
        res.is_ok(),
        "ad-hoc release with UUID session_id and long summary must succeed, got error: {:?}",
        res.err()
    );
}

#[test]
fn test_decompose_subtask_create_error_leads_with_reason_and_brief_subject() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/epic-parent.md",
        "---\nid: epic-parent\ntitle: Epic Parent\ntype: epic\nstatus: ready\n---\n\n# Epic Parent\n",
    )]);

    let err = server
        .handle_decompose_task(&json!({
            "parent_id": "epic-parent",
            "subtasks": [
                {
                    "title": "Make the reasoning-steps design note the single source for the report-arguments",
                    "status": "invalid_status_xyz"
                }
            ]
        }))
        .unwrap_err();

    let msg = err.message.to_string();
    assert!(
        msg.starts_with("Failed: subtask "),
        "error must start with 'Failed: subtask ', got: {msg}"
    );
    let reason_pos = msg
        .find("Invalid status: invalid_status_xyz")
        .expect("error must include reason");
    let subject_pos = msg
        .find("Make the reasoning-steps")
        .expect("error must include subject");
    assert!(
        reason_pos < subject_pos,
        "reason ({reason_pos}) must precede subject ({subject_pos}) in: {msg}"
    );
    assert!(
        msg.contains("for 'Make the reasoning-steps design note ...'"),
        "subject must be named briefly with ellipsis, got: {msg}"
    );
}

#[test]
fn test_claim_task_wrong_type_leads_with_reason() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "notes/note-123.md",
        "---\nid: note-123\ntitle: Some Note\ntype: note\nstatus: ready\n---\n\n# Some Note\n",
    )]);

    let err = server
        .handle_claim_task(&json!({"id": "note-123"}))
        .unwrap_err();

    let msg = err.message.to_string();
    assert!(
        msg.starts_with("Failed: claim_task only works on template or task nodes"),
        "error must lead with operation and reason, got: {msg}"
    );
    assert!(
        msg.contains("got type 'knowledge' for 'note-123'"),
        "error must report actual type and id, got: {msg}"
    );
}

#[test]
fn test_claim_template_wrong_type_leads_with_reason() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/task-regular.md",
        "---\nid: task-regular\ntitle: Regular Task\ntype: task\nstatus: ready\n---\n\n# Regular Task\n",
    )]);

    let err = server.claim_template_instance("task-regular").unwrap_err();

    let msg = err.message.to_string();
    assert!(
        msg.starts_with("Failed: claim_task only works on template nodes"),
        "error must lead with operation and reason, got: {msg}"
    );
    assert!(
        msg.contains("got type 'task' for 'task-regular'"),
        "error must report actual type and id, got: {msg}"
    );
}

#[test]
fn test_release_completed_task_leads_with_reason() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/task-done.md",
        "---\nid: task-done\ntitle: Done Task\ntype: task\nstatus: done\n---\n\n# Done Task\n",
    )]);

    let err = server
        .handle_release_task(&json!({
            "id": "task-done",
            "status": "done",
            "summary": "Trying to release again",
            "completion_evidence": "already done",
        }))
        .unwrap_err();

    let msg = err.message.to_string();
    assert!(
        msg.starts_with("Failed: cannot release completed task"),
        "error must lead with operation and reason, got: {msg}"
    );
}

#[test]
fn test_decompose_duplicate_subtask_title_brief_subject() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/epic-parent.md",
        "---\nid: epic-parent\ntitle: Epic Parent\ntype: epic\nstatus: ready\n---\n\n# Epic Parent\n",
    )]);

    let long_title =
        "Make the reasoning-steps design note the single source for the report-arguments";
    let err = server
        .handle_decompose_task(&json!({
            "parent_id": "epic-parent",
            "subtasks": [
                { "title": long_title },
                { "title": long_title }
            ]
        }))
        .unwrap_err();

    let msg = err.message.to_string();
    assert!(
        msg.starts_with("Duplicate subtask title: 'Make the reasoning-steps design note ...'"),
        "duplicate title must name the subject briefly, got: {msg}"
    );
}

#[test]
fn test_recursive_close_child_failure_leads_with_reason() {
    let (tmp, server) = build_disk_backed_server(&[
        (
            "tasks/parent-task.md",
            "---\nid: parent-task\ntitle: Parent\ntype: task\nstatus: ready\n---\n\n# Parent\n",
        ),
        (
            "tasks/child-task.md",
            "---\nid: child-task\ntitle: Child\ntype: task\nstatus: ready\nparent: parent-task\n---\n\n# Child\n",
        ),
    ]);

    // Remove child file from disk so that child update_document fails
    let child_path = tmp.path().join("tasks/child-task.md");
    std::fs::remove_file(&child_path).unwrap();

    let err = server
        .handle_complete_task(&json!({
            "id": "parent-task",
            "completion_evidence": "Parent done",
            "recursive": true,
        }))
        .unwrap_err();

    let msg = err.message.to_string();
    assert!(
        msg.starts_with("Failed: recursively close child task"),
        "error must lead with operation and reason, got: {msg}"
    );
    assert!(
        msg.contains("for 'child-task'"),
        "error must name target child task, got: {msg}"
    );
}

#[test]
fn test_delete_type_guard_mismatch_leads_with_reason() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/task-test.md",
        "---\nid: task-test\ntitle: Task Test\ntype: task\nstatus: ready\n---\n\n# Task Test\n",
    )]);

    let err = server
        .handle_delete_document(&json!({
            "id": "task-test",
            "type": "memory",
        }))
        .unwrap_err();

    let msg = err.message.to_string();
    assert!(
        msg.starts_with("Failed: type guard mismatch for document task-test"),
        "error must lead with operation and reason, got: {msg}"
    );
}

#[test]
fn test_create_task_reports_actual_written_id_on_hex_title() {
    let (_tmp, server) = build_disk_backed_server(&[]);

    // Title contains an 8-hex string (18585412).
    // On unpatched code, the regex in handle_create_task greedily matched past the real ID
    // into the slug (aops_<hash>_fix_18585412), causing get_task to fail and returning
    // the "not yet visible in graph" error with the bogus ID instead of a success result.
    let res = server.handle_create_task(&json!({
        "title": "Fix 18585412 in parser",
        "slug": "sample-18585412",
        "type": "task",
        "project": "aops",
        "parent": "aops",
        "allow_missing_parent": true,
    }));

    // Find the file written on disk to inspect the actual ID in its frontmatter
    let files = crate::pkb::scan_directory(&server.pkb_root);
    let task_file = files
        .iter()
        .find(|p| p.to_string_lossy().contains("18585412"))
        .expect("task file must be written to disk");
    let written_doc = crate::pkb::parse_file(task_file).expect("file must be parseable");
    let actual_written_id = written_doc.id();

    // 1. Success result: create_task must succeed (Ok), not fail with not-yet-visible error
    assert!(
        res.is_ok(),
        "create_task must succeed with Ok, but failed with: {:?}",
        res.as_ref().err().map(|e| &e.message)
    );
    let ok_res = res.unwrap();
    let text = ok_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let val: serde_json::Value = serde_json::from_str(&text).unwrap();
    let returned_id = val.get("id").and_then(|v| v.as_str()).unwrap();

    // 2. Returned ID must equal the actual written document ID from frontmatter,
    // not a regex-mangled stem.
    assert_eq!(
        returned_id, actual_written_id,
        "returned ID '{returned_id}' must match actual written document ID '{actual_written_id}'"
    );
    assert!(
        !returned_id.contains("18585412"),
        "returned ID '{returned_id}' must not contain hex slug fragment '18585412'"
    );
}

#[test]
fn test_decompose_subtasks_report_actual_written_id_on_hex_title() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/parent.md",
        "---\nid: parent\ntitle: Parent\ntype: task\nstatus: ready\n---\n",
    )]);

    let res = server
        .handle_decompose_task(&json!({
            "parent_id": "parent",
            "subtasks": [
                {
                    "title": "Fix 18585412 in parser",
                    "type": "task",
                    "project": "aops",
                }
            ]
        }))
        .unwrap();

    let text = res.content[0].as_text().unwrap().text.clone();
    let files = crate::pkb::scan_directory(&server.pkb_root);
    let subtask_file = files
        .iter()
        .find(|p| p.to_string_lossy().contains("18585412"))
        .expect("subtask file must be written to disk");
    let doc = crate::pkb::parse_file(subtask_file).expect("file must be parseable");
    let actual_id = doc.id();

    assert!(
        text.contains(&format!("- `{actual_id}` — ")),
        "output must contain the actual written subtask ID '{actual_id}', got:\n{text}"
    );
    assert!(
        !text.contains("18585412`"),
        "output ID must not absorb hex slug suffix"
    );
}

#[test]
fn test_create_task_link_quantum_word_and_float_stored_and_indexed() {
    let (_tmp, server) = build_disk_backed_server(&[
        (
            "tasks/parent-task.md",
            "---\nid: parent-task\ntitle: Parent Task\ntype: task\nstatus: ready\n---\n\n# Parent Task\n",
        ),
        (
            "tasks/target-a.md",
            "---\nid: target-a\ntitle: Target A\ntype: target\nstatus: open\nworth: 0.8\n---\n\n# Target A\n",
        ),
        (
            "tasks/target-b.md",
            "---\nid: target-b\ntitle: Target B\ntype: target\nstatus: open\nworth: 0.5\n---\n\n# Target B\n",
        ),
    ]);

    let res = server
        .handle_create_task(&json!({
            "title": "Task with Word and Float Quantum",
            "slug": "quantum-task",
            "type": "task",
            "parent": "parent-task",
            "links": [
                {
                    "to": "target-a",
                    "label": "serves",
                    "quantum": "most",
                    "probability": 0.85,
                    "set_by": "agent-proposed"
                },
                {
                    "to": "target-b",
                    "label": "serves",
                    "quantum": 0.75,
                    "probability": 0.5,
                    "set_by": "agent-proposed"
                }
            ]
        }))
        .unwrap();

    let text = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let created: serde_json::Value = serde_json::from_str(&text).unwrap();
    let task_id = created.get("id").and_then(|v| v.as_str()).unwrap();

    let get_res = server.handle_get_task(&json!({ "id": task_id })).unwrap();
    let get_text = get_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let task: serde_json::Value = serde_json::from_str(&get_text).unwrap();

    let links_out = task.get("links_out").and_then(|v| v.as_array()).unwrap();
    let link_a = links_out
        .iter()
        .find(|l| l.get("to").and_then(|v| v.as_str()) == Some("target-a"))
        .unwrap();
    let link_b = links_out
        .iter()
        .find(|l| l.get("to").and_then(|v| v.as_str()) == Some("target-b"))
        .unwrap();

    // "most" maps to 0.60
    assert_eq!(
        link_a.get("quantum").and_then(|v| v.as_f64()),
        Some(0.60),
        "Link with word 'most' should read back as quantum 0.60"
    );
    let strength_a = link_a.get("strength").and_then(|v| v.as_f64()).unwrap();
    assert!(
        (strength_a - 0.60 * 0.85).abs() < 1e-9,
        "Link A strength should be quantum * probability = 0.60 * 0.85 = 0.51, got {strength_a}"
    );

    // 0.75 maps to 0.75
    assert_eq!(
        link_b.get("quantum").and_then(|v| v.as_f64()),
        Some(0.75),
        "Link with float 0.75 should read back as quantum 0.75"
    );
    let strength_b = link_b.get("strength").and_then(|v| v.as_f64()).unwrap();
    assert!(
        (strength_b - 0.75 * 0.5).abs() < 1e-9,
        "Link B strength should be quantum * probability = 0.75 * 0.5 = 0.375, got {strength_b}"
    );
}

#[test]
fn test_update_task_link_quantum_reflected_without_restart() {
    let (_tmp, server) = build_disk_backed_server(&[
        (
            "tasks/target-a.md",
            "---\nid: target-a\ntitle: Target A\ntype: target\nstatus: open\nworth: 0.8\n---\n\n# Target A\n",
        ),
        (
            "tasks/task-existing.md",
            "---\nid: task-existing\ntitle: Existing Task\ntype: task\nstatus: ready\nlinks:\n  - to: target-a\n    label: serves\n    quantum: 0.25\n    probability: 0.8\n    set_by: agent-proposed\n---\n\n# Existing Task\n",
        ),
    ]);

    // Update link quantum to 0.75
    server
        .handle_update_task(&json!({
            "id": "task-existing",
            "updates": {
                "links": [
                    {
                        "to": "target-a",
                        "label": "serves",
                        "quantum": 0.75,
                        "probability": 0.8,
                        "set_by": "agent-proposed"
                    }
                ]
            }
        }))
        .unwrap();

    // Verify graph reflects the update immediately without server restart
    let get_updated = server
        .handle_get_task(&json!({ "id": "task-existing" }))
        .unwrap();
    let get_updated_text = get_updated
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let task_updated: serde_json::Value = serde_json::from_str(&get_updated_text).unwrap();
    let links_updated = task_updated
        .get("links_out")
        .and_then(|v| v.as_array())
        .unwrap();
    let link_updated = links_updated
        .iter()
        .find(|l| l.get("to").and_then(|v| v.as_str()) == Some("target-a"))
        .unwrap();
    assert_eq!(
        link_updated.get("quantum").and_then(|v| v.as_f64()),
        Some(0.75),
        "Updated link should reflect new quantum 0.75 without restart"
    );
    let strength_updated = link_updated
        .get("strength")
        .and_then(|v| v.as_f64())
        .unwrap();
    assert!(
        (strength_updated - 0.75 * 0.8).abs() < 1e-9,
        "Updated link strength should be 0.75 * 0.8 = 0.6, got {strength_updated}"
    );
}

#[test]
fn test_create_task_rejects_follow_up_tasks() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/task-root.md",
        "---\nid: task-root\ntitle: Root Task\ntype: task\nstatus: ready\n---\n\n# Root Task\n",
    )]);

    let res = server.dispatch_tool_sync(
        "create_task",
        &json!({
            "title": "New Task With Follow Ups",
            "slug": "new-task-with-follow-ups",
            "parent": "task-root",
            "project": "proj",
            "follow_up_tasks": ["task-root"]
        }),
    );

    let err = res.expect_err("create_task must reject follow_up_tasks");
    assert!(
        err.message.contains("follow_up_tasks"),
        "error message must mention follow_up_tasks, got: {}",
        err.message
    );
}

#[test]
fn test_update_task_rejects_follow_up_tasks() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/task-target.md",
        "---\nid: task-target\ntitle: Target Task\ntype: task\nstatus: ready\n---\n\n# Target Task\n",
    )]);

    // Nested form
    let res_nested = server.handle_update_task(&json!({
        "id": "task-target",
        "updates": {
            "follow_up_tasks": ["task-other"]
        }
    }));
    let err_nested = res_nested.expect_err("update_task (nested) must reject follow_up_tasks");
    assert!(
        err_nested.message.contains("follow_up_tasks")
            && err_nested.message.contains("no longer supported"),
        "error must explain follow_up_tasks is no longer supported, got: {}",
        err_nested.message
    );

    // Flat form
    let res_flat = server.handle_update_task(&json!({
        "id": "task-target",
        "follow_up_tasks": ["task-other"]
    }));
    let err_flat = res_flat.expect_err("update_task (flat) must reject follow_up_tasks");
    assert!(
        err_flat.message.contains("follow_up_tasks")
            && err_flat.message.contains("no longer supported"),
        "error must explain follow_up_tasks is no longer supported, got: {}",
        err_flat.message
    );
}

#[test]
fn test_release_task_rejects_follow_up_tasks() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/task-rel.md",
        "---\nid: task-rel\ntitle: Release Task Test\ntype: task\nstatus: ready\n---\n\n## Acceptance\n- [x] Done\n",
    )]);

    let res = server.handle_release_task(&json!({
        "id": "task-rel",
        "status": "done",
        "summary": "Completed work cleanly",
        "follow_up_tasks": ["task-nonexistent"]
    }));

    let err = res.expect_err("release_task must reject follow_up_tasks");
    assert!(
        err.message.contains("follow_up_tasks") && err.message.contains("no longer supported"),
        "error must explain follow_up_tasks is no longer supported, got: {}",
        err.message
    );
}

#[test]
fn test_schemas_do_not_expose_follow_up_tasks() {
    let tools = PkbSearchServer::get_published_tools();

    // Check create_task schema
    let create_tool = tools
        .iter()
        .find(|t| t.name == "create_task")
        .expect("create_task tool exists");
    let create_schema = serde_json::to_string(&create_tool.input_schema).unwrap();
    assert!(
        !create_schema.contains("follow_up_tasks"),
        "create_task input schema must not expose follow_up_tasks"
    );

    // Check update_task schema
    let update_tool = tools
        .iter()
        .find(|t| t.name == "update_task")
        .expect("update_task tool exists");
    let update_schema = serde_json::to_string(&update_tool.input_schema).unwrap();
    assert!(
        !update_schema.contains("follow_up_tasks"),
        "update_task input schema must not expose follow_up_tasks"
    );

    // Check release_task schema
    let release_tool = tools
        .iter()
        .find(|t| t.name == "release_task")
        .expect("release_task tool exists");
    let release_schema = serde_json::to_string(&release_tool.input_schema).unwrap();
    assert!(
        !release_schema.contains("follow_up_tasks"),
        "release_task input schema must not expose follow_up_tasks"
    );

    // Check get_task output schema
    let get_task_out = PkbSearchServer::output_schema_for_tool("get_task");
    let get_task_schema = serde_json::to_string(&get_task_out).unwrap();
    assert!(
        !get_task_schema.contains("follow_up_tasks"),
        "get_task output schema must not expose follow_up_tasks"
    );
}

// ── Include diff in PKB write responses for edit_body and update_body ──

#[test]
fn test_update_body_response_includes_diff() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/task-diff1.md",
        "---\nid: task-diff1\ntitle: Diff Test\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\nLine 1\nLine 2\n",
    )]);

    let res = server
        .handle_update_body(&json!({
            "id": "task-diff1",
            "new_body": "Line 1\nLine 2 updated\nLine 3\n",
        }))
        .expect("update_body must succeed");

    let text = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let j: serde_json::Value = serde_json::from_str(&text).expect("response must be JSON");
    let diff = j
        .get("diff")
        .and_then(|v| v.as_str())
        .expect("diff field must be present in response");
    assert!(diff.contains("--- a/task-diff1"));
    assert!(diff.contains("+++ b/task-diff1"));
    assert!(diff.contains("-Line 2"));
    assert!(diff.contains("+Line 2 updated"));
    assert!(diff.contains("+Line 3"));

    // Also verify structured_content carries diff
    let structured = res
        .structured_content
        .expect("structured_content must exist");
    assert_eq!(structured.get("diff").and_then(|v| v.as_str()), Some(diff));
}

#[test]
fn test_edit_body_response_includes_diff() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/task-diff2.md",
        "---\nid: task-diff2\ntitle: Diff Test 2\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\nInitial line.\nSecond line.\n",
    )]);

    let diff_input = "@@ ... @@\n-Second line.\n+Updated second line.\n";
    let res = server
        .handle_edit_body(&json!({
            "id": "task-diff2",
            "diff": diff_input,
        }))
        .expect("edit_body must succeed");

    let text = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let j: serde_json::Value = serde_json::from_str(&text).expect("response must be JSON");
    let diff = j
        .get("diff")
        .and_then(|v| v.as_str())
        .expect("diff field must be present in response");
    assert!(diff.contains("--- a/task-diff2"));
    assert!(diff.contains("+++ b/task-diff2"));
    assert!(diff.contains("-Second line."));
    assert!(diff.contains("+Updated second line."));
}

#[test]
fn test_edit_body_dry_run_response_includes_diff() {
    let (tmp, server) = build_disk_backed_server(&[(
        "tasks/task-diff3.md",
        "---\nid: task-diff3\ntitle: Diff Test 3\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\nInitial line.\nSecond line.\n",
    )]);

    let diff_input = "@@ ... @@\n-Second line.\n+Mutated second line.\n";
    let res = server
        .handle_edit_body(&json!({
            "id": "task-diff3",
            "diff": diff_input,
            "dry_run": true,
        }))
        .expect("edit_body dry_run must succeed");

    let text = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let j: serde_json::Value = serde_json::from_str(&text).expect("response must be JSON");
    let diff = j
        .get("diff")
        .and_then(|v| v.as_str())
        .expect("diff field must be present in dry_run response");
    assert!(diff.contains("--- a/task-diff3"));
    assert!(diff.contains("+++ b/task-diff3"));
    assert!(diff.contains("-Second line."));
    assert!(diff.contains("+Mutated second line."));

    // Ensure disk was untouched in dry_run
    let disk_content = std::fs::read_to_string(tmp.path().join("tasks/task-diff3.md")).unwrap();
    assert!(disk_content.contains("Second line."));
    assert!(!disk_content.contains("Mutated second line."));
}

#[test]
fn test_edit_alias_tool_dispatch_includes_diff() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/task-diff4.md",
        "---\nid: task-diff4\ntitle: Diff Test 4\ntype: task\nstatus: ready\ncreated: 2026-07-23T10:00:00+00:00\n---\n\nInitial line.\nSecond line.\n",
    )]);

    let diff_input = "@@ ... @@\n-Second line.\n+Dispatched second line.\n";
    let res = server
        .dispatch_tool_sync(
            "edit",
            &json!({
                "id": "task-diff4",
                "diff": diff_input,
            }),
        )
        .expect("dispatch_tool_sync('edit') must succeed");

    let text = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let j: serde_json::Value = serde_json::from_str(&text).expect("response must be JSON");
    let diff = j
        .get("diff")
        .and_then(|v| v.as_str())
        .expect("diff field must be present in edit dispatch response");
    assert!(diff.contains("--- a/task-diff4"));
    assert!(diff.contains("+++ b/task-diff4"));
    assert!(diff.contains("-Second line."));
    assert!(diff.contains("+Dispatched second line."));
}

#[test]
fn test_output_schema_for_update_body_and_edit_body_declares_diff() {
    let update_schema = PkbSearchServer::output_schema_for_tool("update_body");
    let update_val = serde_json::to_value(&update_schema).unwrap();
    assert_eq!(
        update_val
            .pointer("/properties/diff/type")
            .and_then(|v| v.as_str()),
        Some("string"),
        "update_body output schema must declare diff property as string: {update_val:?}"
    );

    let edit_body_schema = PkbSearchServer::output_schema_for_tool("edit_body");
    let edit_body_val = serde_json::to_value(&edit_body_schema).unwrap();
    assert_eq!(
        edit_body_val
            .pointer("/properties/diff/type")
            .and_then(|v| v.as_str()),
        Some("string"),
        "edit_body output schema must declare diff property as string: {edit_body_val:?}"
    );

    let edit_schema = PkbSearchServer::output_schema_for_tool("edit");
    let edit_val = serde_json::to_value(&edit_schema).unwrap();
    assert_eq!(
        edit_val
            .pointer("/properties/diff/type")
            .and_then(|v| v.as_str()),
        Some("string"),
        "edit alias output schema must declare diff property as string: {edit_val:?}"
    );
}

#[test]
fn test_update_task_schema_advertises_no_field_the_validator_rejects_by_name() {
    // Class guard (#859): a field listed in the advertised update_task schema
    // must never be one `validate_update_field` rejects outright. Reserved
    // computed keywords (blocked, superseded_by) and removed ones must not
    // be advertised.
    let tools = PkbSearchServer::get_all_tools();
    let tool = tools
        .iter()
        .find(|t| t.name.as_ref() == "update_task")
        .expect("update_task tool should exist");
    let schema = serde_json::Value::Object((*tool.input_schema).clone());
    let props = schema["properties"]
        .as_object()
        .expect("properties must exist");
    for key in props.keys() {
        for probe in [json!("x"), json!(["x"]), json!([{"to": "x"}]), json!(true)] {
            if let Err(msg) = crate::document_crud::validate_update_field(key, &probe) {
                assert!(
                    !msg.contains("reserved computed keyword")
                        && !msg.contains("no longer supported"),
                    "update_task schema advertises '{key}' but the validator rejects it: {msg}"
                );
            }
        }
        if props[key]["type"] == "array" && props[key]["items"]["type"] == "object" {
            crate::document_crud::validate_update_field(key, &json!([{"to": "x"}])).unwrap_or_else(
                |msg| {
                    panic!(
                        "update_task schema declares '{key}' as array of objects, but validator rejected valid probe: {msg}"
                    )
                },
            );
        }
    }
}

#[test]
fn test_update_task_add_links_preserves_surviving_attribution_and_enforces_agent_rules() {
    let (tmp, server) = build_disk_backed_server(&[
        (
            "tasks/parent-epic.md",
            "---\nid: parent-epic\ntitle: Parent Epic\ntype: epic\nstatus: active\n---\n\n# Parent\n",
        ),
        (
            "tasks/dep-task.md",
            "---\nid: dep-task\ntitle: Dep Task\ntype: task\nstatus: ready\n---\n\n# Dep\n",
        ),
        (
            "tasks/target-a.md",
            "---\nid: target-a\ntitle: Target A\ntype: target\nstatus: open\nworth: 0.8\n---\n\n# A\n",
        ),
        (
            "tasks/target-b.md",
            "---\nid: target-b\ntitle: Target B\ntype: target\nstatus: open\nworth: 0.5\n---\n\n# B\n",
        ),
        (
            "tasks/target-c.md",
            "---\nid: target-c\ntitle: Target C\ntype: target\nstatus: open\nworth: 0.3\n---\n\n# C\n",
        ),
        (
            "tasks/target-d.md",
            "---\nid: target-d\ntitle: Target D\ntype: target\nstatus: open\nworth: 0.6\n---\n\n# D\n",
        ),
        (
            "tasks/target-e.md",
            "---\nid: target-e\ntitle: Target E\ntype: target\nstatus: open\nworth: 0.7\n---\n\n# E\n",
        ),
        (
            "tasks/task-links.md",
            concat!(
                "---\n",
                "id: task-links\n",
                "title: Links Task\n",
                "type: task\n",
                "status: ready\n",
                "parent: parent-epic\n",
                "depends_on:\n",
                "  - dep-task\n",
                "links:\n",
                "  - to: target-a\n",
                "    label: serves\n",
                "    quantum: 0.8\n",
                "    set_by: nic\n",
                "  - to: target-b\n",
                "    label: supports\n",
                "    quantum: 0.4\n",
                "    set_by: migrated\n",
                "  - to: target-c\n",
                "    label: serves\n",
                "    quantum: most\n",
                "---\n\n# Links Task\n",
            ),
        ),
    ]);

    let task_path = tmp.path().join("tasks/task-links.md");

    // 1. Non-dashboard agent adds a new link via _add_links
    server
        .handle_update_task(&json!({
            "id": "task-links",
            "updates": {
                "_add_links": [
                    { "to": "target-d", "label": "serves", "quantum": 0.5 }
                ]
            }
        }))
        .expect("_add_links must succeed");

    let disk_after = std::fs::read_to_string(&task_path).unwrap();
    assert!(
        !disk_after.contains("_add_links"),
        "_add_links must never be persisted as a raw frontmatter key:\n{disk_after}"
    );
    let parsed = crate::pkb::parse_file_relative(&task_path, tmp.path()).unwrap();
    let fm = parsed.frontmatter.as_ref().unwrap();
    let links_arr = fm["links"].as_array().unwrap();
    assert_eq!(
        links_arr.len(),
        4,
        "only explicit links should be in frontmatter links (never mapped parent/depends_on): {links_arr:?}"
    );
    let link_a = links_arr.iter().find(|l| l["to"] == "target-a").unwrap();
    assert_eq!(
        link_a["set_by"], "nic",
        "surviving nic attribution must be preserved"
    );
    let link_b = links_arr.iter().find(|l| l["to"] == "target-b").unwrap();
    assert_eq!(
        link_b["set_by"], "migrated",
        "surviving migrated attribution must be preserved"
    );
    let link_c = links_arr.iter().find(|l| l["to"] == "target-c").unwrap();
    assert!(
        link_c.get("set_by").is_none(),
        "omitted set_by must remain omitted on disk"
    );
    assert_eq!(
        link_c["quantum"], "most",
        "existing quantum word must remain verbatim"
    );
    let link_d = links_arr.iter().find(|l| l["to"] == "target-d").unwrap();
    assert_eq!(
        link_d["set_by"], "agent-proposed",
        "newly added agent link must default to agent-proposed"
    );

    // Verify get_task links_out attributions match
    let get_res = server
        .handle_get_task(&json!({ "id": "task-links" }))
        .unwrap();
    let get_text: String = get_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let task_json: serde_json::Value = serde_json::from_str(&get_text).unwrap();
    let links_out = task_json["links_out"].as_array().unwrap();
    assert_eq!(
        links_out.iter().find(|l| l["to"] == "target-c").unwrap()["set_by"],
        "unattributed"
    );
    assert_eq!(
        links_out.iter().find(|l| l["to"] == "target-d").unwrap()["set_by"],
        "agent-proposed"
    );

    // 2. Non-dashboard agent cannot forge set_by: "nic" (or case/whitespace variants) via _add_links
    for bad_set_by in ["nic", "Nic", " nic "] {
        let forge_err = server
            .handle_update_task(&json!({
                "id": "task-links",
                "_add_links": [
                    { "to": "target-e", "label": "serves", "quantum": 0.9, "set_by": bad_set_by }
                ]
            }))
            .expect_err("agent forging nic attribution in _add_links must fail");
        assert_eq!(forge_err.code, ErrorCode::INVALID_PARAMS);
    }

    // 3. Adding duplicate (to, label) does not duplicate or overwrite surviving nic attribution
    server
        .handle_update_task(&json!({
            "id": "task-links",
            "_add_links": [
                { "to": "target-a", "label": "serves", "quantum": 0.1 }
            ]
        }))
        .expect("idempotent duplicate _add_links should succeed cleanly");
    let parsed_dup = crate::pkb::parse_file_relative(&task_path, tmp.path()).unwrap();
    let links_dup = parsed_dup.frontmatter.as_ref().unwrap()["links"]
        .as_array()
        .unwrap();
    assert_eq!(links_dup.len(), 4, "duplicate edge must not be added");
    assert_eq!(
        links_dup.iter().find(|l| l["to"] == "target-a").unwrap()["set_by"],
        "nic",
        "existing nic link must not be overwritten"
    );

    // 4. Dashboard client can add set_by: "nic" via _add_links
    server
        .handle_update_task(&json!({
            "id": "task-links",
            "_client": "overwhelm-dashboard",
            "_add_links": [
                { "to": "target-e", "label": "serves", "quantum": 0.9, "set_by": "nic" }
            ]
        }))
        .expect("dashboard _add_links with set_by: nic must succeed");
    let parsed_dash = crate::pkb::parse_file_relative(&task_path, tmp.path()).unwrap();
    let links_dash = parsed_dash.frontmatter.as_ref().unwrap()["links"]
        .as_array()
        .unwrap();
    assert_eq!(links_dash.len(), 5);
    assert_eq!(
        links_dash.iter().find(|l| l["to"] == "target-e").unwrap()["set_by"],
        "nic"
    );
}

#[test]
fn test_update_task_remove_links_matches_target_and_label_while_preserving_attribution() {
    let (tmp, server) = build_disk_backed_server(&[
        (
            "tasks/parent-epic.md",
            "---\nid: parent-epic\ntitle: Parent Epic\ntype: epic\nstatus: active\n---\n\n# Parent\n",
        ),
        (
            "tasks/dep-task.md",
            "---\nid: dep-task\ntitle: Dep Task\ntype: task\nstatus: ready\n---\n\n# Dep\n",
        ),
        (
            "tasks/target-a.md",
            "---\nid: target-a\ntitle: Target A\ntype: target\nstatus: open\nworth: 0.8\n---\n\n# A\n",
        ),
        (
            "tasks/target-b.md",
            "---\nid: target-b\ntitle: Target B\ntype: target\nstatus: open\nworth: 0.5\n---\n\n# B\n",
        ),
        (
            "tasks/task-rem.md",
            concat!(
                "---\n",
                "id: task-rem\n",
                "title: Remove Links Task\n",
                "type: task\n",
                "status: ready\n",
                "parent: parent-epic\n",
                "depends_on:\n",
                "  - dep-task\n",
                "links:\n",
                "  - to: target-a\n",
                "    label: serves\n",
                "    quantum: 0.8\n",
                "    set_by: nic\n",
                "  - to: target-b\n",
                "    label: supports\n",
                "    quantum: 0.4\n",
                "    set_by: migrated\n",
                "  - to: target-b\n",
                "    label: serves\n",
                "    quantum: 0.3\n",
                "    set_by: agent-proposed\n",
                "---\n\n# Remove Links Task\n",
            ),
        ),
    ]);

    let task_path = tmp.path().join("tasks/task-rem.md");

    // 1. Remove only target-b/serves (preserving target-b/supports and target-a/serves)
    server
        .handle_update_task(&json!({
            "id": "task-rem",
            "_remove_links": [
                { "to": "target-b", "label": "serves" }
            ]
        }))
        .expect("_remove_links specific label must succeed");

    let parsed1 = crate::pkb::parse_file_relative(&task_path, tmp.path()).unwrap();
    let links1 = parsed1.frontmatter.as_ref().unwrap()["links"]
        .as_array()
        .unwrap();
    assert_eq!(
        links1.len(),
        2,
        "only target-b/serves should be removed: {links1:?}"
    );
    assert_eq!(
        links1.iter().find(|l| l["to"] == "target-a").unwrap()["set_by"],
        "nic"
    );
    assert_eq!(
        links1.iter().find(|l| l["to"] == "target-b").unwrap()["set_by"],
        "migrated"
    );
    assert_eq!(
        links1.iter().find(|l| l["to"] == "target-b").unwrap()["label"],
        "supports"
    );

    // 2. Non-dashboard agent removes a link passing full object including set_by: "nic"
    server
        .handle_update_task(&json!({
            "id": "task-rem",
            "_remove_links": [
                { "to": "target-a", "label": "serves", "quantum": 0.8, "set_by": "nic" }
            ]
        }))
        .expect("agent removing a link while passing set_by: nic selector must succeed");

    let parsed2 = crate::pkb::parse_file_relative(&task_path, tmp.path()).unwrap();
    let links2 = parsed2.frontmatter.as_ref().unwrap()["links"]
        .as_array()
        .unwrap();
    assert_eq!(links2.len(), 1);
    assert_eq!(links2[0]["to"], "target-b");
    assert_eq!(links2[0]["set_by"], "migrated");

    // 3. Remove last remaining link by target only (omitted label acts as wildcard); "links" key must be removed entirely
    server
        .handle_update_task(&json!({
            "id": "task-rem",
            "_remove_links": [
                { "to": "target-b" }
            ]
        }))
        .expect("removing last link must succeed");

    let disk3 = std::fs::read_to_string(&task_path).unwrap();
    assert!(
        !disk3.contains("links:"),
        "empty links key must be removed from frontmatter, never written as `links: []`:\n{disk3}"
    );
    let parsed3 = crate::pkb::parse_file_relative(&task_path, tmp.path()).unwrap();
    assert!(
        parsed3.frontmatter.as_ref().unwrap().get("links").is_none(),
        "frontmatter must not contain links key after removing last link"
    );

    // 4. Removing a non-existent link is a clean no-op
    let noop_res = server
        .handle_update_task(&json!({
            "id": "task-rem",
            "_remove_links": [
                { "to": "target-nonexistent" }
            ]
        }))
        .expect("removing non-existent link must be a no-op");
    let noop_text: String = noop_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(
        noop_text.contains("unchanged"),
        "removing absent link must return unchanged: {noop_text}"
    );
}

#[test]
fn test_update_task_links_empty_array_removes_frontmatter_key() {
    let (tmp, server) = build_disk_backed_server(&[(
        "tasks/task-clear.md",
        concat!(
            "---\n",
            "id: task-clear\n",
            "title: Clear Links Task\n",
            "type: task\n",
            "status: ready\n",
            "links:\n",
            "  - to: target-a\n",
            "    label: serves\n",
            "    quantum: 0.5\n",
            "    set_by: agent-proposed\n",
            "---\n\n# Clear Links Task\n",
        ),
    )]);

    server
        .handle_update_task(&json!({
            "id": "task-clear",
            "links": []
        }))
        .expect("links: [] must succeed");

    let disk = std::fs::read_to_string(tmp.path().join("tasks/task-clear.md")).unwrap();
    assert!(
        !disk.contains("links:"),
        "links: [] must remove links key from frontmatter:\n{disk}"
    );
}

#[test]
fn test_update_task_atomic_remove_and_add_links_and_conflict_rejection() {
    let (tmp, server) = build_disk_backed_server(&[
        (
            "tasks/target-a.md",
            "---\nid: target-a\ntitle: Target A\ntype: target\nstatus: open\nworth: 0.8\n---\n\n# A\n",
        ),
        (
            "tasks/target-b.md",
            "---\nid: target-b\ntitle: Target B\ntype: target\nstatus: open\nworth: 0.5\n---\n\n# B\n",
        ),
        (
            "tasks/target-c.md",
            "---\nid: target-c\ntitle: Target C\ntype: target\nstatus: open\nworth: 0.4\n---\n\n# C\n",
        ),
        (
            "tasks/task-atomic.md",
            concat!(
                "---\n",
                "id: task-atomic\n",
                "title: Atomic Links Task\n",
                "type: task\n",
                "status: ready\n",
                "links:\n",
                "  - to: target-a\n",
                "    label: serves\n",
                "    quantum: 0.5\n",
                "    set_by: agent-proposed\n",
                "  - to: target-c\n",
                "    label: serves\n",
                "    quantum: 0.5\n",
                "    set_by: nic\n",
                "---\n\n# Atomic Links Task\n",
            ),
        ),
    ]);

    let task_path = tmp.path().join("tasks/task-atomic.md");

    server
        .handle_update_task(&json!({
            "id": "task-atomic",
            "updates": {
                "_remove_links": [{ "to": "target-a", "label": "serves" }],
                "_add_links": [{ "to": "target-b", "label": "serves", "quantum": 0.7 }]
            }
        }))
        .expect("atomic _remove_links + _add_links in one call must succeed");

    let parsed = crate::pkb::parse_file_relative(&task_path, tmp.path()).unwrap();
    let links = parsed.frontmatter.as_ref().unwrap()["links"]
        .as_array()
        .unwrap();
    assert_eq!(links.len(), 2);
    assert_eq!(
        links.iter().find(|l| l["to"] == "target-c").unwrap()["set_by"],
        "nic"
    );
    assert_eq!(
        links.iter().find(|l| l["to"] == "target-b").unwrap()["set_by"],
        "agent-proposed"
    );

    let conflict_err = server
        .handle_update_task(&json!({
            "id": "task-atomic",
            "links": [],
            "_add_links": [{ "to": "target-a", "label": "serves" }]
        }))
        .expect_err("combining links and _add_links must fail");
    assert_eq!(conflict_err.code, ErrorCode::INVALID_PARAMS);
}

#[test]
fn test_update_task_from_direction_links_add_and_remove() {
    let (tmp, server) = build_disk_backed_server(&[(
        "tasks/task-dir.md",
        "---\nid: task-dir\ntitle: Direction Task\ntype: task\nstatus: ready\n---\n\n# Direction\n",
    )]);

    let task_path = tmp.path().join("tasks/task-dir.md");

    server
        .handle_update_task(&json!({
            "id": "task-dir",
            "_add_links": [
                { "from": "dep-task", "label": "needs", "quantum": 0.9 },
                { "to": "dep-task", "label": "serves", "quantum": 0.4 }
            ]
        }))
        .expect("adding from and to links to same peer must succeed");
    server
        .handle_update_task(&json!({
            "id": "task-dir",
            "_remove_links": [
                { "from": "dep-task", "label": "needs" }
            ]
        }))
        .expect("removing from link must succeed");

    let parsed = crate::pkb::parse_file_relative(&task_path, tmp.path()).unwrap();
    let links = parsed.frontmatter.as_ref().unwrap()["links"]
        .as_array()
        .unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(
        links[0]["to"], "dep-task",
        "to link must survive removing from link"
    );
}

#[test]
fn test_update_task_rejects_invalid_link_delta_selectors() {
    let (_tmp, server) = build_disk_backed_server(&[(
        "tasks/task-val.md",
        "---\nid: task-val\ntitle: Validation Task\ntype: task\nstatus: ready\n---\n\n# Validation\n",
    )]);

    let null_rem_err = server
        .handle_update_task(&json!({
            "id": "task-val",
            "_remove_links": null
        }))
        .expect_err("_remove_links: null must fail");
    assert_eq!(null_rem_err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        null_rem_err.message.contains("_remove_links"),
        "error must name _remove_links: {}",
        null_rem_err.message
    );

    let null_add_err = server
        .handle_update_task(&json!({
            "id": "task-val",
            "_add_links": null
        }))
        .expect_err("_add_links: null must fail");
    assert_eq!(null_add_err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        null_add_err.message.contains("_add_links"),
        "error must name _add_links: {}",
        null_add_err.message
    );

    let bad_sel_err = server
        .handle_update_task(&json!({
            "id": "task-val",
            "_remove_links": [{ "label": "serves" }]
        }))
        .expect_err("_remove_links without to/from must fail");
    assert_eq!(bad_sel_err.code, ErrorCode::INVALID_PARAMS);
    assert!(bad_sel_err.message.contains("_remove_links"));

    let bad_lbl_err = server
        .handle_update_task(&json!({
            "id": "task-val",
            "_remove_links": [{ "to": "dep-task", "label": "bogus" }]
        }))
        .expect_err("_remove_links with unknown label must fail");
    assert_eq!(bad_lbl_err.code, ErrorCode::INVALID_PARAMS);
    assert!(bad_lbl_err.message.contains("_remove_links"));

    let bad_add_lbl_err = server
        .handle_update_task(&json!({
            "id": "task-val",
            "_add_links": [{ "to": "target-a", "label": "bogus" }]
        }))
        .expect_err("_add_links with unknown label must fail");
    assert_eq!(bad_add_lbl_err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        bad_add_lbl_err.message.contains("_add_links[0].label"),
        "error must name _add_links, got: {}",
        bad_add_lbl_err.message
    );

    let long_just_err = server
        .handle_update_task(&json!({
            "id": "task-val",
            "_add_links": [{ "to": "target-a", "label": "serves", "justification": "z".repeat(501) }]
        }))
        .expect_err("oversized justification in _add_links must fail");
    assert_eq!(long_just_err.code, ErrorCode::INVALID_PARAMS);
}

#[test]
fn test_batch_update_add_and_remove_links_preserves_set_by_and_clears_empty() {
    let (tmp, server) = build_disk_backed_server(&[
        (
            "tasks/target-a.md",
            "---\nid: target-a\ntitle: Target A\ntype: target\nstatus: open\nworth: 0.8\n---\n\n# A\n",
        ),
        (
            "tasks/target-b.md",
            "---\nid: target-b\ntitle: Target B\ntype: target\nstatus: open\nworth: 0.5\n---\n\n# B\n",
        ),
        (
            "tasks/task-batch-links.md",
            concat!(
                "---\n",
                "id: task-batch-links\n",
                "title: Batch Links Task\n",
                "type: task\n",
                "status: ready\n",
                "links:\n",
                "  - to: target-a\n",
                "    label: serves\n",
                "    quantum: 0.8\n",
                "    set_by: nic\n",
                "---\n\n# Batch Links Task\n",
            ),
        ),
    ]);

    let task_path = tmp.path().join("tasks/task-batch-links.md");

    // Non-dashboard batch_update _remove_links upfront validation
    let bad_batch_rem_err = server
        .handle_batch_update(&json!({
            "ids": ["task-batch-links"],
            "updates": {
                "_remove_links": null
            },
            "dry_run": false
        }))
        .expect_err("batch_update _remove_links: null must fail upfront with INVALID_PARAMS");
    assert_eq!(bad_batch_rem_err.code, ErrorCode::INVALID_PARAMS);

    // Non-dashboard batch_update _add_links rejecting set_by: nic
    let forge_err = server
        .handle_batch_update(&json!({
            "ids": ["task-batch-links"],
            "updates": {
                "_add_links": [{ "to": "target-b", "label": "serves", "set_by": "nic" }]
            },
            "dry_run": false
        }))
        .expect_err("batch_update _add_links with set_by: nic must fail");
    assert_eq!(forge_err.code, ErrorCode::INVALID_PARAMS);

    // Non-dashboard batch_update _add_links preserves nic on target-a and sets agent-proposed on target-b
    server
        .handle_batch_update(&json!({
            "ids": ["task-batch-links"],
            "updates": {
                "_add_links": [{ "to": "target-b", "label": "serves", "quantum": 0.4 }]
            },
            "dry_run": false
        }))
        .expect("batch_update _add_links must succeed");

    let parsed = crate::pkb::parse_file_relative(&task_path, tmp.path()).unwrap();
    let links = parsed.frontmatter.as_ref().unwrap()["links"]
        .as_array()
        .unwrap();
    assert_eq!(links.len(), 2);
    assert_eq!(
        links.iter().find(|l| l["to"] == "target-a").unwrap()["set_by"],
        "nic"
    );
    assert_eq!(
        links.iter().find(|l| l["to"] == "target-b").unwrap()["set_by"],
        "agent-proposed"
    );

    // batch_update _remove_links removes both -> key removed completely
    server
        .handle_batch_update(&json!({
            "ids": ["task-batch-links"],
            "updates": {
                "_remove_links": [{ "to": "target-a" }, { "to": "target-b" }]
            },
            "dry_run": false
        }))
        .expect("batch_update _remove_links must succeed");
    let disk = std::fs::read_to_string(&task_path).unwrap();
    assert!(
        !disk.contains("links:"),
        "empty links key must be removed:\n{disk}"
    );
}

#[tokio::test]
async fn test_release_task_validation_errors_return_invalid_params_not_internal_error() {
    let (tmp, server) = build_disk_backed_server(&[
        (
            "tasks/task-rel-val.md",
            "---\nid: task-rel-val\ntitle: Release Validation Task\ntype: task\nstatus: ready\n---\n\n# Body\n",
        ),
        (
            "tasks/parent-rel.md",
            "---\nid: parent-rel\ntitle: Parent Rel\ntype: task\nstatus: ready\n---\n\n# Parent\n",
        ),
        (
            "tasks/child-rel.md",
            "---\nid: child-rel\ntitle: Child Rel\ntype: task\nstatus: ready\nparent: parent-rel\n---\n\n# Child\n",
        ),
    ]);

    let task_path = tmp.path().join("tasks/task-rel-val.md");
    let child_path = tmp.path().join("tasks/child-rel.md");
    let long_scalar = "x".repeat(501);

    // 1. Oversized release_summary (> 500 chars) returns INVALID_PARAMS (-32602), not INTERNAL_ERROR (-32603)
    let err = server
        .handle_release_task(&json!({
            "id": "task-rel-val",
            "status": "done",
            "summary": "Completed work cleanly.",
            "release_summary": long_scalar,
        }))
        .expect_err("oversized release_summary must be rejected");
    assert_eq!(
        err.code,
        ErrorCode::INVALID_PARAMS,
        "oversized release_summary must return INVALID_PARAMS (-32602), got {:?}: {}",
        err.code,
        err.message
    );
    assert!(
        err.message.contains("release_summary"),
        "error message must name release_summary: {}",
        err.message
    );
    let unchanged = std::fs::read_to_string(&task_path).unwrap();
    assert!(
        unchanged.contains("status: ready"),
        "task must remain unchanged on validation failure"
    );
    assert!(
        !unchanged.contains("## Release:"),
        "no release evidence may be appended on validation failure"
    );

    // 2. Through execute_tool_call (MCP transport), oversized release_summary yields CallToolResult(isError=true), not Err(-32603)
    let transport_res = server
        .execute_tool_call(
            "release_task",
            &json!({
                "id": "task-rel-val",
                "status": "done",
                "summary": "Completed work cleanly.",
                "release_summary": long_scalar,
            }),
            None,
            None,
        )
        .await
        .expect("SEP-1303 must surface INVALID_PARAMS as CallToolResult(isError=true), not JSON-RPC error");
    assert_eq!(transport_res.is_error, Some(true));

    // 3. Oversized reason returns INVALID_PARAMS
    let reason_err = server
        .handle_release_task(&json!({
            "id": "task-rel-val",
            "status": "failed",
            "summary": "Failed step",
            "reason": long_scalar,
        }))
        .expect_err("oversized reason must be rejected");
    assert_eq!(reason_err.code, ErrorCode::INVALID_PARAMS);

    // 4. Non-string release_summary returns INVALID_PARAMS
    let type_err = server
        .handle_release_task(&json!({
            "id": "task-rel-val",
            "status": "done",
            "summary": "Completed",
            "release_summary": 42,
        }))
        .expect_err("non-string release_summary must be rejected");
    assert_eq!(type_err.code, ErrorCode::INVALID_PARAMS);

    // 5. Validation runs before recursive child close so child tasks stay ready on validation error
    let rec_err = server
        .handle_release_task(&json!({
            "id": "parent-rel",
            "status": "done",
            "summary": "Done",
            "recursive": true,
            "release_summary": long_scalar,
        }))
        .expect_err("recursive release with oversized release_summary must fail");
    assert_eq!(rec_err.code, ErrorCode::INVALID_PARAMS);
    let child_disk = std::fs::read_to_string(&child_path).unwrap();
    assert!(
        child_disk.contains("status: ready"),
        "child task must not be closed when parent validation fails:\n{child_disk}"
    );

    // 6. Long summary (> 500 chars) in body succeeds when release_summary is concise (<= 500 chars)
    let long_body_summary = "y".repeat(650);
    server
        .handle_release_task(&json!({
            "id": "task-rel-val",
            "status": "done",
            "summary": long_body_summary,
            "release_summary": "Short concise summary.",
        }))
        .expect("long body summary with concise release_summary must succeed");

    // 7. Genuine I/O error (missing backing file) still returns INTERNAL_ERROR (-32603)
    server
        .handle_create_task(&json!({
            "id": "task-io-err",
            "title": "IO Err Task",
            "slug": "io-err-task",
            "parent": "parent-rel",
            "project": "proj-alpha",
        }))
        .unwrap();
    let io_path = {
        let g = server.graph.read();
        let n = g.resolve("task-io-err").unwrap();
        tmp.path().join(&n.path)
    };
    std::fs::remove_file(&io_path).unwrap();
    let io_err = server
        .handle_release_task(&json!({
            "id": "task-io-err",
            "status": "done",
            "summary": "Done",
        }))
        .expect_err("missing backing file must return error");
    assert_eq!(
        io_err.code,
        ErrorCode::INTERNAL_ERROR,
        "genuine I/O failure must still return INTERNAL_ERROR (-32603)"
    );
}

#[test]
fn test_adhoc_release_task_rejects_oversized_reason_or_branch_before_creating_task() {
    let (tmp, server) = build_disk_backed_server(&[]);
    let tasks_dir = tmp.path().join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let long_scalar = "x".repeat(501);

    let reason_err = server
        .handle_release_task(&json!({
            "project": "proj-alpha",
            "status": "failed",
            "summary": "Step failed",
            "reason": long_scalar,
        }))
        .expect_err("ad-hoc release with oversized reason must fail");
    assert_eq!(reason_err.code, ErrorCode::INVALID_PARAMS);

    let branch_err = server
        .handle_release_task(&json!({
            "project": "proj-alpha",
            "status": "done",
            "summary": "Completed",
            "branch": long_scalar,
        }))
        .expect_err("ad-hoc release with oversized branch must fail");
    assert_eq!(branch_err.code, ErrorCode::INVALID_PARAMS);

    let remaining_files: Vec<_> = std::fs::read_dir(&tasks_dir)
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert!(
        remaining_files.is_empty(),
        "failed ad-hoc validation must not create orphan task files, found: {remaining_files:?}"
    );
}

#[test]
fn test_commit_cascade_and_parent_rollback_on_append_failure_restores_parent_and_children() {
    let (tmp, server) = build_disk_backed_server(&[
        (
            "tasks/parent-settling.md",
            "---\nid: parent-settling\ntitle: Settling Parent\ntype: task\nstatus: settling\n---\n\nParent body.\n",
        ),
        (
            "tasks/child-one.md",
            "---\nid: child-one\ntitle: Child One\ntype: task\nparent: parent-settling\nstatus: ready\n---\n\nChild one body.\n",
        ),
        (
            "tasks/child-two.md",
            "---\nid: child-two\ntitle: Child Two\ntype: task\nparent: parent-settling\nstatus: ready\n---\n\nChild two body.\n",
        ),
    ]);

    let parent_path = tmp.path().join("tasks/parent-settling.md");
    let c1_path = tmp.path().join("tasks/child-one.md");
    let c2_path = tmp.path().join("tasks/child-two.md");
    let descs = vec![
        ("child-one".to_string(), c1_path.clone()),
        ("child-two".to_string(), c2_path.clone()),
    ];

    let mut done_updates = std::collections::HashMap::new();
    done_updates.insert("status".to_string(), json!("done"));

    let err = server
        .commit_cascade_and_parent_with_rollback(
            &parent_path,
            &descs,
            "done",
            true,
            || {
                crate::document_crud::update_document_from_settling(
                    &parent_path,
                    done_updates,
                    Some("verdict-transient-1"),
                )
                .map_err(|e| McpError {
                    code: ErrorCode::INTERNAL_ERROR,
                    message: Cow::from(format!("update failed: {e}")),
                    data: None,
                })
            },
            || {
                Err(McpError {
                    code: ErrorCode::INTERNAL_ERROR,
                    message: Cow::from("simulated append failure"),
                    data: None,
                })
            },
        )
        .expect_err("append failure must fail and roll back parent + descendants");

    assert!(err.message.contains("simulated append failure"));

    // Parent must be restored cleanly to its pre-settlement settling state (no verdict_id, no done)
    let parent_raw = std::fs::read_to_string(&parent_path).unwrap();
    assert!(
        parent_raw.contains("status: settling"),
        "parent must revert to pre-settlement settling snapshot on append failure: {parent_raw}"
    );
    assert!(
        !parent_raw.contains("verdict-transient-1"),
        "parent must not keep transient verdict_id after append rollback: {parent_raw}"
    );
    assert!(
        !parent_raw.contains("## Release: done"),
        "parent must contain zero Release: done blocks: {parent_raw}"
    );

    // Both cascaded descendants must be restored to ready on disk and in the graph
    for (cid, cpath) in [("child-one", &c1_path), ("child-two", &c2_path)] {
        let craw = std::fs::read_to_string(cpath).unwrap();
        assert!(
            craw.contains("status: ready"),
            "descendant {cid} must roll back to ready on disk: {craw}"
        );
        let g = server.graph.read();
        assert_eq!(
            g.get_node(cid).and_then(|n| n.status.as_deref()),
            Some("ready"),
            "descendant {cid} must be ready in graph after rollback"
        );
    }
}

#[test]
fn test_update_task_recursive_done_rolls_back_on_multi_child_cascade_failure() {
    let (tmp, server) = build_disk_backed_server(&[
        (
            "tasks/parent-upd.md",
            "---\nid: parent-upd\ntitle: Update Parent\ntype: task\nstatus: ready\n---\n\nParent body.\n",
        ),
        (
            "tasks/child-alpha.md",
            "---\nid: child-alpha\ntitle: Child Alpha\ntype: task\nparent: parent-upd\nstatus: ready\n---\n\nChild alpha body.\n",
        ),
        (
            "tasks/child-zeta.md",
            "---\nid: child-zeta\ntitle: Child Zeta\ntype: task\nparent: parent-upd\nstatus: ready\n---\n\nChild zeta body.\n",
        ),
        (
            "tasks/waiter-task.md",
            "---\nid: waiter-task\ntitle: Waiter Task\ntype: task\ndepends_on: [child-alpha]\nstatus: ready\n---\n\nWaiter body.\n",
        ),
    ]);

    let parent_path = tmp.path().join("tasks/parent-upd.md");
    let alpha_path = tmp.path().join("tasks/child-alpha.md");
    let zeta_path = tmp.path().join("tasks/child-zeta.md");

    // Simulate a concurrent release settlement locking the second sorted child (child-zeta) on disk
    // while the caller's graph view still treats both descendants as open.
    std::fs::write(
        &zeta_path,
        "---\nid: child-zeta\ntitle: Child Zeta\ntype: task\nparent: parent-upd\nstatus: settling\n---\n\nChild zeta body.\n",
    )
    .unwrap();

    let err = server
        .handle_update_task(&json!({
            "id": "parent-upd",
            "status": "done",
            "completion_evidence": "All children done",
            "recursive": true,
        }))
        .expect_err(
            "multi-child cascade failure on child-zeta must fail and roll back child-alpha",
        );
    assert!(
        err.message.contains("settling") && err.message.contains("child-zeta"),
        "error must explain settling failure on child-zeta, got: {}",
        err.message
    );

    // child-alpha was closed on disk before child-zeta failed and must roll back on disk & in graph
    let alpha_raw = std::fs::read_to_string(&alpha_path).unwrap();
    assert!(
        alpha_raw.contains("status: ready"),
        "child-alpha must roll back to ready on disk: {alpha_raw}"
    );
    assert!(
        !alpha_raw.contains("status: done"),
        "child-alpha must not retain status: done after rollback: {alpha_raw}"
    );

    let parent_raw = std::fs::read_to_string(&parent_path).unwrap();
    assert!(
        parent_raw.contains("status: ready"),
        "parent must remain ready on disk: {parent_raw}"
    );
    assert!(
        !parent_raw.contains("## Completion Evidence"),
        "parent must not gain Completion Evidence on rollback: {parent_raw}"
    );

    let g = server.graph.read();
    assert_eq!(
        g.get_node("child-alpha").and_then(|n| n.status.as_deref()),
        Some("ready"),
        "child-alpha must remain ready in graph after rollback"
    );
    assert_eq!(
        g.get_node("parent-upd").and_then(|n| n.status.as_deref()),
        Some("ready"),
        "parent must remain ready in graph after rollback"
    );
    assert!(
        g.is_blocked("waiter-task"),
        "waiter-task must stay blocked in graph after cascade rollback"
    );
}

#[test]
fn test_update_task_recursive_done_rolls_back_on_post_cascade_parent_failure() {
    let (tmp, server) = build_disk_backed_server(&[
        (
            "tasks/parent-upd.md",
            "---\nid: parent-upd\ntitle: Update Parent\ntype: task\nstatus: ready\n---\n\nParent body.\n",
        ),
        (
            "tasks/child-one.md",
            "---\nid: child-one\ntitle: Child One\ntype: task\nparent: parent-upd\nstatus: ready\n---\n\nChild one body.\n",
        ),
        (
            "tasks/child-two.md",
            "---\nid: child-two\ntitle: Child Two\ntype: task\nparent: parent-upd\nstatus: ready\n---\n\nChild two body.\n",
        ),
        (
            "tasks/waiter-task.md",
            "---\nid: waiter-task\ntitle: Waiter Task\ntype: task\ndepends_on: [parent-upd, child-one]\nstatus: ready\n---\n\nWaiter body.\n",
        ),
    ]);

    let parent_path = tmp.path().join("tasks/parent-upd.md");
    let c1_path = tmp.path().join("tasks/child-one.md");
    let c2_path = tmp.path().join("tasks/child-two.md");

    // Oversized scalar branch fails inside update_document_with_verdict after children cascade-close on disk
    let err = server
        .handle_update_task(&json!({
            "id": "parent-upd",
            "status": "done",
            "completion_evidence": "All done",
            "recursive": true,
            "branch": "x".repeat(501),
        }))
        .expect_err("post-cascade parent update failure must fail and roll back descendants");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);

    let parent_raw = std::fs::read_to_string(&parent_path).unwrap();
    assert!(
        parent_raw.contains("status: ready"),
        "parent must remain ready on disk: {parent_raw}"
    );
    assert!(
        !parent_raw.contains("## Completion Evidence"),
        "parent must not gain Completion Evidence on rollback: {parent_raw}"
    );
    assert!(
        !parent_raw.contains("branch:"),
        "parent must not persist failed branch field: {parent_raw}"
    );

    for (cid, cpath) in [("child-one", &c1_path), ("child-two", &c2_path)] {
        let craw = std::fs::read_to_string(cpath).unwrap();
        assert!(
            craw.contains("status: ready"),
            "descendant {cid} must roll back to ready on disk: {craw}"
        );
        let g = server.graph.read();
        assert_eq!(
            g.get_node(cid).and_then(|n| n.status.as_deref()),
            Some("ready"),
            "descendant {cid} must remain ready in graph after rollback"
        );
    }
    assert!(
        server.graph.read().is_blocked("waiter-task"),
        "waiter-task must stay blocked in graph after post-cascade parent rollback"
    );

    // Subsequent valid recursive update_task succeeds cleanly and unblocks waiter-task
    server
        .handle_update_task(&json!({
            "id": "parent-upd",
            "status": "done",
            "completion_evidence": "All done cleanly",
            "recursive": true,
        }))
        .expect("valid recursive update_task must succeed");

    for (cid, cpath) in [
        ("parent-upd", &parent_path),
        ("child-one", &c1_path),
        ("child-two", &c2_path),
    ] {
        let raw = std::fs::read_to_string(cpath).unwrap();
        assert!(
            raw.contains("status: done"),
            "{cid} must be done on disk after clean recursive update_task: {raw}"
        );
        let g = server.graph.read();
        assert_eq!(
            g.get_node(cid).and_then(|n| n.status.as_deref()),
            Some("done"),
            "{cid} must be done in graph after clean recursive update_task"
        );
    }
    let parent_done = std::fs::read_to_string(&parent_path).unwrap();
    assert!(
        parent_done.contains("## Completion Evidence"),
        "parent must contain Completion Evidence after clean recursive update_task: {parent_done}"
    );
    assert!(
        !server.graph.read().is_blocked("waiter-task"),
        "waiter-task must unblock in graph after clean recursive update_task"
    );
}
