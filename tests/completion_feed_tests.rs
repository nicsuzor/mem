//! Integration tests for the completion feed in `list_tasks` and release/handling
//! metadata lifecycle (`released_at`, `origin_agent`, `handled_at`, `handled_by`,
//! `pr_url`, `branch`, `release_summary`, `reason`, `created`).

use mem::embeddings::Embedder;
use mem::graph_store::GraphStore;
use mem::mcp_server::PkbSearchServer;
use mem::vectordb::VectorStore;
use parking_lot::RwLock;
use rmcp::model::ErrorCode;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tempfile::TempDir;

fn setup_server() -> (PkbSearchServer, TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    fs::create_dir_all(root.join("tasks")).unwrap();
    fs::create_dir_all(root.join("projects")).unwrap();
    fs::write(
        root.join("polecat.yaml"),
        "projects:\n  proj-a: {}\n  proj-b: {}\n",
    )
    .unwrap();

    let graph = GraphStore::build_from_directory(root);
    let store = VectorStore::new(3);
    let embedder = Embedder::new_dummy();
    let db_path = root.join("pkb_vectors.bin");

    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    (server, tmp)
}

fn write_task_md(root: &Path, filename: &str, frontmatter: &str, body: &str) {
    let path = root.join("tasks").join(filename);
    fs::write(&path, format!("---\n{frontmatter}\n---\n\n{body}\n")).unwrap();
}

fn rebuild_from_disk(server: &PkbSearchServer, _root: &Path) {
    server
        .dispatch_tool_sync("refresh_graph", &json!({}))
        .expect("refresh_graph must succeed");
}

fn response_text(res: &rmcp::model::CallToolResult) -> String {
    res.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect()
}

fn response_json(res: &rmcp::model::CallToolResult) -> Value {
    let text = response_text(res);
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("expected JSON ({e}), got:\n{text}"))
}

