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
fn test_item6_all_20_published_input_schemas_have_additional_properties_false() {
    let tools = PkbSearchServer::get_published_tools();
    assert_eq!(tools.len(), 20, "expected 20 published tools");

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
            Some("sess-obj-claim"),
            "claim_task must still receive extracted session_id from _session"
        );
    }

    // Check span for step 2 had no legacy session_id deprecation attribute
    {
        let spans = exporter.spans.lock().unwrap();
        let claim_span = spans
            .iter()
            .rev()
            .find(|s| {
                s.attributes
                    .iter()
                    .any(|kv| kv.key.as_str() == "mcp.tool.name" && kv.value.as_str() == "claim_task")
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
            Some("legacy-sess-99"),
            "claim_task must still receive legacy session_id during deprecation period"
        );
    }
    {
        let spans = exporter.spans.lock().unwrap();
        let legacy_span = spans
            .iter()
            .rev()
            .find(|s| {
                s.attributes
                    .iter()
                    .any(|kv| kv.key.as_str() == "session.id" && kv.value.as_str() == "legacy-sess-99")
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
            Some("sess-release-03"),
            "release_task must receive extracted session_id from _session"
        );
    }
}

#[tokio::test]
async fn test_item6_unknown_parameter_rejection_across_all_20_published_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    // list_tasks(parent=...) must reject with INVALID_PARAMS
    let list_err = server
        .dispatch_tool_sync("list_tasks", &json!({"parent": "proj-test"}))
        .expect_err("list_tasks(parent=...) must reject unknown parameter");
    assert_eq!(list_err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        list_err.message.contains("parent"),
        "error message must name unknown param 'parent': {}",
        list_err.message
    );

    let list_exec = server
        .execute_tool_call("list_tasks", &json!({"parent": "proj-test"}), None, None)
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
    assert_eq!(sc.get("error_type").and_then(|v| v.as_str()), Some("machine_specific_path"));
    assert!(
        sc.get("paths").and_then(|v| v.as_array()).is_some_and(|a| !a.is_empty()),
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
    assert!(tree_sc["tree"].is_string(), "tree mode must include tree string");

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
fn test_item7_typed_schemas_and_draft_2020_12_contract_all_20_tools() {
    let tools = PkbSearchServer::get_published_tools();
    assert_eq!(tools.len(), 20);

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

    let search_out = serde_json::to_value(tool_map["search"].output_schema.as_ref().unwrap()).unwrap();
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

    // Execute ALL 20 published tools (including search ids_only + list_tasks tree) and validate structuredContent against Draft 2020-12
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());

    let cases: Vec<(&str, serde_json::Value)> = vec![
        ("search", json!({"query": "Alpha", "limit": 5})),
        ("search", json!({"query": "Alpha", "ids_only": true, "format": "json"})),
        ("resolve", json!({"ids": ["task-alpha"]})),
        ("get_task", json!({"id": "task-alpha"})),
        ("get_task_status", json!({"id": "task-alpha"})),
        ("get_document", json!({"id": "note-alpha"})),
        ("list_tasks", json!({"limit": 10})),
        ("list_tasks", json!({"format": "tree"})),
        ("list_documents", json!({"limit": 10})),
        ("create_task", json!({"title": "Contract Task", "slug": "contract-task", "parent": "proj-test", "project": "proj-test"})),
        ("create", json!({"title": "Contract Note", "slug": "contract-note", "type": "note", "body": "Contract body"})),
        ("update_task", json!({"id": "task-alpha", "tags": ["alpha", "updated"]})),
        ("update_body", json!({"id": "note-alpha", "new_body": "Updated note body."})),
        ("edit_body", json!({"id": "note-alpha", "diff": "--- a\n+++ b\n@@ -1 +1 @@\n-Updated note body.\n+Edited note body.\n"})),
        ("append", json!({"id": "note-alpha", "content": "Appended line."})),
        ("convert_document", json!({"id": "note-alpha", "type": "reference"})),
        ("claim_task", json!({"id": "task-alpha", "_session": {"session_id": "contract-sess"}})),
        ("release_task", json!({"id": "task-alpha", "status": "review", "summary": "Contract review release", "reason": "Review requested", "_session": {"session_id": "contract-sess"}})),
        ("decompose_task", json!({"parent_id": "task-alpha", "subtasks": [{"title": "Contract Sub"}]})),
        ("status", json!({})),
        ("hydrate", json!({"prompt": "Alpha task context", "max_items": 3})),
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
    assert_eq!(covered.len(), 20, "all 20 published tools must be exercised");
}

#[test]
fn test_item8_annotations_titles_and_completion_evidence_deduplication() {
    let tools = PkbSearchServer::get_published_tools();
    let by_name: std::collections::HashMap<String, Tool> = tools
        .into_iter()
        .map(|t| (t.name.to_string(), t))
        .collect();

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
        update_task.annotations.as_ref().and_then(|a| a.idempotent_hint),
        Some(false),
        "update_task idempotentHint must be false"
    );

    let update_body = &by_name["update_body"];
    assert_eq!(
        update_body.annotations.as_ref().and_then(|a| a.destructive_hint),
        Some(true),
        "update_body destructiveHint must be true"
    );

    // Deduplicate identical appended ## Completion Evidence blocks
    let tmp = tempfile::tempdir().unwrap();
    let server = make_part_c_server(tmp.path());
    let evidence = "Verified 42 tests pass cleanly.";
    let pr_url = "https://github.com/org/repo/pull/123";

    server
        .dispatch_tool_sync(
            "update_task",
            &json!({
                "id": "task-beta",
                "status": "done",
                "completion_evidence": evidence,
                "pr_url": pr_url
            }),
        )
        .unwrap();
    server
        .dispatch_tool_sync(
            "update_task",
            &json!({
                "id": "task-beta",
                "status": "done",
                "completion_evidence": evidence,
                "pr_url": pr_url
            }),
        )
        .unwrap();

    let body = {
        let graph = server.graph.read();
        let p = graph
            .get_node("task-beta")
            .unwrap()
            .canonical_abs_path
            .as_deref()
            .unwrap();
        std::fs::read_to_string(p).unwrap()
    };
    let count = body.matches("## Completion Evidence").count();
    assert_eq!(
        count, 1,
        "identical completion_evidence block must be deduplicated, found {count} occurrences in:\n{body}"
    );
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
        ("find-task", serde_json::Map::from_iter([("query".into(), json!("alpha"))])),
        ("explore-topic", serde_json::Map::from_iter([("query".into(), json!("alpha"))])),
        ("navigate-graph", serde_json::Map::from_iter([("id".into(), json!("task-alpha"))])),
        ("find-by-tag", serde_json::Map::from_iter([("tag".into(), json!("alpha"))])),
        ("task-status", serde_json::Map::from_iter([("id".into(), json!("task-alpha"))])),
        ("ready-tasks", serde_json::Map::new()),
        ("task-dependencies", serde_json::Map::from_iter([("id".into(), json!("task-alpha"))])),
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
