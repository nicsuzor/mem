use super::*;
use serde_json::json;

fn make_disk_server(root: &Path) -> PkbSearchServer {
    write_test_polecat_yaml(root);
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    let graph = GraphStore::build_from_directory(root);
    let store = VectorStore::new(384);
    let embedder = Embedder::new_dummy();
    PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    )
}

fn seed_note_and_index(server: &PkbSearchServer, rel_path: &str, content: &str) {
    let abs = server.pkb_root.join(rel_path);
    if let Some(parent) = abs.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&abs, content).unwrap();
    let doc = crate::pkb::parse_file_relative(&abs, &server.pkb_root).unwrap();
    let emb = server
        .embedder
        .encode_query(&doc.embedding_text())
        .expect("dummy embed");
    server
        .store
        .write()
        .insert_precomputed(&doc, vec![doc.body.clone()], vec![emb]);
    server
        .graph
        .write()
        .replace_node(crate::graph::GraphNode::from_pkb_document(&doc));
    server.handle_refresh_graph(&json!({})).unwrap();
}

#[test]
fn test_search_full_uncapped_single_suffix_and_explicit_max_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_disk_server(tmp.path());

    let filler = "quantum entanglement protocol verification details ".repeat(140); // > 6,800 bytes
    let doc_text = format!(
        "---\nid: long-full-doc\ntitle: Long Full Verification Note\ntype: note\ntags: [stage4]\n---\n\n{filler}END_SENTINEL_MARKER.\n"
    );
    seed_note_and_index(&server, "notes/long-full-doc.md", &doc_text);

    // 1. detail="full" WITHOUT max_bytes must return uncapped body (>4000 bytes)
    let uncapped = server
        .handle_pkb_search(&json!({
            "query": "quantum entanglement protocol verification",
            "detail": "full",
            "format": "json"
        }))
        .unwrap()
        .structured_content
        .unwrap();
    let hits = uncapped["results"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    let extract_uncapped = hits[0]["extract"].as_str().unwrap();
    assert!(
        extract_uncapped.len() > 6000,
        "search(detail='full') without max_bytes must not cap at 4000 bytes, got len={}",
        extract_uncapped.len()
    );
    assert!(extract_uncapped.contains("END_SENTINEL_MARKER"));

    // 2. detail="full" WITH explicit max_bytes=500 must emit truncated: true, total_bytes, and ONE truncation suffix
    let capped = server
        .handle_pkb_search(&json!({
            "query": "quantum entanglement protocol verification",
            "detail": "full",
            "max_bytes": 500,
            "format": "json"
        }))
        .unwrap()
        .structured_content
        .unwrap();
    let cap_hit = &capped["results"].as_array().unwrap()[0];
    assert_eq!(cap_hit["truncated"].as_bool(), Some(true));
    assert!(
        cap_hit["total_bytes"].as_u64().unwrap_or(0) > 6000,
        "total_bytes must reflect uncapped length: {cap_hit}"
    );
    let cap_extract = cap_hit["extract"].as_str().unwrap();
    assert_eq!(
        cap_extract.matches("…[truncated:").count(),
        1,
        "must emit exactly one truncation suffix, got: {cap_extract}"
    );
    assert!(
        !cap_extract.contains("[truncated at"),
        "must not emit duplicate legacy truncation suffix: {cap_extract}"
    );
}

