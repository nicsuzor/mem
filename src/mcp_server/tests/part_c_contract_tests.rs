use super::*;
use crate::mcp_server::tests::otel_spans_tests::{InMemorySpanExporter, OTEL_TEST_MUTEX};
use opentelemetry_sdk::trace::SdkTracerProvider;
use rmcp::model::{GetPromptRequestParams, ServerConfig};
use rmcp::ServerHandler;
use std::collections::BTreeSet;

fn make_part_c_server(root: &Path) -> PkbSearchServer {
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    write_test_polecat_yaml(root);

    std::fs::write(
        root.join("tasks/proj-test.md"),
        "---\nid: proj-test\ntitle: Project Test\ntype: project\nstatus: active\npriority: 1\n---\n\nProject test.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/task-alpha.md"),
        "---\nid: task-alpha\ntitle: Alpha Task\ntype: task\nstatus: ready\nproject: proj-test\nparent: proj-test\npriority: 1\ntags: [alpha]\n---\n\nAlpha task body for search and tree tests.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/task-beta.md"),
        "---\nid: task-beta\ntitle: Beta Child Task\ntype: task\nstatus: ready\nproject: proj-root\nparent: task-alpha\npriority: 2\ndepends_on: [task-alpha]\n---\n\nBeta child task body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/note-alpha.md"),
        "---\nid: note-alpha\ntitle: Alpha Knowledge Note\ntype: note\ntags: [alpha]\n---\n\nAlpha knowledge body with [[task-alpha]] link.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/note-delete.md"),
        "---\nid: note-delete\ntitle: Disposable Note\ntype: note\n---\n\nDisposable note body.\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("logs")).unwrap();
    std::fs::write(
        root.join("logs/log-alpha.md"),
        "---\nid: log-alpha\ntitle: Alpha Log\ntype: log\n---\n\nInitial log entry.\n",
    )
    .unwrap();

    let docs: Vec<PkbDocument> = crate::pkb::scan_directory(root)
        .into_iter()
        .filter_map(|p| crate::pkb::parse_file_relative(&p, root))
        .collect();
    let graph = GraphStore::build(&docs, root);
    let mut store = VectorStore::new(3);
    for doc in &docs {
        store.insert_precomputed(doc, vec![doc.body.clone()], vec![vec![0.1, 0.2, 0.3]]);
    }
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
fn test_item6_all_22_published_input_schemas_have_additional_properties_false() {
    let tools = PkbSearchServer::get_published_tools();
    assert_eq!(tools.len(), 23, "expected 23 published tools");

    for tool in &tools {
        let schema = serde_json::to_value(tool.input_schema.as_ref()).unwrap();
        assert_eq!(
            schema.get("additionalProperties"),
            Some(&json!(false)),
            "tool '{}' inputSchema must set additionalProperties: false",
            tool.name
        );
        jsonschema::meta::validate(&schema).unwrap_or_else(|e| {
            panic!(
                "tool '{}' inputSchema must be valid JSON Schema: {e}",
                tool.name
            )
        });
    }
}

#[tokio::test]
async fn test_item6_centralized_stripping_and_legacy_session_deprecation() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    // 1. create_task accepts _session, _meta, _client, _baggage_session_id via centralized stripping
    let create_res = server
        .execute_tool_call(
            "create_task",
            &json!({
                "title": "Stripped Envelope Task",
                "slug": "stripped-envelope-task",
                "parent": "proj-test",
                "project": "proj-test",
                "_session": { "session_id": "sess-via-obj" },
                "_meta": { "traceparent": "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01" },
                "_client": "overwhelm-dashboard",
                "_baggage_session_id": "spoofed-baggage"
            }),
            None,
            None,
        )
        .await
        .expect("create_task with stripped envelope keys should succeed");
    assert_ne!(
        create_res.is_error,
        Some(true),
        "create_task must not error on envelope keys: {:?}",
        create_res.content
    );
    let created_sc = create_res
        .structured_content
        .expect("create_task structured_content");
    let created_id = created_sc["id"].as_str().unwrap().to_string();

    // 2. claim_task with _session writes extracted session_id without deprecation flag
    let claim_obj_res = server
        .execute_tool_call(
            "claim_task",
            &json!({
                "id": created_id,
                "_session": { "session_id": "sess-obj-claim" }
            }),
            None,
            None,
        )
        .await
        .expect("claim_task with _session should succeed");
    assert_ne!(claim_obj_res.is_error, Some(true));
    {
        let graph = server.graph.read();
        let node = graph.get_node(&created_id).expect("claimed node");
        let parsed = crate::pkb::parse_file_relative(
            Path::new(node.canonical_abs_path.as_deref().unwrap()),
            tmp.path(),
        )
        .unwrap();
        assert_eq!(
            parsed
                .frontmatter
                .as_ref()
                .and_then(|fm| fm.get("session_id"))
                .and_then(|v| v.as_str()),
            None,
            "claim_task must not stamp session_id into frontmatter"
        );
    }

    // Check span for step 2 had no legacy session_id deprecation attribute
    {
        let spans = exporter.spans.lock().unwrap();
        let claim_span = spans
            .iter()
            .rev()
            .find(|s| {
                s.attributes.iter().any(|kv| {
                    kv.key.as_str() == "mcp.tool.name" && kv.value.as_str() == "claim_task"
                })
            })
            .expect("claim_task span recorded");
        assert!(
            !claim_span
                .attributes
                .iter()
                .any(|kv| kv.key.as_str() == "mcp.deprecated.session_id"
                    && kv.value == opentelemetry::Value::Bool(true)),
            "_session must NOT trigger legacy session_id deprecation"
        );
    }

    // 3. claim_task with legacy top-level session_id records deprecation span attribute AND passes session_id
    let claim_legacy_res = server
        .execute_tool_call(
            "claim_task",
            &json!({
                "id": "task-alpha",
                "session_id": "legacy-sess-99"
            }),
            None,
            None,
        )
        .await
        .expect("claim_task with legacy session_id should succeed");
    assert_ne!(claim_legacy_res.is_error, Some(true));
    {
        let graph = server.graph.read();
        let node = graph.get_node("task-alpha").expect("claimed alpha node");
        let parsed = crate::pkb::parse_file_relative(
            Path::new(node.canonical_abs_path.as_deref().unwrap()),
            tmp.path(),
        )
        .unwrap();
        assert_eq!(
            parsed
                .frontmatter
                .as_ref()
                .and_then(|fm| fm.get("session_id"))
                .and_then(|v| v.as_str()),
            None,
            "claim_task must not stamp session_id into frontmatter"
        );
    }
    {
        let spans = exporter.spans.lock().unwrap();
        let legacy_span = spans
            .iter()
            .rev()
            .find(|s| {
                s.attributes.iter().any(|kv| {
                    kv.key.as_str() == "session.id" && kv.value.as_str() == "legacy-sess-99"
                })
            })
            .expect("legacy session_id span recorded");
        assert!(
            legacy_span.attributes.iter().any(|kv| {
                kv.key.as_str() == "mcp.deprecated.session_id"
                    && kv.value == opentelemetry::Value::Bool(true)
            }),
            "legacy top-level session_id must record mcp.deprecated.session_id = true span attribute"
        );
    }

    // 4. release_task with _session writes extracted session_id cleanly
    let release_res = server
        .execute_tool_call(
            "release_task",
            &json!({
                "id": "task-alpha",
                "status": "review",
                "summary": "Ready for review.",
                "reason": "Review requested.",
                "_session": { "session_id": "sess-release-03" }
            }),
            None,
            None,
        )
        .await
        .expect("release_task with _session should succeed");
    assert_ne!(release_res.is_error, Some(true));
    {
        let graph = server.graph.read();
        let node = graph.get_node("task-alpha").expect("released alpha node");
        let parsed = crate::pkb::parse_file_relative(
            Path::new(node.canonical_abs_path.as_deref().unwrap()),
            tmp.path(),
        )
        .unwrap();
        assert_eq!(
            parsed
                .frontmatter
                .as_ref()
                .and_then(|fm| fm.get("session_id"))
                .and_then(|v| v.as_str()),
            None,
            "release_task must not stamp session_id"
        );
    }
}

