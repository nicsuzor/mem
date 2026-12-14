use super::*;

fn make_server(root: &Path) -> PkbSearchServer {
    write_test_polecat_yaml(root);
    let docs: Vec<_> = crate::pkb::scan_directory_all(root)
        .into_iter()
        .filter_map(|p| crate::pkb::parse_file_relative(&p, root))
        .collect();
    let graph = GraphStore::build(&docs, root);
    let mut store = VectorStore::new(3);
    for doc in &docs {
        let emb = vec![vec![1.0, 0.0, 0.0]];
        let chunks = vec![doc.body.clone()];
        store.insert_precomputed(doc, chunks, emb);
    }
    let embedder = Embedder::new_dummy();
    PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    )
}

fn json_of(res: &CallToolResult) -> serde_json::Value {
    if let Some(ref structured) = res.structured_content {
        return structured.clone();
    }
    let text: String = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("expected JSON, got: {text}"))
}

fn text_of(res: &CallToolResult) -> String {
    res.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect()
}

// =========================================================================
// AC1: Non-task writes name the written node's type
// =========================================================================

#[test]
fn test_ac1_create_non_task_replies_with_node_type() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path());

    let res = server
        .handle_create_document(&json!({
            "title": "Architecture Overview",
            "slug": "arch-overview",
            "type": "knowledge",
            "body": "Overview of system architecture."
        }))
        .unwrap();

    let text = text_of(&res);
    let j = json_of(&res);

    assert!(
        text.contains("Knowledge created:"),
        "create reply text must name node type 'Knowledge', got: {text}"
    );
    assert_eq!(
        j.get("type").and_then(|v| v.as_str()),
        Some("knowledge"),
        "create structured reply must carry type: knowledge, got: {j:?}"
    );
}

#[test]
fn test_ac1_update_non_task_replies_with_node_type() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let notes_dir = root.join("notes");
    std::fs::create_dir_all(&notes_dir).unwrap();
    std::fs::write(
        notes_dir.join("note1.md"),
        "---\nid: note-alpha\ntitle: Alpha Note\ntype: note\nstatus: active\n---\nNote content.\n",
    )
    .unwrap();

    let server = make_server(root);

    let res = server
        .handle_update_task(&json!({
            "id": "note-alpha",
            "title": "Alpha Note Updated",
            "status": "cancelled"
        }))
        .unwrap();

    let text = text_of(&res);
    let j = json_of(&res);

    assert!(
        text.contains("Knowledge updated:"),
        "update reply text must name node type 'Knowledge', got: {text}"
    );
    assert!(
        !text.contains("Task updated:"),
        "update reply must not say 'Task updated:' on a knowledge node"
    );
    assert!(
        !text.contains("HINT: Use release_task"),
        "update reply must not offer release_task hint on a knowledge node"
    );
    assert_eq!(
        j.get("type").and_then(|v| v.as_str()),
        Some("knowledge"),
        "update structured reply must carry type: knowledge, got: {j:?}"
    );
}

#[test]
fn test_ac1_append_non_task_replies_with_node_type() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let logs_dir = root.join("logs");
    std::fs::create_dir_all(&logs_dir).unwrap();
    std::fs::write(
        logs_dir.join("log1.md"),
        "---\nid: log-append\ntitle: Append Log\ntype: log\n---\nInitial content.\n",
    )
    .unwrap();

    let server = make_server(root);

    let res = server
        .handle_append_to_document(&json!({
            "id": "log-append",
            "content": "Appended insight."
        }))
        .unwrap();

    let text = text_of(&res);
    let j = json_of(&res);

    assert!(
        text.contains("Appended to log:"),
        "append reply text must name 'Appended to log:', got: {text}"
    );
    assert_eq!(
        j.get("type").and_then(|v| v.as_str()),
        Some("log"),
        "append structured reply must carry type: log, got: {j:?}"
    );
}

#[test]
fn test_ac1_edit_non_task_replies_with_node_type() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let notes_dir = root.join("notes");
    std::fs::create_dir_all(&notes_dir).unwrap();
    std::fs::write(
        notes_dir.join("note1.md"),
        "---\nid: note-edit\ntitle: Edit Note\ntype: note\n---\nLine to change.\n",
    )
    .unwrap();

    let server = make_server(root);

    let diff = "@@ -1,1 +1,1 @@\n-Line to change.\n+Changed line.\n";
    let res = server
        .handle_edit_body(&json!({
            "id": "note-edit",
            "diff": diff
        }))
        .unwrap();

    let text = text_of(&res);
    let j = json_of(&res);

    assert!(
        text.contains("Knowledge edited:") || text.contains("\"type\":\"knowledge\""),
        "edit reply text must name node type 'Knowledge' or carry type knowledge in JSON, got: {text}"
    );
    assert_eq!(
        j.get("type").and_then(|v| v.as_str()),
        Some("knowledge"),
        "edit structured reply must carry type: knowledge, got: {j:?}"
    );
}

