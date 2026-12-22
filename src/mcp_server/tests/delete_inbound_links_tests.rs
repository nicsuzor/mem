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
        msg.contains("1 record still links to it: note-linker.")
            && msg.contains("Repoint or remove each link now."),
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
    let warnings = val["lint_warnings"]
        .as_array()
        .expect("lint_warnings must surface broken links on surviving linker");
    assert!(
        warnings
            .iter()
            .any(|w| w["id"] == json!("note-c") && w["rule"].as_str().unwrap_or("").contains("link")),
        "expected broken link warning on note-c, got: {warnings:?}"
    );
}

#[test]
fn test_delete_reports_other_lint_violations_on_surviving_linker() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_test_server(root);

    write_note(root, "note-target", "Target Note", "# Target");
    let linker_content = "---\nid: note-bad-linker\ntitle: Bad Linker\ntype: knowledge\ndepends_on:\n  - missing-dep-9999\n---\n# Linker\nSee [[note-target]].\n";
    std::fs::write(root.join("notes").join("note-bad-linker.md"), linker_content).unwrap();
    server.handle_refresh_graph(&json!({})).unwrap();

    let res = server
        .handle_delete_document(&json!({"id": "note-target"}))
        .expect("delete should succeed non-blockingly");
    let val = res.structured_content.expect("structured content");

    assert_eq!(val["deleted"], json!(true));
    assert_eq!(val["still_linked_from"][0]["id"], json!("note-bad-linker"));
    let warnings = val["lint_warnings"]
        .as_array()
        .expect("lint_warnings must be present");
    assert!(
        warnings.iter().any(|w| w["id"] == json!("note-bad-linker")
            && w["message"]
                .as_str()
                .unwrap_or("")
                .contains("missing-dep-9999")),
        "expected non-wikilink dangling dependency warning, got: {warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w["id"] == json!("note-bad-linker")
            && w["message"].as_str().unwrap_or("").contains("note-target")),
        "expected broken link warning to deleted note-target, got: {warnings:?}"
    );
}

#[test]
fn test_write_reports_lint_warnings_and_clean_write_omits_key() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_test_server(root);

    let clean = server
        .handle_create_document(&json!({
            "title": "Clean Knowledge Note",
            "slug": "clean-knowledge-note",
            "type": "knowledge",
            "body": "# Clean\n\nNo broken links here.\n"
        }))
        .expect("create clean doc");
    let clean_val = clean.structured_content.expect("structured content");
    assert!(
        clean_val.get("lint_warnings").is_none(),
        "clean create must omit lint_warnings: {clean_val}"
    );

    let dirty = server
        .handle_create_document(&json!({
            "title": "Dirty Knowledge Note",
            "slug": "dirty-knowledge-note",
            "type": "knowledge",
            "body": "# Dirty\n\nSee [[nonexistent-target-1234]].\n"
        }))
        .expect("create with broken wikilink must remain non-blocking");
    let dirty_val = dirty.structured_content.expect("structured content");
    let warnings = dirty_val["lint_warnings"]
        .as_array()
        .expect("dirty create must report lint_warnings");
    assert!(
        warnings.iter().any(|w| w["message"]
            .as_str()
            .unwrap_or("")
            .contains("nonexistent-target-1234")),
        "expected broken wikilink warning, got: {warnings:?}"
    );
}