#[tokio::test]
async fn test_item6_unknown_parameter_rejection_across_all_20_published_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    // list_tasks(parent=...) is now supported and must succeed
    let list_parent_ok = server
        .dispatch_tool_sync("list_tasks", &json!({"parent": "proj-test"}))
        .expect("list_tasks(parent=...) must succeed");
    assert_ne!(list_parent_ok.is_error, Some(true));

    // Unknown parameter on list_tasks must reject with INVALID_PARAMS
    let list_err = server
        .dispatch_tool_sync("list_tasks", &json!({"bogus_filter": "proj-test"}))
        .expect_err("list_tasks(bogus_filter=...) must reject unknown parameter");
    assert_eq!(list_err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        list_err.message.contains("bogus_filter"),
        "error message must name unknown param 'bogus_filter': {}",
        list_err.message
    );

    let list_exec = server
        .execute_tool_call("list_tasks", &json!({"bogus_filter": "proj-test"}), None, None)
        .await
        .expect("execute_tool_call converts INVALID_PARAMS to error CallToolResult");
    assert_eq!(list_exec.is_error, Some(true));

    // All 20 published tools reject unknown parameter
    for tool in PkbSearchServer::get_published_tools() {
        let name = tool.name.as_ref();
        let err = server
            .dispatch_tool_sync(name, &json!({"__unknown_param_xyz__": 123}))
            .expect_err(&format!("tool '{name}' must reject unknown parameter"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "tool '{name}' must reject unknown parameter with INVALID_PARAMS"
        );
        assert!(
            err.message.contains("__unknown_param_xyz__"),
            "tool '{name}' error message must name '__unknown_param_xyz__': {}",
            err.message
        );
    }
}

#[tokio::test]
async fn test_item6_structured_mcp_error_data_preserved_in_call_tool_result() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    let res = server
        .execute_tool_call(
            "create",
            &json!({
                "title": "Machine Path Note",
                "slug": "machine-path-note",
                "type": "note",
                "body": "See ~/brain/knowledge/secret.md for details."
            }),
            None,
            None,
        )
        .await
        .expect("execute_tool_call should return error CallToolResult");

    assert_eq!(res.is_error, Some(true));
    let sc = res
        .structured_content
        .expect("CallToolResult must preserve structured McpError.data in structured_content");
    assert_eq!(
        sc.get("error_type").and_then(|v| v.as_str()),
        Some("machine_specific_path")
    );
    assert!(
        sc.get("paths")
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty()),
        "structured_content must preserve paths array from McpError.data: {sc}"
    );
}

#[test]
fn test_item7_compact_json_and_structured_outputs_for_status_resolve_decompose_and_list_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    // 1. status: compact single-line JSON and structured_content
    let status_res = server.dispatch_tool_sync("status", &json!({})).unwrap();
    let status_text = status_res.content[0].as_text().unwrap().text.as_str();
    assert!(
        !status_text.contains('\n'),
        "status text must be compact JSON (no pretty-print newlines): {status_text}"
    );
    assert!(
        status_res.structured_content.is_some(),
        "status must emit structured_content"
    );

    // 2. resolve: compact single-line JSON and structured_content
    let resolve_res = server
        .dispatch_tool_sync("resolve", &json!({"ids": ["task-alpha"]}))
        .unwrap();
    let resolve_text = resolve_res.content[0].as_text().unwrap().text.as_str();
    assert!(
        !resolve_text.contains('\n'),
        "resolve text must be compact JSON (no pretty-print newlines): {resolve_text}"
    );
    assert!(resolve_res.structured_content.is_some());

    // 3. decompose_task: structured {parent_id, subtasks, created_ids, message}
    let dec_res = server
        .dispatch_tool_sync(
            "decompose_task",
            &json!({
                "parent_id": "task-alpha",
                "subtasks": [
                    { "title": "Subtask One" },
                    { "title": "Subtask Two" }
                ]
            }),
        )
        .unwrap();
    let dec_sc = dec_res
        .structured_content
        .expect("decompose_task must emit structured_content");
    assert_eq!(dec_sc["parent_id"], "task-alpha");
    assert!(dec_sc["subtasks"].is_array());
    assert_eq!(dec_sc["created_ids"].as_array().map(|a| a.len()), Some(2));
    assert!(dec_sc["message"].is_string());

    // 4. list_tasks tree mode (ascii tree and nested_json): {total, showing, offset, tasks, tree}
    let tree_res = server
        .dispatch_tool_sync("list_tasks", &json!({"format": "tree"}))
        .unwrap();
    let tree_sc = tree_res
        .structured_content
        .expect("list_tasks format=tree must emit structured_content");
    for key in ["total", "showing", "offset", "tasks", "tree"] {
        assert!(
            tree_sc.get(key).is_some(),
            "list_tasks tree structured_content missing '{key}': {tree_sc}"
        );
    }
    assert!(
        tree_sc["tree"].is_string(),
        "tree mode must include tree string"
    );

    let nested_res = server
        .dispatch_tool_sync("list_tasks", &json!({"format": "nested_json"}))
        .unwrap();
    let nested_sc = nested_res
        .structured_content
        .expect("list_tasks format=nested_json must emit structured_content");
    for key in ["total", "showing", "offset", "tasks", "tree"] {
        assert!(
            nested_sc.get(key).is_some(),
            "list_tasks nested_json structured_content missing '{key}': {nested_sc}"
        );
    }
}

