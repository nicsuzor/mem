use super::*;
use serde_json::json;
use std::sync::Arc;

fn make_test_server(root: &Path) -> PkbSearchServer {
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    write_test_polecat_yaml(root);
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

#[test]
fn test_ac1_single_node_read_no_size_limit_returns_full_body_longer_than_4000_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_test_server(root);

    let doc_path = root.join("tasks/task-long-ac1.md");
    let long_body = "A".repeat(5500);
    let content = format!(
        "---\nid: task-long-ac1\ntitle: AC1 Long Task\ntype: task\nstatus: ready\n---\n\n{long_body}\n"
    );
    std::fs::write(&doc_path, &content).unwrap();

    let doc = crate::pkb::parse_file_relative(&doc_path, root).unwrap();
    server.rebuild_graph_for_pkb_document(&doc);

    // 1. Single get_document with no max_bytes returns full body (>4000 bytes)
    let doc_res = server
        .handle_get_document(&json!({"id": "task-long-ac1"}))
        .expect("get_document should succeed");
    let doc_val = doc_res.structured_content.expect("structured content");
    assert_eq!(
        doc_val.get("truncated").and_then(|v| v.as_bool()),
        Some(false),
        "AC1: get_document without max_bytes must have truncated=false"
    );
    assert_eq!(
        doc_val.get("body_bytes").and_then(|v| v.as_u64()),
        Some(5500),
        "AC1: get_document body_bytes must match full body length"
    );
    let doc_body = doc_val.get("body").and_then(|v| v.as_str()).unwrap();
    assert_eq!(
        doc_body.len(),
        5500,
        "AC1: get_document without max_bytes must return full body without cutting at 4000"
    );
    assert!(
        !doc_body.contains("[truncated"),
        "AC1: get_document full body must not contain truncation notice"
    );

    // 2. Single get_task with no max_bytes returns full body (>4000 bytes)
    let task_res = server
        .handle_get_task(&json!({"id": "task-long-ac1"}))
        .expect("get_task should succeed");
    let task_val = task_res.structured_content.expect("structured content");
    assert_eq!(
        task_val.get("truncated").and_then(|v| v.as_bool()),
        Some(false),
        "AC1: get_task without max_bytes must have truncated=false"
    );
    assert_eq!(
        task_val.get("body_bytes").and_then(|v| v.as_u64()),
        Some(5500),
        "AC1: get_task body_bytes must match full body length"
    );
    let task_body = task_val.get("body").and_then(|v| v.as_str()).unwrap();
    assert_eq!(
        task_body.len(),
        5500,
        "AC1: get_task without max_bytes must return full body without cutting at 4000"
    );
    assert!(
        !task_body.contains("[truncated"),
        "AC1: get_task full body must not contain truncation notice"
    );
}