#[test]
fn test_search_list_tasks_list_documents_pagination_and_total() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_disk_server(tmp.path());

    for i in 1..=5 {
        seed_note_and_index(
            &server,
            &format!("tasks/pag-task-{i}.md"),
            &format!(
                "---\nid: pag-task-{i}\ntitle: Paginated Signal Task {i}\ntype: task\nstatus: ready\n---\n\npagination beacon signal {i}\n"
            ),
        );
    }

    // search pagination: true pre-limit total, offset, has_more
    let s1 = server
        .handle_pkb_search(&json!({
            "query": "pagination beacon signal",
            "limit": 2,
            "offset": 0,
            "format": "json"
        }))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(s1["total"].as_u64(), Some(5), "pre-limit total must be 5: {s1}");
    assert_eq!(s1["showing"].as_u64(), Some(2));
    assert_eq!(s1["offset"].as_u64(), Some(0));
    assert_eq!(s1["has_more"].as_bool(), Some(true));

    let s2 = server
        .handle_pkb_search(&json!({
            "query": "pagination beacon signal",
            "limit": 2,
            "offset": 4,
            "format": "json"
        }))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(s2["total"].as_u64(), Some(5));
    assert_eq!(s2["showing"].as_u64(), Some(1));
    assert_eq!(s2["offset"].as_u64(), Some(4));
    assert_eq!(s2["has_more"].as_bool(), Some(false));

    // list_tasks pagination: has_more + next_offset
    let lt1 = server
        .handle_list_tasks(&json!({"limit": 2, "offset": 0, "format": "json"}))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(lt1["has_more"].as_bool(), Some(true));
    assert_eq!(lt1["next_offset"].as_u64(), Some(2));
    let lt2 = server
        .handle_list_tasks(&json!({"limit": 2, "offset": 4, "format": "json"}))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(lt2["has_more"].as_bool(), Some(false));
    assert!(lt2["next_offset"].is_null());

    // list_documents pagination: has_more + next_offset
    let ld1 = server
        .handle_list_documents(&json!({"limit": 2, "offset": 0, "format": "json"}))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(ld1["has_more"].as_bool(), Some(true));
    assert_eq!(ld1["next_offset"].as_u64(), Some(2));
    let ld2 = server
        .handle_list_documents(&json!({"limit": 2, "offset": 4, "format": "json"}))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(ld2["has_more"].as_bool(), Some(false));
    assert!(ld2["next_offset"].is_null());
}

#[test]
fn test_list_tasks_fields_projection_preserves_pr_url_branch_type_created() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_disk_server(tmp.path());

    seed_note_and_index(
        &server,
        "tasks/proj-task.md",
        "---\nid: proj-task\ntitle: Projected Task\ntype: task\nstatus: review\npr_url: https://github.com/org/repo/pull/42\nbranch: feat/test-branch\ncreated: 2026-10-15T12:00:00Z\n---\n\nBody.\n",
    );

    let want = json!(["id", "pr_url", "branch", "type", "created"]);
    for extra in [
        json!({"fields": want.clone()}),
        json!({"fields": want.clone(), "format": "markdown"}),
        json!({"fields": want, "nested": true, "format": "json"}),
    ] {
        let sc = server
            .handle_list_tasks(&extra)
            .unwrap()
            .structured_content
            .unwrap();
        let row = &sc["tasks"].as_array().unwrap()[0];
        assert_eq!(row["id"].as_str(), Some("proj-task"), "args={extra}");
        assert_eq!(
            row["pr_url"].as_str(),
            Some("https://github.com/org/repo/pull/42"),
            "pr_url missing for args={extra}: {row}"
        );
        assert_eq!(
            row["branch"].as_str(),
            Some("feat/test-branch"),
            "branch missing for args={extra}: {row}"
        );
        assert_eq!(row["type"].as_str(), Some("task"), "type missing for args={extra}: {row}");
        assert_eq!(
            row["created"].as_str(),
            Some("2026-10-15T12:00:00Z"),
            "created missing for args={extra}: {row}"
        );
    }
}

