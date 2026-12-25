use super::*;

/// Assert that `ids` (as returned by list_tasks) are in the engine's flow
/// display order (`GraphStore::sort_by_display`).
fn assert_in_display_order(server: &PkbSearchServer, ids: &[String]) {
    let graph = server.graph.read();
    let mut nodes: Vec<&crate::graph::GraphNode> = ids
        .iter()
        .map(|id| {
            graph
                .resolve(id)
                .unwrap_or_else(|| panic!("{id} must resolve"))
        })
        .collect();
    GraphStore::sort_by_display(
        &mut nodes,
        chrono::Utc::now().date_naive(),
        crate::display_rank::DISPLAY_CLIFF_BUFFER_DAYS,
    );
    let expected: Vec<String> = nodes
        .iter()
        .map(|n| n.task_id.as_deref().unwrap_or(&n.id).to_string())
        .collect();
    assert_eq!(
        ids,
        expected.as_slice(),
        "list_tasks must follow display_cmp order"
    );
}

/// AC1: the DEFAULT list_tasks output (no sort arg) follows the flow
/// display order (`display_cmp`).
#[test]
fn test_list_tasks_default_order_is_display_order() {
    let server = build_test_server();
    let ids = extract_task_ids(
        &server
            .handle_list_tasks(&json!({"format": "json"}))
            .unwrap(),
    );
    assert!(
        ids.len() >= 2,
        "fixture should return multiple tasks, got {}",
        ids.len()
    );
    assert_in_display_order(&server, &ids);
}

/// AC2: every returned row carries a `status` field in the default projection.
#[test]
fn test_list_tasks_default_projects_status_on_every_row() {
    let server = build_test_server();
    let result = server
        .handle_list_tasks(&json!({"format": "json"}))
        .unwrap();
    let tasks = extract_task_objects(&result);
    assert!(!tasks.is_empty(), "fixture should return tasks");
    for t in &tasks {
        let status = t.get("status").and_then(|s| s.as_str());
        assert!(
            status.is_some() && !status.unwrap().is_empty(),
            "every row must include a non-empty status, missing on: {t}"
        );
    }
}

/// AC6: default ordering is deterministic — two identical calls agree exactly.
#[test]
fn test_list_tasks_default_order_is_deterministic() {
    let server = build_test_server();
    let first = extract_task_ids(
        &server
            .handle_list_tasks(&json!({"format": "json"}))
            .unwrap(),
    );
    let second = extract_task_ids(
        &server
            .handle_list_tasks(&json!({"format": "json"}))
            .unwrap(),
    );
    assert_eq!(
        first, second,
        "repeated default calls must return identical ordering"
    );
    assert!(
        first.len() >= 2,
        "need multiple tasks to make the check meaningful"
    );
}

/// AC1: the `ready` special filter also follows the flow display order, with
/// status present on every row.
#[test]
fn test_list_tasks_ready_order_is_display_order_with_status() {
    let server = build_test_server();
    let result = server
        .handle_list_tasks(&json!({"status": "ready", "format": "json"}))
        .unwrap();
    let tasks = extract_task_objects(&result);
    assert!(!tasks.is_empty(), "fixture should have ready tasks");
    for t in &tasks {
        assert!(
            t.get("status").and_then(|s| s.as_str()).is_some(),
            "ready row missing status: {t}"
        );
    }
    assert_in_display_order(&server, &extract_task_ids(&result));
}

/// AC4: an explicit `format` argument is honoured unchanged — the markdown
/// projection still renders a table (additive status column does not break it)
/// and the default-order change does not silently force JSON.
#[test]
fn test_list_tasks_explicit_markdown_format_honoured() {
    let server = build_test_server();
    let result = server
        .handle_list_tasks(&json!({"format": "markdown"}))
        .unwrap();
    let text = result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        text.contains("| # | ID |"),
        "explicit markdown format must render a table, got: {text}"
    );
    assert!(
        text.contains("Status"),
        "markdown table must include a Status column"
    );
    assert!(
        serde_json::from_str::<serde_json::Value>(&text).is_err(),
        "explicit markdown must not be silently converted to JSON"
    );
}

// ── AC1: project filter returns only matching tasks, no leakage ──

#[test]
fn test_list_tasks_project_filter_returns_only_matching() {
    let server = build_test_server();
    let result = server
        .handle_list_tasks(&json!({"project": "proj-alpha", "format": "json"}))
        .unwrap();
    let ids = extract_task_ids(&result);
    // Default hides done/cancelled tasks — task-a3 (done) and task-a4 (archived) should not appear
    assert!(
        ids.contains(&"task-a1".to_string()),
        "should contain task-a1"
    );
    assert!(
        ids.contains(&"task-a2".to_string()),
        "should contain task-a2"
    );
    assert!(
        !ids.contains(&"task-a3".to_string()),
        "done task-a3 should be hidden by default"
    );
    assert!(
        !ids.contains(&"task-a4".to_string()),
        "archived task-a4 should be hidden by default"
    );
    // Should NOT contain tasks from other projects
    assert!(
        !ids.contains(&"task-b1".to_string()),
        "should not contain task-b1"
    );
    assert!(
        !ids.contains(&"task-b2".to_string()),
        "should not contain task-b2"
    );
    assert!(
        !ids.contains(&"task-g1".to_string()),
        "should not contain task-g1"
    );
    assert!(
        !ids.contains(&"task-orphan".to_string()),
        "should not contain orphan"
    );
}

#[test]
fn test_list_tasks_include_done_surfaces_terminal_tasks() {
    let server = build_test_server();
    // With include_done=true, done tasks should appear
    let result = server
        .handle_list_tasks(
            &json!({"project": "proj-alpha", "include_done": true, "format": "json"}),
        )
        .unwrap();
    let ids = extract_task_ids(&result);
    assert!(
        ids.contains(&"task-a1".to_string()),
        "should contain task-a1"
    );
    assert!(
        ids.contains(&"task-a2".to_string()),
        "should contain task-a2"
    );
    assert!(
        ids.contains(&"task-a3".to_string()),
        "done task-a3 should appear with include_done=true"
    );
    assert!(
        ids.contains(&"task-a4".to_string()),
        "archived task-a4 should appear with include_done=true"
    );
}

