//! `convert_document` turns an existing document into another
//! type in place — same file, same ID — moving and renaming it and
//! reindexing it. The motivating case is a mobile capture (a `type: note` in
//! `notes/mobile-captures/`, often with no `id:` key) becoming a task.

use super::*;

const CAPTURE_STEM: &str = "20261003-0912-ring-the-registrar";

fn make_server(root: &Path) -> PkbSearchServer {
    write_test_polecat_yaml(root);
    let graph = GraphStore::build_from_directory(root);
    let store = VectorStore::new(3);
    let embedder = Embedder::new_dummy();
    PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    )
}

/// A capture as the front ends write it: no `id:`, so its ID is the stem.
fn write_capture(root: &Path, frontmatter_extra: &str) -> PathBuf {
    let dir = root.join("notes/mobile-captures");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{CAPTURE_STEM}.md"));
    std::fs::write(
        &path,
        format!(
            "---\ntitle: Ring the registrar\ntype: note\n{frontmatter_extra}---\n\nAsk about the enrolment form.\n"
        ),
    )
    .unwrap();
    path
}

fn json_of(res: &CallToolResult) -> serde_json::Value {
    let text: String = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("expected JSON, got: {text}"))
}

fn frontmatter(path: &Path) -> serde_json::Value {
    use gray_matter::engine::YAML;
    use gray_matter::Matter;
    let content = std::fs::read_to_string(path).unwrap();
    Matter::<YAML>::new()
        .parse(&content)
        .data
        .unwrap()
        .deserialize()
        .unwrap()
}

#[test]
fn converts_capture_to_task_keeping_id_and_reindexing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let old_path = write_capture(root, "");
    let server = make_server(root);

    let out = json_of(
        &server
            .handle_convert_document(&json!({ "id": CAPTURE_STEM, "type": "task" }))
            .unwrap(),
    );
    let new_rel = format!("tasks/{CAPTURE_STEM}_ring_the_registrar.md");
    assert_eq!(out["id"], CAPTURE_STEM);
    assert_eq!(out["old_type"], "note");
    assert_eq!(out["type"], "task");
    assert_eq!(out["status"], "inbox");
    assert_eq!(out["path"], new_rel.as_str());
    assert_eq!(out["moved"], true);
    assert_eq!(out["retyped"], true);

    // Disk: same file moved, ID pinned in frontmatter, body intact.
    let new_path = root.join(&new_rel);
    assert!(
        !old_path.exists(),
        "capture must leave notes/mobile-captures/"
    );
    let fm = frontmatter(&new_path);
    assert_eq!(fm["id"], CAPTURE_STEM);
    assert_eq!(fm["type"], "task");
    assert_eq!(fm["status"], "inbox");
    assert_eq!(fm["title"], "Ring the registrar");
    assert!(std::fs::read_to_string(&new_path)
        .unwrap()
        .contains("Ask about the enrolment form."));
    assert_eq!(
        std::fs::read_dir(root.join("notes/mobile-captures"))
            .unwrap()
            .count(),
        0,
        "no file may be left behind"
    );

    // Graph: same ID resolves to the moved node as a task.
    {
        let graph = server.graph.read();
        let node = graph.resolve(CAPTURE_STEM).expect("node still resolves");
        assert_eq!(node.id, CAPTURE_STEM);
        assert_eq!(node.node_type.as_deref(), Some("task"));
        assert_eq!(node.path, PathBuf::from(&new_rel));
    }
    let task = json_of(
        &server
            .handle_get_task(&json!({ "id": CAPTURE_STEM }))
            .unwrap(),
    );
    assert_eq!(task["status"], "inbox");

    // Vector index: one entry for the ID, at the new path.
    let store = server.store.read();
    let entry = store
        .get_entry(CAPTURE_STEM)
        .expect("index entry for the ID");
    assert_eq!(entry.path, PathBuf::from(&new_rel));
    assert_eq!(entry.doc_type.as_deref(), Some("task"));
    assert_eq!(
        store
            .documents()
            .filter(|(_, e)| e.id == CAPTURE_STEM)
            .count(),
        1
    );
}

#[test]
fn rerun_is_a_noop_and_dir_and_status_are_honoured() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_capture(root, "");
    let server = make_server(root);
    let args =
        json!({ "id": CAPTURE_STEM, "type": "task", "dir": "proj-alpha", "status": "ready" });

    let first = json_of(&server.handle_convert_document(&args).unwrap());
    let new_rel = format!("proj-alpha/{CAPTURE_STEM}_ring_the_registrar.md");
    assert_eq!(first["path"], new_rel.as_str());
    assert_eq!(first["status"], "ready");

    let before = std::fs::read_to_string(root.join(&new_rel)).unwrap();
    let second = json_of(&server.handle_convert_document(&args).unwrap());
    assert_eq!(second["moved"], false);
    assert_eq!(second["retyped"], false);
    assert_eq!(second["path"], new_rel.as_str());
    assert_eq!(
        std::fs::read_to_string(root.join(&new_rel)).unwrap(),
        before,
        "a no-op rerun must not rewrite the file"
    );
}

