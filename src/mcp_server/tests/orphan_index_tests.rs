//! Regression tests: PKB integrity — index entries that
//! resolve to no document, and a directory/document name collision that
//! previously surfaced as a bare EISDIR.
//!
//! Two distinct defect classes are covered here:
//!
//! 1. A *vector-index orphan*: an entry survives in the semantic index
//!    (`VectorStore`) after its backing file is deleted. Unlike a
//!    graph-referenced "ghost node" (see `ghost_node_tests.rs`, which covers
//!    an id named in another document's `parent`/`depends_on` field with no
//!    file), this class has no referrer in the graph at all — it is
//!    invisible to `pkb_orphans` and only surfaces as a `search`/
//!    `search_by_tag` hit that resolves to nothing on every by-id lookup.
//!    `refresh_graph` does not fix it: it rebuilds the *graph* from disk but
//!    never touches the vector index (this is the documented, expected
//!    behaviour).
//!
//! 2. A path/document collision where an id's resolved path exists but is a
//!    directory, not a file — previously surfaced as a bare
//!    `Failed to read task file: Is a directory (os error 21)`.

use super::*;
use crate::embeddings::Embedder;
use crate::graph_store::GraphStore;
use crate::vectordb::VectorStore;
use parking_lot::RwLock;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;

/// Extract the concatenated text content of a tool result (unescaped, unlike
/// `format!("{:?}", ...)`), so substring assertions don't need to account
/// for Debug-escaped newlines.
fn result_text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Build a server with two real on-disk task files indexed into both the
/// graph and the vector store, then delete `task-ghost.md` from disk and
/// rebuild the graph from disk (mirroring the task's own repro: refresh
/// the graph, confirm it does not touch the vector index). The result is
/// exactly the state reproduction describes: a search hit
/// (`VectorStore` entry) with no backing file and no graph node.
fn setup_server_with_orphaned_index_entry() -> (tempfile::TempDir, PkbSearchServer) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

    std::fs::write(
        root.join("tasks/task-live.md"),
        "---\nid: task-live\ntitle: Live Task\ntype: task\nstatus: active\nproject: proj-test\ntags: [orphantest]\n---\n\nLive body keyword zzzlivekeyword.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/task-ghost.md"),
        "---\nid: task-ghost\ntitle: Ghost Task\ntype: task\nstatus: active\nproject: proj-test\ntags: [orphantest]\n---\n\nGhost body keyword zzzghostkeyword.\n",
    )
    .unwrap();

    let docs: Vec<crate::pkb::PkbDocument> = crate::pkb::scan_directory_all(root)
        .into_iter()
        .filter_map(|p| crate::pkb::parse_file_relative(&p, root))
        .collect();
    assert_eq!(docs.len(), 2, "expected exactly the two task fixtures");

    let graph = GraphStore::build(&docs, root);

    let mut store = VectorStore::new(3);
    for doc in &docs {
        // Fixed identical embedding for every doc: differentiation in these
        // tests comes from the BM25 lexical component of search_hybrid, not
        // vector similarity (the dummy test embedder always returns zeros).
        store.insert_precomputed(doc, vec![doc.body.clone()], vec![vec![1.0, 0.0, 0.0]]);
    }

    // Delete the file out from under the index — no try_remove_document,
    // no WAL record. This is the desync the task describes.
    std::fs::remove_file(root.join("tasks/task-ghost.md")).unwrap();

    let embedder = Embedder::new_dummy();
    let db_path = root.join("db");
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    // Rebuild the graph from (now-1-file) disk, exactly as the task's own
    // repro did with pkb__refresh_graph — confirms it does not fix the
    // vector-store desync while still leaving the graph node gone.
    server.rebuild_graph();

    (tmp, server)
}

// ── Goal 2: search results withhold the orphan and never serve title/tags ──

#[test]
fn test_pkb_search_withholds_orphaned_hit_and_spares_live_hit() {
    let (_tmp, server) = setup_server_with_orphaned_index_entry();

    // Markdown format: querying the ghost keyword must return no results for the ghost
    let result = server
        .handle_pkb_search(&json!({"query": "zzzghostkeyword", "limit": 10}))
        .expect("search succeeds");
    let text = result_text(&result);
    assert!(
        !text.contains("task-ghost") && !text.contains("Ghost Task"),
        "orphaned hit must be withheld in markdown search: {text}"
    );

    // JSON format: querying the ghost keyword must not return the ghost in results
    let result_json = server
        .handle_pkb_search(&json!({"query": "zzzghostkeyword", "limit": 10, "format": "json"}))
        .expect("search succeeds");
    let val: serde_json::Value =
        serde_json::from_str(&result_text(&result_json)).unwrap_or_default();
    let results_arr = val.get("results").and_then(|v| v.as_array());
    if let Some(arr) = results_arr {
        assert!(
            !arr.iter()
                .any(|item| item["id"] == "task-ghost" || item["title"] == "Ghost Task"),
            "orphaned hit must be withheld in json search: {val}"
        );
    }

    // Live document is returned normally
    let result2 = server
        .handle_pkb_search(&json!({"query": "zzzlivekeyword", "limit": 10}))
        .expect("search succeeds");
    let text2 = result_text(&result2);
    let blocks2: Vec<&str> = text2.split("### ").collect();
    let live_block = blocks2
        .iter()
        .find(|b| b.contains("`task-live`"))
        .unwrap_or_else(|| panic!("expected a hit for task-live in: {text2}"));
    assert!(
        !live_block.contains("ORPHANED INDEX ENTRY"),
        "live hit must not be mislabelled: {live_block}"
    );
}