#[test]
fn test_list_tasks_explicit_status_done_overrides_default_filter() {
    let server = build_test_server();
    // status="done" explicitly requested — should return done tasks even without include_done
    let result = server
        .handle_list_tasks(&json!({"status": "done", "format": "json"}))
        .unwrap();
    let ids = extract_task_ids(&result);
    assert!(
        ids.contains(&"task-a3".to_string()),
        "explicit status=done should return done tasks"
    );
    assert!(
        !ids.contains(&"task-a1".to_string()),
        "active task should not appear in done filter"
    );
}

// ── AC2: case-insensitive matching ──

#[test]
fn test_list_tasks_project_filter_case_insensitive() {
    let server = build_test_server();
    let lower = server
        .handle_list_tasks(&json!({"project": "proj-alpha", "format": "json"}))
        .unwrap();
    let upper = server
        .handle_list_tasks(&json!({"project": "PROJ-ALPHA", "format": "json"}))
        .unwrap();
    let mixed = server
        .handle_list_tasks(&json!({"project": "Proj-Alpha", "format": "json"}))
        .unwrap();
    let ids_lower = extract_task_ids(&lower);
    let ids_upper = extract_task_ids(&upper);
    let ids_mixed = extract_task_ids(&mixed);
    assert_eq!(ids_lower, ids_mixed, "lowercase should match mixed case");
    assert_eq!(ids_upper, ids_mixed, "uppercase should match mixed case");
    assert!(!ids_lower.is_empty(), "should return results");
}

// ── AC3a: composes with status + priority + assignee ──

#[test]
fn test_list_tasks_project_composes_with_other_filters() {
    let server = build_test_server();
    let result = server
        .handle_list_tasks(&json!({
            "project": "Proj-Alpha",
            "status": "ready",
            "priority": 1,
            "assignee": "alice",
            "format": "json"
        }))
        .unwrap();
    let ids = extract_task_ids(&result);
    // Only task-a1 matches: ProjectAlpha + active + priority 1 + assignee alice
    assert_eq!(ids, vec!["task-a1".to_string()]);
}

// ── AC3b: composes with status="ready" (different code path) ──

#[test]
fn test_list_tasks_project_composes_with_ready_status() {
    let server = build_test_server();
    let result = server
        .handle_list_tasks(&json!({
            "project": "ProjectAlpha",
            "status": "ready",
            "format": "json"
        }))
        .unwrap();
    let ids = extract_task_ids(&result);
    // task-a1 has a dependent (task-a2 depends on it), so task-a1 is not a leaf
    // task-a2 depends on task-a1 (unmet dep), so task-a2 is not ready
    // task-a3 is done, so not ready
    // The ready tasks in ProjectAlpha depend on the graph's ready_tasks() logic
    // Key assertion: no beta/gamma/orphan tasks leak through
    for id in &ids {
        assert!(
            id.starts_with("task-a"),
            "ready+project=ProjectAlpha should only return alpha tasks, got {}",
            id
        );
    }

    // Also verify that beta ready tasks are excluded
    let beta_result = server
        .handle_list_tasks(&json!({
            "project": "ProjectBeta",
            "status": "ready",
            "format": "json"
        }))
        .unwrap();
    let beta_ids = extract_task_ids(&beta_result);
    // task-b1 should be ready (leaf, no deps, active)
    // task-b2 depends on task-b1, so blocked
    for id in &beta_ids {
        assert!(
            id.starts_with("task-b"),
            "ready+project=ProjectBeta should only return beta tasks, got {}",
            id
        );
    }
}

// ── AC4: works for multiple distinct projects ──

#[test]
fn test_list_tasks_project_filter_multiple_projects() {
    let server = build_test_server();

    let alpha = server
        .handle_list_tasks(&json!({"project": "proj-alpha", "format": "json"}))
        .unwrap();
    let beta = server
        .handle_list_tasks(&json!({"project": "proj-beta", "format": "json"}))
        .unwrap();
    let gamma = server
        .handle_list_tasks(&json!({"project": "proj-gamma", "format": "json"}))
        .unwrap();

    let alpha_ids = extract_task_ids(&alpha);
    let beta_ids = extract_task_ids(&beta);
    let gamma_ids = extract_task_ids(&gamma);

    assert!(!alpha_ids.is_empty(), "ProjectAlpha should have tasks");
    assert!(!beta_ids.is_empty(), "ProjectBeta should have tasks");
    assert!(!gamma_ids.is_empty(), "ProjectGamma should have tasks");

    // Verify no overlap
    for id in &alpha_ids {
        assert!(
            !beta_ids.contains(id),
            "alpha task {} should not be in beta",
            id
        );
        assert!(
            !gamma_ids.contains(id),
            "alpha task {} should not be in gamma",
            id
        );
    }
    for id in &beta_ids {
        assert!(
            !gamma_ids.contains(id),
            "beta task {} should not be in gamma",
            id
        );
    }
}

// ── AC5: non-existent project returns empty, not error ──

#[test]
fn test_list_tasks_project_filter_nonexistent_returns_empty() {
    let server = build_test_server();
    let result = server
        .handle_list_tasks(&json!({"project": "NonExistentProject", "format": "json"}))
        .unwrap();
    let text = result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let parsed: serde_json::Value = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("empty format=json response must be valid JSON ({e}): {text}"));
    assert_eq!(parsed["total"], 0);
    assert_eq!(parsed["showing"], 0);
    assert_eq!(parsed["offset"], 0);
    assert_eq!(parsed["has_more"], false);
    assert_eq!(parsed["next_offset"], serde_json::Value::Null);
    assert_eq!(parsed["tasks"], json!([]));
}