#[test]
fn test_ac1_delete_non_task_replies_with_node_type() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let notes_dir = root.join("notes");
    std::fs::create_dir_all(&notes_dir).unwrap();
    std::fs::write(
        notes_dir.join("note1.md"),
        "---\nid: note-del\ntitle: Delete Note\ntype: note\n---\nTo delete.\n",
    )
    .unwrap();

    let server = make_server(root);

    let res = server
        .handle_delete_document(&json!({
            "id": "note-del"
        }))
        .unwrap();

    let text = text_of(&res);
    let j = json_of(&res);

    assert!(
        text.contains("Deleted knowledge:"),
        "delete reply text must name 'Deleted knowledge:', got: {text}"
    );
    assert_eq!(
        j.get("type").and_then(|v| v.as_str()),
        Some("knowledge"),
        "delete structured reply must carry type: knowledge, got: {j:?}"
    );
}

#[test]
fn test_ac1_release_non_task_replies_with_node_type() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let notes_dir = root.join("notes");
    std::fs::create_dir_all(&notes_dir).unwrap();
    std::fs::write(
        notes_dir.join("note1.md"),
        "---\nid: note-rel\ntitle: Release Note\ntype: note\nstatus: active\n---\n## Acceptance\n- [x] Done\n",
    )
    .unwrap();

    let server = make_server(root);

    let res = server
        .handle_release_task(&json!({
            "id": "note-rel",
            "status": "done",
            "summary": "Completed note review."
        }))
        .unwrap();

    let text = text_of(&res);
    let j = json_of(&res);

    assert!(
        text.contains("Released knowledge:"),
        "release reply text must name 'Released knowledge:', got: {text}"
    );
    assert_eq!(
        j.get("type").and_then(|v| v.as_str()),
        Some("knowledge"),
        "release structured reply must carry type: knowledge, got: {j:?}"
    );
}

// =========================================================================
// AC2: Task writes still reply as tasks
// =========================================================================

#[test]
fn test_ac2_create_task_replies_as_task() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path());

    let res = server
        .handle_create_document(&json!({
            "title": "Build Feature",
            "slug": "build-feat",
            "type": "task",
            "body": "Task body."
        }))
        .unwrap();

    let text = text_of(&res);
    let j = json_of(&res);

    assert!(
        text.contains("Task created:"),
        "create reply text for task must name 'Task created:', got: {text}"
    );
    assert_eq!(
        j.get("type").and_then(|v| v.as_str()),
        Some("task"),
        "create structured reply for task must carry type: task, got: {j:?}"
    );
}

#[test]
fn test_ac2_update_task_replies_as_task() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tasks_dir = root.join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        tasks_dir.join("task1.md"),
        "---\nid: task-alpha\ntitle: Alpha Task\ntype: task\nstatus: ready\n---\nTask content.\n",
    )
    .unwrap();

    let server = make_server(root);

    let res = server
        .handle_update_task(&json!({
            "id": "task-alpha",
            "title": "Alpha Task Updated",
            "status": "cancelled"
        }))
        .unwrap();

    let text = text_of(&res);
    let j = json_of(&res);

    assert!(
        text.contains("Task updated:"),
        "update reply text must name 'Task updated:', got: {text}"
    );
    assert!(
        text.contains("HINT: Use release_task"),
        "update reply on a task must retain the release_task hint"
    );
    assert_eq!(
        j.get("type").and_then(|v| v.as_str()),
        Some("task"),
        "update structured reply must carry type: task, got: {j:?}"
    );
}

#[test]
fn test_ac2_append_task_replies_as_task() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tasks_dir = root.join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        tasks_dir.join("task1.md"),
        "---\nid: task-append\ntitle: Append Task\ntype: task\n---\nInitial content.\n",
    )
    .unwrap();

    let server = make_server(root);

    let err = server
        .handle_append_to_document(&json!({
            "id": "task-append",
            "content": "Appended progress."
        }))
        .unwrap_err();

    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("log"),
        "append rejection on task must direct caller to log-only contract, got: {}",
        err.message
    );
}

#[test]
fn test_ac2_edit_task_replies_as_task() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tasks_dir = root.join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        tasks_dir.join("task1.md"),
        "---\nid: task-edit\ntitle: Edit Task\ntype: task\n---\nTask line to change.\n",
    )
    .unwrap();

    let server = make_server(root);

    let diff = "@@ -1,1 +1,1 @@\n-Task line to change.\n+Changed task line.\n";
    let res = server
        .handle_edit_body(&json!({
            "id": "task-edit",
            "diff": diff
        }))
        .unwrap();

    let text = text_of(&res);
    let j = json_of(&res);

    assert!(
        text.contains("Task edited:") || text.contains("\"type\":\"task\""),
        "edit reply text must name 'Task edited:' or carry type task in JSON, got: {text}"
    );
    assert_eq!(
        j.get("type").and_then(|v| v.as_str()),
        Some("task"),
        "edit structured reply must carry type: task, got: {j:?}"
    );
}

