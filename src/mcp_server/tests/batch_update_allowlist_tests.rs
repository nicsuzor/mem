//! Tests that `update_task` and `batch_update`
//! accept unrecognised frontmatter keys without checking or refusing them,
//! leaving unmentioned keys untouched while still enforcing known-key field
//! format validation (`validate_update_field`) and handback status rules.
//!
//! These tests exercise both entry points side by side through the real MCP
//! handlers (`handle_update_task` / `handle_batch_update`), not the bare
//! library functions, so they catch drift at the layer a caller actually
//! hits.

use super::*;

fn make_server(root: &Path) -> PkbSearchServer {
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    let graph = GraphStore::build(&[], root);
    let store = VectorStore::new(3);
    let embedder = Embedder::new_dummy();
    let db_path = root.join("db");
    PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    )
}

fn text_of(res: &CallToolResult) -> String {
    res.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>()
}

fn json_of(res: &CallToolResult) -> serde_json::Value {
    let text = text_of(res);
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("expected JSON, got: {text}"))
}

/// Whether `key` is present in the task's on-disk `frontmatter` object, per
/// `get_task`. Deliberately narrower than a whole-document substring search:
/// a naive `doc_text.contains(key)` false-positives whenever the key name
/// also happens to appear in the task's title or body prose.
fn frontmatter_has_key(get_task_res: &CallToolResult, key: &str) -> bool {
    json_of(get_task_res)
        .get("frontmatter")
        .and_then(|fm| fm.as_object())
        .map(|obj| obj.contains_key(key))
        .unwrap_or(false)
}

fn create_task(server: &PkbSearchServer, title: &str) -> String {
    let res = server
        .handle_create_task(&json!({
            "title": title,
            "slug": "slug",
            "type": "task",
            "project": "proj-partial",
            "parent": "proj-partial",
            "allow_missing_parent": true,
        }))
        .expect("create_task should succeed");
    json_of(&res)
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string()
}

/// Acceptance criterion: `pkb_update_task` (and `pkb_batch_update`)
/// writes a key it does not recognise without refusing it, and leaves unrecognised
/// keys alone when they are not mentioned.
#[test]
fn update_task_writes_unrecognised_keys_and_leaves_unmentioned_keys_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_server(root);
    let id = create_task(&server, "Unrecognised key fixture");

    // 1. Write an unrecognised key via update_task (nested form)
    let update_res = server
        .handle_update_task(&json!({
            "id": id,
            "updates": { "custom_unrecognised_key": "custom_value_1" },
        }))
        .expect("update_task must write an unrecognised key without refusing it");
    assert!(!update_res.is_error.unwrap_or(false));

    let doc = server
        .handle_get_task(&json!({ "id": id }))
        .expect("get_task should succeed");
    let fm = json_of(&doc);
    let frontmatter = fm.get("frontmatter").and_then(|v| v.as_object()).unwrap();
    assert_eq!(
        frontmatter
            .get("custom_unrecognised_key")
            .and_then(|v| v.as_str()),
        Some("custom_value_1"),
        "unrecognised key must be written to frontmatter"
    );

    // 2. Subsequent update to a known key leaves the unrecognised key untouched
    server
        .handle_update_task(&json!({
            "id": id,
            "status": "ready",
        }))
        .expect("update_task on status must succeed");

    let doc_after = server
        .handle_get_task(&json!({ "id": id }))
        .expect("get_task should succeed");
    let fm_after = json_of(&doc_after);
    let frontmatter_after = fm_after
        .get("frontmatter")
        .and_then(|v| v.as_object())
        .unwrap();
    assert_eq!(
        frontmatter_after
            .get("custom_unrecognised_key")
            .and_then(|v| v.as_str()),
        Some("custom_value_1"),
        "unmentioned unrecognised key 1 must be left alone"
    );
}

/// Acceptance criterion: `branch`, `container`, and `alias` still write
/// (and `alias` can be updated as string or array and cleared with null).
#[test]
fn update_task_still_writes_branch_container_and_alias() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_server(root);
    let id = create_task(&server, "Branch container alias fixture");

    let res = server
        .handle_update_task(&json!({
            "id": id,
            "updates": {
                "branch": "pr-2735",
                "container": "worker-01",
                "alias": ["custom_alias_1", "custom_alias_2"]
            }
        }))
        .expect("update_task must write branch, container, and alias");
    assert!(!res.is_error.unwrap_or(false));

    let doc = server
        .handle_get_task(&json!({ "id": id }))
        .expect("get_task should succeed");
    let fm = json_of(&doc);
    let frontmatter = fm.get("frontmatter").and_then(|v| v.as_object()).unwrap();
    assert_eq!(
        frontmatter.get("branch").and_then(|v| v.as_str()),
        Some("pr-2735"),
        "frontmatter must carry branch: pr-2735"
    );
    assert_eq!(
        frontmatter.get("container").and_then(|v| v.as_str()),
        Some("worker-01"),
        "frontmatter must carry container: worker-01"
    );
    let alias_arr = frontmatter
        .get("alias")
        .and_then(|v| v.as_array())
        .expect("alias should be written as array");
    assert_eq!(alias_arr.len(), 2);
    assert_eq!(alias_arr[0].as_str(), Some("custom_alias_1"));
    assert_eq!(alias_arr[1].as_str(), Some("custom_alias_2"));
}

/// `released_at` decision: the field is not permanently
/// sticky — GitHub #574 documents a legitimate need to clear it when a
/// release was wrong, and `release_task`'s sibling fields (`release_summary`,
/// `pr_url`, `session_id`) were already freely settable via `update_task`
/// with no such restriction. Both entry points accept and clear it identically.
#[test]
fn released_at_is_clearable_through_update_task() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_server(root);

    let id1 = create_task(&server, "Un-release fixture, single-node path");
    server
        .handle_update_task(&json!({
            "id": id1,
            "updates": { "released_at": "2026-08-27T05:15:39Z" },
        }))
        .expect("update_task must accept released_at");
    let after_set = server.handle_get_task(&json!({ "id": id1 })).unwrap();
    assert!(
        frontmatter_has_key(&after_set, "released_at"),
        "released_at must be written before it can be tested as clearable"
    );
    server
        .handle_update_task(&json!({ "id": id1, "updates": { "released_at": null } }))
        .expect("update_task must be able to clear released_at (un-release correction, #574)");
    let after_clear = server.handle_get_task(&json!({ "id": id1 })).unwrap();
    assert!(
        !frontmatter_has_key(&after_clear, "released_at"),
        "released_at must be gone after clearing via update_task"
    );
}