// ── partial status: live round-trip (create → release partial → list partial → appears) ──
//
// AC1: the server must accept `partial` as a first-class task
// status on release_task, and `list_tasks(status="partial")` must filter to it
// rather than the prior behaviour (alias to in_progress → silently matched a
// different set). Self-contained temp dir so create/release writes don't touch
// the shared /tmp fixture other tests rely on.
#[test]
fn test_search_schema_includes_include_done() {
    let tools = PkbSearchServer::get_all_tools();
    let search = tools
        .iter()
        .find(|t| t.name.as_ref() == "search")
        .expect("search tool should exist");
    let schema = serde_json::to_string(&search.input_schema).unwrap();
    assert!(
        schema.contains("\"include_done\""),
        "search schema should advertise include_done parameter"
    );
}

// ── list_tasks: schema advertises include_done ──

#[test]
fn test_list_tasks_schema_includes_include_done() {
    let tools = PkbSearchServer::get_all_tools();
    let list_tasks = tools
        .iter()
        .find(|t| t.name.as_ref() == "list_tasks")
        .expect("list_tasks tool should exist");
    let schema = serde_json::to_string(&list_tasks.input_schema).unwrap();
    assert!(
        schema.contains("\"include_done\""),
        "list_tasks schema should advertise include_done parameter"
    );
}

// ── Tool descriptions describe the flow engine only ──

const RETIRED_RANKING_TERMS: &[&str] = &[
    "focus_score",
    "cost_of_delay",
    "downstream weight",
    "downstream_weight",
    "VoI",
    "severity_gate",
    "signals",
];

#[test]
fn test_list_and_get_task_descriptions_describe_flow_not_retired_terms() {
    let tools = PkbSearchServer::get_all_tools();
    for name in ["list_tasks", "get_task"] {
        let tool = tools
            .iter()
            .find(|t| t.name.as_ref() == name)
            .unwrap_or_else(|| panic!("{name} tool should exist"));
        let desc = tool.description.as_deref().unwrap_or("");
        assert!(
            desc.contains("gain"),
            "{name} description should name flow figures, got: {desc}"
        );
        for term in RETIRED_RANKING_TERMS {
            assert!(
                !desc.contains(term),
                "{name} description mentions retired `{term}`: {desc}"
            );
        }
    }
}

#[test]
fn test_list_tasks_schema_offers_no_retired_ranking_params() {
    let tools = PkbSearchServer::get_all_tools();
    for name in ["list_tasks", "nested_tasks", "batch_update"] {
        let Some(tool) = tools.iter().find(|t| t.name.as_ref() == name) else {
            continue;
        };
        let props = tool
            .input_schema
            .get("properties")
            .and_then(|p| p.as_object())
            .unwrap();
        for param in ["focus_score_gte", "weight_gte"] {
            assert!(
                !props.contains_key(param),
                "{name} still offers retired `{param}`"
            );
        }
    }
}

// ── Payload shape: flow figures, no retired ranking fields ──

const RETIRED_ROW_FIELDS: &[&str] = &[
    "focus_score",
    "effective_intent",
    "signals",
    "criticality",
    "urgency",
    "downstream_weight",
    "voi_value",
    "affordable_loss",
    "affordable_loss_filtered",
    "chain_slack",
    "unlock_breadth",
    "value_lineage",
];

#[test]
fn test_list_tasks_rows_carry_flow_figures_not_retired_fields() {
    let server = build_test_server();
    let tasks = extract_task_objects(
        &server
            .handle_list_tasks(&json!({"status": "ready", "format": "json"}))
            .unwrap(),
    );
    assert!(!tasks.is_empty(), "fixture should have ready tasks");
    for t in &tasks {
        for key in ["flow_status", "on_cliff", "ready", "blocked"] {
            assert!(
                t.get(key).is_some(),
                "list_tasks row must carry `{key}`: {t}"
            );
        }
        for key in RETIRED_ROW_FIELDS {
            assert!(
                t.get(key).is_none(),
                "list_tasks row carries retired `{key}`: {t}"
            );
        }
    }
}

#[test]
fn test_get_task_carries_flow_and_display_not_retired_fields() {
    // get_task reads from disk, so we build a self-contained server with
    // actual files in a dedicated temp directory.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let task_dir = root.join("tasks");
    std::fs::create_dir_all(&task_dir).unwrap();
    std::fs::write(
        task_dir.join("task-shape-test.md"),
        "---\ntitle: Shape Test Task\ntype: task\nstatus: active\nid: task-shape-test\n---\n\nBody.\n",
    )
    .unwrap();

    let doc = PkbDocument {
        path: PathBuf::from("tasks/task-shape-test.md"),
        title: "Shape Test Task".to_string(),
        body: "Body.".to_string(),
        doc_type: Some("task".to_string()),
        status: Some("active".to_string()),
        consolidated: None,
        consolidated_at: None,
        modified: None,
        tags: vec![],
        frontmatter: Some(serde_json::json!({
            "title": "Shape Test Task",
            "type": "task",
            "status": "active",
            "id": "task-shape-test",
        })),
        content_hash: "test_hash".to_string(),
        file_hash: "test_hash".to_string(),
    };
    let graph = GraphStore::build(&[doc], root);
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(VectorStore::new(3))),
        Arc::new(Embedder::new_dummy()),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    );

    let result = server
        .handle_get_task(&json!({"id": "task-shape-test"}))
        .unwrap();
    let text = result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    let t: serde_json::Value =
        serde_json::from_str(&text).expect("get_task json output should parse");

    assert!(t.get("flow").is_some(), "get_task must carry `flow`: {t}");
    assert!(
        t.get("display").is_some(),
        "get_task must carry `display`: {t}"
    );
    for key in RETIRED_ROW_FIELDS
        .iter()
        .chain(&["urgency_ratio", "target_ancestors"])
    {
        assert!(
            t.get(key).is_none(),
            "get_task carries retired `{key}`: {t}"
        );
    }
}

// ── has_superseded_by filter on list_tasks ──────────────

