use super::*;
use serde_json::json;
use std::sync::Arc;

fn make_test_server(root: &Path) -> PkbSearchServer {
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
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

fn write_note(root: &Path, id: &str, title: &str, body: &str) {
    let content = format!("---\nid: {id}\ntitle: {title}\ntype: note\n---\n{body}\n");
    std::fs::write(root.join("notes").join(format!("{id}.md")), content).unwrap();
}

#[test]
fn test_delete_lists_records_still_linking_to_deleted_note() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_test_server(root);

    write_note(root, "note-doomed", "Doomed Note", "# Doomed");
    write_note(
        root,
        "note-linker",
        "Linker Note",
        "# Linker\nSee [[note-doomed]].",
    );
    server.handle_refresh_graph(&json!({})).unwrap();

    let res = server
        .handle_delete_document(&json!({"id": "note-doomed"}))
        .expect("delete should succeed even with inbound links");
    let val = res.structured_content.expect("structured content");

    assert_eq!(val["deleted"], json!(true));
    let linked = val["still_linked_from"]
        .as_array()
        .expect("still_linked_from must be present when records link in");
    assert_eq!(linked.len(), 1, "got: {linked:?}");
    assert_eq!(linked[0]["id"], json!("note-linker"));
    assert_eq!(linked[0]["title"], json!("Linker Note"));

    let msg = val["message"].as_str().unwrap();
    assert!(
        msg.contains("1 records still link to it: note-linker.")
            && msg.contains("Repoint each link to the survivor or remove it now."),
        "message must name the linker: {msg}"
    );
}

#[test]
fn test_delete_without_inbound_links_omits_still_linked_from() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_test_server(root);

    write_note(root, "note-lonely", "Lonely Note", "# Lonely");
    server.handle_refresh_graph(&json!({})).unwrap();

    let res = server
        .handle_delete_document(&json!({"id": "note-lonely"}))
        .expect("delete should succeed");
    let val = res.structured_content.expect("structured content");

    assert_eq!(val["deleted"], json!(true));
    assert!(
        val.get("still_linked_from").is_none(),
        "payload must be unchanged when nothing links in: {val}"
    );
    assert!(!val["message"].as_str().unwrap().contains("still link"));
}

#[test]
fn test_batch_delete_excludes_linkers_deleted_in_same_batch() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_test_server(root);

    write_note(root, "note-a", "Note A", "# A");
    write_note(root, "note-b", "Note B", "# B\nLinks [[note-a]].");
    write_note(
        root,
        "note-c",
        "Note C",
        "# C\nLinks [[note-a]] and [[note-b]].",
    );
    server.handle_refresh_graph(&json!({})).unwrap();

    let res = server
        .handle_delete_document(&json!({"ids": ["note-a", "note-b"]}))
        .expect("batch delete should succeed");
    let val = res.structured_content.expect("structured content");

    assert_eq!(val["deleted_count"], json!(2));
    let linked = val["still_linked_from"].as_array().expect("field present");
    let ids: Vec<&str> = linked.iter().map(|l| l["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["note-c"], "deduplicated, batch members excluded");
}
