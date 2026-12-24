//! Contract tests for the slimmed knowledge-base MCP surface.
//!
//! Covers:
//! - Synchronous `release_task` without `wait` / `handback` or verifier env gating
//! - Unlocked, nullable `verdict_id`, `handled_at`, `handled_by`, `reason` on `update_task`
//! - Rejection of `status: "settling"`
//! - Syntax-only `project` slug validation without a `polecat.yaml` registry
//! - `list_tasks(fields: [..., "verdict_id"])` and canonical `unhandled: true` filter
//! - Promotion of `export_graph` into published tools
//! - Removal of 39 retired tools/shims, MCP prompts, and template claiming

use mem::embeddings::Embedder;
use mem::graph_store::GraphStore;
use mem::mcp_server::PkbSearchServer;
use mem::vectordb::VectorStore;
use parking_lot::RwLock;
use rmcp::model::ErrorCode;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// Serialize env-var mutations across tests in this integration binary.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn make_server(root: &std::path::Path) -> PkbSearchServer {
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    let graph = GraphStore::build_from_directory(root);
    let store = VectorStore::new(3);
    let embedder = Embedder::new_dummy();
    let db_path = root.join("pkb_vectors.bin");
    PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    )
}

fn result_json(res: &rmcp::model::CallToolResult) -> Value {
    if let Some(sc) = &res.structured_content {
        return sc.clone();
    }
    let text: String = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("expected JSON ({e}): {text}"))
}

#[test]
fn test_release_task_schema_omits_wait_and_handback_and_rejects_them() {
    let tools = PkbSearchServer::get_published_tools();
    let release = tools
        .iter()
        .find(|t| t.name.as_ref() == "release_task")
        .expect("release_task must be published");
    let props = release
        .input_schema
        .get("properties")
        .and_then(|v| v.as_object())
        .expect("release_task properties");
    assert!(
        !props.contains_key("wait"),
        "release_task schema must omit 'wait'"
    );
    assert!(
        !props.contains_key("handback"),
        "release_task schema must omit 'handback'"
    );

    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path());
    let created = result_json(
        &server
            .dispatch_tool_sync(
                "create_task",
                &json!({"title": "Sync release check", "slug": "sync-rel"}),
            )
            .unwrap(),
    );
    let id = created["id"].as_str().unwrap();

    for extra in [json!({"wait": false}), json!({"handback": "argdown"})] {
        let mut args = json!({
            "id": id,
            "status": "done",
            "summary": "Done work"
        });
        for (k, v) in extra.as_object().unwrap() {
            args.as_object_mut().unwrap().insert(k.clone(), v.clone());
        }
        let err = server
            .dispatch_tool_sync("release_task", &args)
            .expect_err("wait/handback must be rejected as undeclared params");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    }
}

#[test]
fn test_release_task_is_synchronous_even_if_verifier_env_set() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("MEM_VERIFIER_URL", "http://127.0.0.1:9");
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path());

    let created = result_json(
        &server
            .dispatch_tool_sync(
                "create_task",
                &json!({
                    "title": "Sync release ignores verifier env",
                    "slug": "sync-ver-env",
                    "body": "## Acceptance\n- [x] Ready to release\n"
                }),
            )
            .unwrap(),
    );
    let id = created["id"].as_str().unwrap();

    server
        .dispatch_tool_sync(
            "update_task",
            &json!({
                "id": id,
                "handled_at": "2026-01-01T00:00:00Z",
                "handled_by": "prior",
                "reason": "stale"
            }),
        )
        .unwrap();

    let rel = result_json(
        &server
            .dispatch_tool_sync(
                "release_task",
                &json!({
                    "id": id,
                    "status": "done",
                    "summary": "Completed synchronously"
                }),
            )
            .unwrap(),
    );
    std::env::remove_var("MEM_VERIFIER_URL");

    assert_eq!(rel["ok"], json!(true));
    assert_eq!(rel["status"], json!("done"));
    assert!(rel.get("accepted").is_none());
    assert!(rel.get("http_status").is_none());
    assert!(rel.get("verdict_id").is_none());

    let got = result_json(
        &server
            .dispatch_tool_sync("get_task", &json!({"id": id, "detail": "full"}))
            .unwrap(),
    );
    let fm = got["frontmatter"].as_object().unwrap();
    assert_eq!(fm.get("status").and_then(|v| v.as_str()), Some("done"));
    assert!(fm.get("released_at").and_then(|v| v.as_str()).is_some());
    assert!(fm.get("handled_at").is_none() || fm["handled_at"].is_null());
    assert!(fm.get("handled_by").is_none() || fm["handled_by"].is_null());
    assert!(fm.get("reason").is_none() || fm["reason"].is_null());
    assert!(fm.get("blocker").is_none() || fm["blocker"].is_null());
    assert!(!got["body"].as_str().unwrap().contains("## Release"));

    let feed = result_json(
        &server
            .dispatch_tool_sync("feed", &json!({"task_id": id}))
            .unwrap(),
    );
    let events = feed["events"].as_array().unwrap();
    let released = events
        .iter()
        .find(|e| e["event_type"] == "task.released")
        .expect("task.released event must be emitted");
    assert!(released["verdict_id"].is_null());
    assert!(!events
        .iter()
        .any(|e| e["event_type"] == "task.done" || e["event_type"] == "task.remanded"));
}