#[test]
fn test_list_tasks_schema_includes_has_superseded_by_parameter() {
    let tools = PkbSearchServer::get_all_tools();
    let list_tasks_tool = tools
        .iter()
        .find(|t| t.name.as_ref() == "list_tasks")
        .expect("list_tasks tool should exist");
    let schema = serde_json::to_string(&list_tasks_tool.input_schema).unwrap();
    assert!(
        schema.contains("\"has_superseded_by\""),
        "list_tasks schema should include 'has_superseded_by' parameter, got: {}",
        schema
    );
    let schema_val: serde_json::Value = serde_json::from_str(&schema).unwrap();
    let prop = schema_val
        .get("properties")
        .and_then(|p| p.get("has_superseded_by"))
        .expect("properties.has_superseded_by must exist");
    assert_eq!(
        prop.get("type").and_then(|t| t.as_str()),
        Some("boolean"),
        "has_superseded_by must have type: boolean"
    );
}

#[test]
fn test_list_tasks_has_superseded_by_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    // 1. Task with superseded_by at an OPEN status (ready)
    let mut fm_open = serde_json::Map::new();
    fm_open.insert("title".to_string(), json!("Open Superseded Task"));
    fm_open.insert("type".to_string(), json!("task"));
    fm_open.insert("status".to_string(), json!("ready"));
    fm_open.insert("id".to_string(), json!("task-open-superseded"));
    let doc_open = PkbDocument {
        path: PathBuf::from("tasks/task-open-superseded.md"),
        title: "Open Superseded Task".to_string(),
        body: String::new(),
        doc_type: Some("task".to_string()),
        status: Some("ready".to_string()),
        consolidated: None,
        consolidated_at: None,
        modified: None,
        tags: vec![],
        frontmatter: Some(serde_json::Value::Object(fm_open)),
        content_hash: "h1".to_string(),
        file_hash: "h1".to_string(),
    };

    // 2. Task with superseded_by at a CLOSED status (done)
    let mut fm_closed = serde_json::Map::new();
    fm_closed.insert("title".to_string(), json!("Closed Superseded Task"));
    fm_closed.insert("type".to_string(), json!("task"));
    fm_closed.insert("status".to_string(), json!("done"));
    fm_closed.insert("id".to_string(), json!("task-closed-superseded"));
    let doc_closed = PkbDocument {
        path: PathBuf::from("tasks/task-closed-superseded.md"),
        title: "Closed Superseded Task".to_string(),
        body: String::new(),
        doc_type: Some("task".to_string()),
        status: Some("done".to_string()),
        consolidated: None,
        consolidated_at: None,
        modified: None,
        tags: vec![],
        frontmatter: Some(serde_json::Value::Object(fm_closed)),
        content_hash: "h2".to_string(),
        file_hash: "h2".to_string(),
    };

    // 3. Task with superseded_by absent at an OPEN status
    let mut fm_normal = serde_json::Map::new();
    fm_normal.insert("title".to_string(), json!("Normal Open Task"));
    fm_normal.insert("type".to_string(), json!("task"));
    fm_normal.insert("status".to_string(), json!("ready"));
    fm_normal.insert("id".to_string(), json!("task-normal-open"));
    let doc_normal = PkbDocument {
        path: PathBuf::from("tasks/task-normal-open.md"),
        title: "Normal Open Task".to_string(),
        body: String::new(),
        doc_type: Some("task".to_string()),
        status: Some("ready".to_string()),
        consolidated: None,
        consolidated_at: None,
        modified: None,
        tags: vec![],
        frontmatter: Some(serde_json::Value::Object(fm_normal)),
        content_hash: "h3".to_string(),
        file_hash: "h3".to_string(),
    };

    // superseded_by is a computed reverse index of
    // `supersedes` — express the relationship on the surviving/canonical
    // nodes instead of hand-writing `superseded_by` on the retired ones.
    let mut fm_canon1 = serde_json::Map::new();
    fm_canon1.insert("title".to_string(), json!("Canonical 1"));
    fm_canon1.insert("type".to_string(), json!("task"));
    fm_canon1.insert("status".to_string(), json!("ready"));
    fm_canon1.insert("id".to_string(), json!("task-canonical-1"));
    fm_canon1.insert("supersedes".to_string(), json!("task-open-superseded"));
    let doc_canon1 = PkbDocument {
        path: PathBuf::from("tasks/task-canonical-1.md"),
        title: "Canonical 1".to_string(),
        body: String::new(),
        doc_type: Some("task".to_string()),
        status: Some("ready".to_string()),
        consolidated: None,
        consolidated_at: None,
        modified: None,
        tags: vec![],
        frontmatter: Some(serde_json::Value::Object(fm_canon1)),
        content_hash: "h4".to_string(),
        file_hash: "h4".to_string(),
    };
    let mut fm_canon2 = serde_json::Map::new();
    fm_canon2.insert("title".to_string(), json!("Canonical 2"));
    fm_canon2.insert("type".to_string(), json!("task"));
    fm_canon2.insert("status".to_string(), json!("ready"));
    fm_canon2.insert("id".to_string(), json!("task-canonical-2"));
    fm_canon2.insert("supersedes".to_string(), json!("task-closed-superseded"));
    let doc_canon2 = PkbDocument {
        path: PathBuf::from("tasks/task-canonical-2.md"),
        title: "Canonical 2".to_string(),
        body: String::new(),
        doc_type: Some("task".to_string()),
        status: Some("ready".to_string()),
        consolidated: None,
        consolidated_at: None,
        modified: None,
        tags: vec![],
        frontmatter: Some(serde_json::Value::Object(fm_canon2)),
        content_hash: "h5".to_string(),
        file_hash: "h5".to_string(),
    };

    let graph = GraphStore::build(
        &[doc_open, doc_closed, doc_normal, doc_canon1, doc_canon2],
        root,
    );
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

    // A. Filter has_superseded_by: true (default include_done=false)
    // Must return ONLY task-open-superseded (1 task), excluding closed and absent
    let res_filtered_json = server
        .handle_list_tasks(&json!({"has_superseded_by": true, "format": "json"}))
        .unwrap();
    let json_tasks = extract_task_objects(&res_filtered_json);
    assert_eq!(
        json_tasks.len(),
        1,
        "has_superseded_by: true should return exactly 1 open task, got {:?}",
        json_tasks
    );
    let t0 = &json_tasks[0];
    assert_eq!(
        t0.get("id").and_then(|v| v.as_str()),
        Some("task-open-superseded")
    );
    // AC2: returned row carries its superseded_by value (now a computed
    // list, materialised from the canonical node's `supersedes` edge).
    let superseded_by_arr: Vec<&str> = t0
        .get("superseded_by")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    assert_eq!(
        superseded_by_arr,
        vec!["task-canonical-1"],
        "returned task row must carry computed superseded_by value"
    );

    // B. Filter has_superseded_by: true with include_done: true
    // Must return both open and closed tasks with superseded_by (2 tasks)
    let res_with_done = server
        .handle_list_tasks(
            &json!({"has_superseded_by": true, "include_done": true, "format": "json"}),
        )
        .unwrap();
    let done_tasks = extract_task_objects(&res_with_done);
    assert_eq!(
        done_tasks.len(),
        2,
        "has_superseded_by: true with include_done should return 2 tasks"
    );

    // C. Filter has_superseded_by: false
    // Must return every open task NOT named by a `supersedes` edge:
    // task-normal-open plus the two canonical (superseding) nodes
    // themselves, which are not superseded by anything.
    let res_not_superseded = server
        .handle_list_tasks(&json!({"has_superseded_by": false, "format": "json"}))
        .unwrap();
    let normal_ids: Vec<String> = extract_task_objects(&res_not_superseded)
        .iter()
        .filter_map(|t| t.get("id").and_then(|v| v.as_str()).map(String::from))
        .collect();
    assert!(
        normal_ids.contains(&"task-normal-open".to_string()),
        "got: {normal_ids:?}"
    );
    assert!(
        !normal_ids.contains(&"task-open-superseded".to_string()),
        "got: {normal_ids:?}"
    );

    // D. Empty result set: query for non-existent condition
    let res_empty = server
        .handle_list_tasks(
            &json!({"has_superseded_by": true, "project": "nonexistent", "format": "json"}),
        )
        .unwrap();
    let text_empty = res_empty.content[0].as_text().unwrap().text.as_str();
    let parsed_empty: serde_json::Value = serde_json::from_str(text_empty).unwrap_or_else(|e| {
        panic!("empty format=json result must be valid JSON ({e}): {text_empty}")
    });
    assert_eq!(parsed_empty["total"], 0);
    assert_eq!(parsed_empty["showing"], 0);
    assert_eq!(parsed_empty["tasks"], json!([]));

    // E. Markdown format with has_superseded_by: true includes Superseded By column
    let res_filtered_md = server
        .handle_list_tasks(&json!({"has_superseded_by": true, "format": "markdown"}))
        .unwrap();
    let md_text = res_filtered_md.content[0].as_text().unwrap().text.as_str();
    assert!(
        md_text.contains("Superseded By"),
        "markdown table must contain 'Superseded By' header when filtered, got: {}",
        md_text
    );
    assert!(
        md_text.contains("task-canonical-1"),
        "markdown table must contain 'task-canonical-1', got: {}",
        md_text
    );

    // F. AC3: Unfiltered query does NOT include superseded_by and has unmodified default columns
    let res_unfiltered_md = server
        .handle_list_tasks(&json!({"format": "markdown"}))
        .unwrap();
    let unf_md_text = res_unfiltered_md.content[0]
        .as_text()
        .unwrap()
        .text
        .as_str();
    assert!(
        !unf_md_text.contains("Superseded By"),
        "unfiltered markdown must NOT contain 'Superseded By' column"
    );

    let res_unfiltered_json = server
        .handle_list_tasks(&json!({"format": "json"}))
        .unwrap();
    let unf_json_tasks = extract_task_objects(&res_unfiltered_json);
    for task in unf_json_tasks {
        assert!(
            task.get("superseded_by").is_none(),
            "unfiltered json task rows must NOT contain 'superseded_by' key"
        );
    }
}