#[test]
fn rejections_leave_the_file_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let old_path = write_capture(root, "status: someday-maybe\n");
    let server = make_server(root);
    let original = std::fs::read_to_string(&old_path).unwrap();

    // Existing status is not a valid task status and no replacement given.
    let err = server
        .handle_convert_document(&json!({ "id": CAPTURE_STEM, "type": "task" }))
        .unwrap_err();
    assert!(
        err.message.contains("not a valid task status"),
        "{}",
        err.message
    );

    // Invalid type.
    let err = server
        .handle_convert_document(
            &json!({ "id": CAPTURE_STEM, "type": "nonsense", "status": "inbox" }),
        )
        .unwrap_err();
    assert!(err.message.contains("Invalid node type"), "{}", err.message);

    // Path traversal in dir.
    let err = server
        .handle_convert_document(
            &json!({ "id": CAPTURE_STEM, "type": "task", "status": "inbox", "dir": "../outside" }),
        )
        .unwrap_err();
    assert!(err.message.contains("Invalid dir path"), "{}", err.message);

    // Target file already exists.
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    let clash = root.join(format!("tasks/{CAPTURE_STEM}_ring_the_registrar.md"));
    std::fs::write(&clash, "occupied").unwrap();
    let err = server
        .handle_convert_document(&json!({ "id": CAPTURE_STEM, "type": "task", "status": "inbox" }))
        .unwrap_err();
    assert!(err.message.contains("already exists"), "{}", err.message);
    assert_eq!(std::fs::read_to_string(&clash).unwrap(), "occupied");

    assert_eq!(std::fs::read_to_string(&old_path).unwrap(), original);
}

#[test]
fn git_records_the_move_as_a_rename() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "test"]);
    write_capture(root, "");
    write_test_polecat_yaml(root);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "capture"]);

    let server = make_server(root);
    server
        .handle_convert_document(&json!({ "id": CAPTURE_STEM, "type": "task" }))
        .unwrap();

    assert_eq!(
        git(&["status", "--porcelain", "--", "notes", "tasks"]).trim(),
        "",
        "conversion must be fully committed"
    );
    let last = git(&["show", "--name-status", "-M", "--format=%s", "HEAD"]);
    assert!(
        last.starts_with(&format!("convert({CAPTURE_STEM})")),
        "{last}"
    );
    assert!(
        last.lines().any(|l| l.starts_with('R')
            && l.contains(&format!("notes/mobile-captures/{CAPTURE_STEM}.md"))
            && l.contains(&format!("tasks/{CAPTURE_STEM}_ring_the_registrar.md"))),
        "expected a rename entry, got:\n{last}"
    );
}

#[test]
fn convert_document_over_limit_filename_rejected_and_writes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let dir = root.join("notes/mobile-captures");
    std::fs::create_dir_all(&dir).unwrap();
    let overlong_stem = "a".repeat(85);
    let old_path = dir.join(format!("{overlong_stem}.md"));
    std::fs::write(
        &old_path,
        format!("---\nid: {overlong_stem}\ntitle: Short title\ntype: note\n---\n\nAsk about the enrolment form.\n"),
    )
    .unwrap();
    let original = std::fs::read_to_string(&old_path).unwrap();
    let server = make_server(root);

    let err = server
        .handle_convert_document(&json!({ "id": overlong_stem, "type": "task", "status": "inbox" }))
        .expect_err("convert_document with over-limit filename must fail");
    assert!(
        err.message.contains("80") && err.message.contains("characters"),
        "error message must state limit and length, got: {}",
        err.message
    );
    assert!(old_path.exists(), "source file must remain untouched");
    assert_eq!(std::fs::read_to_string(&old_path).unwrap(), original);
    let tasks_dir = root.join("tasks");
    if tasks_dir.exists() {
        assert_eq!(
            std::fs::read_dir(tasks_dir).unwrap().count(),
            0,
            "no task file must be written"
        );
    }
}

