//! Tests for strict validation of `fields` projection parameters on read tools.
//!
//! Covers `get_task`, `get_document`, `list_tasks` (flat JSON, Markdown, ASCII tree,
//! nested JSON), and `list_documents` (JSON, Markdown).

use super::*;
use crate::mcp_server::handlers_document::{GET_DOCUMENT_FIELDS, LIST_DOCUMENTS_FIELDS};
use crate::mcp_server::handlers_task::{
    GET_TASK_FIELDS, LIST_TASKS_FIELDS, NESTED_TASKS_JSON_FIELDS,
};

fn seed_file(root: &Path, rel: &str, contents: &str) -> PathBuf {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, contents).unwrap();
    path
}

fn make_server_with_fixtures(root: &Path) -> PkbSearchServer {
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::create_dir_all(root.join("contacts")).unwrap();
    write_test_polecat_yaml(root);

    seed_file(
        root,
        "targets/tgt1.md",
        "---\nid: tgt1\ntitle: Target One\ntype: target\nstatus: active\nworth: 10\n---\n\nTarget body.\n",
    );
    seed_file(
        root,
        "tasks/parent1.md",
        "---\nid: parent1\ntitle: Parent Task\ntype: task\nstatus: ready\nproject: mem\n---\n\nParent body.\n",
    );
    seed_file(
        root,
        "tasks/dep1.md",
        "---\nid: dep1\ntitle: Dep Task\ntype: task\nstatus: ready\nproject: mem\n---\n\nDep body.\n",
    );
    seed_file(
        root,
        "tasks/t1.md",
        "---\nid: t1\ntitle: Rich Task\ntype: task\nstatus: in_progress\nproject: mem\nparent: parent1\ndepends_on: [dep1]\ntags: [mem, bug]\nassignee: polecat\norigin_agent: planner\nintent: 1\nseverity: 2\ncomplexity: M\neffort: 2d\ndue: \"2026-12-30\"\ndeadline_class: hard\ngoal_type: committed\nconsequence: delayed release\ncreated: \"2026-12-01T00:00:00Z\"\nmodified: \"2026-12-02T00:00:00Z\"\nreleased_at: \"2026-12-03T00:00:00Z\"\nhandled_at: \"2026-12-04T00:00:00Z\"\nhandled_by: reviewer\npr_url: https://github.com/nicsuzor/mem/pull/1\nbranch: polecat/t1\nrelease_summary: Done\nreason: Completed\ncontributes_to:\n  - to: tgt1\n    weight: 0.5\nlinks:\n  - to: tgt1\n    label: serves\n    quantum: 2.0\n    probability: 0.8\n---\n\nRich task body text.\n",
    );
    seed_file(
        root,
        "tasks/t1_sub.md",
        "---\nid: t1.1\ntitle: Subtask One\ntype: subtask\nstatus: ready\nproject: mem\nparent: t1\n---\n\nSubtask body.\n",
    );
    seed_file(
        root,
        "contacts/alice.md",
        "---\nid: alice\ntitle: Alice Example\ntype: contact\nstatus: active\nproject: mem\nparent: parent1\ntags: [people]\ngenre: person\ndescription: Primary contact fixture\nalias: alice-short\naliases:\n  - alice-long\nname: Alice Example\nemail: alice@example.com\norg: Example Org\n---\n\nContact body.\n",
    );

    let docs: Vec<PkbDocument> = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect();
    let embedder = Embedder::new_dummy();
    let mut store = VectorStore::new(3);
    for doc in &docs {
        store.upsert(doc, &embedder).unwrap();
    }
    let graph = GraphStore::build(&docs, root);
    PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    )
}