#[test]
fn test_untyped_node_with_id_is_indexed_in_list_tasks_and_emits_parse_warning() {
    let temp_dir = tempfile::tempdir().unwrap();
    let root = temp_dir.path();

    let mut fm_untyped = serde_json::Map::new();
    fm_untyped.insert("id".to_string(), json!("aops-untyped-test"));
    fm_untyped.insert("title".to_string(), json!("Untyped Test Work Node"));
    fm_untyped.insert("status".to_string(), json!("ready"));
    fm_untyped.insert("project".to_string(), json!("aops"));
    fm_untyped.insert("priority".to_string(), json!(2));

    let tasks_dir = root.join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let file_path = tasks_dir.join("aops-untyped-test.md");
    std::fs::write(
            &file_path,
            "---\nid: aops-untyped-test\ntitle: \"Untyped Test Work Node\"\nstatus: ready\nproject: aops\npriority: 2\n---\n\n# Untyped Test Work Node\nBody content\n",
        )
        .unwrap();

    let doc_untyped = PkbDocument {
        path: file_path,
        title: "Untyped Test Work Node".to_string(),
        tags: vec![],
        doc_type: None,
        status: Some("ready".to_string()),
        consolidated: None,
        consolidated_at: None,
        modified: None,
        body: "# Untyped Test Work Node\nBody content".to_string(),
        content_hash: "h2".to_string(),
        file_hash: "h2".to_string(),
        frontmatter: Some(serde_json::Value::Object(fm_untyped)),
    };

    let graph = GraphStore::build(&[doc_untyped], root);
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

    // 1. Regression test: untyped work node with `id` is indexed and appears in list_tasks
    let res_list = server
        .handle_list_tasks(&json!({"format": "json"}))
        .unwrap();
    let tasks = extract_task_objects(&res_list);
    assert_eq!(tasks.len(), 1);
    let t0 = &tasks[0];
    assert_eq!(
        t0.get("id").and_then(|v| v.as_str()),
        Some("aops-untyped-test")
    );
    assert_eq!(t0.get("node_type").and_then(|v| v.as_str()), Some("task"));

    // 2. Acceptance criteria: a parse_warning is emitted when this default fires
    let res_get = server
        .handle_get_task(&json!({"id": "aops-untyped-test"}))
        .unwrap();
    let get_text = res_get.content[0].as_text().unwrap().text.as_str();
    let get_val: serde_json::Value = serde_json::from_str(get_text).unwrap();
    let warnings = get_val
        .get("parse_warnings")
        .and_then(|w| w.as_array())
        .expect("parse_warnings array must exist");
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].get("field").and_then(|f| f.as_str()),
        Some("type")
    );
    assert!(warnings[0]
        .get("message")
        .and_then(|m| m.as_str())
        .unwrap()
        .contains("missing 'type' field"));
}

