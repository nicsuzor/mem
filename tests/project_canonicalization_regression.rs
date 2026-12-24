//! Regression tests for syntax-only project slug normalization on write, lint, and read paths.
//!
//! No external `polecat.yaml` registry is consulted: `project` values are trimmed,
//! ASCII-lowercased, and checked against `^[a-z0-9][a-z0-9_-]{0,63}$`.

use mem::embeddings::Embedder;
use mem::graph_store::GraphStore;
use mem::lint::{lint_directory, write_fixes};
use mem::mcp_server::PkbSearchServer;
use mem::vectordb::VectorStore;
use parking_lot::RwLock;
use serde_json::json;
use std::fs;
use std::sync::Arc;

fn setup_test_pkb() -> (tempfile::TempDir, PkbSearchServer, Arc<RwLock<GraphStore>>) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let db_path = root.join("pkb_vectors.bin");

    fs::create_dir_all(root.join("tasks")).unwrap();
    fs::create_dir_all(root.join("epics")).unwrap();
    fs::create_dir_all(root.join("goals")).unwrap();

    // Seed a root goal
    fs::write(
        root.join("goals/goal-root.md"),
        "---\nid: goal-root\ntitle: Root Goal\ntype: target\nstatus: ready\nproject: aops\n---\n\nRoot Goal.\n",
    )
    .unwrap();

    // Seed a root epic container under the goal
    fs::write(
        root.join("epics/root-12345678.md"),
        "---\nid: root-12345678\ntitle: Root Epic\ntype: task\nstatus: ready\nparent: goal-root\nproject: aops\n---\n\nRoot Epic.\n",
    )
    .unwrap();

    let graph_store = GraphStore::build_from_directory(&root);
    let graph = Arc::new(RwLock::new(graph_store));
    let store = Arc::new(RwLock::new(VectorStore::new(3)));
    let embedder = Arc::new(Embedder::new_dummy());

    let server = PkbSearchServer::new(store, embedder, root.clone(), db_path, graph.clone());
    (tmp, server, graph)
}

#[test]
fn test_create_task_normalizes_project_slug_on_write() {
    let (_tmp, server, _graph) = setup_test_pkb();

    let res = server
        .bench_create_task(&json!({
            "title": "Task with mixed-case project",
            "slug": "task-mixed",
            "parent": "root-12345678",
            "project": "  My_Proj-1  ",
        }))
        .unwrap();

    let text = res.content[0].as_text().unwrap().text.as_str();
    let val: serde_json::Value = serde_json::from_str(text).unwrap();
    let id = val.get("id").unwrap().as_str().unwrap();

    assert!(
        id.starts_with("my_proj_1_"),
        "id should have sanitized normalized prefix, got: {id}"
    );

    let task_res = server.bench_get_task(&json!({"id": id})).unwrap();
    let task_text = task_res.content[0].as_text().unwrap().text.as_str();
    let task_val: serde_json::Value = serde_json::from_str(task_text).unwrap();
    assert_eq!(
        task_val.get("project").and_then(|v| v.as_str()),
        Some("my_proj-1"),
        "stored project must be trimmed and lowercased"
    );
}

#[test]
fn test_update_task_normalizes_project_slug_on_write() {
    let (_tmp, server, _graph) = setup_test_pkb();

    let res = server
        .bench_create_task(&json!({
            "title": "Task to update",
            "slug": "task-to-update",
            "parent": "root-12345678",
            "project": "other-proj",
        }))
        .unwrap();

    let text = res.content[0].as_text().unwrap().text.as_str();
    let val: serde_json::Value = serde_json::from_str(text).unwrap();
    let id = val.get("id").unwrap().as_str().unwrap();

    server
        .bench_update_task(&json!({
            "id": id,
            "project": "AcademicOps",
        }))
        .unwrap();

    let task_res = server.bench_get_task(&json!({"id": id})).unwrap();
    let task_text = task_res.content[0].as_text().unwrap().text.as_str();
    let task_val: serde_json::Value = serde_json::from_str(task_text).unwrap();
    assert_eq!(
        task_val.get("project").and_then(|v| v.as_str()),
        Some("academicops"),
        "updated project must be lowercased"
    );
}

