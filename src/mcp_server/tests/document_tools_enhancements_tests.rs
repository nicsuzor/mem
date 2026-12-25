use super::*;

fn make_server(root: &Path) -> PkbSearchServer {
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

#[test]
fn test_list_documents_filter_title_substring_and_date_window() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let notes_dir = root.join("notes");
    std::fs::create_dir_all(&notes_dir).unwrap();

    // Doc 1: "Alpha Project Plan", modified May 2026
    std::fs::write(
        notes_dir.join("doc1.md"),
        "---\nid: doc-1\ntitle: Alpha Project Plan\ntype: note\nmodified: 2026-05-10T10:00:00Z\n---\nBody 1\n",
    ).unwrap();

    // Doc 2: "Alpha Design Spec", modified Aug 2026 (matches both title substring and date window)
    std::fs::write(
        notes_dir.join("doc2.md"),
        "---\nid: doc-2\ntitle: Alpha Design Spec\ntype: note\nmodified: 2026-08-15T12:00:00Z\n---\nBody 2\n",
    ).unwrap();

    // Doc 3: "Beta Research Notes", modified Aug 2026 (matches date window, but NOT title substring)
    std::fs::write(
        notes_dir.join("doc3.md"),
        "---\nid: doc-3\ntitle: Beta Research Notes\ntype: note\nmodified: 2026-08-20T12:00:00Z\n---\nBody 3\n",
    ).unwrap();

    // Doc 4: "Alpha Retrospective", modified Oct 2026 (matches title substring, but outside date window)
    std::fs::write(
        notes_dir.join("doc4.md"),
        "---\nid: doc-4\ntitle: Alpha Retrospective\ntype: note\nmodified: 2026-10-01T15:00:00Z\n---\nBody 4\n",
    ).unwrap();

    let server = make_server(root);

    let res = server
        .handle_list_documents(&json!({
            "title_contains": "alpha",
            "since": "2026-06-01",
            "before": "2026-09-01",
            "format": "json"
        }))
        .expect("handle_list_documents should succeed");

    let out = json_of(&res);
    let items = out["documents"]
        .as_array()
        .expect("documents should be an array");
    assert_eq!(
        items.len(),
        1,
        "Only doc-2 should match both filters: {items:?}"
    );
    assert_eq!(items[0]["id"], "doc-2");
    assert_eq!(items[0]["title"], "Alpha Design Spec");
}

#[test]
fn test_list_documents_returns_real_modified_time_not_null() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let notes_dir = root.join("notes");
    std::fs::create_dir_all(&notes_dir).unwrap();

    // Doc with frontmatter modified
    let p1 = notes_dir.join("doc_with_fm_mod.md");
    std::fs::write(
        &p1,
        "---\nid: doc-with-fm-mod\ntitle: Doc With FM Mod\ntype: note\nmodified: 2026-07-04T08:00:00Z\n---\nContent\n",
    ).unwrap();

    // Doc without frontmatter modified (relies on file modified time)
    let p2 = notes_dir.join("doc_no_fm_mod.md");
    std::fs::write(
        &p2,
        "---\nid: doc-no-fm-mod\ntitle: Doc No FM Mod\ntype: note\n---\nContent\n",
    )
    .unwrap();

    let server = make_server(root);

    // Test JSON mode
    let res_json = server
        .handle_list_documents(&json!({
            "format": "json"
        }))
        .expect("handle_list_documents json mode");

    let out_json = json_of(&res_json);
    let items = out_json["documents"].as_array().expect("documents array");
    assert_eq!(items.len(), 2);

    for item in items {
        let mod_val = &item["modified"];
        assert!(
            mod_val.is_string(),
            "Document '{}' modified must be a string, got: {:?}",
            item["id"],
            mod_val
        );
        let s = mod_val.as_str().unwrap();
        assert!(
            !s.is_empty(),
            "Document '{}' modified must not be empty",
            item["id"]
        );
        // Verify parseable as date/timestamp
        assert!(
            crate::date_filter::parse_modified_instant(s).is_some(),
            "Document '{}' modified timestamp '{}' must be valid parseable date/time",
            item["id"],
            s
        );
    }

    // Verify Doc with FM has exactly the FM modified timestamp
    let fm_doc = items.iter().find(|i| i["id"] == "doc-with-fm-mod").unwrap();
    assert_eq!(fm_doc["modified"], "2026-07-04T08:00:00Z");

    // Test Markdown mode also carries non-null modified in structured payload
    let res_md = server
        .handle_list_documents(&json!({
            "format": "markdown"
        }))
        .expect("handle_list_documents markdown mode");
    let out_md = json_of(&res_md);
    let md_items = out_md["documents"].as_array().expect("md documents array");
    for item in md_items {
        assert!(item["modified"].is_string());
    }
}