#[test]
fn test_item7_typed_schemas_and_draft_2020_12_contract_all_22_tools() {
    let tools = PkbSearchServer::get_published_tools();
    assert_eq!(tools.len(), 23);

    // Check typed inner input/output schemas
    let tool_map: std::collections::HashMap<String, Tool> = tools
        .iter()
        .cloned()
        .map(|t| (t.name.to_string(), t))
        .collect();

    for tname in ["create_task", "update_task"] {
        let in_schema = serde_json::to_value(tool_map[tname].input_schema.as_ref()).unwrap();
        for link_prop in ["links", "_add_links"] {
            if let Some(prop) = in_schema.pointer(&format!("/properties/{link_prop}")) {
                let item_props = prop.pointer("/items/properties");
                assert!(
                    item_props.and_then(|v| v.get("to")).is_some()
                        && item_props.and_then(|v| v.get("label")).is_some(),
                    "{tname}.{link_prop}.items must declare typed link properties (to, label), got: {prop}"
                );
            }
        }
    }

    let search_out =
        serde_json::to_value(tool_map["search"].output_schema.as_ref().unwrap()).unwrap();
    for key in [
        "query",
        "ranking",
        "reranker_loaded",
        "reranker_reason",
        "reranker_degraded",
        "results",
    ] {
        assert!(
            search_out.pointer(&format!("/properties/{key}")).is_some(),
            "search outputSchema missing '{key}'"
        );
    }
    let search_results_items = search_out.pointer("/properties/results/items").unwrap();
    assert_ne!(
        search_results_items,
        &json!({"type": "object"}),
        "search outputSchema results.items must be typed, not bare object"
    );

    let list_docs_out =
        serde_json::to_value(tool_map["list_documents"].output_schema.as_ref().unwrap()).unwrap();
    assert!(
        list_docs_out
            .pointer("/properties/documents/items/properties/id")
            .is_some(),
        "list_documents.documents.items must be typed"
    );

    let list_tasks_out =
        serde_json::to_value(tool_map["list_tasks"].output_schema.as_ref().unwrap()).unwrap();
    assert!(
        list_tasks_out
            .pointer("/properties/tasks/items/properties/id")
            .is_some(),
        "list_tasks.tasks.items must be typed"
    );

    let get_doc_out =
        serde_json::to_value(tool_map["get_document"].output_schema.as_ref().unwrap()).unwrap();
    assert!(
        get_doc_out.pointer("/properties/salience/type").is_some(),
        "get_document.salience must declare schema type"
    );

    // Execute ALL 23 published tools (including search ids_only + list_tasks tree) and validate structuredContent against Draft 2020-12
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    let cases: Vec<(&str, serde_json::Value)> = vec![
        ("search", json!({"query": "Alpha", "limit": 5})),
        (
            "search",
            json!({"query": "Alpha", "ids_only": true, "format": "json"}),
        ),
        ("resolve", json!({"ids": ["task-alpha"]})),
        ("locate", json!({"query": "Alpha"})),
        ("get_task", json!({"id": "task-alpha"})),
        ("get_task_status", json!({"id": "task-alpha"})),
        ("get_document", json!({"id": "note-alpha"})),
        ("list_tasks", json!({"limit": 10})),
        ("list_tasks", json!({"format": "tree"})),
        ("list_documents", json!({"limit": 10})),
        (
            "create_task",
            json!({"title": "Contract Task", "slug": "contract-task", "parent": "proj-test", "project": "proj-test"}),
        ),
        (
            "create",
            json!({"title": "Contract Knowledge", "slug": "contract-know", "type": "knowledge", "body": "Contract body"}),
        ),
        (
            "update_task",
            json!({"id": "task-alpha", "tags": ["alpha", "updated"]}),
        ),
        (
            "update_body",
            json!({"id": "note-alpha", "new_body": "Updated note body."}),
        ),
        (
            "edit_body",
            json!({"id": "note-alpha", "diff": "--- a\n+++ b\n@@ -1 +1 @@\n-Updated note body.\n+Edited note body.\n"}),
        ),
        (
            "upsert_section",
            json!({"id": "note-alpha", "heading": "Details", "content": "Section content."}),
        ),
        (
            "append",
            json!({"id": "log-alpha", "content": "Appended log line."}),
        ),
        (
            "convert_document",
            json!({"id": "note-alpha", "type": "work"}),
        ),
        (
            "claim_task",
            json!({"id": "task-alpha", "_session": {"session_id": "contract-sess"}}),
        ),
        (
            "release_task",
            json!({"id": "task-alpha", "status": "review", "summary": "Contract review release", "reason": "Review requested", "_session": {"session_id": "contract-sess"}}),
        ),
        (
            "decompose_task",
            json!({"parent_id": "task-alpha", "subtasks": [{"title": "Contract Sub"}]}),
        ),
        ("status", json!({})),
        (
            "feed",
            json!({"post_comment": "Contract feed note", "project": "proj-test", "limit": 10}),
        ),
        (
            "hydrate",
            json!({"prompt": "Alpha task context", "max_items": 3}),
        ),
        ("delete", json!({"id": "note-delete"})),
    ];

    let mut covered: BTreeSet<String> = BTreeSet::new();
    for (tool_name, args) in &cases {
        covered.insert((*tool_name).to_string());
        let out_schema_obj = tool_map[*tool_name]
            .output_schema
            .as_ref()
            .unwrap_or_else(|| panic!("tool '{tool_name}' missing output_schema"));
        let out_schema = serde_json::to_value(out_schema_obj.as_ref()).unwrap();
        let validator = jsonschema::draft202012::new(&out_schema).unwrap_or_else(|e| {
            panic!("tool '{tool_name}' outputSchema failed Draft 2020-12 compilation: {e}")
        });

        let res = server
            .dispatch_tool_sync(tool_name, args)
            .unwrap_or_else(|e| panic!("tool '{tool_name}' failed for {args}: {e:?}"));
        let sc = res.structured_content.unwrap_or_else(|| {
            panic!("tool '{tool_name}' must return structured_content for {args}")
        });
        if let Err(err) = validator.validate(&sc) {
            panic!(
                "tool '{tool_name}' structured_content failed Draft 2020-12 outputSchema for args {args}:\nError: {err}\nstructured_content: {sc}\noutputSchema: {out_schema}"
            );
        }
    }
    assert_eq!(
        covered.len(),
        23,
        "all 23 published tools must be exercised"
    );
}

#[test]
fn test_item8_annotations_titles_and_completion_evidence_deduplication() {
    let tools = PkbSearchServer::get_published_tools();
    let by_name: std::collections::HashMap<String, Tool> =
        tools.into_iter().map(|t| (t.name.to_string(), t)).collect();

    let claim = &by_name["claim_task"];
    assert_eq!(claim.title.as_deref(), Some("Claim Task"));
    assert_eq!(
        claim.annotations.as_ref().and_then(|a| a.idempotent_hint),
        Some(false),
        "claim_task idempotentHint must be false"
    );

    let release = &by_name["release_task"];
    assert_eq!(
        release.annotations.as_ref().and_then(|a| a.idempotent_hint),
        Some(false),
        "release_task idempotentHint must be false"
    );

    let update_task = &by_name["update_task"];
    assert_eq!(
        update_task
            .annotations
            .as_ref()
            .and_then(|a| a.idempotent_hint),
        Some(false),
        "update_task idempotentHint must be false"
    );

    let update_body = &by_name["update_body"];
    assert_eq!(
        update_body
            .annotations
            .as_ref()
            .and_then(|a| a.destructive_hint),
        Some(true),
        "update_body destructiveHint must be true"
    );

    // update_task(done) leaves the body alone; evidence goes to the feed only.
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());
    let path = |server: &PkbSearchServer| {
        let graph = server.graph.read();
        graph
            .get_node("task-beta")
            .unwrap()
            .canonical_abs_path
            .clone()
            .unwrap()
    };
    let before = std::fs::read_to_string(path(&server)).unwrap();
    let before_body = crate::document_crud::extract_body_content(&before).to_string();
    server
        .dispatch_tool_sync(
            "update_task",
            &json!({"id": "task-beta", "status": "done", "completion_evidence": "Verified 42 tests pass cleanly."}),
        )
        .unwrap();
    let after = std::fs::read_to_string(path(&server)).unwrap();
    assert_eq!(
        crate::document_crud::extract_body_content(&after),
        before_body,
        "done must not append to the task body:\n{after}"
    );
}