fn task_ids(res: &rmcp::model::CallToolResult) -> Vec<String> {
    let val = res
        .structured_content
        .clone()
        .unwrap_or_else(|| response_json(res));
    val.get("tasks")
        .and_then(|t| t.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.get("id").and_then(|v| v.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn test_list_tasks_sort_released_at_desc_ordering_and_timezones() {
    let (server, tmp) = setup_server();
    let root = tmp.path();

    write_task_md(
        root,
        "t-early.md",
        "id: t-early\ntitle: Early\ntype: task\nstatus: done\nreleased_at: 2026-11-23T04:00:00Z\nmodified: 2026-11-23T04:00:00Z",
        "Early body",
    );
    write_task_md(
        root,
        "t-mid-offset.md",
        "id: t-mid-offset\ntitle: Mid with timezone offset\ntype: task\nstatus: done\nreleased_at: 2026-11-23T15:30:00+10:00\nmodified: 2026-11-23T05:30:00Z",
        "Mid body",
    );
    write_task_md(
        root,
        "t-latest.md",
        "id: t-latest\ntitle: Latest\ntype: task\nstatus: done\nreleased_at: 2026-11-23T06:00:00Z\nmodified: 2026-11-23T06:00:00Z",
        "Latest body",
    );
    write_task_md(
        root,
        "t-tie-b.md",
        "id: t-tie-b\ntitle: Tie B\ntype: task\nstatus: done\nreleased_at: 2026-11-23T05:00:00Z\nmodified: 2026-11-23T05:00:00Z",
        "Tie B body",
    );
    write_task_md(
        root,
        "t-tie-a.md",
        "id: t-tie-a\ntitle: Tie A\ntype: task\nstatus: done\nreleased_at: 2026-11-23T05:00:00Z\nmodified: 2026-11-23T05:00:00Z",
        "Tie A body",
    );
    // Legacy done tasks without released_at must always sort after released tasks,
    // even when their modified timestamp is newer.
    write_task_md(
        root,
        "t-legacy-newer.md",
        "id: t-legacy-newer\ntitle: Legacy Newer\ntype: task\nstatus: done\nmodified: 2026-11-23T09:00:00Z",
        "Legacy newer",
    );
    write_task_md(
        root,
        "t-legacy-older.md",
        "id: t-legacy-older\ntitle: Legacy Older\ntype: task\nstatus: done\nmodified: 2026-11-22T09:00:00Z",
        "Legacy older",
    );

    rebuild_from_disk(&server, root);

    let res = server
        .dispatch_tool_sync(
            "list_tasks",
            &json!({
                "status": "done",
                "sort": "released_at_desc",
                "format": "json"
            }),
        )
        .expect("list_tasks released_at_desc must succeed");

    assert_eq!(
        task_ids(&res),
        vec![
            "t-latest",
            "t-mid-offset",
            "t-tie-a",
            "t-tie-b",
            "t-early",
            "t-legacy-newer",
            "t-legacy-older",
        ]
    );

    // Truncation applies after sorting
    let top2 = server
        .dispatch_tool_sync(
            "list_tasks",
            &json!({
                "status": "done",
                "sort": "released_at_desc",
                "limit": 2,
                "format": "json"
            }),
        )
        .expect("list_tasks with limit must succeed");
    assert_eq!(task_ids(&top2), vec!["t-latest", "t-mid-offset"]);
}

#[test]
fn test_list_tasks_released_since_filter_and_validation() {
    let (server, tmp) = setup_server();
    let root = tmp.path();

    write_task_md(
        root,
        "t-before.md",
        "id: t-before\ntitle: Before\ntype: task\nstatus: done\nreleased_at: 2026-11-23T04:59:59Z",
        "Body",
    );
    write_task_md(
        root,
        "t-exact.md",
        "id: t-exact\ntitle: Exact\ntype: task\nstatus: done\nreleased_at: 2026-11-23T05:00:00Z",
        "Body",
    );
    write_task_md(
        root,
        "t-after-tz.md",
        "id: t-after-tz\ntitle: After TZ\ntype: task\nstatus: partial\nreleased_at: 2026-11-23T15:01:00+10:00",
        "Body",
    );
    write_task_md(
        root,
        "t-unreleased.md",
        "id: t-unreleased\ntitle: Unreleased\ntype: task\nstatus: done\nmodified: 2026-11-23T08:00:00Z",
        "Body",
    );

    rebuild_from_disk(&server, root);

    // Exact inclusive timestamp bound; works without passing status or include_done
    let res = server
        .dispatch_tool_sync(
            "list_tasks",
            &json!({
                "released_since": "2026-11-23T05:00:00Z",
                "sort": "released_at_desc",
                "format": "json"
            }),
        )
        .expect("released_since query must succeed");
    assert_eq!(task_ids(&res), vec!["t-after-tz", "t-exact"]);

    // Explicit include_done: false hides terminal done tasks even when released_since is active
    let open_only = server
        .dispatch_tool_sync(
            "list_tasks",
            &json!({
                "released_since": "2026-11-23T05:00:00Z",
                "include_done": false,
                "sort": "released_at_desc",
                "format": "json"
            }),
        )
        .expect("released_since with include_done=false must succeed");
    assert_eq!(task_ids(&open_only), vec!["t-after-tz"]);

    // Date-only bound (UTC midnight inclusive)
    let date_only = server
        .dispatch_tool_sync(
            "list_tasks",
            &json!({
                "released_since": "2026-11-23",
                "sort": "released_at_desc",
                "format": "json"
            }),
        )
        .expect("date-only released_since must succeed");
    assert_eq!(
        task_ids(&date_only),
        vec!["t-after-tz", "t-exact", "t-before"]
    );

    // Invalid inputs fail loud with INVALID_PARAMS
    for bad in [json!("not-a-date"), json!(""), json!(12345)] {
        let err = server
            .dispatch_tool_sync("list_tasks", &json!({ "released_since": bad }))
            .expect_err("invalid released_since must fail loud");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        assert!(
            err.message.contains("released_since"),
            "error must name released_since: {}",
            err.message
        );
    }
}

#[test]
fn test_schemas_advertise_completion_feed_parameters_and_fields() {
    let tools = PkbSearchServer::get_published_tools();

    let list_tasks = tools
        .iter()
        .find(|t| t.name.as_ref() == "list_tasks")
        .expect("list_tasks published");
    let lt_schema = serde_json::to_value(&list_tasks.input_schema).unwrap();
    let lt_props = lt_schema["properties"].as_object().unwrap();
    assert!(lt_props.contains_key("released_since"));
    assert!(lt_props.contains_key("unhandled"));
    let sort_enum = lt_props["sort"]["enum"].as_array().unwrap();
    assert!(sort_enum
        .iter()
        .any(|v| v.as_str() == Some("released_at_desc")));
}