#[tokio::test]
async fn test_get_task_rejects_unknown_fields_single_batch_and_dispatch() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server_with_fixtures(tmp.path());

    // Single read with array containing unknown field `due` (top-level uses days_until_due/frontmatter)
    let err = server
        .handle_get_task(&json!({ "id": "t1", "fields": ["due"] }))
        .expect_err("get_task with unknown field 'due' must fail");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("due"),
        "error message must name 'due': {}",
        err.message
    );
    assert!(
        err.message.contains("days_until_due")
            && err.message.contains("display")
            && err.message.contains("frontmatter"),
        "error message must list valid fields: {}",
        err.message
    );

    // Comma-separated string with multiple unknown fields
    let err = server
        .handle_get_task(&json!({ "id": "t1", "fields": "id, due, bogus" }))
        .expect_err("get_task with comma-separated unknown fields must fail");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("bogus") && err.message.contains("due"),
        "error message must name both 'bogus' and 'due': {}",
        err.message
    );

    // Batch read must reject unknown fields instead of recording IDs in not_found
    let err = server
        .handle_get_task(&json!({ "ids": ["t1"], "fields": ["due"] }))
        .expect_err("batch get_task with unknown field 'due' must fail");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("due"),
        "batch error message must name 'due': {}",
        err.message
    );

    // Through execute_tool_call, INVALID_PARAMS becomes CallToolResult(is_error = Some(true))
    let res = server
        .execute_tool_call(
            "get_task",
            &json!({ "id": "t1", "fields": ["due"] }),
            None,
            None,
        )
        .await
        .expect("execute_tool_call maps INVALID_PARAMS to CallToolResult error");
    assert_eq!(res.is_error, Some(true));
    let msg = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        msg.contains("due"),
        "tool error text must name 'due': {msg}"
    );

    // Non-string array element and wrong JSON type
    let err = server
        .handle_get_task(&json!({ "id": "t1", "fields": [123] }))
        .expect_err("non-string fields element must fail");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);

    let err = server
        .handle_get_task(&json!({ "id": "t1", "fields": 42 }))
        .expect_err("non-string/array fields value must fail");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
}

#[test]
fn test_get_task_known_fields_behave_as_before() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server_with_fixtures(tmp.path());

    // Single read with array
    let val = server
        .handle_get_task(&json!({
            "id": "t1",
            "fields": ["id", "title", "days_until_due", "frontmatter"]
        }))
        .expect("known fields must succeed")
        .structured_content
        .unwrap();
    assert_eq!(val["id"], "t1");
    assert_eq!(val["title"], "Rich Task");
    assert!(val.get("days_until_due").is_some());
    assert_eq!(val["frontmatter"]["due"], "2026-12-30");
    assert!(val.get("body").is_none());
    assert!(val.get("status").is_none());

    // Comma-separated string
    let val = server
        .handle_get_task(&json!({ "id": "t1", "fields": "id, status" }))
        .expect("comma-separated known fields must succeed")
        .structured_content
        .unwrap();
    assert_eq!(val["id"], "t1");
    assert_eq!(val["status"], "in_progress");
    assert!(val.get("title").is_none());

    // Batch read
    let val = server
        .handle_get_task(&json!({ "ids": ["t1"], "fields": ["id", "status"] }))
        .expect("batch get_task with known fields must succeed")
        .structured_content
        .unwrap();
    assert_eq!(val["not_found"], json!([]));
    let items = val["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], "t1");
    assert_eq!(items[0]["status"], "in_progress");
    assert!(items[0].get("title").is_none());
}

#[test]
fn test_get_document_unknown_and_known_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server_with_fixtures(tmp.path());

    for bad_args in [
        json!({ "id": "alice", "fields": ["due"] }),
        json!({ "id": "alice", "fields": ["nonexistent"] }),
        json!({ "ids": ["alice"], "fields": ["due"] }),
    ] {
        let err = server
            .handle_get_document(&bad_args)
            .expect_err(&format!("expected error for {bad_args}"));
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        assert!(
            err.message.contains("due") || err.message.contains("nonexistent"),
            "error message must name unknown field: {}",
            err.message
        );
    }

    let val = server
        .handle_get_document(&json!({
            "id": "alice",
            "fields": ["id", "title", "frontmatter"]
        }))
        .expect("get_document known fields must succeed")
        .structured_content
        .unwrap();
    assert_eq!(val["id"], "alice");
    assert_eq!(val["title"], "Alice Example");
    assert_eq!(val["frontmatter"]["email"], "alice@example.com");
    assert!(val.get("body").is_none());
}

