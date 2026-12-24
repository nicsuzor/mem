use super::*;
use std::fs;

fn make_server(root: &Path) -> PkbSearchServer {
    let graph = GraphStore::build_from_directory(root);
    PkbSearchServer::new(
        Arc::new(RwLock::new(VectorStore::new(3))),
        Arc::new(Embedder::new_dummy()),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    )
}

fn json_of(res: &CallToolResult) -> serde_json::Value {
    if let Some(ref sc) = res.structured_content {
        return sc.clone();
    }
    let text: String = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("expected JSON, got: {text}"))
}

fn write_md(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn find_rel_path_for_id(server: &PkbSearchServer, id: &str) -> PathBuf {
    let g = server.graph.read();
    let node = g.resolve(id).expect("node must exist in graph");
    node.path.clone()
}

#[test]
fn create_task_uses_parent_domain_tasks_and_never_creates_project_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_md(
        &root.join("domain_a/tasks/parent_a.md"),
        "---\nid: parent_a\ntitle: Parent A\ntype: task\nstatus: ready\nproject: proj_x\n---\n\nParent.\n",
    );
    let server = make_server(root);

    let res = server
        .handle_create_task(&json!({
            "title": "Child under domain_a",
            "slug": "child_a",
            "parent": "parent_a",
            "project": "proj_x",
        }))
        .unwrap();
    let id = json_of(&res)["id"].as_str().unwrap().to_string();
    let rel = find_rel_path_for_id(&server, &id);
    assert!(
        rel.starts_with("domain_a/tasks/"),
        "expected domain_a/tasks/*, got {}",
        rel.display()
    );
    assert!(!root.join("proj_x").exists(), "must not create proj_x/");
}

#[test]
fn create_task_with_parent_in_domain_root_writes_to_domain_tasks_subdir() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_md(
        &root.join("domain_a/index.md"),
        "---\nid: dom_a_idx\ntitle: Domain A Index\ntype: index\n---\n\nIndex.\n",
    );
    let server = make_server(root);

    let res = server
        .handle_create_task(&json!({
            "title": "Task under domain root index",
            "slug": "from_root_idx",
            "parent": "dom_a_idx",
        }))
        .unwrap();
    let id = json_of(&res)["id"].as_str().unwrap().to_string();
    let rel = find_rel_path_for_id(&server, &id);
    assert!(
        rel.starts_with("domain_a/tasks/"),
        "expected domain_a/tasks/* (not loose in domain_a/), got {}",
        rel.display()
    );
}

#[test]
fn create_task_walks_ancestor_chain_to_find_domain() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_md(
        &root.join("domain_b/tasks/grand.md"),
        "---\nid: grand_b\ntitle: Grandparent B\ntype: task\nstatus: ready\n---\n\nGrand.\n",
    );
    write_md(
        &root.join("tasks/mid.md"),
        "---\nid: mid_task\ntitle: Mid Task\ntype: task\nstatus: ready\nparent: grand_b\n---\n\nMid.\n",
    );
    let server = make_server(root);

    let res = server
        .handle_create_task(&json!({
            "title": "Leaf inheriting domain_b",
            "slug": "leaf_b",
            "parent": "mid_task",
            "project": "proj_y",
        }))
        .unwrap();
    let id = json_of(&res)["id"].as_str().unwrap().to_string();
    let rel = find_rel_path_for_id(&server, &id);
    assert!(
        rel.starts_with("domain_b/tasks/"),
        "expected domain_b/tasks/*, got {}",
        rel.display()
    );
    assert!(!root.join("proj_y").exists(), "must not create proj_y/");
}

#[test]
fn create_task_uses_default_domain_when_no_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_server(root).with_default_domain(Some("domain_a".to_string()));

    let res = server
        .handle_create_task(&json!({
            "title": "Root task with default domain",
            "slug": "root_default",
            "project": "proj_x",
        }))
        .unwrap();
    let id = json_of(&res)["id"].as_str().unwrap().to_string();
    let rel = find_rel_path_for_id(&server, &id);
    assert!(
        rel.starts_with("domain_a/tasks/"),
        "expected domain_a/tasks/*, got {}",
        rel.display()
    );
    assert!(!root.join("proj_x").exists(), "must not create proj_x/");
}

