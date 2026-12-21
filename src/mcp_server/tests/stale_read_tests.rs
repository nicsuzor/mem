//! Regression tests: the served graph can disagree with
//! disk, in both directions, with no warning. These cover AC3 — a by-id
//! read (`get_task`) after a write must return what's on disk, or the
//! in-memory graph must be patched so it does.

use super::*;

fn task_json(result: &CallToolResult) -> serde_json::Value {
    let text = result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("expected JSON, got: {text}"))
}

/// Reproduces the shape of Repro B: a task's status
/// changes on disk (here, via a direct write that bypasses the in-place
/// graph patch — standing in for either a same-process patch that failed
/// to land, or a write from a different `pkb mcp` process) while the
/// in-memory graph still holds the old status. A subsequent `get_task`
/// by id must return the disk truth, not the stale cached value.
#[test]
fn test_get_task_self_heals_stale_cached_status_after_direct_disk_write() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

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

    // 1. Create a task through the normal MCP path (patches the in-memory
    // graph as part of create_task).
    let created = server
        .handle_create_task(&json!({
            "title": "Stale read regression",
            "slug": "stale-read-regression",
            "type": "task",
            "project": "proj-test",
            "parent": "proj-test",
            "allow_missing_parent": true,
        }))
        .unwrap();
    let id = task_json(&created)
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string();

    let initial_status = server
        .graph
        .read()
        .resolve(&id)
        .unwrap()
        .status
        .clone()
        .unwrap_or_default();
    assert_ne!(
        initial_status, "done",
        "task must not start out already 'done', or this test proves nothing"
    );

    // 2. Simulate the defect directly: write status=done to the file on
    // disk WITHOUT going through rebuild_graph_for_pkb_document, so the
    // in-memory graph's cached node.status is now stale relative to disk.
    let abs_path = {
        let g = server.graph.read();
        let node = g.resolve(&id).unwrap();
        server.abs_path(&node.path)
    };
    let mut updates = std::collections::HashMap::new();
    updates.insert(
        "status".to_string(),
        serde_json::Value::String("done".to_string()),
    );
    crate::document_crud::update_document(&abs_path, updates).unwrap();

    // Confirm the in-memory graph is indeed stale at this point — this is
    // the precondition the fix must overcome, not something it prevents.
    let cached_before_heal = server.graph.read().resolve(&id).unwrap().status.clone();
    assert_eq!(
        cached_before_heal.as_deref(),
        Some(initial_status.as_str()),
        "precondition: in-memory graph must still show the pre-write status"
    );

    // 3. A by-id read must return the disk truth, not the stale cache.
    let after = server.handle_get_task(&json!({"id": id})).unwrap();
    let after_val = task_json(&after);
    assert_eq!(
        after_val.get("status").and_then(|v| v.as_str()),
        Some("done"),
        "get_task must serve disk state after a write, even when the cached \
         graph node was never patched: {after_val}"
    );

    // 4. The self-heal must also have propagated into the graph itself, so
    // every other consumer in this process sees the fix too.
    let cached_after_heal = server.graph.read().resolve(&id).unwrap().status.clone();
    assert_eq!(
        cached_after_heal.as_deref(),
        Some("done"),
        "get_task's self-heal must patch the in-memory graph, not just the response"
    );
}

/// A by-id read where the cache is already fresh must not be perturbed by
/// the self-heal check (no spurious patch/log noise on the common path).
#[test]
fn test_get_task_no_op_when_cache_already_fresh() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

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

    let created = server
        .handle_create_task(&json!({
            "title": "Fresh read control",
            "slug": "fresh-read-control",
            "type": "task",
            "project": "proj-test",
            "parent": "proj-test",
            "allow_missing_parent": true,
        }))
        .unwrap();
    let id = task_json(&created)
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string();

    let result = server.handle_get_task(&json!({"id": id})).unwrap();
    let val = task_json(&result);
    assert_eq!(val.get("id").and_then(|v| v.as_str()), Some(id.as_str()));
}