#[test]
fn test_search_and_hydrate_epistemic_provenance_and_conflict_cues() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_disk_server(tmp.path());

    seed_note_and_index(
        &server,
        "notes/claim-target.md",
        "---\nid: claim-target\ntitle: Epistemic Claim Target\ntype: note\nstatus: active\nas_at: \"2026-10-01\"\nmaturity: provisional\nconfidence: 0.45\n---\n\nepistemic canary verification hypothesis\n",
    );
    seed_note_and_index(
        &server,
        "notes/claim-rival.md",
        "---\nid: claim-rival\ntitle: Rival Evidence\ntype: note\nstatus: active\nlinks:\n  - to: claim-target\n    label: serves\n    effect: harms\n    quantum: 0.5\n  - to: claim-target\n    label: alternative\n---\n\nunrelated rival note\n",
    );
    seed_note_and_index(
        &server,
        "notes/claim-newer.md",
        "---\nid: claim-newer\ntitle: Newer Superseding Claim\ntype: note\nstatus: active\nsupersedes: claim-target\n---\n\nunrelated newer note\n",
    );

    // 1. search(include_superseded=true) surfaces as_at, maturity, confidence, superseded_by, conflict warnings
    let sres = server
        .handle_pkb_search(&json!({
            "query": "epistemic canary verification hypothesis",
            "include_superseded": true,
            "format": "json"
        }))
        .unwrap()
        .structured_content
        .unwrap();
    let hit = sres["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["id"] == "claim-target")
        .expect("claim-target hit");
    assert_eq!(hit["as_at"].as_str(), Some("2026-10-01"), "hit={hit}");
    assert_eq!(hit["maturity"].as_str(), Some("provisional"), "hit={hit}");
    assert_eq!(hit["confidence"].as_f64(), Some(0.45), "hit={hit}");
    assert_eq!(hit["superseded_by"], json!(["claim-newer"]), "hit={hit}");
    let warnings = hit["conflict_warnings"]
        .as_array()
        .expect("conflict_warnings must be surfaced for incoming harms/alternative edges");
    assert!(
        warnings.iter().any(|w| w.as_str().unwrap_or("").contains("harms")),
        "missing harms warning: {warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w.as_str().unwrap_or("").contains("alternative")),
        "missing alternative warning: {warnings:?}"
    );

    // 2. hydrate on non-superseded note surfaces as_at, maturity, confidence, and conflict_warnings
    seed_note_and_index(
        &server,
        "notes/live-claim.md",
        "---\nid: live-claim\ntitle: Live Epistemic Claim\ntype: note\nstatus: active\nas_at: \"2026-11-01\"\nmaturity: established\nconfidence: 0.8\n---\n\nlive epistemic hydration cue phrase\n",
    );
    seed_note_and_index(
        &server,
        "notes/live-challenger.md",
        "---\nid: live-challenger\ntitle: Live Challenger\ntype: note\nstatus: active\nlinks:\n  - to: live-claim\n    label: serves\n    effect: harms\n    quantum: 0.4\n---\n\nunrelated challenger\n",
    );
    let hres = server
        .handle_hydrate(&json!({
            "prompt": "live epistemic hydration cue phrase",
            "prompt_kind": "agent"
        }))
        .unwrap();
    let hbrief = hres.content[0].as_text().unwrap().text.as_str();
    let hsc = hres.structured_content.unwrap();
    let hitem = hsc["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "live-claim")
        .expect("live-claim in hydrate items");
    assert_eq!(hitem["as_at"].as_str(), Some("2026-11-01"), "hitem={hitem}");
    assert_eq!(hitem["maturity"].as_str(), Some("established"), "hitem={hitem}");
    assert_eq!(hitem["confidence"].as_f64(), Some(0.8), "hitem={hitem}");
    assert!(
        hitem["conflict_warnings"]
            .as_array()
            .is_some_and(|w| !w.is_empty()),
        "hydrate item must include conflict_warnings: {hitem}"
    );
    assert!(
        hbrief.contains("as_at") && hbrief.contains("maturity") && hbrief.contains("harms"),
        "hydrate brief must compactly surface epistemic cues: {hbrief}"
    );
}

#[test]
fn test_get_document_format_body_and_update_body_alias_roundtrip() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_disk_server(tmp.path());

    seed_note_and_index(
        &server,
        "notes/roundtrip.md",
        "---\nid: roundtrip\ntitle: Roundtrip Note\ntype: note\nstatus: active\n---\n\nFirst paragraph.\n\nSecond paragraph.\n",
    );

    let got = server
        .handle_get_document(&json!({"id": "roundtrip", "format": "body"}))
        .unwrap();
    let body_text = got.content[0].as_text().unwrap().text.as_str();
    assert!(!body_text.contains("## Roundtrip Note"), "format=body must omit header: {body_text}");
    assert!(!body_text.contains("---"), "format=body must omit frontmatter: {body_text}");
    assert_eq!(body_text, "First paragraph.\n\nSecond paragraph.");

    let updated = format!("{body_text}\n\nThird paragraph.");
    server
        .handle_update_body(&json!({"id": "roundtrip", "body": updated}))
        .expect("update_body must accept body alias");

    let disk = std::fs::read_to_string(tmp.path().join("notes/roundtrip.md")).unwrap();
    assert_eq!(disk.matches("\n---\n").count(), 1, "must keep single frontmatter:\n{disk}");
    assert!(disk.contains("Third paragraph."));
}