#[test]
fn create_task_reuses_existing_project_tasks_dir_without_parent_or_default() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("domain_a/tasks")).unwrap();
    let server = make_server(root);

    let res = server
        .handle_create_task(&json!({
            "title": "Task for existing domain_a",
            "slug": "existing_dom",
            "project": "domain_a",
        }))
        .unwrap();
    let id = json_of(&res)["id"].as_str().unwrap().to_string();
    let rel = find_rel_path_for_id(&server, &id);
    assert!(
        rel.starts_with("domain_a/tasks/"),
        "expected domain_a/tasks/* (not loose in domain_a/), got {}",
        rel.display()
    );
}

#[test]
fn create_task_falls_back_to_tasks_when_no_domain_and_no_project_tasks_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_server(root);

    let res = server
        .handle_create_task(&json!({
            "title": "Root task no domain",
            "slug": "no_domain",
            "project": "proj_x",
        }))
        .unwrap();
    let id = json_of(&res)["id"].as_str().unwrap().to_string();
    let rel = find_rel_path_for_id(&server, &id);
    assert!(
        rel.starts_with("tasks/"),
        "expected tasks/*, got {}",
        rel.display()
    );
    assert!(!root.join("proj_x").exists(), "must not create proj_x/");
}

#[test]
fn create_task_target_routes_to_targets_and_explicit_dir_is_honoured() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = make_server(root).with_default_domain(Some("domain_a".to_string()));

    let targ_res = server
        .handle_create_task(&json!({
            "title": "Strategic Target",
            "slug": "strat_target",
            "type": "target",
            "project": "proj_x",
        }))
        .unwrap();
    let targ_id = json_of(&targ_res)["id"].as_str().unwrap().to_string();
    let targ_rel = find_rel_path_for_id(&server, &targ_id);
    assert!(
        targ_rel.starts_with("targets/"),
        "expected targets/*, got {}",
        targ_rel.display()
    );
    assert!(!root.join("proj_x").exists(), "must not create proj_x/");

    let override_res = server
        .handle_create_task(&json!({
            "title": "Explicit dir task",
            "slug": "explicit_dir",
            "project": "proj_x",
            "dir": "projects/tasks",
        }))
        .unwrap();
    let override_id = json_of(&override_res)["id"].as_str().unwrap().to_string();
    let override_rel = find_rel_path_for_id(&server, &override_id);
    assert!(
        override_rel.starts_with("projects/tasks/"),
        "expected projects/tasks/*, got {}",
        override_rel.display()
    );
}

#[test]
fn create_document_task_routes_to_parent_or_default_domain_tasks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_md(
        &root.join("domain_a/tasks/parent_doc.md"),
        "---\nid: parent_doc\ntitle: Parent Doc\ntype: task\nstatus: ready\n---\n\nParent.\n",
    );
    let server = make_server(root).with_default_domain(Some("domain_b".to_string()));

    let child_res = server
        .handle_create_document(&json!({
            "title": "Task via create with parent",
            "type": "task",
            "slug": "via_create_child",
            "parent": "parent_doc",
            "project": "proj_x",
        }))
        .unwrap();
    let child_id = json_of(&child_res)["id"].as_str().unwrap().to_string();
    let child_rel = find_rel_path_for_id(&server, &child_id);
    assert!(
        child_rel.starts_with("domain_a/tasks/"),
        "expected domain_a/tasks/*, got {}",
        child_rel.display()
    );

    let root_res = server
        .handle_create_document(&json!({
            "title": "Task via create default domain",
            "type": "task",
            "slug": "via_create_root",
            "project": "proj_x",
        }))
        .unwrap();
    let root_id = json_of(&root_res)["id"].as_str().unwrap().to_string();
    let root_rel = find_rel_path_for_id(&server, &root_id);
    assert!(
        root_rel.starts_with("domain_b/tasks/"),
        "expected domain_b/tasks/*, got {}",
        root_rel.display()
    );
    assert!(!root.join("proj_x").exists(), "must not create proj_x/");
}