#[test]
fn test_list_tasks_array_valued_status_filter() {
    let server = build_test_server();

    // 1. Filter with array of single status ["ready"]
    let res_single = server
        .handle_list_tasks(&json!({"status": ["ready"], "format": "json"}))
        .unwrap();
    let tasks_single = extract_task_objects(&res_single);
    assert!(!tasks_single.is_empty(), "Should return ready tasks");
    for t in &tasks_single {
        assert_eq!(t.get("status").and_then(|s| s.as_str()), Some("ready"));
    }

    // 2. Filter with array of multiple statuses ["ready", "in_progress"]
    let res_multi = server
        .handle_list_tasks(&json!({"status": ["ready", "in_progress"], "format": "json"}))
        .unwrap();
    let tasks_multi = extract_task_objects(&res_multi);
    assert!(
        !tasks_multi.is_empty(),
        "Should return tasks in ready or in_progress"
    );
    for t in &tasks_multi {
        let st = t.get("status").and_then(|s| s.as_str()).unwrap();
        assert!(
            st == "ready" || st == "in_progress",
            "Task status must be ready or in_progress, got {st}"
        );
    }

    // 3. Filter with array containing closed status ["done"]
    let res_done = server
        .handle_list_tasks(&json!({"status": ["done"], "format": "json"}))
        .unwrap();
    let tasks_done = extract_task_objects(&res_done);
    assert!(
        !tasks_done.is_empty(),
        "Explicit array status done must surface done tasks"
    );
    for t in &tasks_done {
        assert_eq!(t.get("status").and_then(|s| s.as_str()), Some("done"));
    }

    // 4. Filter with array combining open and closed statuses ["ready", "done"]
    let res_ready_done = server
        .handle_list_tasks(&json!({"status": ["ready", "done"], "format": "json"}))
        .unwrap();
    let tasks_ready_done = extract_task_objects(&res_ready_done);
    assert!(!tasks_ready_done.is_empty());
    let mut has_ready = false;
    let mut has_done = false;
    for t in &tasks_ready_done {
        let st = t.get("status").and_then(|s| s.as_str()).unwrap();
        assert!(
            st == "ready" || st == "done",
            "Task status must be ready or done, got {st}"
        );
        if st == "ready" {
            has_ready = true;
        }
        if st == "done" {
            has_done = true;
        }
    }
    assert!(has_ready, "Should contain ready tasks");
    assert!(has_done, "Should contain done tasks");
}

#[test]
fn test_list_tasks_comma_separated_status_filter() {
    let server = build_test_server();

    let res = server
        .handle_list_tasks(&json!({"status": "ready, in_progress", "format": "json"}))
        .unwrap();
    let tasks = extract_task_objects(&res);
    assert!(!tasks.is_empty(), "Should return matching tasks");
    for t in &tasks {
        let st = t.get("status").and_then(|s| s.as_str()).unwrap();
        assert!(
            st == "ready" || st == "in_progress",
            "Task status must be ready or in_progress, got {st}"
        );
    }
}

#[test]
fn test_list_tasks_array_with_comma_separated_status_filter() {
    let server = build_test_server();

    let res = server
        .handle_list_tasks(&json!({"status": ["ready, in_progress", "review"], "format": "json"}))
        .unwrap();
    let tasks = extract_task_objects(&res);
    assert!(!tasks.is_empty(), "Should return matching tasks");
    for t in &tasks {
        let st = t.get("status").and_then(|s| s.as_str()).unwrap();
        assert!(
            st == "ready" || st == "in_progress" || st == "review",
            "Task status must be ready, in_progress, or review, got {st}"
        );
    }
}

#[test]
fn test_list_tasks_invalid_status_types_and_values_rejected() {
    let server = build_test_server();

    // 1. Non-string, non-array status filter type: integer
    let err_int = server
        .handle_list_tasks(&json!({"status": 123}))
        .unwrap_err();
    assert_eq!(err_int.code, ErrorCode::INVALID_PARAMS);
    assert!(err_int.message.contains("Invalid status filter type"));

    // 2. Non-string, non-array status filter type: bool
    let err_bool = server
        .handle_list_tasks(&json!({"status": true}))
        .unwrap_err();
    assert_eq!(err_bool.code, ErrorCode::INVALID_PARAMS);
    assert!(err_bool.message.contains("Invalid status filter type"));

    // 3. Non-string, non-array status filter type: object
    let err_obj = server
        .handle_list_tasks(&json!({"status": {}}))
        .unwrap_err();
    assert_eq!(err_obj.code, ErrorCode::INVALID_PARAMS);
    assert!(err_obj.message.contains("Invalid status filter type"));

    // 4. Array with non-string element
    let err_arr_elem = server
        .handle_list_tasks(&json!({"status": ["ready", 42]}))
        .unwrap_err();
    assert_eq!(err_arr_elem.code, ErrorCode::INVALID_PARAMS);
    assert!(err_arr_elem
        .message
        .contains("Invalid status filter element: expected string"));

    // 5. Invalid status string value
    let err_val = server
        .handle_list_tasks(&json!({"status": "not_a_real_status"}))
        .unwrap_err();
    assert_eq!(err_val.code, ErrorCode::INVALID_PARAMS);
    assert!(err_val
        .message
        .contains("Invalid status filter \"not_a_real_status\""));

    // 6. Array containing an invalid status string value
    let err_arr_val = server
        .handle_list_tasks(&json!({"status": ["ready", "bogus_status"]}))
        .unwrap_err();
    assert_eq!(err_arr_val.code, ErrorCode::INVALID_PARAMS);
    assert!(err_arr_val
        .message
        .contains("Invalid status filter \"bogus_status\""));

    // 7. Empty string
    let err_empty = server
        .handle_list_tasks(&json!({"status": ""}))
        .unwrap_err();
    assert_eq!(err_empty.code, ErrorCode::INVALID_PARAMS);
    assert!(err_empty.message.contains("Invalid status filter"));
}