#[test]
fn test_ac2_delete_task_replies_as_task() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tasks_dir = root.join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        tasks_dir.join("task1.md"),
        "---\nid: task-del\ntitle: Delete Task\ntype: task\n---\nTo delete.\n",
    )
    .unwrap();

    let server = make_server(root);

    let res = server
        .handle_delete_document(&json!({
            "id": "task-del"
        }))
        .unwrap();

    let text = text_of(&res);
    let j = json_of(&res);

    assert!(
        text.contains("Deleted task:"),
        "delete reply text must name 'Deleted task:', got: {text}"
    );
    assert_eq!(
        j.get("type").and_then(|v| v.as_str()),
        Some("task"),
        "delete structured reply must carry type: task, got: {j:?}"
    );
}

#[test]
fn test_ac2_release_task_replies_as_task() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let tasks_dir = root.join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        tasks_dir.join("task1.md"),
        "---\nid: task-rel\ntitle: Release Task\ntype: task\nstatus: ready\n---\n## Acceptance\n- [x] Done\n",
    )
    .unwrap();

    let server = make_server(root);

    let res = server
        .handle_release_task(&json!({
            "id": "task-rel",
            "status": "done",
            "summary": "Completed task."
        }))
        .unwrap();

    let text = text_of(&res);
    let j = json_of(&res);

    assert!(
        text.contains("Released task:"),
        "release reply text must name 'Released task:', got: {text}"
    );
    assert_eq!(
        j.get("type").and_then(|v| v.as_str()),
        Some("task"),
        "release structured reply must carry type: task, got: {j:?}"
    );
}

#[test]
fn test_delete_type_guard_legacy_alias_and_invalid_guard_single_and_batch() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::create_dir_all(root.join("works")).unwrap();

    std::fs::write(
        root.join("notes/n1.md"),
        "---\nid: note-single\ntitle: Single Note\ntype: note\n---\nBody.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/n2.md"),
        "---\nid: note-batch\ntitle: Batch Note\ntype: note\n---\nBody.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("works/w1.md"),
        "---\nid: work-single\ntitle: Single Work\ntype: work\n---\nAuthored body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("works/w2.md"),
        "---\nid: work-batch\ntitle: Batch Work\ntype: work\n---\nAuthored body.\n",
    )
    .unwrap();

    let server = make_server(root);

    // Single delete: legacy alias `memory` matches normalized `knowledge` (`type: note` on disk)
    let res = server
        .handle_delete_document(&json!({
            "id": "note-single",
            "type": "memory"
        }))
        .expect("legacy alias guard 'memory' must match normalized 'knowledge' node");
    assert_eq!(json_of(&res)["deleted"], true);
    assert!(!root.join("notes/n1.md").exists());

    // Single delete: unknown guard must NOT silently match `"work"`
    let err = server
        .handle_delete_document(&json!({
            "id": "work-single",
            "type": "totally_unknown_guard"
        }))
        .unwrap_err();
    assert!(
        err.message.contains("type guard mismatch"),
        "unknown guard must fail on work node, got: {}",
        err.message
    );
    assert!(root.join("works/w1.md").exists());

    // Batch delete: legacy alias `note` deletes `note-batch` (`knowledge`) while rejecting `work-batch`
    let batch_alias = server
        .handle_delete_document(&json!({
            "ids": ["note-batch", "work-batch"],
            "type": "note"
        }))
        .unwrap();
    let j_alias = json_of(&batch_alias);
    assert_eq!(j_alias["deleted_count"], 1);
    assert_eq!(j_alias["failed_count"], 1);
    assert!(!root.join("notes/n2.md").exists());
    assert!(root.join("works/w2.md").exists());

    // Batch delete: unknown guard must NOT silently match `"work"`
    let batch_invalid = server
        .handle_delete_document(&json!({
            "ids": ["work-batch"],
            "type": "totally_unknown_guard"
        }))
        .unwrap();
    let j_invalid = json_of(&batch_invalid);
    assert_eq!(j_invalid["deleted_count"], 0);
    assert_eq!(j_invalid["failed_count"], 1);
    assert!(
        j_invalid["results"][0]["error"]
            .as_str()
            .unwrap()
            .contains("type guard mismatch"),
        "got: {j_invalid:?}"
    );
    assert!(root.join("works/w2.md").exists());
}