#[test]
fn decompose_task_writes_subtasks_into_parent_domain_tasks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_md(
        &root.join("domain_a/tasks/parent_dec.md"),
        "---\nid: parent_dec\ntitle: Parent Decompose\ntype: task\nstatus: ready\nproject: proj_x\n---\n\nParent.\n",
    );
    let server = make_server(root);

    let res = server
        .handle_decompose_task(&json!({
            "parent_id": "parent_dec",
            "subtasks": [
                { "title": "First subtask", "project": "proj_x" },
                { "title": "Second subtask" }
            ]
        }))
        .unwrap();
    let out = json_of(&res);
    let created_ids = out["created_ids"].as_array().unwrap();
    assert_eq!(created_ids.len(), 2);
    for id_val in created_ids {
        let id = id_val.as_str().unwrap();
        let rel = find_rel_path_for_id(&server, id);
        assert!(
            rel.starts_with("domain_a/tasks/"),
            "expected domain_a/tasks/*, got {}",
            rel.display()
        );
    }
    assert!(!root.join("proj_x").exists(), "must not create proj_x/");
}

#[test]
fn adhoc_release_task_routes_into_existing_or_default_domain_tasks() {
    // 1. Fresh root without session_id -> creates projects/tasks/adhoc-sessions.md and task there
    let tmp1 = tempfile::tempdir().unwrap();
    let root1 = tmp1.path();
    let server1 = make_server(root1);
    let res1 = server1
        .handle_release_task(&json!({
            "project": "proj_x",
            "status": "done",
            "summary": "Ad-hoc work without session",
        }))
        .unwrap();
    let id1 = json_of(&res1)["id"].as_str().unwrap().to_string();
    let rel1 = find_rel_path_for_id(&server1, &id1);
    assert!(
        rel1.starts_with("projects/tasks/"),
        "expected projects/tasks/*, got {}",
        rel1.display()
    );
    assert!(root1.join("projects/tasks/adhoc-sessions.md").exists());
    assert!(!root1.join("proj_x").exists(), "must not create proj_x/");

    // 2. Existing adhoc-sessions root in custom_dom/tasks/ with session_id -> reuses it, no duplicate
    let tmp2 = tempfile::tempdir().unwrap();
    let root2 = tmp2.path();
    write_md(
        &root2.join("custom_dom/tasks/adhoc-sessions.md"),
        "---\nid: adhoc-826c89bd\ntitle: Ad-hoc Sessions\ntype: task\nproject: adhoc-sessions\npermalink: adhoc-sessions\nstatus: in_progress\n---\n\nRoot.\n",
    );
    let server2 = make_server(root2);
    let res2 = server2
        .handle_release_task(&json!({
            "project": "proj_y",
            "session_id": "sess-12345678",
            "status": "done",
            "summary": "Ad-hoc work with session",
        }))
        .unwrap();
    let id2 = json_of(&res2)["id"].as_str().unwrap().to_string();
    let rel2 = find_rel_path_for_id(&server2, &id2);
    assert!(
        rel2.starts_with("custom_dom/tasks/"),
        "expected custom_dom/tasks/*, got {}",
        rel2.display()
    );
    assert!(
        !root2.join("projects/tasks/adhoc-sessions.md").exists(),
        "must not duplicate adhoc-sessions.md when already present"
    );
    assert!(
        !root2.join("adhoc-sessions").exists(),
        "must not create adhoc-sessions/ folder"
    );
    assert!(!root2.join("proj_y").exists(), "must not create proj_y/");
}

#[test]
fn convert_document_to_task_routes_to_domain_tasks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_md(
        &root.join("domain_a/note_a.md"),
        "---\nid: note_a\ntitle: Note A\ntype: knowledge\n---\n\nBody.\n",
    );
    write_md(
        &root.join("domain_b/tasks/parent_b.md"),
        "---\nid: parent_b\ntitle: Parent B\ntype: task\nstatus: ready\n---\n\nParent.\n",
    );
    write_md(
        &root.join("notes/capture.md"),
        "---\nid: cap_b\ntitle: Capture B\ntype: knowledge\nparent: parent_b\n---\n\nBody.\n",
    );
    let server = make_server(root);

    let out_a = json_of(
        &server
            .handle_convert_document(&json!({ "id": "note_a", "type": "task" }))
            .unwrap(),
    );
    let path_a = out_a["path"].as_str().unwrap();
    assert!(
        path_a.starts_with("domain_a/tasks/"),
        "expected domain_a/tasks/*, got {path_a}"
    );

    let out_b = json_of(
        &server
            .handle_convert_document(&json!({ "id": "cap_b", "type": "task" }))
            .unwrap(),
    );
    let path_b = out_b["path"].as_str().unwrap();
    assert!(
        path_b.starts_with("domain_b/tasks/"),
        "expected domain_b/tasks/*, got {path_b}"
    );
}