#[test]
fn test_delete_document_batch_reporting_outcomes_and_surviving_missing_id() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let notes_dir = root.join("notes");
    std::fs::create_dir_all(&notes_dir).unwrap();

    let p1 = notes_dir.join("del1.md");
    std::fs::write(
        &p1,
        "---\nid: del-1\ntitle: Delete Me One\ntype: note\n---\nBody\n",
    )
    .unwrap();

    let p2 = notes_dir.join("del2.md");
    std::fs::write(
        &p2,
        "---\nid: del-2\ntitle: Delete Me Two\ntype: note\n---\nBody\n",
    )
    .unwrap();

    let server = make_server(root);

    // Call delete with a batch including a nonexistent ID in the middle
    let res = server
        .handle_delete_document(&json!({
            "ids": ["del-1", "nonexistent-doc-id", "del-2"]
        }))
        .expect("batch delete should succeed and not crash on missing id");

    let out = json_of(&res);
    assert_eq!(out["deleted_count"], 2);
    assert_eq!(out["failed_count"], 1);

    let results = out["results"].as_array().expect("results array");
    assert_eq!(results.len(), 3);

    // First item: del-1 succeeded
    assert_eq!(results[0]["id"], "del-1");
    assert_eq!(results[0]["deleted"], true);
    assert!(!p1.exists(), "del1.md must be deleted from disk");

    // Second item: nonexistent failed without aborting del-2
    assert_eq!(results[1]["id"], "nonexistent-doc-id");
    assert_eq!(results[1]["deleted"], false);
    assert!(results[1]["error"].as_str().unwrap().contains("not found"));

    // Third item: del-2 succeeded
    assert_eq!(results[2]["id"], "del-2");
    assert_eq!(results[2]["deleted"], true);
    assert!(!p2.exists(), "del2.md must be deleted from disk");

    // Graph must have removed both del-1 and del-2
    let graph = server.graph.read();
    assert!(graph.resolve("del-1").is_none());
    assert!(graph.resolve("del-2").is_none());
}

#[test]
fn test_convert_document_rename_note_title_and_slug_remains_reachable_by_old_id() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let notes_dir = root.join("notes");
    std::fs::create_dir_all(&notes_dir).unwrap();

    let old_path = notes_dir.join("note_123_original_title.md");
    std::fs::write(
        &old_path,
        "---\nid: note-123\ntitle: Original Note Title\ntype: note\n---\nValuable thoughts.\n",
    )
    .unwrap();

    let server = make_server(root);

    // Rename note title and slug using convert_document
    let res = server
        .handle_convert_document(&json!({
            "id": "note-123",
            "title": "Renamed Note Title",
            "slug": "renamed_slug"
        }))
        .expect("handle_convert_document rename should succeed");

    let out = json_of(&res);
    assert_eq!(out["ok"], true);
    assert_eq!(out["id"], "note-123");
    assert_eq!(out["title"], "Renamed Note Title");
    assert_eq!(out["type"], "note");
    assert_eq!(out["moved"], true);

    let expected_new_rel = "notes/note-123_renamed_slug.md";
    assert_eq!(out["path"], expected_new_rel);

    // Check disk: old file is gone, new file exists with updated title and preserved id
    let new_path = root.join(expected_new_rel);
    assert!(!old_path.exists(), "Old path must no longer exist");
    assert!(new_path.exists(), "New path must exist");

    let new_content = std::fs::read_to_string(&new_path).unwrap();
    assert!(
        new_content.contains("title: Renamed Note Title")
            || new_content.contains("title: \"Renamed Note Title\"")
    );
    assert!(new_content.contains("id: note-123"));
    assert!(new_content.contains("Valuable thoughts."));

    // Check that note stays reachable by its old id
    let get_res = server
        .handle_get_document(&json!({
            "id": "note-123"
        }))
        .expect("Note must remain reachable by its old id 'note-123'");

    let get_out = json_of(&get_res);
    assert_eq!(get_out["id"], "note-123");
    assert_eq!(get_out["title"], "Renamed Note Title");
}