#[test]
fn test_ac2_read_that_cuts_body_returns_raw_slice_and_paging_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_test_server(root);

    let doc_path = root.join("tasks/task-long-ac2.md");
    let long_body = "B".repeat(5000);
    let content = format!(
        "---\nid: task-long-ac2\ntitle: AC2 Long Task\ntype: task\nstatus: ready\n---\n\n{long_body}\n"
    );
    std::fs::write(&doc_path, &content).unwrap();

    let doc = crate::pkb::parse_file_relative(&doc_path, root).unwrap();
    server.rebuild_graph_for_pkb_document(&doc);

    // 1. Single get_document with max_bytes=100 returns raw slice + next_body_offset in JSON
    //    and a human-readable cut/paging notice in rendered markdown content[0].text.
    let doc_res = server
        .handle_get_document(&json!({"id": "task-long-ac2", "max_bytes": 100}))
        .expect("get_document should succeed");
    let doc_val = doc_res.structured_content.expect("structured content");
    assert_eq!(
        doc_val.get("truncated").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        doc_val.get("body_bytes").and_then(|v| v.as_u64()),
        Some(5000)
    );
    assert_eq!(
        doc_val.get("next_body_offset").and_then(|v| v.as_u64()),
        Some(100),
        "AC2: get_document must emit next_body_offset=100 for lossless paging"
    );
    let doc_body = doc_val.get("body").and_then(|v| v.as_str()).unwrap();
    assert_eq!(
        doc_body,
        "B".repeat(100),
        "AC2: get_document structured_content.body must be the raw UTF-8 byte slice without notice"
    );
    let doc_text = &doc_res.content[0].as_text().unwrap().text;
    assert!(
        doc_text.contains(&"B".repeat(100))
            && doc_text.contains("showing bytes 0..100 of 5000")
            && doc_text.contains("truncated")
            && doc_text.contains("max_bytes")
            && doc_text.contains("body_offset=100"),
        "AC2: get_document markdown text must match body slice and paging metadata: {doc_text}"
    );

    // Paging with body_offset=100 returns the exact remaining raw slice.
    let doc_p2 = server
        .handle_get_document(&json!({"id": "task-long-ac2", "body_offset": 100}))
        .expect("get_document page 2 should succeed");
    let doc_p2_val = doc_p2.structured_content.expect("structured content");
    assert_eq!(
        doc_p2_val.get("truncated").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert!(doc_p2_val.get("next_body_offset").is_none());
    let doc_p2_body = doc_p2_val.get("body").and_then(|v| v.as_str()).unwrap();
    assert_eq!(format!("{doc_body}{doc_p2_body}"), long_body);
    let doc_p2_text = &doc_p2.content[0].as_text().unwrap().text;
    assert_eq!(
        doc_p2_text,
        &format!("## AC2 Long Task\n\n{doc_p2_body}"),
        "AC2: get_document markdown page 2 must match structured_content.body without frontmatter skew"
    );

    // 2. Single get_task with max_bytes=100 returns raw slice + next_body_offset in JSON
    let task_res = server
        .handle_get_task(&json!({"id": "task-long-ac2", "max_bytes": 100}))
        .expect("get_task should succeed");
    let task_val = task_res.structured_content.expect("structured content");
    assert_eq!(
        task_val.get("truncated").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        task_val.get("body_bytes").and_then(|v| v.as_u64()),
        Some(5000)
    );
    assert_eq!(
        task_val.get("next_body_offset").and_then(|v| v.as_u64()),
        Some(100),
        "AC2: get_task must emit next_body_offset=100 for lossless paging"
    );
    let task_body = task_val.get("body").and_then(|v| v.as_str()).unwrap();
    assert_eq!(
        task_body,
        "B".repeat(100),
        "AC2: get_task structured_content.body must be the raw UTF-8 byte slice without notice"
    );

    let task_p2 = server
        .handle_get_task(&json!({"id": "task-long-ac2", "body_offset": 100}))
        .expect("get_task page 2 should succeed");
    let task_p2_val = task_p2.structured_content.expect("structured content");
    assert_eq!(
        task_p2_val.get("truncated").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert!(task_p2_val.get("next_body_offset").is_none());
    assert_eq!(
        format!(
            "{task_body}{}",
            task_p2_val.get("body").and_then(|v| v.as_str()).unwrap()
        ),
        long_body
    );
}

#[test]
fn test_ac3_batch_reads_cap_at_32k_and_page_with_body_offset() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_test_server(root);

    let bodies: Vec<String> = (1..=2)
        .map(|i| format!("Content of node {i}. {}", "C".repeat(40_000)))
        .collect();
    for (idx, long_body) in bodies.iter().enumerate() {
        let i = idx + 1;
        let doc_path = root.join(format!("tasks/task-batch-{i}.md"));
        let content = format!(
            "---\nid: task-batch-{i}\ntitle: Batch Task {i}\ntype: task\nstatus: ready\n---\n\n{long_body}\n"
        );
        std::fs::write(&doc_path, &content).unwrap();
        let doc = crate::pkb::parse_file_relative(&doc_path, root).unwrap();
        server.rebuild_graph_for_pkb_document(&doc);
    }

    // --- 1. Batch get_document defaults to 32,768 bytes and emits next_body_offset ---
    let doc_batch_res = server
        .handle_get_document(&json!({"ids": ["task-batch-1", "task-batch-2"]}))
        .expect("batch get_document should succeed");
    let doc_batch_val = doc_batch_res
        .structured_content
        .expect("structured content");
    let doc_items = doc_batch_val
        .get("items")
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(doc_items.len(), 2);
    for (idx, item) in doc_items.iter().enumerate() {
        assert_eq!(
            item.get("truncated").and_then(|v| v.as_bool()),
            Some(true),
            "AC3: batch get_document over 32,768 bytes must have truncated=true"
        );
        let body = item.get("body").and_then(|v| v.as_str()).unwrap();
        assert_eq!(
            body.len(),
            MAX_READ_MAX_BYTES,
            "AC3: batch get_document default cap must be 32,768 bytes"
        );
        assert_eq!(
            item.get("body_bytes").and_then(|v| v.as_u64()),
            Some(bodies[idx].len() as u64)
        );
        assert_eq!(
            item.get("next_body_offset").and_then(|v| v.as_u64()),
            Some(MAX_READ_MAX_BYTES as u64)
        );
        assert!(!body.contains("[truncated"));
    }

    // --- 2. Batch get_document with max_bytes=80 returns raw 80-byte slice + next_body_offset ---
    let doc_cut_res = server
        .handle_get_document(&json!({"ids": ["task-batch-1", "task-batch-2"], "max_bytes": 80}))
        .expect("batch get_document with max_bytes should succeed");
    let doc_cut_val = doc_cut_res.structured_content.expect("structured content");
    let doc_cut_items = doc_cut_val.get("items").and_then(|v| v.as_array()).unwrap();
    assert_eq!(doc_cut_items.len(), 2);
    for (idx, item) in doc_cut_items.iter().enumerate() {
        assert_eq!(
            item.get("truncated").and_then(|v| v.as_bool()),
            Some(true),
            "AC3: batch get_document with max_bytes must have truncated=true"
        );
        let body = item.get("body").and_then(|v| v.as_str()).unwrap();
        assert_eq!(body, &bodies[idx][..80]);
        assert_eq!(
            item.get("next_body_offset").and_then(|v| v.as_u64()),
            Some(80)
        );
    }

    // --- 3. Batch get_task defaults to 32,768 bytes and emits next_body_offset ---
    let task_batch_res = server
        .handle_get_task(&json!({"ids": ["task-batch-1", "task-batch-2"]}))
        .expect("batch get_task should succeed");
    let task_batch_val = task_batch_res
        .structured_content
        .expect("structured content");
    let task_items = task_batch_val
        .get("items")
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(task_items.len(), 2);
    for (idx, item) in task_items.iter().enumerate() {
        assert_eq!(
            item.get("truncated").and_then(|v| v.as_bool()),
            Some(true),
            "AC3: batch get_task over 32,768 bytes must have truncated=true"
        );
        let body = item.get("body").and_then(|v| v.as_str()).unwrap();
        assert_eq!(
            body.len(),
            MAX_READ_MAX_BYTES,
            "AC3: batch get_task default cap must be 32,768 bytes"
        );
        assert_eq!(
            item.get("body_bytes").and_then(|v| v.as_u64()),
            Some(bodies[idx].len() as u64)
        );
        assert_eq!(
            item.get("next_body_offset").and_then(|v| v.as_u64()),
            Some(MAX_READ_MAX_BYTES as u64)
        );
        assert!(!body.contains("[truncated"));
    }

    // --- 4. Batch get_task with max_bytes=80 returns raw 80-byte slice + next_body_offset ---
    let task_cut_res = server
        .handle_get_task(&json!({"ids": ["task-batch-1", "task-batch-2"], "max_bytes": 80}))
        .expect("batch get_task with max_bytes should succeed");
    let task_cut_val = task_cut_res.structured_content.expect("structured content");
    let task_cut_items = task_cut_val
        .get("items")
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(task_cut_items.len(), 2);
    for (idx, item) in task_cut_items.iter().enumerate() {
        assert_eq!(
            item.get("truncated").and_then(|v| v.as_bool()),
            Some(true),
            "AC3: batch get_task with max_bytes must have truncated=true"
        );
        let body = item.get("body").and_then(|v| v.as_str()).unwrap();
        assert_eq!(body, &bodies[idx][..80]);
        assert_eq!(
            item.get("next_body_offset").and_then(|v| v.as_u64()),
            Some(80)
        );
    }
}

#[test]
fn test_ac4_read_tools_descriptions_state_their_defaults() {
    let tools = PkbSearchServer::get_all_tools();

    let doc_tool = tools
        .iter()
        .find(|t| t.name == "get_document")
        .expect("get_document tool must exist");
    let doc_desc = doc_tool.description.as_deref().unwrap_or_default();
    assert!(
        doc_desc.contains("32,768")
            && doc_desc.contains("max 32,768")
            && doc_desc.contains("body_offset"),
        "AC4: get_document tool description must state default/max 32,768 bytes and body_offset paging: {doc_desc}"
    );

    let task_tool = tools
        .iter()
        .find(|t| t.name == "get_task")
        .expect("get_task tool must exist");
    let task_desc = task_tool.description.as_deref().unwrap_or_default();
    assert!(
        task_desc.contains("32,768")
            && task_desc.contains("max 32,768")
            && task_desc.contains("body_offset"),
        "AC4: get_task tool description must state default/max 32,768 bytes and body_offset paging: {task_desc}"
    );
}