#[tokio::test]
async fn mcp_catalog_lists_convert_document_and_dispatches_mobile_capture_conversion() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let old_path = write_capture(root, "");
    let server = make_server(root);

    // 1. Verify convert_document is present in server.list_tools_result().tools (tools/list)
    let list_res = server.list_tools_result();
    let tool = list_res
        .tools
        .iter()
        .find(|t| t.name == "convert_document")
        .expect("convert_document must be published in tools/list");

    let schema = tool
        .output_schema
        .as_ref()
        .expect("convert_document must declare an outputSchema");
    let props = schema
        .get("properties")
        .and_then(|p| p.as_object())
        .expect("outputSchema must have properties");
    for key in [
        "ok", "id", "title", "old_type", "type", "status", "old_path", "path", "retyped", "moved",
    ] {
        assert!(
            props.contains_key(key),
            "convert_document outputSchema missing property '{key}'"
        );
    }

    // 2. Dispatch convert_document on a note in notes/mobile-captures/
    let res = server
        .dispatch_tool_sync(
            "convert_document",
            &json!({ "id": CAPTURE_STEM, "type": "task", "session_id": "test-session" }),
        )
        .expect("dispatch_tool_sync(convert_document) must succeed");

    let structured = res
        .structured_content
        .as_ref()
        .expect("dispatch_tool_sync must populate structured_content");
    let new_rel = format!("tasks/{CAPTURE_STEM}_ring_the_registrar.md");
    assert_eq!(structured["ok"], true);
    assert_eq!(structured["id"], CAPTURE_STEM);
    assert_eq!(structured["title"], "Ring the registrar");
    assert_eq!(structured["old_type"], "note");
    assert_eq!(structured["type"], "task");
    assert_eq!(structured["status"], "inbox");
    assert_eq!(
        structured["old_path"],
        format!("notes/mobile-captures/{CAPTURE_STEM}.md")
    );
    assert_eq!(structured["path"], new_rel.as_str());
    assert_eq!(structured["retyped"], true);
    assert_eq!(structured["moved"], true);

    // Verify file moved into tasks/, kept its id, and set type: task
    let new_path = root.join(&new_rel);
    assert!(
        !old_path.exists(),
        "capture must be moved out of notes/mobile-captures/"
    );
    assert!(new_path.exists(), "converted task must exist in tasks/");
    let fm = frontmatter(&new_path);
    assert_eq!(fm["id"], CAPTURE_STEM);
    assert_eq!(fm["type"], "task");
    assert_eq!(fm["status"], "inbox");

    // 3. Also verify execute_tool_call("pkb_convert_document", ...) works as an idempotent rerun
    let exec_res = server
        .execute_tool_call(
            "pkb_convert_document",
            &json!({ "id": CAPTURE_STEM, "type": "task", "session_id": "test-session" }),
            None,
            None,
        )
        .await
        .expect("execute_tool_call(pkb_convert_document) must succeed");
    let exec_structured = exec_res
        .structured_content
        .expect("execute_tool_call must populate structured_content");
    assert_eq!(exec_structured["ok"], true);
    assert_eq!(exec_structured["id"], CAPTURE_STEM);
    assert_eq!(exec_structured["type"], "task");
    assert_eq!(exec_structured["path"], new_rel.as_str());
    assert_eq!(exec_structured["moved"], false);
    assert_eq!(exec_structured["retyped"], false);
}

#[test]
fn convert_document_rename_adds_old_stem_alias_and_resolves_via_old_name() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_test_polecat_yaml(root);
    let server = make_server(root);

    // 1. Create a note via handle_create_document — must have no alias or permalink
    let created = server
        .handle_create_document(&json!({
            "title": "Original Note Name",
            "type": "knowledge",
            "slug": "original_note_name"
        }))
        .unwrap();
    let created_val = created
        .structured_content
        .expect("create must return structured_content");
    let id = created_val["id"].as_str().unwrap().to_string();
    let old_stem = format!("{id}_original_note_name");
    let old_rel = format!("notes/{old_stem}.md");
    let created_fm = frontmatter(&root.join(&old_rel));
    assert!(
        created_fm.get("alias").is_none(),
        "new note must have no alias: {created_fm:?}"
    );
    assert!(
        created_fm.get("permalink").is_none(),
        "new note must have no redundant permalink: {created_fm:?}"
    );

    // 2. Rename/convert to task with a new title and slug
    let converted = server
        .handle_convert_document(&json!({
            "id": id,
            "type": "task",
            "title": "Renamed Task Name",
            "slug": "renamed_task_name"
        }))
        .unwrap();
    let conv_val = converted
        .structured_content
        .expect("convert_document must return structured_content");
    let new_rel = conv_val["path"].as_str().unwrap().to_string();
    let new_fm = frontmatter(&root.join(&new_rel));
    let aliases = new_fm["alias"]
        .as_array()
        .expect("rename must record old_stem in alias");
    assert!(
        aliases
            .iter()
            .any(|v| v.as_str() == Some(old_stem.as_str())),
        "alias must include old_stem {old_stem}: {aliases:?}"
    );
    assert!(
        !aliases.iter().any(|v| v.as_str() == Some(id.as_str())),
        "alias must not include self id {id}: {aliases:?}"
    );

    // 3. Resolution by old_stem still works and returns the canonical ID
    let resolved = server
        .handle_get_document(&json!({ "id": old_stem }))
        .unwrap();
    let res_val = resolved
        .structured_content
        .expect("get_document must return structured_content");
    assert_eq!(res_val["id"].as_str(), Some(id.as_str()));
}