#[test]
fn test_list_tasks_unknown_and_known_fields_across_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server_with_fixtures(tmp.path());

    // Flat JSON, flat Markdown, ASCII tree, nested JSON, and empty result set all reject unknown fields
    for args in [
        json!({ "format": "json", "fields": ["bogus_field"] }),
        json!({ "format": "markdown", "fields": ["bogus_field"] }),
        json!({ "format": "ascii_tree", "fields": ["bogus_field"] }),
        json!({ "nested": true, "format": "json", "fields": ["bogus_field"] }),
        json!({ "project": "no-such-project", "fields": ["bogus_field"] }),
    ] {
        let err = server
            .handle_list_tasks(&args)
            .expect_err(&format!("expected error for {args}"));
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        assert!(
            err.message.contains("bogus_field"),
            "error must name 'bogus_field' for {args}: {}",
            err.message
        );
    }

    // Nested JSON rejects flat-only field
    let err = server
        .handle_list_tasks(&json!({ "nested": true, "format": "json", "fields": ["body_excerpt"] }))
        .expect_err("nested JSON must reject flat-only field body_excerpt");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("body_excerpt"),
        "error must name 'body_excerpt': {}",
        err.message
    );

    // Known fields work across JSON, Markdown (including `due`), and nested JSON
    let json_sc = server
        .handle_list_tasks(&json!({ "format": "json", "fields": ["id", "due"] }))
        .expect("list_tasks json known fields")
        .structured_content
        .unwrap();
    let t1_json = json_sc["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "t1")
        .unwrap();
    assert_eq!(t1_json["due"], "2026-12-30");
    assert!(t1_json.get("title").is_none());

    let md_sc = server
        .handle_list_tasks(&json!({ "format": "markdown", "fields": ["id", "due"] }))
        .expect("list_tasks markdown known fields")
        .structured_content
        .unwrap();
    let t1_md = md_sc["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "t1")
        .unwrap();
    assert_eq!(t1_md["due"], "2026-12-30");
    assert!(t1_md.get("title").is_none());

    let nested_sc = server
        .handle_list_tasks(&json!({
            "nested": true,
            "format": "json",
            "fields": ["id", "title", "due"]
        }))
        .expect("list_tasks nested json known fields")
        .structured_content
        .unwrap();
    fn find_node<'a>(nodes: &'a [serde_json::Value], id: &str) -> Option<&'a serde_json::Value> {
        for n in nodes {
            if n["id"] == id {
                return Some(n);
            }
            if let Some(children) = n["children"].as_array() {
                if let Some(found) = find_node(children, id) {
                    return Some(found);
                }
            }
        }
        None
    }
    let t1_nested = find_node(nested_sc["tasks"].as_array().unwrap(), "t1").unwrap();
    assert_eq!(t1_nested["title"], "Rich Task");
    assert_eq!(t1_nested["due"], "2026-12-30");
    assert!(t1_nested.get("status").is_none());
}