#[test]
fn test_release_and_retired_fields_leave_task_clean() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());
    let file = |server: &PkbSearchServer| {
        let graph = server.graph.read();
        let p = graph
            .get_node("task-beta")
            .unwrap()
            .canonical_abs_path
            .clone()
            .unwrap();
        std::fs::read_to_string(p).unwrap()
    };
    let before = file(&server);
    let before_body = crate::document_crud::extract_body_content(&before).to_string();

    // A retired field is rejected, naming the field and the guide.
    for field in [
        "pr_url",
        "branch",
        "origin_agent",
        "blocker",
        "soft_depends_on",
        "anything",
    ] {
        let err = server
            .dispatch_tool_sync(
                "update_task",
                &json!({"id": "task-beta", "updates": {field: "x"}}),
            )
            .expect_err("retired field must be rejected");
        let msg = format!("{err:?}");
        assert!(
            msg.contains(field) && msg.contains("pkb://guides/task-graph"),
            "{field}: {msg}"
        );
    }

    // severity is target-only (0..=4) and rejected on tasks and other non-targets.
    for bad_sev in [json!(0), json!(2), json!(4)] {
        let err = server
            .dispatch_tool_sync(
                "update_task",
                &json!({"id": "task-beta", "updates": {"severity": bad_sev}}),
            )
            .expect_err("update_task on type: task must reject severity");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    }

    // Non-target create_task rejects origin_agent and severity loudly.
    assert!(server
        .dispatch_tool_sync(
            "create_task",
            &json!({
                "title": "Bad origin task",
                "slug": "bad-origin-task",
                "origin_agent": "planner"
            }),
        )
        .is_err());
    assert!(server
        .dispatch_tool_sync(
            "create_task",
            &json!({
                "title": "Bad sev task",
                "slug": "bad-sev-task",
                "severity": 2
            }),
        )
        .is_err());

    // Non-target create (knowledge) rejects severity loudly.
    let err_non_target = server
        .dispatch_tool_sync(
            "create",
            &json!({
                "title": "Bad sev note",
                "slug": "bad-sev-note",
                "type": "knowledge",
                "severity": 1
            }),
        )
        .expect_err("create on non-target must reject severity");
    assert_eq!(err_non_target.code, ErrorCode::INVALID_PARAMS);

    // type: target accepts severity 0..=4 on create_task and update_task, and rejects out-of-range.
    let created_target = server
        .dispatch_tool_sync(
            "create_task",
            &json!({
                "title": "Contract target",
                "slug": "contract-target",
                "type": "target",
                "severity": 4
            }),
        )
        .expect("severity 0..=4 must be accepted on target create_task");
    let created_sc = created_target
        .structured_content
        .expect("create_task structured_content");
    let target_id = created_sc["id"].as_str().unwrap().to_string();
    assert_eq!(created_sc["frontmatter"]["severity"].as_i64(), Some(4));

    for sev in [0, 1, 2, 3, 4] {
        server
            .dispatch_tool_sync(
                "update_task",
                &json!({"id": &target_id, "updates": {"severity": sev}}),
            )
            .unwrap_or_else(|e| panic!("target update_task must accept severity {sev}: {e:?}"));
    }
    for bad in [json!(-1), json!(5), json!("high")] {
        let err = server
            .dispatch_tool_sync(
                "update_task",
                &json!({"id": &target_id, "updates": {"severity": bad}}),
            )
            .expect_err("target update_task must reject invalid severity");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        let err_create = server
            .dispatch_tool_sync(
                "create_task",
                &json!({
                    "title": "Invalid target sev",
                    "slug": "invalid-target-sev",
                    "type": "target",
                    "severity": bad
                }),
            )
            .expect_err("target create_task must reject invalid severity");
        assert_eq!(err_create.code, ErrorCode::INVALID_PARAMS);
    }
    for bad in [json!(-1), json!(5), json!("high")] {
        let err_create_doc = server
            .dispatch_tool_sync(
                "create",
                &json!({
                    "title": "Invalid target doc sev",
                    "slug": "invalid-target-doc-sev",
                    "type": "target",
                    "severity": bad
                }),
            )
            .expect_err("target create must reject invalid severity");
        assert_eq!(err_create_doc.code, ErrorCode::INVALID_PARAMS);
    }
    let created_target_doc = server
        .dispatch_tool_sync(
            "create",
            &json!({
                "title": "Valid target doc",
                "slug": "valid-target-doc",
                "type": "target",
                "severity": 0
            }),
        )
        .expect("target create must accept severity 0");
    let target_doc_id = created_target_doc
        .structured_content
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let fetched_target_doc = server
        .dispatch_tool_sync("get_task", &json!({ "id": &target_doc_id }))
        .expect("get_task must return created target doc");
    assert_eq!(
        fetched_target_doc.structured_content.unwrap()["frontmatter"]["severity"].as_i64(),
        Some(0)
    );

    // release_task changes status only: no body append, no run metadata.
    server
        .dispatch_tool_sync(
            "release_task",
            &json!({
                "id": "task-beta",
                "status": "review",
                "summary": "Groundwork done.",
                "reason": "needs a decision",
                "pr_url": "https://example.com/pr/1",
                "branch": "feature/x"
            }),
        )
        .unwrap();
    let after = file(&server);
    assert_eq!(
        crate::document_crud::extract_body_content(&after),
        before_body,
        "release must not append to the body:\n{after}"
    );
    for junk in [
        "pr_url",
        "branch:",
        "reason:",
        "session_id",
        "release_summary",
        "blocker",
    ] {
        assert!(!after.contains(junk), "release stamped {junk}:\n{after}");
    }
    assert!(after.contains("status: review"), "{after}");
}

#[test]
fn test_stored_display_fields_are_writable() {
    // `consequence` and `waiting_since` are stored fields the maths never reads
    // (specs/pkb-rules.md); clients such as the dashboard read and write them,
    // so the task tools must accept them.
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());
    let fields = [
        ("consequence", "Grant deadline slips"),
        ("waiting_since", "2026-12-01"),
    ];
    for (field, value) in fields {
        server
            .dispatch_tool_sync(
                "update_task",
                &json!({"id": "task-beta", "updates": {field: value}}),
            )
            .unwrap_or_else(|e| panic!("update_task must accept {field}: {e:?}"));
    }
    let created = server
        .dispatch_tool_sync(
            "create_task",
            &json!({
                "title": "Stored fields task",
                "slug": "stored-fields",
                "parent": "task-alpha",
                "consequence": "Grant deadline slips",
                "waiting_since": "2026-12-01"
            }),
        )
        .expect("create_task must accept consequence and waiting_since");
    let new_id = created.structured_content.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let graph = server.graph.read();
    for id in ["task-beta", new_id.as_str()] {
        let p = graph
            .get_node(id)
            .unwrap()
            .canonical_abs_path
            .clone()
            .unwrap();
        let content = std::fs::read_to_string(p).unwrap();
        for (field, value) in fields {
            assert!(
                content.contains(field) && content.contains(value),
                "{id} missing {field}:\n{content}"
            );
        }
    }
}

#[test]
fn test_served_guides_readable_by_id_and_workflows_not_intercepted() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());
    for id in ["pkb://guides/task-graph", "guides/task-graph"] {
        let res = server
            .dispatch_tool_sync("get_document", &json!({"id": id}))
            .unwrap();
        let v = res.structured_content.unwrap();
        assert_eq!(v["id"], "pkb://guides/task-graph");
        assert!(v["body"].as_str().unwrap().contains("task graph"));
        assert!(v.get("genre").is_none());
    }
    let search_guide = server
        .dispatch_tool_sync("get_document", &json!({"id": "pkb://guides/search"}))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(search_guide["id"], "pkb://guides/search");
    assert!(search_guide["body"]
        .as_str()
        .unwrap()
        .contains("Searching and hydrating PKB records"));
    for wf_id in ["workflows/curation", "pkb://workflows/curation"] {
        let res = server
            .dispatch_tool_sync("resolve", &json!({"ids": [wf_id]}))
            .unwrap();
        let v = res.structured_content.unwrap();
        assert_eq!(v["resolved_ids"], json!([]));
        assert_eq!(v["entries"][0]["state"], "unknown");
        assert!(server
            .dispatch_tool_sync("get_document", &json!({"id": wf_id}))
            .is_err());
    }
}

#[test]
fn test_item9_static_get_info_and_prompts_omit_deprecated_session_id() {
    let tmp = tempfile::tempdir().unwrap();
    let fresh = make_part_c_server(tmp.path());
    let stale = make_part_c_server(tmp.path()).with_stale_count(17);

    let fresh_info: ServerConfig = fresh.get_info();
    let stale_info: ServerConfig = stale.get_info();
    assert_eq!(
        fresh_info.instructions, stale_info.instructions,
        "ServerHandler::get_info() instructions must be 100% byte-static regardless of stale_count"
    );
    let instr = fresh_info.instructions.unwrap_or_default();
    assert!(!instr.contains("WARNING: Index is stale"));
    assert!(!instr.contains("need re-indexing"));

    let prompt_cases: Vec<(&str, serde_json::Map<String, serde_json::Value>)> = vec![
        (
            "find-task",
            serde_json::Map::from_iter([("query".into(), json!("alpha"))]),
        ),
        (
            "explore-topic",
            serde_json::Map::from_iter([("query".into(), json!("alpha"))]),
        ),
        (
            "navigate-graph",
            serde_json::Map::from_iter([("id".into(), json!("task-alpha"))]),
        ),
        (
            "find-by-tag",
            serde_json::Map::from_iter([("tag".into(), json!("alpha"))]),
        ),
        (
            "task-status",
            serde_json::Map::from_iter([("id".into(), json!("task-alpha"))]),
        ),
        ("ready-tasks", serde_json::Map::new()),
        (
            "task-dependencies",
            serde_json::Map::from_iter([("id".into(), json!("task-alpha"))]),
        ),
    ];
    for (prompt_name, args) in prompt_cases {
        let req = GetPromptRequestParams::new(prompt_name).with_arguments(args);
        let prompt = fresh
            .handle_get_prompt(req)
            .unwrap_or_else(|e| panic!("prompt '{prompt_name}' failed: {e:?}"));
        let rendered = serde_json::to_string(&prompt.messages).unwrap();
        assert!(
            !rendered.contains("session_id"),
            "prompt '{prompt_name}' must not emit deprecated session_id examples:\n{rendered}"
        );
    }
}