fn seed_template_filter_corpus(root: &Path) -> PkbSearchServer {
    std::fs::create_dir_all(root.join("works")).unwrap();
    std::fs::create_dir_all(root.join("workflows")).unwrap();
    std::fs::create_dir_all(root.join("templates")).unwrap();

    let shared_body = "workflow checklist template fixture";
    std::fs::write(
        root.join("works/spec-alpha.md"),
        format!(
            "---\nid: spec-alpha\ntitle: Alpha Spec\ntype: work\ngenre: spec\nproject: proj-alpha\n---\n{shared_body}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("works/review-beta.md"),
        format!(
            "---\nid: review-beta\ntitle: Beta Review\ntype: work\ngenre: review\nproject: proj-beta\n---\n{shared_body}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("works/work-plain.md"),
        format!(
            "---\nid: work-plain\ntitle: Plain Work\ntype: work\nproject: proj-alpha\n---\n{shared_body}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("workflows/tmpl-work-alpha.md"),
        format!(
            "---\nid: tmpl-work-alpha\ntitle: Alpha Work Template\ntype: work\ngenre: template\nproject: proj-alpha\n---\n{shared_body}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("workflows/wf-canonical-gamma.md"),
        format!(
            "---\nid: wf-canonical-gamma\ntitle: Gamma Canonical Workflow\ntype: workflow\nproject: proj-alpha\n---\n{shared_body}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("templates/tmpl-legacy-beta.md"),
        format!(
            "---\nid: tmpl-legacy-beta\ntitle: Beta Legacy Template\ntype: template\nproject: proj-beta\n---\n{shared_body}\n"
        ),
    )
    .unwrap();

    make_server(root)
}

fn id_set(items: &[serde_json::Value]) -> std::collections::BTreeSet<String> {
    items
        .iter()
        .filter_map(|v| v.get("id").and_then(|id| id.as_str()).map(String::from))
        .collect()
}

#[test]
fn test_list_documents_template_workflow_genre_and_project_filters() {
    let tmp = tempfile::tempdir().unwrap();
    let server = seed_template_filter_corpus(tmp.path());

    let expected_templates: std::collections::BTreeSet<String> =
        ["tmpl-legacy-beta", "tmpl-work-alpha", "wf-canonical-gamma"]
            .into_iter()
            .map(String::from)
            .collect();
    let expected_all_work: std::collections::BTreeSet<String> =
        ["review-beta", "spec-alpha", "work-plain"]
            .into_iter()
            .map(String::from)
            .collect();

    for args in [
        json!({ "type": "template", "format": "json" }),
        json!({ "type": "=template", "format": "json" }),
        json!({ "type": "workflow", "format": "json" }),
        json!({ "type": "=workflow", "format": "json" }),
        json!({ "genre": "template", "format": "json" }),
        json!({ "type": "work", "genre": "template", "format": "json" }),
    ] {
        let res = server.handle_list_documents(&args).unwrap();
        let out = json_of(&res);
        let docs = out["documents"].as_array().unwrap();
        assert_eq!(
            id_set(docs),
            expected_templates,
            "unexpected documents for {args}: {docs:?}"
        );
    }

    // Plain type="work" returns only the three work documents (not workflows).
    let all_work = json_of(
        &server
            .handle_list_documents(&json!({ "type": "work", "format": "json" }))
            .unwrap(),
    );
    assert_eq!(
        id_set(all_work["documents"].as_array().unwrap()),
        expected_all_work
    );

    // Conflicting type="template"/"workflow" + genre="spec" returns zero results.
    for args in [
        json!({ "type": "template", "genre": "spec", "format": "json" }),
        json!({ "type": "workflow", "genre": "spec", "format": "json" }),
    ] {
        let conflict = json_of(&server.handle_list_documents(&args).unwrap());
        assert_eq!(conflict["total"], 0, "expected zero results for {args}");
    }

    // Project filter narrows by literal slug (case-insensitive).
    let alpha_only = json_of(
        &server
            .handle_list_documents(&json!({
                "type": "template",
                "project": "proj-alpha",
                "fields": ["id", "title", "project", "type"]
            }))
            .unwrap(),
    );
    let alpha_docs = alpha_only["documents"].as_array().unwrap();
    assert_eq!(
        id_set(alpha_docs),
        ["tmpl-work-alpha", "wf-canonical-gamma"]
            .into_iter()
            .map(String::from)
            .collect(),
        "expected both alpha workflows: {alpha_docs:?}"
    );
    for doc in alpha_docs {
        assert_eq!(doc["project"], "proj-alpha");
        assert_eq!(doc["type"], "workflow");
        let keys: std::collections::BTreeSet<&str> = doc
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            ["id", "project", "title", "type"].into_iter().collect()
        );
    }

    let beta_only = json_of(
        &server
            .handle_list_documents(&json!({
                "type": "workflow",
                "project": "Proj-Beta",
                "fields": ["id", "title", "project", "type"]
            }))
            .unwrap(),
    );
    let beta_docs = beta_only["documents"].as_array().unwrap();
    assert_eq!(
        beta_docs.len(),
        1,
        "expected only beta template: {beta_docs:?}"
    );
    assert_eq!(beta_docs[0]["id"], "tmpl-legacy-beta");
    assert_eq!(beta_docs[0]["project"], "proj-beta");
    assert_eq!(beta_docs[0]["type"], "workflow");

    // Schemas advertise the new parameters and output field.
    let props_list = crate::mcp_server::schemas::published_tool_property_set("list_documents")
        .expect("list_documents props");
    assert!(props_list.contains("genre"));
    assert!(props_list.contains("project"));
    let list_tool = PkbSearchServer::get_published_tools()
        .into_iter()
        .find(|t| t.name == "list_documents")
        .unwrap();
    let out_schema = serde_json::to_value(list_tool.output_schema.unwrap()).unwrap();
    assert!(
        out_schema
            .pointer("/properties/documents/items/properties/genre")
            .is_some(),
        "list_documents output schema must declare genre: {out_schema}"
    );
}

#[test]
fn test_search_template_workflow_and_genre_filters() {
    let tmp = tempfile::tempdir().unwrap();
    let server = seed_template_filter_corpus(tmp.path());

    let expected_templates: std::collections::BTreeSet<String> =
        ["tmpl-legacy-beta", "tmpl-work-alpha", "wf-canonical-gamma"]
            .into_iter()
            .map(String::from)
            .collect();
    let expected_all_work: std::collections::BTreeSet<String> =
        ["review-beta", "spec-alpha", "work-plain"]
            .into_iter()
            .map(String::from)
            .collect();

    for args in [
        json!({ "query": "workflow checklist template fixture", "type": "template", "format": "json" }),
        json!({ "query": "workflow checklist template fixture", "type": "=template", "format": "json" }),
        json!({ "query": "workflow checklist template fixture", "type": "workflow", "format": "json" }),
        json!({ "query": "workflow checklist template fixture", "type": "=workflow", "format": "json" }),
        json!({ "query": "workflow checklist template fixture", "genre": "template", "format": "json" }),
        json!({ "query": "workflow checklist template fixture", "type": "work", "genre": "template", "format": "json" }),
    ] {
        let res = server.handle_pkb_search(&args).unwrap();
        let out = json_of(&res);
        let results = out["results"].as_array().unwrap();
        assert_eq!(
            id_set(results),
            expected_templates,
            "unexpected search results for {args}: {results:?}"
        );
    }

    let all_work = json_of(
        &server
            .handle_pkb_search(&json!({
                "query": "workflow checklist template fixture",
                "type": "work",
                "format": "json"
            }))
            .unwrap(),
    );
    assert_eq!(
        id_set(all_work["results"].as_array().unwrap()),
        expected_all_work
    );

    for args in [
        json!({
            "query": "workflow checklist template fixture",
            "type": "template",
            "genre": "spec",
            "format": "json"
        }),
        json!({
            "query": "workflow checklist template fixture",
            "type": "workflow",
            "genre": "spec",
            "format": "json"
        }),
    ] {
        let conflict = json_of(&server.handle_pkb_search(&args).unwrap());
        assert_eq!(conflict["total"], 0, "expected zero results for {args}");
    }

    let props_search =
        crate::mcp_server::schemas::published_tool_property_set("search").expect("search props");
    assert!(props_search.contains("genre"));
}

#[test]
fn test_search_workflow_finds_pre_upgrade_indexed_workflows_and_reconciles_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let server = seed_template_filter_corpus(root);

    // Simulate an index built before `workflow` became its own canonical node type:
    // both `tmpl-work-alpha` (`type: work, genre: template`) and `tmpl-legacy-beta`
    // (`type: template`) are stored in VectorStore as `doc_type: Some("work")` with
    // matching `file_hash` and `FileStamp`s.
    {
        let mut store = server.store.write();
        let mut stamps = std::collections::HashMap::new();
        for id in ["tmpl-work-alpha", "tmpl-legacy-beta"] {
            let entry = store.get_entry(id).unwrap().clone();
            let rel_path = entry.path.clone();
            let abs_path = root.join(&rel_path);
            let meta = std::fs::metadata(&abs_path).unwrap();
            stamps.insert(
                rel_path,
                crate::vectordb::FileStamp::from_metadata(&meta).unwrap(),
            );
            let patch = crate::vectordb::MetadataPatch {
                id: entry.id,
                title: entry.title,
                doc_type: Some("work".to_string()),
                status: entry.status,
                tags: entry.tags,
                date: entry.date,
                consolidated: entry.consolidated,
                consolidated_at: entry.consolidated_at,
                modified: entry.modified,
                confidence: entry.confidence,
                file_hash: entry.file_hash.unwrap_or_default(),
            };
            store.apply_prepared(crate::vectordb::PreparedUpsert::MetadataOnly(patch));
            assert_eq!(
                store.get_entry(id).unwrap().doc_type.as_deref(),
                Some("work"),
                "pre-upgrade fixture must store doc_type=work for {id}"
            );
        }
        store.set_stamps(stamps);
    }

    let expected_workflows: std::collections::BTreeSet<String> =
        ["tmpl-legacy-beta", "tmpl-work-alpha", "wf-canonical-gamma"]
            .into_iter()
            .map(String::from)
            .collect();
    let expected_work: std::collections::BTreeSet<String> =
        ["review-beta", "spec-alpha", "work-plain"]
            .into_iter()
            .map(String::from)
            .collect();

    // Without editing any file and before reconciling, search finds all three workflows
    // and reports their fresh graph type as `workflow`.
    for args in [
        json!({ "query": "workflow checklist template fixture", "type": "workflow", "format": "json" }),
        json!({ "query": "workflow checklist template fixture", "type": "template", "format": "json" }),
    ] {
        let out = json_of(&server.handle_pkb_search(&args).unwrap());
        let results = out["results"].as_array().unwrap();
        assert_eq!(
            id_set(results),
            expected_workflows,
            "pre-upgrade index search must find all workflows for {args}: {results:?}"
        );
        for hit in results {
            assert_eq!(
                hit["type"], "workflow",
                "search result must report fresh graph type for {hit:?}"
            );
        }
    }

    // Exact-ID lookup with type=workflow also succeeds against stale doc_type=work.
    let exact = json_of(
        &server
            .handle_pkb_search(&json!({
                "query": "tmpl-legacy-beta",
                "type": "workflow",
                "format": "json"
            }))
            .unwrap(),
    );
    let exact_results = exact["results"].as_array().unwrap();
    assert_eq!(
        id_set(exact_results),
        ["tmpl-legacy-beta"].into_iter().map(String::from).collect()
    );
    assert_eq!(exact_results[0]["type"], "workflow");

    // type=work excludes the stale-indexed workflows.
    let work_only = json_of(
        &server
            .handle_pkb_search(&json!({
                "query": "workflow checklist template fixture",
                "type": "work",
                "format": "json"
            }))
            .unwrap(),
    );
    assert_eq!(
        id_set(work_only["results"].as_array().unwrap()),
        expected_work
    );

    // Reconciliation refreshes the stored metadata without editing files or dropping docs.
    let (queued, evicted) = server.reconcile_vector_store();
    assert_eq!(
        evicted, 0,
        "reconcile must not evict valid workflow entries"
    );
    assert!(
        queued >= 2,
        "reconcile must queue stale-typed workflows for metadata refresh, got {queued}"
    );
    {
        let store = server.store.read();
        for id in ["tmpl-work-alpha", "tmpl-legacy-beta"] {
            assert_eq!(
                store.get_entry(id).unwrap().doc_type.as_deref(),
                Some("workflow"),
                "reconcile must refresh doc_type to workflow for {id}"
            );
        }
    }

    // Second reconcile is a clean no-op.
    assert_eq!(server.reconcile_vector_store(), (0, 0));
}

#[test]
fn test_list_documents_empty_results_return_valid_json_in_json_formats() {
    let tmp = tempfile::tempdir().unwrap();
    let server = seed_template_filter_corpus(tmp.path());

    let json_cases = [
        (
            "explicit format=json",
            json!({ "project": "no-such-project", "format": "json" }),
            0usize,
            false,
        ),
        (
            "non-zero offset",
            json!({ "tag": "no-such-tag", "offset": 10, "format": "json" }),
            10usize,
            false,
        ),
        (
            "implicit json via fields",
            json!({ "tag": "no-such-tag", "fields": ["id", "title"] }),
            0usize,
            false,
        ),
        (
            "implicit json via budget_ms",
            json!({ "tag": "no-such-tag", "budget_ms": 500 }),
            0usize,
            true,
        ),
    ];

    for (label, args, expected_offset, expect_timed_out) in json_cases {
        let res = server
            .handle_list_documents(&args)
            .unwrap_or_else(|e| panic!("{label}: list_documents failed: {e:?}"));
        let text = res.content[0].as_text().unwrap().text.as_str();
        let parsed: serde_json::Value = serde_json::from_str(text).unwrap_or_else(|e| {
            panic!("{label}: expected valid JSON in content[0].text ({e}), got: {text}")
        });
        assert_eq!(parsed["total"], 0, "{label}");
        assert_eq!(parsed["showing"], 0, "{label}");
        assert_eq!(parsed["offset"], expected_offset, "{label}");
        assert_eq!(parsed["has_more"], false, "{label}");
        assert_eq!(parsed["next_offset"], serde_json::Value::Null, "{label}");
        assert_eq!(parsed["documents"], json!([]), "{label}");
        if expect_timed_out {
            assert_eq!(parsed["timed_out"], json!([]), "{label}");
        } else {
            assert!(parsed.get("timed_out").is_none(), "{label}");
        }
        assert_eq!(
            Some(&parsed),
            res.structured_content.as_ref(),
            "{label}: content[0].text JSON must match structured_content"
        );
    }

    for args in [
        json!({ "project": "no-such-project" }),
        json!({ "project": "no-such-project", "format": "markdown" }),
    ] {
        let res = server.handle_list_documents(&args).unwrap();
        let text = res.content[0].as_text().unwrap().text.as_str();
        assert_eq!(text, "No documents found matching filters.", "args={args}");
        let sc = res
            .structured_content
            .as_ref()
            .expect("structured_content present");
        assert_eq!(sc["total"], 0, "args={args}");
        assert_eq!(sc["documents"], json!([]), "args={args}");
    }
}