#[test]
fn test_update_task_schema_and_unlocked_nullable_fields_and_rejects_settling() {
    let tools = PkbSearchServer::get_published_tools();
    let update = tools
        .iter()
        .find(|t| t.name.as_ref() == "update_task")
        .expect("update_task must be published");
    let props = update
        .input_schema
        .get("properties")
        .and_then(|v| v.as_object())
        .expect("update_task properties");

    for field in ["verdict_id", "handled_at", "handled_by", "reason"] {
        let ftype = props
            .get(field)
            .and_then(|v| v.get("type"))
            .unwrap_or_else(|| panic!("update_task missing schema for '{field}'"));
        assert_eq!(
            ftype,
            &json!(["string", "null"]),
            "update_task.{field} must accept [\"string\", \"null\"], got {ftype}"
        );
    }

    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path());
    let created = result_json(
        &server
            .dispatch_tool_sync(
                "create_task",
                &json!({"title": "Mutable verdict task", "slug": "mut-verdict"}),
            )
            .unwrap(),
    );
    let id = created["id"].as_str().unwrap();

    // Set verdict_id, overwrite it, then clear it
    server
        .dispatch_tool_sync("update_task", &json!({"id": id, "verdict_id": "v-123"}))
        .unwrap();
    let got1 = result_json(
        &server
            .dispatch_tool_sync("get_task", &json!({"id": id}))
            .unwrap(),
    );
    assert_eq!(got1["frontmatter"]["verdict_id"], json!("v-123"));
    assert!(got1["frontmatter"].get("verdict_history").is_none());

    server
        .dispatch_tool_sync("update_task", &json!({"id": id, "verdict_id": "v-456"}))
        .unwrap();
    let got2 = result_json(
        &server
            .dispatch_tool_sync("get_task", &json!({"id": id}))
            .unwrap(),
    );
    assert_eq!(got2["frontmatter"]["verdict_id"], json!("v-456"));
    assert!(got2["frontmatter"].get("verdict_history").is_none());

    server
        .dispatch_tool_sync("update_task", &json!({"id": id, "verdict_id": null}))
        .unwrap();
    let got3 = result_json(
        &server
            .dispatch_tool_sync("get_task", &json!({"id": id}))
            .unwrap(),
    );
    assert!(got3["frontmatter"].get("verdict_id").is_none());

    // Set & clear handled_at / handled_by
    server
        .dispatch_tool_sync(
            "update_task",
            &json!({
                "id": id,
                "handled_at": "2026-12-20T00:00:00Z",
                "handled_by": "owner"
            }),
        )
        .unwrap();
    server
        .dispatch_tool_sync(
            "update_task",
            &json!({"id": id, "handled_at": null, "handled_by": null}),
        )
        .unwrap();
    let got4 = result_json(
        &server
            .dispatch_tool_sync("get_task", &json!({"id": id}))
            .unwrap(),
    );
    assert!(got4["frontmatter"].get("handled_at").is_none());
    assert!(got4["frontmatter"].get("handled_by").is_none());

    // Reject status: "settling"
    let err = server
        .dispatch_tool_sync("update_task", &json!({"id": id, "status": "settling"}))
        .expect_err("status=settling must be rejected");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
}