#[test]
fn test_delete_document_removes_vector_index_entry_and_leaves_zero_orphans() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

    std::fs::write(
        root.join("tasks/task-live.md"),
        "---\nid: task-live\ntitle: Live Task\ntype: task\nstatus: active\nproject: proj-test\ntags: [deletetest]\n---\n\nLive body keyword zzzdeletetest.\n",
    )
    .unwrap();

    let docs: Vec<crate::pkb::PkbDocument> = crate::pkb::scan_directory_all(root)
        .into_iter()
        .filter_map(|p| crate::pkb::parse_file_relative(&p, root))
        .collect();
    assert_eq!(docs.len(), 1);

    let graph = GraphStore::build(&docs, root);
    let mut store = VectorStore::new(3);
    for doc in &docs {
        store.insert_precomputed(doc, vec![doc.body.clone()], vec![vec![1.0, 0.0, 0.0]]);
    }

    let embedder = Embedder::new_dummy();
    let db_path = root.join("db");
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    // Initial state: entry present in vector store
    assert!(server
        .store_for_test()
        .read()
        .get_entry("task-live")
        .is_some());

    // Delete the task via handle_delete_document
    let del_res = server
        .handle_delete_document(&json!({"id": "task-live"}))
        .expect("delete succeeds");
    assert!(result_text(&del_res).contains("Deleted task: Live Task (`task-live`)"));

    // Vector index entry must be gone immediately
    assert!(
        server
            .store_for_test()
            .read()
            .get_entry("task-live")
            .is_none(),
        "delete must not leave orphaned index entry behind"
    );

    // Search must not return the deleted document
    let search_res = server
        .handle_pkb_search(&json!({"query": "zzzdeletetest", "limit": 10}))
        .expect("search succeeds");
    assert!(result_text(&search_res).is_empty() || !result_text(&search_res).contains("task-live"));
}

// ── Goal 4: directory/document name collision ──

/// Build a server with one real task file, and a graph node for that same
/// id whose `path` has been patched (post-build) to point at a real
/// directory instead — reproducing "an id resolves to a path that exists
/// but is a directory" independent of whatever upstream bug produces that
/// state in a live store. Disk is not touched after `build_from_directory`,
/// so `ensure_graph_fresh`'s stat-based staleness check does not undo the
/// patch (the generation stamp still matches disk).
fn setup_server_with_directory_collision() -> (tempfile::TempDir, PkbSearchServer) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

    std::fs::write(
        root.join("tasks/task-collide.md"),
        "---\nid: task-collide\ntitle: Collide Task\ntype: task\nstatus: active\nproject: proj-test\n---\n\nBody.\n",
    )
    .unwrap();
    // The colliding directory: a real directory on disk, distinct from the
    // node's real file, that the node's path gets pointed at below.
    std::fs::create_dir_all(root.join("tasks/task-collide-dir")).unwrap();

    let mut graph = GraphStore::build_from_directory(root);
    {
        let mut collided = graph
            .get_node("task-collide")
            .expect("node built from the real file")
            .clone();
        collided.path = PathBuf::from("tasks/task-collide-dir");
        graph.replace_node(collided);
    }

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

    (tmp, server)
}

#[test]
fn test_get_task_directory_collision_names_it_instead_of_eisdir() {
    let (_tmp, server) = setup_server_with_directory_collision();

    let err = server
        .handle_get_task(&json!({"id": "task-collide"}))
        .expect_err("a directory-collision id must not read successfully");
    let msg = err.message.to_string();

    assert!(
        !msg.contains("os error 21") && !msg.contains("Is a directory"),
        "must never leak the bare EISDIR: {msg}"
    );
    assert!(
        msg.contains("task-collide") && msg.to_lowercase().contains("directory"),
        "must name the id and the collision: {msg}"
    );
}

#[test]
fn test_get_document_directory_collision_names_it_instead_of_eisdir() {
    let (_tmp, server) = setup_server_with_directory_collision();

    let err = server
        .handle_get_document(&json!({"id": "task-collide"}))
        .expect_err("a directory-collision id must not read successfully");
    let msg = err.message.to_string();

    assert!(
        !msg.contains("os error 21") && !msg.contains("Is a directory"),
        "must never leak the bare EISDIR: {msg}"
    );
    assert!(
        msg.contains("task-collide") && msg.to_lowercase().contains("directory"),
        "must name the id and the collision: {msg}"
    );
}