#[test]
fn test_list_tasks_empty_array_status_filter_returns_empty() {
    let server = build_test_server();

    let res = server
        .handle_list_tasks(&json!({"status": [], "format": "json"}))
        .unwrap();
    let tasks = extract_task_objects(&res);
    assert!(
            tasks.is_empty(),
            "An empty array status filter must match nothing (never silently match everything), got {} tasks",
            tasks.len()
        );
}

#[test]
fn test_list_tasks_format_ascii_tree_and_nested_flag() {
    let server = build_test_server();

    // 1. list_tasks with format="ascii_tree"
    let res_tree = server
        .handle_list_tasks(&json!({"format": "ascii_tree"}))
        .unwrap();
    let text_tree = res_tree.content[0].as_text().unwrap().text.as_str();

    assert!(
        text_tree.contains("├── ") || text_tree.contains("└── "),
        "ascii_tree output must contain tree connectors: {text_tree}"
    );
    assert!(
        text_tree.contains("▌"),
        "ascii_tree output must contain context indicator ▌: {text_tree}"
    );
    assert!(
        text_tree.contains("tasks"),
        "ascii_tree output must contain task count footer: {text_tree}"
    );
    assert!(
        !text_tree.contains("\x1b["),
        "ascii_tree MCP output must not contain raw ANSI escape codes: {text_tree}"
    );

    // 2. list_tasks with format="tree"
    let res_tree2 = server
        .handle_list_tasks(&json!({"format": "tree"}))
        .unwrap();
    let text_tree2 = res_tree2.content[0].as_text().unwrap().text.as_str();
    assert!(text_tree2.contains("▌"));

    // 3. list_tasks with nested=true (default format -> ascii_tree)
    let res_nested = server.handle_list_tasks(&json!({"nested": true})).unwrap();
    let text_nested = res_nested.content[0].as_text().unwrap().text.as_str();
    assert!(text_nested.contains("▌"));
    assert!(text_nested.contains("├── ") || text_nested.contains("└── "));

    // 4. list_tasks with view="tree"
    let res_view = server.handle_list_tasks(&json!({"view": "tree"})).unwrap();
    let text_view = res_view.content[0].as_text().unwrap().text.as_str();
    assert!(text_view.contains("▌"));
}

#[test]
fn test_list_tasks_nested_json_brief_metadata() {
    let server = build_test_server();

    // 1. list_tasks with nested=true and format="json"
    let res = server
        .handle_list_tasks(&json!({"nested": true, "format": "json"}))
        .unwrap();
    let text = res.content[0].as_text().unwrap().text.as_str();
    let val: serde_json::Value =
        serde_json::from_str(text).expect("nested json must be valid JSON");

    assert!(val.get("total").is_some());
    assert!(val.get("showing").is_some());

    let tasks_arr = val
        .get("tasks")
        .and_then(|v| v.as_array())
        .expect("must have tasks array");
    assert!(!tasks_arr.is_empty(), "fixture tasks should be returned");

    // Container epics should have children nested inside
    let alpha_container = tasks_arr
        .iter()
        .find(|t| t.get("id").and_then(|id| id.as_str()) == Some("proj-alpha"))
        .expect("proj-alpha container must exist in nested tree");

    assert_eq!(
        alpha_container.get("is_context").and_then(|v| v.as_bool()),
        Some(true),
        "ancestor container node must have is_context: true"
    );

    let alpha_children = alpha_container
        .get("children")
        .and_then(|c| c.as_array())
        .expect("container must have children array");

    assert!(
        !alpha_children.is_empty(),
        "proj-alpha must contain child tasks nested under it"
    );

    let a1_task = alpha_children
        .iter()
        .find(|t| t.get("id").and_then(|id| id.as_str()) == Some("task-a1"))
        .expect("task-a1 must be nested under proj-alpha");

    assert_eq!(
        a1_task.get("title").and_then(|t| t.as_str()),
        Some("Alpha Task 1")
    );
    assert_eq!(
        a1_task.get("status").and_then(|s| s.as_str()),
        Some("ready")
    );
    assert_eq!(a1_task.get("intent").and_then(|i| i.as_i64()), Some(1));

    // Brief metadata: heavy signals and full body must NOT be present
    assert!(
        a1_task.get("signals").is_none(),
        "brief metadata must not contain heavy signals object"
    );
    assert!(
        a1_task.get("body").is_none(),
        "brief metadata must not contain document body"
    );

    // 2. list_tasks with format="nested_json" should give the exact same nested JSON
    let res_alias = server
        .handle_list_tasks(&json!({"format": "nested_json"}))
        .unwrap();
    let val_alias: serde_json::Value =
        serde_json::from_str(res_alias.content[0].as_text().unwrap().text.as_str())
            .expect("nested_json must be valid JSON");

    assert_eq!(val["total"], val_alias["total"]);
    assert_eq!(val["showing"], val_alias["showing"]);
}

#[test]
fn test_list_tasks_json_tree_alias_and_schema() {
    let server = build_test_server();

    // 1. Runtime: format="json_tree" returns nested JSON
    let res = server
        .handle_list_tasks(&json!({"format": "json_tree"}))
        .unwrap();
    let text = res.content[0].as_text().unwrap().text.as_str();
    let val: serde_json::Value =
        serde_json::from_str(text).expect("json_tree must return valid JSON");
    assert!(val.get("tasks").is_some());
    assert!(val.get("total").is_some());

    // 2. Schema honesty: list_tasks schema enum must include "json_tree"
    let tools = PkbSearchServer::get_all_tools();
    let list_tool = tools
        .iter()
        .find(|t| t.name.as_ref() == "list_tasks")
        .expect("list_tasks must exist");
    let schema = serde_json::to_value(&list_tool.input_schema).unwrap();
    let format_prop = schema
        .pointer("/properties/format/enum")
        .and_then(|v| v.as_array())
        .expect("format enum must exist in list_tasks");
    let enum_values: Vec<&str> = format_prop.iter().filter_map(|v| v.as_str()).collect();
    assert!(
        enum_values.contains(&"json_tree"),
        "list_tasks schema format enum must include 'json_tree', got: {enum_values:?}"
    );
}