#[test]
fn test_project_slug_syntax_validation_without_polecat_yaml() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("AOPS_SESSIONS");
    std::env::remove_var("AOPS_POLECAT_CONFIG");

    let tmp = tempfile::tempdir().unwrap();
    assert!(!tmp.path().join("polecat.yaml").exists());
    let server = make_server(tmp.path());

    // create_task normalizes valid slug without polecat.yaml
    let created = result_json(
        &server
            .dispatch_tool_sync(
                "create_task",
                &json!({
                    "title": "Project syntax check",
                    "slug": "proj-syntax",
                    "project": "  My_New-Proj1  "
                }),
            )
            .unwrap(),
    );
    let id = created["id"].as_str().unwrap();
    assert_eq!(created["project"], json!("my_new-proj1"));

    // update_task normalizes valid slug without polecat.yaml
    server
        .dispatch_tool_sync("update_task", &json!({"id": id, "project": "Another_2-Ok"}))
        .unwrap();
    let got = result_json(
        &server
            .dispatch_tool_sync("get_task", &json!({"id": id}))
            .unwrap(),
    );
    assert_eq!(got["project"], json!("another_2-ok"));

    // Invalid syntax rejected on create_task and update_task
    let too_long = "a".repeat(65);
    for bad in ["-bad", "_bad", "has space", "bad/slash", too_long.as_str()] {
        let ce = server
            .dispatch_tool_sync(
                "create_task",
                &json!({"title": "Bad proj", "slug": "bad-proj", "project": bad}),
            )
            .expect_err("invalid project slug must be rejected on create_task");
        assert_eq!(ce.code, ErrorCode::INVALID_PARAMS);

        let ue = server
            .dispatch_tool_sync("update_task", &json!({"id": id, "project": bad}))
            .expect_err("invalid project slug must be rejected on update_task");
        assert_eq!(ue.code, ErrorCode::INVALID_PARAMS);
    }
}

#[test]
fn test_list_tasks_verdict_id_projection_and_unhandled_filter() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();

    let write_task = |file: &str, fm: &str| {
        std::fs::write(tasks_dir.join(file), format!("---\n{fm}\n---\n\nBody.\n")).unwrap();
    };

    // Should be included in unhandled: true
    write_task(
        "review_unrel.md",
        "id: rev_unrel\ntitle: Review unreleased\ntype: task\nstatus: review",
    );
    write_task(
        "done_rel.md",
        "id: done_rel\ntitle: Done released\ntype: task\nstatus: done\nreleased_at: 2026-12-20T00:00:00Z\nverdict_id: v-done-1",
    );
    write_task(
        "partial_rel.md",
        "id: partial_rel\ntitle: Partial released\ntype: task\nstatus: partial\nreleased_at: 2026-12-20T00:00:00Z",
    );
    write_task(
        "failed_rel.md",
        "id: failed_rel\ntitle: Failed released\ntype: task\nstatus: failed\nreleased_at: 2026-12-20T00:00:00Z",
    );

    // Should be excluded from unhandled: true
    write_task(
        "done_unrel.md",
        "id: done_unrel\ntitle: Done unreleased\ntype: task\nstatus: done",
    );
    write_task(
        "partial_unrel.md",
        "id: partial_unrel\ntitle: Partial unreleased\ntype: task\nstatus: partial",
    );
    write_task(
        "failed_unrel.md",
        "id: failed_unrel\ntitle: Failed unreleased\ntype: task\nstatus: failed",
    );
    write_task(
        "cancelled_rel.md",
        "id: cancelled_rel\ntitle: Cancelled released\ntype: task\nstatus: cancelled\nreleased_at: 2026-12-20T00:00:00Z",
    );
    write_task(
        "archived_rel.md",
        "id: archived_rel\ntitle: Archived released\ntype: task\nstatus: archived\nreleased_at: 2026-12-20T00:00:00Z",
    );
    write_task(
        "reopened_in_prog.md",
        "id: reopened_ip\ntitle: Reopened in progress\ntype: task\nstatus: in_progress\nreleased_at: 2026-12-20T00:00:00Z",
    );
    write_task(
        "reopened_ready.md",
        "id: reopened_ready\ntitle: Reopened ready\ntype: task\nstatus: ready\nreleased_at: 2026-12-20T00:00:00Z",
    );
    write_task(
        "done_handled.md",
        "id: done_handled\ntitle: Done handled\ntype: task\nstatus: done\nreleased_at: 2026-12-20T00:00:00Z\nhandled_at: 2026-12-20T01:00:00Z",
    );
    write_task(
        "review_handled.md",
        "id: rev_handled\ntitle: Review handled\ntype: task\nstatus: review\nhandled_at: 2026-12-20T01:00:00Z",
    );

    let server = make_server(tmp.path());
    let listed = result_json(
        &server
            .dispatch_tool_sync(
                "list_tasks",
                &json!({
                    "format": "json",
                    "unhandled": true,
                    "fields": ["id", "verdict_id", "handled_at", "handled_by"]
                }),
            )
            .unwrap(),
    );
    let tasks = listed["tasks"].as_array().unwrap();
    let mut ids: Vec<&str> = tasks.iter().map(|t| t["id"].as_str().unwrap()).collect();
    ids.sort();
    assert_eq!(
        ids,
        vec!["done_rel", "failed_rel", "partial_rel", "rev_unrel"]
    );

    let done_row = tasks.iter().find(|t| t["id"] == "done_rel").unwrap();
    assert_eq!(done_row["verdict_id"], json!("v-done-1"));
}