#[test]
fn test_extract_body_content_unquoted_colons_and_single_frontmatter_check() {
    let input = "---\nid: colon-note\ntitle: Step 1: verify: things\nreason: Failed: timeout\n---\n\nActual prose.\n";
    let extracted = crate::document_crud::extract_body_content(input);
    assert_eq!(
        extracted, "Actual prose.\n",
        "extract_body_content must strip frontmatter with unquoted YAML colons"
    );

    let input_with_heading = "## Title\n\n---\nid: colon-note\ntitle: Step 1: verify: things\n---\n\nActual prose.\n";
    assert_eq!(
        crate::document_crud::extract_body_content(input_with_heading),
        "Actual prose.\n"
    );

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("colon.md");
    std::fs::write(
        &path,
        "---\nid: colon-note\ntitle: Normal Title\ntype: note\n---\n\nOld body.\n",
    )
    .unwrap();
    crate::document_crud::rewrite_body(
        &path,
        "---\nid: colon-note\ntitle: Step 1: verify: things\n---\n\nNew clean body.\n",
        true,
        None,
    )
    .unwrap();
    let disk = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        disk.matches("---").count(),
        2,
        "rewrite_body must write exactly one frontmatter fence pair:\n{disk}"
    );
    assert!(disk.contains("New clean body."));
}

#[test]
fn test_edit_body_old_str_new_str_and_section_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_disk_server(tmp.path());

    seed_note_and_index(
        &server,
        "notes/editable.md",
        "---\nid: editable\ntitle: Editable Note\ntype: note\n---\n\n## Alpha\n\nShared line.\nValue: one.\n\n## Beta\n\nShared line.\nValue: two.\n",
    );

    // 1. Ambiguous old_str without section fails loudly
    let ambig = server
        .handle_edit_body(&json!({
            "id": "editable",
            "old_str": "Shared line.",
            "new_str": "Replaced line."
        }))
        .expect_err("ambiguous old_str must fail");
    assert_eq!(ambig.code, ErrorCode::INVALID_PARAMS);

    // 2. old_str + new_str + section disambiguates
    server
        .handle_edit_body(&json!({
            "id": "editable",
            "section": "Beta",
            "old_str": "Shared line.",
            "new_str": "Beta replaced line."
        }))
        .expect("section-scoped old_str/new_str must succeed");

    let disk1 = std::fs::read_to_string(tmp.path().join("notes/editable.md")).unwrap();
    assert!(disk1.contains("## Alpha\n\nShared line."));
    assert!(disk1.contains("## Beta\n\nBeta replaced line."));

    // 3. section + new_str without old_str replaces the whole section body
    server
        .handle_edit_body(&json!({
            "id": "editable",
            "section": "Alpha",
            "new_str": "Fresh Alpha content."
        }))
        .expect("section replacement must succeed");

    let disk2 = std::fs::read_to_string(tmp.path().join("notes/editable.md")).unwrap();
    assert!(disk2.contains("## Alpha\n\nFresh Alpha content."));
    assert!(!disk2.contains("Value: one."));
    assert!(disk2.contains("## Beta\n\nBeta replaced line."));
}