#[test]
fn test_list_tasks_empty_results_return_valid_json_in_json_formats() {
    let server = build_test_server();

    // Flat JSON modes (explicit format="json", ready/queued status filters, offset,
    // and implicit JSON default when `fields` or `budget_ms` is supplied).
    let flat_cases = [
        (
            "tag + open statuses",
            json!({"tags": ["nonexistent-tag"], "status": ["ready", "in_progress"], "format": "json"}),
            0usize,
            false,
        ),
        (
            "status=ready no matches",
            json!({"status": "ready", "project": "NonExistentProject", "format": "json"}),
            0usize,
            false,
        ),
        (
            "status=queued no matches",
            json!({"status": "queued", "project": "NonExistentProject", "format": "json"}),
            0usize,
            false,
        ),
        (
            "non-zero offset",
            json!({"project": "NonExistentProject", "offset": 20, "format": "json"}),
            20usize,
            false,
        ),
        (
            "implicit json via fields",
            json!({"project": "NonExistentProject", "fields": ["id", "title"]}),
            0usize,
            false,
        ),
        (
            "implicit json via budget_ms",
            json!({"project": "NonExistentProject", "budget_ms": 500}),
            0usize,
            true,
        ),
    ];

    for (label, args, expected_offset, expect_timed_out) in flat_cases {
        let res = server
            .handle_list_tasks(&args)
            .unwrap_or_else(|e| panic!("{label}: list_tasks failed: {e:?}"));
        let text = res.content[0].as_text().unwrap().text.as_str();
        let parsed: serde_json::Value = serde_json::from_str(text).unwrap_or_else(|e| {
            panic!("{label}: expected valid JSON in content[0].text ({e}), got: {text}")
        });
        assert_eq!(parsed["total"], 0, "{label}");
        assert_eq!(parsed["showing"], 0, "{label}");
        assert_eq!(parsed["offset"], expected_offset, "{label}");
        assert_eq!(parsed["has_more"], false, "{label}");
        assert_eq!(parsed["next_offset"], serde_json::Value::Null, "{label}");
        assert_eq!(parsed["tasks"], json!([]), "{label}");
        if expect_timed_out {
            assert_eq!(parsed["timed_out"], json!([]), "{label}");
        } else {
            assert!(parsed.get("timed_out").is_none(), "{label}");
        }
        assert_eq!(
            Some(&parsed),
            res.structured_content.as_ref(),
            "{label}: content[0].text JSON must match structured_content"
        );
    }

    // Nested JSON modes (`nested_json`, `json_tree`, and `nested`/`view=tree` with JSON).
    let nested_cases = [
        (
            "nested=true + format=json",
            json!({"project": "NonExistentProject", "nested": true, "format": "json"}),
        ),
        (
            "view=tree + format=json",
            json!({"project": "NonExistentProject", "view": "tree", "format": "json"}),
        ),
        (
            "format=nested_json",
            json!({"project": "NonExistentProject", "format": "nested_json"}),
        ),
        (
            "format=json_tree",
            json!({"project": "NonExistentProject", "format": "json_tree"}),
        ),
        (
            "nested=true + implicit json via fields",
            json!({"project": "NonExistentProject", "nested": true, "fields": ["id", "title"]}),
        ),
    ];

    for (label, args) in nested_cases {
        let res = server
            .handle_list_tasks(&args)
            .unwrap_or_else(|e| panic!("{label}: list_tasks failed: {e:?}"));
        let text = res.content[0].as_text().unwrap().text.as_str();
        let parsed: serde_json::Value = serde_json::from_str(text).unwrap_or_else(|e| {
            panic!("{label}: expected valid JSON in content[0].text ({e}), got: {text}")
        });
        assert_eq!(parsed["total"], 0, "{label}");
        assert_eq!(parsed["showing"], 0, "{label}");
        assert_eq!(parsed["offset"], 0, "{label}");
        assert_eq!(parsed["has_more"], false, "{label}");
        assert_eq!(parsed["next_offset"], serde_json::Value::Null, "{label}");
        assert_eq!(parsed["tasks"], json!([]), "{label}");
        assert_eq!(parsed["tree"], "", "{label}");
        assert_eq!(
            Some(&parsed),
            res.structured_content.as_ref(),
            "{label}: content[0].text JSON must match structured_content"
        );
    }
}

#[test]
fn test_list_tasks_empty_results_preserve_plain_text_in_non_json_formats() {
    let server = build_test_server();

    let cases = [
        (
            json!({"project": "NonExistentProject"}),
            "No tasks found matching filters.",
        ),
        (
            json!({"project": "NonExistentProject", "format": "markdown"}),
            "No tasks found matching filters.",
        ),
        (
            json!({"status": "ready", "project": "NonExistentProject", "format": "markdown"}),
            "No ready tasks found.",
        ),
        (
            json!({"status": "queued", "project": "NonExistentProject", "format": "markdown"}),
            "No tasks found matching filters.",
        ),
        (
            json!({"project": "NonExistentProject", "format": "tree"}),
            "No tasks found matching filters.",
        ),
        (
            json!({"project": "NonExistentProject", "format": "ascii_tree"}),
            "No tasks found matching filters.",
        ),
    ];

    for (args, expected_text) in cases {
        let res = server.handle_list_tasks(&args).unwrap();
        let text = res.content[0].as_text().unwrap().text.as_str();
        assert_eq!(text, expected_text, "args={args}");
        let sc = res
            .structured_content
            .as_ref()
            .expect("structured_content present");
        assert_eq!(sc["total"], 0, "args={args}");
        assert_eq!(sc["tasks"], json!([]), "args={args}");
    }
}