#[test]
fn test_item9_health_status_surfaces_stale_count_only_in_health_and_status() {
    let tmp = tempfile::tempdir().unwrap();
    let fresh = make_part_c_server(tmp.path());
    let stale = make_part_c_server(tmp.path()).with_stale_count(17);

    let (fresh_code, fresh_body) = fresh.health_status();
    let (stale_code, stale_body) = stale.health_status();

    assert_eq!(fresh_code, axum::http::StatusCode::OK);
    assert_eq!(stale_code, axum::http::StatusCode::OK);
    assert_eq!(stale_body["ready"], json!(true));
    assert_eq!(
        fresh_body.get("stale_count"),
        Some(&json!(0)),
        "/health must surface stale_count=0 when fresh: {fresh_body}"
    );
    assert_eq!(
        stale_body.get("stale_count"),
        Some(&json!(17)),
        "/health must surface configured stale_count=17: {stale_body}"
    );
}

#[test]
fn test_item7_search_and_list_documents_omit_unsupported_body_format() {
    let tools = PkbSearchServer::get_published_tools();
    let tool_map: std::collections::HashMap<&str, &rmcp::model::Tool> =
        tools.iter().map(|t| (t.name.as_ref(), t)).collect();

    for name in ["search", "list_documents"] {
        let schema = serde_json::to_value(tool_map[name].input_schema.as_ref()).unwrap();
        let format_enum = schema["properties"]["format"]["enum"]
            .as_array()
            .unwrap_or_else(|| panic!("{name} format must declare enum"));
        assert_eq!(
            format_enum,
            &vec![json!("markdown"), json!("json")],
            "{name} inputSchema format.enum must not advertise unsupported 'body': {format_enum:?}"
        );
    }

    let get_doc_schema =
        serde_json::to_value(tool_map["get_document"].input_schema.as_ref()).unwrap();
    let get_doc_enum = get_doc_schema["properties"]["format"]["enum"]
        .as_array()
        .unwrap();
    assert!(
        get_doc_enum.contains(&json!("body")),
        "get_document inputSchema must retain 'body' format: {get_doc_enum:?}"
    );

    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());
    for (tool, args) in [
        ("search", json!({"query": "Alpha", "format": "body"})),
        ("list_documents", json!({"format": "body"})),
    ] {
        let err = server
            .dispatch_tool_sync(tool, &args)
            .expect_err(&format!("{tool} with format='body' must reject"));
        assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
    }
}