#[test]
fn test_open_descendants_and_recursive_scoped_strictly_to_task_type() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_disk_server(tmp.path());

    seed_note_and_index(
        &server,
        "tasks/parent-t.md",
        "---\nid: parent-t\ntitle: Parent Task\ntype: task\nstatus: in_progress\n---\n\nParent.\n",
    );
    seed_note_and_index(
        &server,
        "notes/child-note.md",
        "---\nid: child-note\ntitle: Child Note\ntype: note\nstatus: open\nparent: parent-t\n---\n\nNote.\n",
    );
    seed_note_and_index(
        &server,
        "notes/child-review.md",
        "---\nid: child-review\ntitle: Child Review\ntype: review\nstatus: open\nparent: parent-t\n---\n\nReview.\n",
    );
    seed_note_and_index(
        &server,
        "notes/child-knowledge.md",
        "---\nid: child-knowledge\ntitle: Child Knowledge\ntype: knowledge\nstatus: active\nparent: parent-t\n---\n\nKnowledge.\n",
    );

    assert!(
        server.graph.read().open_descendants("parent-t").is_empty(),
        "open_descendants must ignore non-task children"
    );

    // release_task(status="done", recursive=true) succeeds and does NOT stamp non-task children done
    server
        .handle_release_task(&json!({
            "id": "parent-t",
            "status": "done",
            "summary": "Completed parent task",
            "recursive": true
        }))
        .expect("non-task children must not block release_task(done)");

    for (file, expected_status) in [
        ("notes/child-note.md", "status: open"),
        ("notes/child-review.md", "status: open"),
        ("notes/child-knowledge.md", "status: active"),
    ] {
        let content = std::fs::read_to_string(tmp.path().join(file)).unwrap();
        assert!(
            content.contains(expected_status),
            "{file} must retain original status, got:\n{content}"
        );
    }
}

#[test]
fn test_claim_task_and_release_task_done_clear_stale_reason_and_blocker() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_disk_server(tmp.path());

    seed_note_and_index(
        &server,
        "tasks/stale-claim.md",
        "---\nid: stale-claim\ntitle: Stale Blocked Claim\ntype: task\nstatus: ready\nreason: Waiting on upstream\nblocker: Upstream CI broken\n---\n\nBody.\n",
    );
    server
        .handle_claim_task(&json!({"id": "stale-claim", "assignee": "helper"}))
        .expect("claim_task must succeed");
    let claimed_disk = std::fs::read_to_string(tmp.path().join("tasks/stale-claim.md")).unwrap();
    assert!(!claimed_disk.contains("reason:"), "claim_task must clear stale reason:\n{claimed_disk}");
    assert!(!claimed_disk.contains("blocker:"), "claim_task must clear stale blocker:\n{claimed_disk}");

    seed_note_and_index(
        &server,
        "tasks/stale-release.md",
        "---\nid: stale-release\ntitle: Stale Blocked Release\ntype: task\nstatus: in_progress\nreason: Previous failure\nblocker: Old blocker\n---\n\nBody.\n",
    );
    server
        .handle_release_task(&json!({
            "id": "stale-release",
            "status": "done",
            "summary": "Fixed cleanly"
        }))
        .expect("release_task(done) must succeed");
    let released_disk = std::fs::read_to_string(tmp.path().join("tasks/stale-release.md")).unwrap();
    assert!(!released_disk.contains("reason:"), "release_task(done) must clear stale reason:\n{released_disk}");
    assert!(!released_disk.contains("blocker:"), "release_task(done) must clear stale blocker:\n{released_disk}");
}

#[test]
fn test_empty_list_frontmatter_preserved_on_update_and_get_document_metadata_only() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_disk_server(tmp.path());

    seed_note_and_index(
        &server,
        "tasks/empty-lists.md",
        "---\nid: empty-lists\ntitle: Empty Lists Doc\ntype: task\nstatus: ready\ntags: []\ndepends_on: []\n---\n\nInitial body.\n",
    );

    server
        .handle_update_body(&json!({"id": "empty-lists", "body": "Updated body."}))
        .unwrap();
    server
        .handle_update_task(&json!({"id": "empty-lists", "updates": {"priority": 2}}))
        .unwrap();

    let disk = std::fs::read_to_string(tmp.path().join("tasks/empty-lists.md")).unwrap();
    assert!(disk.contains("tags: []"), "tags: [] must stay on disk:\n{disk}");
    assert!(disk.contains("depends_on: []"), "depends_on: [] must stay on disk:\n{disk}");

    let meta_res = server
        .handle_get_document(&json!({"id": "empty-lists", "metadata_only": true}))
        .unwrap()
        .structured_content
        .unwrap();
    let fm = &meta_res["frontmatter"];
    assert_eq!(fm["tags"], json!([]), "metadata_only=true must preserve tags: []: {fm}");
    assert_eq!(
        fm["depends_on"],
        json!([]),
        "metadata_only=true must preserve depends_on: []: {fm}"
    );
}