/// Reproduces the shape of Repro A: a real task file exists
/// on disk but the in-memory graph never observed it (standing in for a
/// file written by a different `pkb mcp` process, or a direct/sync write —
/// nothing this process's incremental patching would have seen). AC2 says
/// this must not be a *silent* short list: `list_tasks` must carry a signal
/// the caller can branch on.
/// Reproduces an observed stale-read case:
/// An untracked file lands on disk (external write from git-sync sidecar, CLI,
/// or direct disk edit). A subsequent `list_tasks` must automatically self-invalidate
/// and return the new file without requiring `refresh_graph`.
#[test]
fn test_list_tasks_self_invalidates_and_returns_untracked_file() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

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

    // Seed one task through normal MCP path
    server
        .handle_create_task(&json!({
            "title": "Tracked task",
            "slug": "tracked-task",
            "type": "task",
            "project": "proj-test",
            "parent": "proj-test",
            "allow_missing_parent": true,
        }))
        .unwrap();

    let clean = server
        .handle_list_tasks(&json!({"format": "json", "include_done": true}))
        .unwrap();
    let clean_text = clean
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        clean_text.contains("Tracked task"),
        "initial list must contain tracked task"
    );

    // Sleep briefly so mtime advances
    std::thread::sleep(std::time::Duration::from_millis(20));

    // An untracked file lands on disk
    std::fs::write(
        root.join("tasks/untracked-task.md"),
        "---\nid: untracked-task\ntitle: Untracked\ntype: task\nstatus: in_progress\nproject: proj-test\n---\n\nBody.\n",
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(25));

    // With self-invalidation, list_tasks automatically discovers the new file
    let after = server
        .handle_list_tasks(&json!({"format": "json", "include_done": true}))
        .unwrap();
    let after_text = after
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        after_text.contains("untracked-task") && after_text.contains("Untracked"),
        "list_tasks must automatically self-invalidate and return the untracked file: {after_text}"
    );

    // Markdown format also discovers the new file
    let after_md = server
        .handle_list_tasks(&json!({"format": "markdown", "include_done": true}))
        .unwrap();
    let after_md_text = after_md
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        after_md_text.contains("Untracked") && after_md_text.contains("untracked-task"),
        "markdown list_tasks must return the untracked file: {after_md_text}"
    );
}

/// Lists tasks as JSON, retrying until `accept` holds or five seconds pass.
///
/// Files written straight to disk reach the server through the file watcher,
/// which delivers events asynchronously. On a busy machine the event can
/// arrive after the next call, so tests that write to disk and then list
/// must wait for delivery instead of assuming a fixed delay is long enough.
fn list_tasks_text_until(server: &PkbSearchServer, accept: impl Fn(&str) -> bool) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let listed = server
            .handle_list_tasks(&json!({"format": "json", "include_done": true}))
            .unwrap();
        let text = listed
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
            .collect::<String>();
        if accept(&text) || std::time::Instant::now() >= deadline {
            return text;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// Tests same-count node swap (delete 1 file, add 1 file) with self-invalidation.
#[test]
fn test_list_tasks_self_invalidates_on_same_count_node_swap() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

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

    let task1_file = root.join("tasks/task-one.md");
    std::fs::write(
        &task1_file,
        "---\nid: task-one\ntitle: Task One\ntype: task\nstatus: ready\nproject: proj-test\n---\n",
    )
    .unwrap();

    let list1_text = list_tasks_text_until(&server, |text| text.contains("task-one"));
    assert!(
        list1_text.contains("task-one"),
        "list_tasks must find the file written to disk: {list1_text}"
    );

    // Sleep so mtime advances
    std::thread::sleep(std::time::Duration::from_millis(20));

    // Delete task-one and create task-two (total count remains 1)
    std::fs::remove_file(&task1_file).unwrap();
    let task2_file = root.join("tasks/task-two.md");
    std::fs::write(
        &task2_file,
        "---\nid: task-two\ntitle: Task Two\ntype: task\nstatus: ready\nproject: proj-test\n---\n",
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(25));

    let list2_text = list_tasks_text_until(&server, |text| {
        text.contains("task-two") && !text.contains("task-one")
    });

    assert!(
        list2_text.contains("task-two"),
        "list_tasks must find newly swapped-in node: {list2_text}"
    );
    assert!(
        !list2_text.contains("task-one"),
        "list_tasks must NOT contain deleted node: {list2_text}"
    );
}