#[test]
fn test_export_graph_published_and_39_removed_tools_absent_and_method_not_found() {
    let published = PkbSearchServer::get_published_tools();
    let exp = published
        .iter()
        .find(|t| t.name.as_ref() == "export_graph")
        .expect("export_graph must be published");
    let exp_props = exp
        .input_schema
        .get("properties")
        .and_then(|v| v.as_object())
        .expect("export_graph properties");
    for param in [
        "format",
        "focus",
        "max_depth",
        "project",
        "include_done",
        "allow_full",
    ] {
        assert!(
            exp_props.contains_key(param),
            "missing export_graph.{param}"
        );
    }

    let removed = [
        // 6 excalidraw MCP tools
        "list_excalidraw",
        "get_excalidraw",
        "write_excalidraw",
        "graph_excalidraw",
        "diff_excalidraw",
        "sync_excalidraw",
        // 15 retired tools
        "top_n_by_metric",
        "nested_tasks",
        "get_dependency_tree",
        "pkb_trace",
        "find_duplicates",
        "get_consolidation_cluster",
        "apply_consolidation_batch",
        "batch_update",
        "batch_merge",
        "batch_create_epics",
        "refresh_graph",
        "repair_index_orphans",
        "task_summary",
        "get_stats",
        "detect_weight_divergence",
        // 18 dispatch-only shims
        "complete_task",
        "create_memory",
        "retrieve_memory",
        "list_memories",
        "search_by_tag",
        "task_search",
        "get_network_metrics",
        "get_task_children",
        "pkb_orphans",
        "get_semantic_neighbors",
        "batch_reparent",
        "batch_archive",
        "merge_node",
        "batch_reclassify",
        "add_observations",
        "delete_observations",
        "edit",
        "graph_stats",
    ];
    assert_eq!(removed.len(), 39);

    let all_tools = PkbSearchServer::get_all_tools();
    let all_names: std::collections::HashSet<&str> =
        all_tools.iter().map(|t| t.name.as_ref()).collect();
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path());

    for name in removed {
        assert!(!all_names.contains(name), "tool '{name}' must be removed");
        let err = server
            .dispatch_tool_sync(name, &json!({}))
            .expect_err("removed tool must fail dispatch");
        assert_eq!(
            err.code,
            ErrorCode::METHOD_NOT_FOUND,
            "removed tool '{name}' must return METHOD_NOT_FOUND, got {err:?}"
        );
    }

    // MCP prompts capability must be disabled
    let info = rmcp::ServerHandler::get_info(&server);
    assert!(
        info.capabilities.prompts.is_none(),
        "MCP prompts capability must be disabled"
    );
}

#[test]
fn test_claim_task_rejects_templates_without_copying() {
    let tmp = tempfile::tempdir().unwrap();
    let wf_dir = tmp.path().join("workflows");
    std::fs::create_dir_all(&wf_dir).unwrap();
    std::fs::write(
        wf_dir.join("daily.md"),
        "---\nid: daily\ntitle: Daily Review\ntype: work\ngenre: template\n---\n\nSteps.\n",
    )
    .unwrap();

    let server = make_server(tmp.path());
    let before_count = std::fs::read_dir(tmp.path().join("tasks")).unwrap().count();
    let err = server
        .dispatch_tool_sync("claim_task", &json!({"id": "daily"}))
        .expect_err("claiming a template must be rejected");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    let after_count = std::fs::read_dir(tmp.path().join("tasks")).unwrap().count();
    assert_eq!(before_count, after_count, "no task copy should be created");
}