#[test]
fn test_list_tasks_matches_project_case_insensitively() {
    let (_tmp, server, _graph) = setup_test_pkb();

    let res1 = server
        .bench_create_task(&json!({
            "title": "Task 1",
            "slug": "task-1",
            "parent": "root-12345678",
            "project": "aops",
        }))
        .unwrap();
    let id1 =
        serde_json::from_str::<serde_json::Value>(res1.content[0].as_text().unwrap().text.as_str())
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

    let res2 = server
        .bench_create_task(&json!({
            "title": "Task 2",
            "slug": "task-2",
            "parent": "root-12345678",
            "project": "AOPS",
        }))
        .unwrap();
    let id2 =
        serde_json::from_str::<serde_json::Value>(res2.content[0].as_text().unwrap().text.as_str())
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

    let list_lower = server
        .bench_list_tasks(&json!({
            "project": "aops",
            "format": "json",
        }))
        .unwrap();
    let lower_val: serde_json::Value =
        serde_json::from_str(list_lower.content[0].as_text().unwrap().text.as_str()).unwrap();
    let lower_ids: Vec<String> = lower_val["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_string())
        .collect();

    let list_upper = server
        .bench_list_tasks(&json!({
            "project": "AoPs",
            "format": "json",
        }))
        .unwrap();
    let upper_val: serde_json::Value =
        serde_json::from_str(list_upper.content[0].as_text().unwrap().text.as_str()).unwrap();
    let upper_ids: Vec<String> = upper_val["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_string())
        .collect();

    assert_eq!(lower_ids.len(), 3);
    assert_eq!(
        lower_ids, upper_ids,
        "case variants must return identical result sets"
    );
    assert!(lower_ids.contains(&id1));
    assert!(lower_ids.contains(&id2));
}

#[test]
fn test_regression_lint_normalizes_mixed_case_project_slug() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let db_path = root.join("pkb_vectors.bin");

    fs::create_dir_all(root.join("tasks")).unwrap();
    fs::create_dir_all(root.join("epics")).unwrap();
    fs::create_dir_all(root.join("goals")).unwrap();

    fs::write(
        root.join("goals/goal-root.md"),
        "---\nid: goal-root\ntitle: Root Goal\ntype: target\nstatus: ready\nproject: aops\nworth: 1.0\n---\n\nRoot.\n",
    )
    .unwrap();

    fs::write(
        root.join("epics/root-12345678.md"),
        "---\nid: root-12345678\ntitle: Root Epic\ntype: task\nstatus: ready\nparent: goal-root\nproject: aops\n---\n\nRoot.\n\n## Acceptance criteria\n- Verified\n",
    )
    .unwrap();

    let variant_file = root.join("tasks/demo-22222222.md");
    fs::write(
        &variant_file,
        "---\nid: demo-22222222\ntitle: Variant Task\ntype: task\nstatus: ready\nparent: root-12345678\nproject: MyProj\n---\n\nBody.\n\n## Acceptance criteria\n- Verified\n",
    )
    .unwrap();

    let (results, summary) = lint_directory(&root, false, false);
    assert_eq!(summary.files_with_issues, 1);
    let variant_res = results.iter().find(|r| r.path == variant_file).unwrap();
    assert!(
        variant_res
            .diagnostics
            .iter()
            .any(|d| d.rule == "fm-project-alias"),
        "lint must flag mixed-case project slug for normalization: {:?}",
        variant_res.diagnostics
    );

    let (results_fix, _) = lint_directory(&root, true, false);
    let written = write_fixes(&results_fix);
    assert_eq!(written, 1);

    let content_after = fs::read_to_string(&variant_file).unwrap();
    assert!(
        content_after.contains("project: myproj"),
        "repaired file must have 'project: myproj', got: {content_after}"
    );

    let (_, clean_summary) = lint_directory(&root, false, false);
    assert_eq!(clean_summary.files_with_issues, 0);

    let graph_store = GraphStore::build_from_directory(&root);
    let graph = Arc::new(RwLock::new(graph_store));
    let store = Arc::new(RwLock::new(VectorStore::new(3)));
    let embedder = Arc::new(Embedder::new_dummy());
    let server = PkbSearchServer::new(store, embedder, root, db_path, graph);

    let list_lower = server
        .bench_list_tasks(&json!({"project": "myproj", "format": "json"}))
        .unwrap();
    let list_mixed = server
        .bench_list_tasks(&json!({"project": "MyProj", "format": "json"}))
        .unwrap();
    assert_eq!(
        list_lower.content[0].as_text().unwrap().text,
        list_mixed.content[0].as_text().unwrap().text
    );
}