#[test]
fn test_item7_link_item_schema_label_enum_and_add_links_aligned() {
    let tools = PkbSearchServer::get_published_tools();
    let tool_map: std::collections::HashMap<&str, &rmcp::model::Tool> =
        tools.iter().map(|t| (t.name.as_ref(), t)).collect();

    let expected_labels: BTreeSet<String> = crate::graph::LinkLabel::STORED
        .iter()
        .map(|l| l.as_str().to_string())
        .collect();

    for tool_name in ["create", "create_task", "update_task"] {
        let schema = serde_json::to_value(tool_map[tool_name].input_schema.as_ref()).unwrap();
        for prop_name in ["links", "_add_links"] {
            let prop = schema["properties"]
                .get(prop_name)
                .unwrap_or_else(|| panic!("{tool_name} inputSchema must declare '{prop_name}'"));
            let label_enum: BTreeSet<String> = prop["items"]["properties"]["label"]["enum"]
                .as_array()
                .unwrap_or_else(|| {
                    panic!(
                        "{tool_name}.{prop_name}.items.properties.label must declare enum: {prop}"
                    )
                })
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect();
            assert_eq!(
                label_enum, expected_labels,
                "{tool_name}.{prop_name} label enum must equal LinkLabel::STORED"
            );
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    // create_task accepts _add_links and persists it
    let ct_res = server
        .dispatch_tool_sync(
            "create_task",
            &json!({
                "title": "AddLinks Task",
                "slug": "add-links-task",
                "parent": "proj-test",
                "project": "proj-test",
                "_add_links": [{ "to": "task-alpha", "label": "serves", "quantum": 0.5 }]
            }),
        )
        .expect("create_task with _add_links must succeed");
    let ct_json = ct_res.structured_content.expect("structured_content");
    let ct_id = ct_json["id"].as_str().unwrap();
    let ct_doc = server
        .dispatch_tool_sync("get_document", &json!({ "id": ct_id }))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(ct_doc["frontmatter"]["links"][0]["to"], json!("task-alpha"));
    assert_eq!(ct_doc["frontmatter"]["links"][0]["label"], json!("serves"));

    // create accepts _add_links and persists it
    let cd_res = server
        .dispatch_tool_sync(
            "create",
            &json!({
                "title": "AddLinks Knowledge",
                "type": "knowledge",
                "slug": "add-links-note",
                "_add_links": [{ "to": "task-alpha", "label": "serves", "quantum": 0.4 }]
            }),
        )
        .expect("create with _add_links must succeed");
    let cd_json = cd_res.structured_content.expect("structured_content");
    let cd_id = cd_json["id"].as_str().unwrap();
    let cd_doc = server
        .dispatch_tool_sync("get_document", &json!({ "id": cd_id }))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(cd_doc["frontmatter"]["links"][0]["to"], json!("task-alpha"));
    assert_eq!(cd_doc["frontmatter"]["links"][0]["label"], json!("serves"));

    // Mixing links + _add_links must reject on create_task and create
    let conflict_err = server
        .dispatch_tool_sync(
            "create_task",
            &json!({
                "title": "Conflicting Links",
                "slug": "conflict-links",
                "parent": "proj-test",
                "links": [{ "to": "task-alpha", "label": "serves" }],
                "_add_links": [{ "to": "task-beta", "label": "serves" }]
            }),
        )
        .expect_err("combining links and _add_links in create_task must fail");
    assert_eq!(conflict_err.code, rmcp::model::ErrorCode::INVALID_PARAMS);

    // Unknown param on create_task is rejected by centralized schema validator (single-source)
    let unk_err = server
        .dispatch_tool_sync(
            "create_task",
            &json!({
                "title": "Bad Extra Key",
                "slug": "bad-extra-key",
                "parent": "proj-test",
                "bogus_param_xyz": 42
            }),
        )
        .expect_err("unknown parameter on create_task must fail");
    assert_eq!(unk_err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
    assert!(
        unk_err
            .message
            .contains("Unknown parameter(s) for tool 'create_task'"),
        "expected centralized unknown-param error, got: {}",
        unk_err.message
    );

    // Direct handle_create_task must NOT carry duplicate handler-local KNOWN_KEYS rejection
    let direct = server.handle_create_task(&json!({
        "title": "Direct No Local KnownKeys",
        "slug": "direct-no-known-keys",
        "parent": "proj-test",
        "project": "proj-test",
        "bogus_ignored_by_handler": 1
    }));
    if let Err(ref e) = direct {
        assert!(
            !e.message.contains("Unknown keys in create_task"),
            "redundant handler-local KNOWN_KEYS check must be removed: {}",
            e.message
        );
    }
}

#[test]
fn test_item8_edit_body_title_is_edit_document_body() {
    let tools = PkbSearchServer::get_published_tools();
    let edit_body = tools
        .iter()
        .find(|t| t.name.as_ref() == "edit_body")
        .expect("edit_body must be published");
    assert_eq!(
        edit_body.title.as_deref(),
        Some("Edit Document Body"),
        "edit_body title must not retain legacy '(Unified Diff)' suffix"
    );
}

#[test]
fn test_item7_export_graph_strict_input_and_typed_output_schema() {
    let tools = PkbSearchServer::get_all_tools();
    let export_graph = tools
        .iter()
        .find(|t| t.name.as_ref() == "export_graph")
        .expect("export_graph tool must exist");

    let in_schema = serde_json::to_value(export_graph.input_schema.as_ref()).unwrap();
    assert_eq!(
        in_schema.get("additionalProperties"),
        Some(&json!(false)),
        "export_graph inputSchema must declare additionalProperties: false"
    );

    let out_schema = serde_json::to_value(
        export_graph
            .output_schema
            .as_ref()
            .expect("export_graph must declare outputSchema")
            .as_ref(),
    )
    .unwrap();
    jsonschema::meta::validate(&out_schema)
        .unwrap_or_else(|e| panic!("export_graph outputSchema must be valid JSON Schema: {e}"));
    let validator = jsonschema::draft202012::new(&out_schema)
        .expect("export_graph outputSchema must compile as Draft 2020-12");

    let node_props = out_schema["properties"]["nodes"]["items"]["properties"]
        .as_object()
        .expect("export_graph outputSchema nodes.items must declare typed properties");
    for key in ["id", "path", "label", "display", "display_rank", "salience"] {
        assert!(
            node_props.contains_key(key),
            "export_graph nodes.items.properties missing '{key}'"
        );
    }
    let edge_props = out_schema["properties"]["edges"]["items"]["properties"]
        .as_object()
        .expect("export_graph outputSchema edges.items must declare typed properties");
    for key in [
        "source",
        "target",
        "type",
        "label",
        "effect",
        "quantum",
        "probability",
        "weight",
    ] {
        assert!(
            edge_props.contains_key(key),
            "export_graph edges.items.properties missing '{key}'"
        );
    }

    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    let err = server
        .dispatch_tool_sync(
            "export_graph",
            &json!({ "format": "json", "bogus_param": 123 }),
        )
        .expect_err("export_graph with unknown parameter must reject");
    assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
    assert!(
        err.message
            .contains("Unknown parameter(s) for tool 'export_graph'"),
        "expected centralized unknown-param error, got: {}",
        err.message
    );

    let res = server
        .dispatch_tool_sync(
            "export_graph",
            &json!({ "format": "json", "focus": "task-alpha", "max_depth": 2 }),
        )
        .expect("bounded export_graph json must succeed");
    let sc = res.structured_content.expect("structured_content");
    if let Err(e) = validator.validate(&sc) {
        panic!("export_graph bounded JSON failed Draft 2020-12 outputSchema: {e}\n{sc}");
    }
}

#[test]
fn test_get_info_enables_resources_and_serves_byte_static_instructions() {
    let tmp = tempfile::tempdir().unwrap();
    let fresh = make_part_c_server(tmp.path());
    let stale = make_part_c_server(tmp.path()).with_stale_count(42);

    let fresh_info = fresh.get_info();
    let stale_info = stale.get_info();

    assert!(
        fresh_info.capabilities.resources.is_some(),
        "ServerCapabilities must enable resources"
    );
    assert_eq!(
        fresh_info.instructions, stale_info.instructions,
        "get_info().instructions must be byte-static across server state"
    );

    let instr = fresh_info
        .instructions
        .expect("get_info().instructions must be Some");
    assert_eq!(
        instr,
        crate::mcp_server::instructions_generated::INSTRUCTIONS_MD,
        "get_info().instructions must match generated INSTRUCTIONS_MD verbatim"
    );
    assert!(
        instr.chars().count() <= 4096,
        "get_info().instructions must be <= 4096 chars, got {}",
        instr.chars().count()
    );

    for expected_uri in [
        "pkb://guides/capture",
        "pkb://guides/search",
        "pkb://guides/task-graph",
        "pkb://guides/templates",
    ] {
        assert!(
            instr.contains(expected_uri),
            "instructions must reference {expected_uri}"
        );
    }
    assert!(
        !instr.contains("pkb://workflows/"),
        "instructions must not reference removed pkb://workflows/ URIs"
    );
}

#[test]
fn test_list_resources_returns_all_instruction_uris() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    let res = server
        .handle_list_resources()
        .expect("handle_list_resources must succeed");
    assert_eq!(res.ttl_ms, Some(300_000));
    let uris: Vec<&str> = res.resources.iter().map(|r| r.uri.as_str()).collect();

    let expected = vec![
        "pkb://guides/capture",
        "pkb://guides/search",
        "pkb://guides/task-graph",
        "pkb://guides/templates",
        "pkb://instructions",
    ];
    assert_eq!(
        uris, expected,
        "resources/list must return sorted pkb:// URIs"
    );

    for r in &res.resources {
        assert_eq!(
            r.mime_type.as_deref(),
            Some("text/markdown"),
            "resource {} must advertise text/markdown",
            r.uri
        );
        assert!(
            !r.name.is_empty(),
            "resource {} must have a non-empty name",
            r.uri
        );
        assert!(
            r.description.as_deref().is_some_and(|d| !d.is_empty()),
            "resource {} must have a non-empty description",
            r.uri
        );
        assert!(
            r.size.is_some_and(|s| s > 0),
            "resource {} must report non-zero byte size",
            r.uri
        );
    }
}

#[test]
fn test_read_resource_valid_and_unknown_uris() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    let list_res = server.handle_list_resources().unwrap();
    assert_eq!(server.list_tools_result().ttl_ms, Some(300_000));
    assert_eq!(
        server.handle_list_prompts().unwrap().ttl_ms,
        Some(300_000)
    );
    for resource in &list_res.resources {
        let read_res = server
            .handle_read_resource(&resource.uri)
            .unwrap_or_else(|e| panic!("read_resource({}) failed: {e:?}", resource.uri));
        assert_eq!(read_res.ttl_ms, Some(300_000));
        assert_eq!(read_res.contents.len(), 1);
        match &read_res.contents[0] {
            rmcp::model::ResourceContents::TextResourceContents {
                uri,
                mime_type,
                text,
                ..
            } => {
                assert_eq!(uri, &resource.uri);
                assert_eq!(mime_type.as_deref(), Some("text/markdown"));
                assert!(!text.is_empty());
                assert_eq!(Some(text.len() as u64), resource.size);
                if uri == "pkb://instructions" {
                    assert_eq!(
                        text,
                        crate::mcp_server::instructions_generated::INSTRUCTIONS_MD
                    );
                }
            }
            other => panic!(
                "Expected TextResourceContents for {}, got {other:?}",
                resource.uri
            ),
        }
    }

    let err = server
        .handle_read_resource("pkb://guides/does-not-exist")
        .expect_err("unknown resource URI must fail");
    assert_eq!(err.code, rmcp::model::ErrorCode::RESOURCE_NOT_FOUND);

    let err_scheme = server
        .handle_read_resource("https://example.com/instructions.md")
        .expect_err("foreign URI scheme must fail");
    assert_eq!(err_scheme.code, rmcp::model::ErrorCode::RESOURCE_NOT_FOUND);
}

#[tokio::test]
async fn test_read_resource_emits_server_span_for_valid_and_unknown_uris() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    let req = http::Request::builder()
        .header(
            "traceparent",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        )
        .header("x-session-id", "hdr-session-res")
        .header("x-client-name", "hdr-client")
        .body(())
        .unwrap();
    let (parts, _) = req.into_parts();
    let meta_json = json!({
        "session_id": "meta-session-res",
        "io.modelcontextprotocol/clientInfo": { "name": "test-client", "version": "1.2.3" }
    });
    let meta = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(
        meta_json.as_object().unwrap().clone(),
    ));

    let ok_res = server
        .execute_read_resource("pkb://guides/templates", Some(&parts), Some(&meta))
        .expect("valid resource URI must succeed");
    assert_eq!(ok_res.contents.len(), 1);

    let err = server
        .execute_read_resource("pkb://guides/does-not-exist", Some(&parts), None)
        .expect_err("unknown resource URI must fail");
    assert_eq!(err.code, rmcp::model::ErrorCode::RESOURCE_NOT_FOUND);

    let _ = provider.force_flush();
    let spans = exporter.spans.lock().unwrap().clone();
    let read_spans: Vec<_> = spans
        .iter()
        .filter(|s| s.name == "mcp.read_resource")
        .collect();
    assert_eq!(
        read_spans.len(),
        2,
        "expected 2 mcp.read_resource spans, got {read_spans:?}"
    );

    let attrs_of = |span: &opentelemetry_sdk::trace::SpanData| -> std::collections::HashMap<String, String> {
        span.attributes
            .iter()
            .map(|kv| (kv.key.as_str().to_string(), kv.value.as_str().into_owned()))
            .collect()
    };

    let ok_span = read_spans
        .iter()
        .find(|s| attrs_of(s).get("mcp.resource.uri").map(String::as_str) == Some("pkb://guides/templates"))
        .expect("span for pkb://guides/templates");
    assert_eq!(ok_span.span_kind, opentelemetry::trace::SpanKind::Server);
    assert_eq!(ok_span.status, opentelemetry::trace::Status::Ok);
    assert_eq!(
        ok_span.span_context.trace_id().to_string(),
        "4bf92f3577b34da6a3ce929d0e0e4736"
    );
    let ok_attrs = attrs_of(ok_span);
    assert_eq!(
        ok_attrs.get("mcp.method.name").map(String::as_str),
        Some("resources/read")
    );
    assert_eq!(
        ok_attrs.get("session.id").map(String::as_str),
        Some("meta-session-res")
    );
    assert_eq!(
        ok_attrs.get("mcp.client.name").map(String::as_str),
        Some("test-client")
    );
    assert!(ok_attrs.contains_key("mcp.response_bytes"));

    let err_span = read_spans
        .iter()
        .find(|s| {
            attrs_of(s).get("mcp.resource.uri").map(String::as_str)
                == Some("pkb://guides/does-not-exist")
        })
        .expect("span for unknown URI");
    assert_eq!(err_span.span_kind, opentelemetry::trace::SpanKind::Server);
    assert!(matches!(
        err_span.status,
        opentelemetry::trace::Status::Error { .. }
    ));
    let err_attrs = attrs_of(err_span);
    assert_eq!(
        err_attrs.get("mcp.method.name").map(String::as_str),
        Some("resources/read")
    );
    assert_eq!(
        err_attrs.get("session.id").map(String::as_str),
        Some("hdr-session-res")
    );
    assert_eq!(
        err_attrs.get("mcp.client.name").map(String::as_str),
        Some("hdr-client")
    );
}