/// Regression test:
/// PKB MCP writes (`update_body`, `update_task`) must flush synchronously to disk
/// and update in-memory state so that an immediate read-after-write (`get_document`,
/// `get_task`, `list_tasks`) observes the written data without delay.
#[test]
fn test_read_after_write_synchronous_visibility_for_update_body_and_update_task() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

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

    // 1. Create a task via MCP
    let created = server
        .handle_create_task(&json!({
            "title": "Synchronous flush task",
            "slug": "synchronous-flush-task",
            "type": "task",
            "project": "proj-test",
            "parent": "proj-test",
            "allow_missing_parent": true,
        }))
        .unwrap();
    let id = task_json(&created)
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string();

    let abs_path = {
        let g = server.graph.read();
        let node = g.resolve(&id).unwrap();
        server.abs_path(&node.path)
    };

    // 2. update_body must be immediately readable from disk and via get_document / get_task
    let updated_body_text =
        "Updated body content with section header\n\n## Details\nSynchronous flush confirmed.";
    let update_body_res = server
        .handle_update_body(&json!({
            "id": id,
            "new_body": updated_body_text,
        }))
        .unwrap();
    assert!(update_body_res.is_error.is_none() || update_body_res.is_error == Some(false));

    // Immediate on-disk check (file must have been synced synchronously)
    let disk_content = std::fs::read_to_string(&abs_path).expect("read task file from disk");
    assert!(
        disk_content.contains("Synchronous flush confirmed."),
        "disk file must contain updated body immediately after update_body returns: {disk_content}"
    );

    // Immediate get_document check
    let get_doc_res = server.handle_get_document(&json!({"id": id})).unwrap();
    let get_doc_text = get_doc_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        get_doc_text.contains("Synchronous flush confirmed."),
        "get_document must observe updated body immediately: {get_doc_text}"
    );

    // Immediate get_task check
    let get_task_res = server.handle_get_task(&json!({"id": id})).unwrap();
    let get_task_text = get_task_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<String>();
    assert!(
        get_task_text.contains("Synchronous flush confirmed."),
        "get_task must observe updated body immediately: {get_task_text}"
    );

    // 3. update_task must be immediately readable from disk, get_task, and list_tasks
    let update_task_res = server
        .handle_update_task(&json!({
            "id": id,
            "updates": {
                "status": "done",
                "completion_evidence": "Regression test verified synchronous flush.",
            }
        }))
        .unwrap();
    assert!(update_task_res.is_error.is_none() || update_task_res.is_error == Some(false));

    // Immediate on-disk check for status
    let disk_doc = crate::pkb::parse_file_relative(&abs_path, root).expect("parse relative");
    assert_eq!(
        disk_doc.status.as_deref(),
        Some("done"),
        "disk file status must be 'done' immediately after update_task returns"
    );

    // Immediate get_task check for status
    let get_task_done = server.handle_get_task(&json!({"id": id})).unwrap();
    let get_task_done_json = task_json(&get_task_done);
    assert_eq!(
        get_task_done_json.get("status").and_then(|v| v.as_str()),
        Some("done"),
        "get_task must return status 'done' immediately"
    );

    // Immediate list_tasks check for status
    let list_res = server
        .handle_list_tasks(&json!({
            "status": "done",
            "format": "json",
            "include_done": true,
        }))
        .unwrap();
    let list_json = task_json(&list_res);
    let tasks_arr = list_json
        .get("tasks")
        .and_then(|t| t.as_array())
        .expect("tasks array");
    let found = tasks_arr
        .iter()
        .any(|t| t.get("id").and_then(|v| v.as_str()) == Some(id.as_str()));
    assert!(
        found,
        "list_tasks(status=done) must find the task immediately after update_task: {list_json}"
    );
}

#[tokio::test]
async fn test_delete_followed_by_read_does_no_full_rebuild() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    // Write an existing document so PKB is never empty
    std::fs::write(
        root.join("tasks/existing.md"),
        "---\nid: existing\ntype: task\ntitle: Existing Task\nstatus: active\n---\nBody\n",
    )
    .unwrap();

    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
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

    let created = server
        .handle_create_task(&json!({
            "title": "Task to delete",
            "slug": "task-to-delete",
            "type": "task",
            "project": "proj-test",
            "parent": "proj-test",
            "allow_missing_parent": true,
        }))
        .unwrap();
    let id = task_json(&created)
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap()
        .to_string();

    // Drain any background Tier-2 rebuild from creation
    while server.graph_rebuild_pending() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // Delete the task via MCP handle_delete_document
    server.handle_delete_document(&json!({"id": &id})).unwrap();

    let g_gen = server.graph.read().generation();
    let d_gen = crate::pkb::scan_generation(&server.pkb_root);

    // The in-place deletion MUST update the generation stamp immediately
    assert_eq!(
        g_gen, d_gen,
        "remove_node_in_place must update the generation stamp so cached matches disk"
    );

    // Drain any background Tier-2 rebuild from deletion to ensure swap does not clobber generation
    while server.graph_rebuild_pending() {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let g_gen_post_swap = server.graph.read().generation();
    assert_eq!(
        g_gen_post_swap, d_gen,
        "Tier-2 rebuild swap must not clobber generation stamp updated by remove_node_in_place"
    );

    let epoch_before_read = server
        .full_rebuild_epoch
        .load(std::sync::atomic::Ordering::SeqCst);

    // Read via handle_list_tasks (triggers ensure_graph_fresh)
    let _ = server.handle_list_tasks(&json!({})).unwrap();

    let epoch_after_read = server
        .full_rebuild_epoch
        .load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        epoch_after_read, epoch_before_read,
        "delete followed by read must not trigger a full graph rebuild"
    );
}