#[test]
fn test_list_documents_unknown_and_known_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server_with_fixtures(tmp.path());

    for args in [
        json!({ "format": "json", "fields": ["bogus_field"] }),
        json!({ "format": "markdown", "fields": ["bogus_field"] }),
        json!({ "type": "no-such-type", "fields": ["bogus_field"] }),
    ] {
        let err = server
            .handle_list_documents(&args)
            .expect_err(&format!("expected error for {args}"));
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        assert!(
            err.message.contains("bogus_field"),
            "error must name 'bogus_field' for {args}: {}",
            err.message
        );
    }

    let val = server
        .handle_list_documents(&json!({
            "type": "contact",
            "fields": ["id", "title", "project", "parent"]
        }))
        .expect("list_documents known fields must succeed")
        .structured_content
        .unwrap();
    let docs = val["documents"].as_array().unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0]["id"], "alice");
    assert_eq!(docs[0]["title"], "Alice Example");
    assert_eq!(docs[0]["project"], "mem");
    assert_eq!(docs[0]["parent"], "parent1");
    assert!(docs[0].get("tags").is_none());

    // Legacy origin_agent in tasks/t1.md parses cleanly without error, while
    // list_tasks rejects origin_agent as an unknown field.
    let err_orig = server
        .handle_list_tasks(&json!({ "fields": ["id", "origin_agent"] }))
        .expect_err("list_tasks must reject retired origin_agent field");
    assert_eq!(err_orig.code, ErrorCode::INVALID_PARAMS);
    assert!(err_orig.message.contains("origin_agent"));

    // list_documents accepts description, alias, and aliases in both JSON and markdown paths
    for format in ["json", "markdown"] {
        let sc = server
            .handle_list_documents(&json!({
                "type": "contact",
                "format": format,
                "fields": ["id", "description", "alias", "aliases"]
            }))
            .expect("list_documents must accept description, alias, aliases")
            .structured_content
            .unwrap();
        let rows = sc["documents"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row["id"], "alice");
        assert_eq!(row["description"], "Primary contact fixture");
        assert_eq!(row["alias"], json!(["alice-short", "alice-long"]));
        assert_eq!(row["aliases"], json!(["alice-short", "alice-long"]));
        assert!(row.get("title").is_none());
    }

    // Doc without description omits description cleanly while returning empty alias arrays
    let task_sc = server
        .handle_list_documents(&json!({
            "type": "task",
            "format": "json",
            "fields": ["id", "description", "alias"]
        }))
        .unwrap()
        .structured_content
        .unwrap();
    let dep1 = task_sc["documents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == "dep1")
        .unwrap();
    assert!(dep1.get("description").is_none());
    assert_eq!(dep1["alias"], json!([]));
}

#[test]
fn test_field_allowlists_cover_all_emitted_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server_with_fixtures(tmp.path());

    // get_task with include_routes=true and include_fan_in=true
    let task_val = server
        .handle_get_task(&json!({ "id": "t1", "include_routes": true, "include_fan_in": true }))
        .unwrap()
        .structured_content
        .unwrap();
    for key in task_val.as_object().unwrap().keys() {
        assert!(
            GET_TASK_FIELDS.contains(&key.as_str()),
            "GET_TASK_FIELDS missing emitted key '{key}'"
        );
    }

    // get_document on richly populated contact node with include_fan_in=true
    let doc_val = server
        .handle_get_document(&json!({ "id": "alice", "format": "json", "include_fan_in": true }))
        .unwrap()
        .structured_content
        .unwrap();
    for key in doc_val.as_object().unwrap().keys() {
        assert!(
            GET_DOCUMENT_FIELDS.contains(&key.as_str()),
            "GET_DOCUMENT_FIELDS missing emitted key '{key}'"
        );
    }

    // list_tasks flat JSON
    let lt_val = server
        .handle_list_tasks(&json!({ "format": "json", "include_done": true }))
        .unwrap()
        .structured_content
        .unwrap();
    for row in lt_val["tasks"].as_array().unwrap() {
        for key in row.as_object().unwrap().keys() {
            assert!(
                LIST_TASKS_FIELDS.contains(&key.as_str()),
                "LIST_TASKS_FIELDS missing emitted key '{key}'"
            );
        }
    }

    // list_tasks nested JSON
    let nested_val = server
        .handle_list_tasks(&json!({ "nested": true, "format": "json", "include_done": true }))
        .unwrap()
        .structured_content
        .unwrap();
    fn check_nested_keys(nodes: &[serde_json::Value]) {
        for node in nodes {
            for key in node.as_object().unwrap().keys() {
                assert!(
                    NESTED_TASKS_JSON_FIELDS.contains(&key.as_str()),
                    "NESTED_TASKS_JSON_FIELDS missing emitted key '{key}'"
                );
            }
            if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
                check_nested_keys(children);
            }
        }
    }
    check_nested_keys(nested_val["tasks"].as_array().unwrap());

    // list_documents JSON
    let ld_val = server
        .handle_list_documents(&json!({ "format": "json" }))
        .unwrap()
        .structured_content
        .unwrap();
    for row in ld_val["documents"].as_array().unwrap() {
        for key in row.as_object().unwrap().keys() {
            assert!(
                LIST_DOCUMENTS_FIELDS.contains(&key.as_str()),
                "LIST_DOCUMENTS_FIELDS missing emitted key '{key}'"
            );
        }
    }
}