#[test]
fn test_feed_omitted_since_seq_newest_window_explicit_catchup_and_latest_seq() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    let tools = PkbSearchServer::get_published_tools();
    let feed_tool = tools
        .iter()
        .find(|t| t.name.as_ref() == "feed")
        .expect("feed tool must be published");
    let out_schema = serde_json::to_value(
        feed_tool
            .output_schema
            .as_ref()
            .expect("feed must declare output_schema")
            .as_ref(),
    )
    .unwrap();
    let validator = jsonschema::draft202012::new(&out_schema)
        .expect("feed output_schema must compile as Draft 2020-12");

    let call_feed = |args: serde_json::Value| -> serde_json::Value {
        let res = server
            .dispatch_tool_sync("feed", &args)
            .unwrap_or_else(|e| panic!("feed({args}) failed: {e:?}"));
        let sc = res
            .structured_content
            .unwrap_or_else(|| panic!("feed({args}) missing structured_content"));
        validator
            .validate(&sc)
            .unwrap_or_else(|e| panic!("feed({args}) failed output_schema validation: {e}\n{sc}"));
        sc
    };
    let seqs_of = |payload: &serde_json::Value| -> Vec<i64> {
        payload["events"]
            .as_array()
            .expect("events array")
            .iter()
            .map(|ev| ev["seq"].as_i64().expect("integer seq"))
            .collect()
    };

    // Empty feed reports latest_seq = 0 and next_seq = 0
    let empty = call_feed(json!({}));
    assert_eq!(seqs_of(&empty), Vec::<i64>::new());
    assert_eq!(empty["count"], json!(0));
    assert_eq!(empty["latest_seq"], json!(0));
    assert_eq!(empty["next_seq"], json!(0));

    // Seed 6 events interleaved across proj-test (1, 3, 5) and other-proj (2, 4, 6)
    for i in 0..6 {
        let proj = if i % 2 == 0 {
            "proj-test"
        } else {
            "other-proj"
        };
        server
            .event_feed
            .emit(crate::event_feed::NewEvent {
                event_type: "comment.posted".to_string(),
                project: Some(proj.to_string()),
                summary: format!("{proj} event {i}"),
                ..Default::default()
            })
            .unwrap();
    }

    // Omitted since_seq returns newest `limit` events in chronological (ascending seq) order
    let newest_3 = call_feed(json!({"limit": 3}));
    assert_eq!(seqs_of(&newest_3), vec![4, 5, 6]);
    assert_eq!(newest_3["count"], json!(3));
    assert_eq!(newest_3["latest_seq"], json!(6));
    assert_eq!(newest_3["next_seq"], json!(6));

    // Explicit null since_seq behaves like omitted
    let null_since = call_feed(json!({"since_seq": null, "limit": 2}));
    assert_eq!(seqs_of(&null_since), vec![5, 6]);
    assert_eq!(null_since["latest_seq"], json!(6));
    assert_eq!(null_since["next_seq"], json!(6));

    // Filtered omitted since_seq returns newest `limit` matching events chronologically + global head
    let proj_newest_2 = call_feed(json!({"project": "proj-test", "limit": 2}));
    assert_eq!(seqs_of(&proj_newest_2), vec![3, 5]);
    assert_eq!(proj_newest_2["count"], json!(2));
    assert_eq!(proj_newest_2["latest_seq"], json!(6));
    assert_eq!(proj_newest_2["next_seq"], json!(5));

    // Filtered empty query still reports global latest_seq head
    let no_match = call_feed(json!({"project": "no-such-project", "limit": 10}));
    assert_eq!(seqs_of(&no_match), Vec::<i64>::new());
    assert_eq!(no_match["count"], json!(0));
    assert_eq!(no_match["latest_seq"], json!(6));
    assert_eq!(no_match["next_seq"], json!(6));

    // Explicit since_seq preserves ascending seq > since_seq catch-up
    let from_zero = call_feed(json!({"since_seq": 0, "limit": 2}));
    assert_eq!(seqs_of(&from_zero), vec![1, 2]);
    assert_eq!(from_zero["latest_seq"], json!(6));
    assert_eq!(from_zero["next_seq"], json!(2));

    let from_2 = call_feed(json!({"since_seq": 2, "limit": 2}));
    assert_eq!(seqs_of(&from_2), vec![3, 4]);
    assert_eq!(from_2["latest_seq"], json!(6));
    assert_eq!(from_2["next_seq"], json!(4));

    let at_head = call_feed(json!({"since_seq": 6, "limit": 10}));
    assert_eq!(seqs_of(&at_head), Vec::<i64>::new());
    assert_eq!(at_head["latest_seq"], json!(6));
    assert_eq!(at_head["next_seq"], json!(6));

    let past_head = call_feed(json!({"since_seq": 50, "limit": 10}));
    assert_eq!(seqs_of(&past_head), Vec::<i64>::new());
    assert_eq!(past_head["latest_seq"], json!(6));
    assert_eq!(past_head["next_seq"], json!(50));

    // Verify embedded instructions document omitted since_seq and latest_seq
    let instr = crate::mcp_server::instructions_generated::INSTRUCTIONS_MD;
    assert!(
        instr.contains("latest_seq"),
        "INSTRUCTIONS_MD must document latest_seq: {instr}"
    );
    assert!(
        instr.contains("Omit `since_seq`"),
        "INSTRUCTIONS_MD must document omitted since_seq default: {instr}"
    );
    assert!(
        instr.contains("include_fan_in"),
        "INSTRUCTIONS_MD must document include_fan_in: {instr}"
    );
    assert!(
        instr.contains("*_count"),
        "INSTRUCTIONS_MD must document *_count fields: {instr}"
    );
}

#[test]
fn test_fully_populated_get_task_get_document_list_docs_match_draft_2020_12_output_schema() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::create_dir_all(root.join("targets")).unwrap();
    std::fs::create_dir_all(root.join("contacts")).unwrap();
    write_test_polecat_yaml(root);

    std::fs::write(
        root.join("targets/tgt-main.md"),
        "---\nid: tgt-main\ntitle: Main Target\ntype: target\nstatus: active\nworth: 10\n---\nTarget body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/proj-main.md"),
        "---\nid: proj-main\ntitle: Main Project\ntype: project\nstatus: active\nproject: proj-test\n---\nProject body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/dep-hard.md"),
        "---\nid: dep-hard\ntitle: Hard Dep\ntype: task\nstatus: ready\nproject: proj-test\nparent: proj-main\n---\nDep body.\n",
    )
    .unwrap();
    // Rich task with malformed goal_type so parse_warnings is populated with {field, message}
    std::fs::write(
        root.join("tasks/rich-task.md"),
        "---\nid: rich-task\ntitle: Rich Task\ntype: task\nstatus: ready\nproject: proj-test\nparent: proj-main\nclassification: feature\ndepends_on: [dep-hard]\ncloses: [tgt-main]\ngoals: [tgt-main]\ngoal_type: bogus_goal_type\ndue: \"2026-12-30\"\ncontributes_to:\n  - to: tgt-main\n    weight: 0.5\nlinks:\n  - to: tgt-main\n    label: serves\n    quantum: 2.0\n    probability: 0.8\n---\nRich task body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/child-hard.md"),
        "---\nid: child-hard\ntitle: Hard Blocked Child\ntype: task\nstatus: ready\nproject: proj-test\nparent: rich-task\ndepends_on: [rich-task]\n---\nChild body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/child-soft.md"),
        "---\nid: child-soft\ntitle: Soft Blocked Child\ntype: task\nstatus: ready\nproject: proj-test\nparent: rich-task\nsoft_depends_on: [rich-task]\n---\nSoft child body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/sub-one.md"),
        "---\nid: rich-task.1\ntitle: Subtask One\ntype: subtask\nstatus: ready\nproject: proj-test\nparent: rich-task\n---\nSubtask body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/contrib-task.md"),
        "---\nid: contrib-task\ntitle: Contributor Task\ntype: task\nstatus: ready\nproject: proj-test\nparent: proj-main\ncontributes_to:\n  - to: rich-task\n    weight: 0.5\n---\nContrib body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/rich-note.md"),
        "---\nid: rich-note\ntitle: Rich Note\ntype: knowledge\ndescription: Concise summary of rich note\nalias:\n  - rich-note-alias-1\naliases:\n  - rich-note-alias-2\nparent: proj-main\nproject: proj-test\ngenre: spec\n---\nRich note body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/note-ref.md"),
        "---\nid: note-ref\ntitle: Note Ref\ntype: knowledge\nparent: rich-note\n---\nSee [[rich-task]] and [[rich-note]].\n",
    )
    .unwrap();
    std::fs::write(
        root.join("contacts/rich-contact.md"),
        "---\nid: rich-contact\ntitle: Ada Example\ntype: contact\ngenre: person\nname: Ada Example\nemail: ada@example.com\nparent: proj-main\n---\nContact body.\n",
    )
    .unwrap();

    let docs: Vec<PkbDocument> = crate::pkb::scan_directory(root)
        .into_iter()
        .filter_map(|p| crate::pkb::parse_file_relative(&p, root))
        .collect();
    let graph = GraphStore::build(&docs, root);
    let mut store = VectorStore::new(3);
    for doc in &docs {
        store.insert_precomputed(doc, vec![doc.body.clone()], vec![vec![0.1, 0.2, 0.3]]);
    }
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(Embedder::new_dummy()),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    );

    let tools: std::collections::HashMap<String, Tool> = PkbSearchServer::get_published_tools()
        .into_iter()
        .map(|t| (t.name.to_string(), t))
        .collect();

    let validate_against_schema = |tool_name: &str, sc: &serde_json::Value, check_all_keys: bool| {
        let out_schema =
            serde_json::to_value(tools[tool_name].output_schema.as_ref().unwrap().as_ref())
                .unwrap();
        let validator = jsonschema::draft202012::new(&out_schema)
            .unwrap_or_else(|e| panic!("{tool_name} outputSchema invalid: {e}"));
        if let Err(err) = validator.validate(sc) {
            panic!("{tool_name} failed Draft 2020-12 validation:\n{err}\nsc={sc}\nschema={out_schema}");
        }
        if check_all_keys {
            let props = out_schema["properties"].as_object().unwrap();
            for key in sc.as_object().unwrap().keys() {
                assert!(
                    props.contains_key(key),
                    "{tool_name} outputSchema.properties missing emitted key '{key}'"
                );
            }
        }
    };

    // 1. Fully populated get_task with include_fan_in + include_routes
    let rich_task = server
        .dispatch_tool_sync(
            "get_task",
            &json!({"id": "rich-task", "include_fan_in": true, "include_routes": true}),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let pw = rich_task["parse_warnings"]
        .as_array()
        .expect("parse_warnings must be populated");
    assert!(!pw.is_empty());
    assert!(pw[0]["field"].is_string() && pw[0]["message"].is_string());
    assert!(rich_task.get("salience").is_some());
    assert!(rich_task.get("routes_truncated").is_some());
    assert!(rich_task["soft_blocks"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(rich_task["contributed_by"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(rich_task["children"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(rich_task["subtasks"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(rich_task["blocks"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(rich_task["links_in"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(rich_task["goals"].as_array().is_some_and(|a| !a.is_empty()));
    validate_against_schema("get_task", &rich_task, true);

    // 2. Truncated get_task with max_bytes
    let trunc_task = server
        .dispatch_tool_sync(
            "get_task",
            &json!({"id": "rich-task", "include_fan_in": true, "max_bytes": 600}),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(trunc_task["truncated"], json!(true));
    assert!(trunc_task.get("truncation_hint").is_some());
    validate_against_schema("get_task", &trunc_task, true);

    // 3. Fully populated get_document (note with fan-in + contact node)
    let rich_doc = server
        .dispatch_tool_sync(
            "get_document",
            &json!({"id": "rich-note", "include_fan_in": true}),
        )
        .unwrap()
        .structured_content
        .unwrap();
    validate_against_schema("get_document", &rich_doc, true);

    let rich_contact = server
        .dispatch_tool_sync(
            "get_document",
            &json!({"id": "rich-contact", "include_fan_in": true}),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert!(rich_contact.get("contact").is_some());
    assert!(rich_contact.get("genre").is_some());
    validate_against_schema("get_document", &rich_contact, true);

    // 4. list_documents with description, alias, aliases, parent
    let ld = server
        .dispatch_tool_sync(
            "list_documents",
            &json!({
                "parent": "proj-main",
                "fields": ["id", "title", "parent", "description", "alias", "aliases"]
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    validate_against_schema("list_documents", &ld, true);
    let note_row = ld["documents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == "rich-note")
        .expect("rich-note must be returned under proj-main");
    assert_eq!(note_row["description"], "Concise summary of rich note");
    assert_eq!(note_row["alias"], json!(["rich-note-alias-1", "rich-note-alias-2"]));
    assert_eq!(note_row["aliases"], json!(["rich-note-alias-1", "rich-note-alias-2"]));
    assert_eq!(note_row["parent"], "proj-main");
}
