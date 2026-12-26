//! Integration tests covering background vector reconciliation, `GraphStore`-backed
//! `list_documents` with `budget_ms` pagination, JSON Schema type/enum input validation,
//! `mode: "literal"` search parity, `resolve(prompt=...)` inline extraction, `locate`
//! strict domain enforcement, and outer `budget_ms` timeout enforcement for `hydrate`.

use mem::embeddings::Embedder;
use mem::graph_store::GraphStore;
use mem::mcp_server::PkbSearchServer;
use mem::pkb::parse_file_relative;
use mem::vectordb::VectorStore;
use parking_lot::RwLock;
use rmcp::model::{CallToolResult, ErrorCode};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

fn make_server(root: &Path, populate_store: bool) -> PkbSearchServer {
    std::fs::write(
        root.join("project-registry.yaml"),
        "projects:\n  engineering: {}\n  research: {}\n",
    )
    .ok();
    let docs: Vec<_> = mem::pkb::scan_directory(root)
        .into_iter()
        .filter_map(|p| parse_file_relative(&p, root))
        .collect();
    let graph = GraphStore::build(&docs, root);
    let embedder = Embedder::new_dummy();
    let dim = embedder.encode_query("seed").unwrap().len();
    let mut store = VectorStore::new(dim);
    if populate_store {
        for doc in &docs {
            let chunks =
                mem::chunker::chunk_document(&doc.title, doc.doc_type.as_deref(), &doc.body);
            let texts: Vec<String> = if chunks.is_empty() {
                vec![doc.embedding_text()]
            } else {
                chunks.into_iter().map(|c| c.text).collect()
            };
            let embs: Vec<Vec<f32>> = texts
                .iter()
                .map(|t| embedder.encode_query(t).unwrap())
                .collect();
            store.insert_precomputed(doc, texts, embs);
        }
    }
    PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        root.join("db.bin"),
        Arc::new(RwLock::new(graph)),
    )
}

fn structured(res: CallToolResult) -> Value {
    if let Some(sc) = res.structured_content {
        return sc;
    }
    let text: String = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("expected JSON, got: {text}"))
}

fn text_of(res: &CallToolResult) -> String {
    res.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect()
}

fn assert_valid_output_schema(tool_name: &str, payload: &Value) {
    let schema = PkbSearchServer::output_schema_for_tool(tool_name);
    let validator = jsonschema::validator_for(&schema)
        .unwrap_or_else(|e| panic!("failed to compile outputSchema for {tool_name}: {e}"));
    if let Err(err) = validator.validate(payload) {
        panic!("outputSchema validation failed for '{tool_name}': {err}\npayload: {payload}");
    }
}

#[test]
fn test_reconcile_vector_store_handles_add_edit_delete_and_preserves_deleted_resolve() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();

    let note_a = root.join("notes/note-a.md");
    std::fs::write(
        &note_a,
        "---\nid: note-a\ntitle: Note Alpha\ntype: knowledge\nstatus: active\n---\n\nInitial alpha body.\n",
    )
    .unwrap();
    let note_del = root.join("notes/note-del.md");
    std::fs::write(
        &note_del,
        "---\nid: note-del\ntitle: Note To Delete\ntype: knowledge\n---\n\nDelete me.\n",
    )
    .unwrap();

    // Empty vector store preserves fail-closed `index_empty` contract.
    let empty_server = make_server(root, false);
    assert!(!empty_server.has_indexed_vectors());
    let empty_err = empty_server
        .dispatch_tool_sync("search", &json!({"query": "alpha"}))
        .expect_err("empty vector store must fail closed with index_empty");
    assert_eq!(empty_err.code, ErrorCode::INTERNAL_ERROR);
    assert!(
        empty_err.message.contains("index_empty"),
        "expected index_empty error, got: {}",
        empty_err.message
    );

    let server = make_server(root, true);
    let initial_status = structured(server.dispatch_tool_sync("status", &json!({})).unwrap());
    assert_valid_output_schema("status", &initial_status);
    assert_eq!(initial_status["freshness"]["is_fresh"], true);

    // External disk mutations: add note-b, edit note-a (frontmatter + body), delete note-del.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(
        root.join("notes/note-b.md"),
        "---\nid: note-b\ntitle: Note Beta\ntype: knowledge\n---\n\nNewly added beta body.\n",
    )
    .unwrap();
    std::fs::write(
        &note_a,
        "---\nid: note-a\ntitle: Note Alpha Updated\ntype: knowledge\nstatus: review\ntags: [updated]\n---\n\nModified alpha body content.\n",
    )
    .unwrap();
    std::fs::remove_file(&note_del).unwrap();

    // Before reconciliation: status reports stale documents.
    let dirty_status = structured(server.dispatch_tool_sync("status", &json!({})).unwrap());
    assert_eq!(dirty_status["freshness"]["is_fresh"], false);
    assert_eq!(dirty_status["freshness"]["stale_documents"], 2);

    // Reconcile (runs synchronously without tokio runtime in unit tests): enqueues note-a + note-b, evicts note-del.
    let (queued, evicted) = server.reconcile_vector_store();
    assert_eq!(queued, 2, "expected note-a and note-b queued");
    assert_eq!(evicted, 1, "expected note-del orphan evicted");

    let clean_status = structured(server.dispatch_tool_sync("status", &json!({})).unwrap());
    assert_valid_output_schema("status", &clean_status);
    assert_eq!(clean_status["freshness"]["is_fresh"], true);
    assert_eq!(clean_status["freshness"]["stale_documents"], 0);
    assert_eq!(clean_status["index"]["vector_count"], 2);

    // Deleted file still resolves as "deleted" even after orphan eviction.
    let res = structured(
        server
            .dispatch_tool_sync("resolve", &json!({"ids": ["note-del"]}))
            .unwrap(),
    );
    assert_eq!(res["entries"][0]["state"], "deleted");
}

#[test]
fn test_list_documents_is_graph_backed_and_budget_timeout_does_not_skip() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::create_dir_all(root.join("works")).unwrap();

    std::fs::write(
        root.join("tasks/t-1.md"),
        "---\nid: t-1\ntitle: First Task\ntype: task\nstatus: queued\ntags: [alpha]\nproject: engineering\n---\n\nBody 1.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/t-2.md"),
        "---\nid: t-2\ntitle: Second Task\ntype: task\nstatus: ready\ntags: [beta]\nproject: engineering\n---\n\nBody 2.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("works/w-1.md"),
        "---\nid: w-1\ntitle: Spec Work\ntype: work\ngenre: spec\nproject: research\n---\n\nSpec body.\n",
    )
    .unwrap();

    // Start with an EMPTY VectorStore to prove list_documents reads GraphStore, not VectorStore.
    let server = make_server(root, false);

    let all_docs = structured(
        server
            .dispatch_tool_sync(
                "list_documents",
                &json!({"format": "json", "fields": ["id", "title", "type", "status", "genre", "project", "tags"]}),
            )
            .unwrap(),
    );
    assert_valid_output_schema("list_documents", &all_docs);
    assert_eq!(all_docs["total"], 3);
    assert_eq!(all_docs["showing"], 3);

    // Externally edit t-1 on disk and add t-3 without touching VectorStore.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(
        root.join("tasks/t-1.md"),
        "---\nid: t-1\ntitle: First Task Done\ntype: task\nstatus: done\ntags: [alpha, done-tag]\nproject: research\n---\n\nBody 1.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/t-3.md"),
        "---\nid: t-3\ntitle: Third Task\ntype: task\nstatus: ready\nproject: engineering\n---\n\nBody 3.\n",
    )
    .unwrap();

    // list_documents calls ensure_graph_fresh() and returns fresh frontmatter from disk.
    let after = structured(
        server
            .dispatch_tool_sync(
                "list_documents",
                &json!({"format": "json", "fields": ["id", "title", "status", "project", "tags"]}),
            )
            .unwrap(),
    );
    assert_eq!(after["total"], 4);
    let t1 = after["documents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == "t-1")
        .expect("t-1 present");
    assert_eq!(t1["title"], "First Task Done");
    assert_eq!(t1["status"], "done");
    assert_eq!(t1["project"], "research");
    let tags: std::collections::BTreeSet<&str> = t1["tags"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(
        tags,
        ["alpha", "done-tag"]
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>()
    );

    // Explicit markdown + fields projects both markdown text and structuredContent.
    let md_res = server
        .dispatch_tool_sync(
            "list_documents",
            &json!({"format": "markdown", "fields": ["id", "title"]}),
        )
        .unwrap();
    let md_text = text_of(&md_res);
    assert!(md_text.contains("id=t-1") && md_text.contains("title=First Task Done"));
    assert!(!md_text.contains("tags="));

    // budget_ms: 0 mid-page timeout must set next_offset = offset + showing (never skip rows).
    let timed = structured(
        server
            .dispatch_tool_sync("list_documents", &json!({"format": "json", "budget_ms": 0}))
            .unwrap(),
    );
    assert_eq!(timed["total"], 4);
    assert_eq!(timed["showing"], 0);
    assert_eq!(timed["has_more"], true);
    assert_eq!(timed["next_offset"], 0);
    assert_eq!(timed["timed_out"].as_array().unwrap().len(), 4);
}

#[test]
fn test_schema_validation_enforces_types_enums_bounds_and_output_schemas() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::write(
        root.join("tasks/t-goals.md"),
        "---\nid: t-goals\ntitle: Goals Task\ntype: task\nstatus: ready\ncomplexity: M\ngoals:\n  - Ship clean lookup\n  - Keep schemas honest\n---\n\nTask body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/t-small.md"),
        "---\nid: t-small\ntitle: Small Task\ntype: task\nstatus: ready\ncomplexity: S\n---\n\nSmall body.\n",
    )
    .unwrap();
    let server = make_server(root, true);

    // Invalid enum values rejected with INVALID_PARAMS naming parameter, value, and allowed options.
    let err_view = server
        .dispatch_tool_sync("list_tasks", &json!({"view": "ready"}))
        .expect_err("invalid view enum must reject");
    assert_eq!(err_view.code, ErrorCode::INVALID_PARAMS);
    assert!(err_view.message.contains("view"));
    assert!(err_view.message.contains("ready"));
    assert!(err_view.message.contains("flat") && err_view.message.contains("tree"));

    let err_sort = server
        .dispatch_tool_sync("list_tasks", &json!({"sort": "bogus_sort"}))
        .expect_err("invalid sort enum must reject");
    assert_eq!(err_sort.code, ErrorCode::INVALID_PARAMS);
    assert!(err_sort.message.contains("sort"));
    assert!(err_sort.message.contains("bogus_sort"));

    let err_fmt = server
        .dispatch_tool_sync("list_tasks", &json!({"format": "xml"}))
        .expect_err("invalid format enum must reject");
    assert_eq!(err_fmt.code, ErrorCode::INVALID_PARAMS);
    assert!(err_fmt.message.contains("format"));

    let err_mode = server
        .dispatch_tool_sync("search", &json!({"query": "hi", "mode": "semantic"}))
        .expect_err("invalid search mode must reject");
    assert_eq!(err_mode.code, ErrorCode::INVALID_PARAMS);
    assert!(err_mode.message.contains("mode"));

    // Wrong parameter types rejected with INVALID_PARAMS.
    for (tool, bad_args, field) in [
        ("list_tasks", json!({"limit": "10"}), "limit"),
        (
            "list_tasks",
            json!({"include_done": "true"}),
            "include_done",
        ),
        ("list_tasks", json!({"intent": "high"}), "intent"),
        ("list_tasks", json!({"tags": "solo"}), "tags"),
    ] {
        let err = server
            .dispatch_tool_sync(tool, &bad_args)
            .expect_err(&format!("{tool}({bad_args}) must fail with INVALID_PARAMS"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "expected INVALID_PARAMS for {tool}({bad_args}), got: {err:?}"
        );
        assert!(
            err.message.contains(field),
            "error for {tool}({bad_args}) must mention '{field}': {}",
            err.message
        );
    }

    // list_tasks filters by complexity, projects "type" consistently, and honours budget_ms without skipping.
    let by_complexity = structured(
        server
            .dispatch_tool_sync(
                "list_tasks",
                &json!({"complexity": "M", "format": "json", "fields": ["id", "type", "complexity"]}),
            )
            .unwrap(),
    );
    assert_valid_output_schema("list_tasks", &by_complexity);
    let rows = by_complexity["tasks"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "t-goals");
    assert_eq!(rows[0]["type"], "task");
    assert_eq!(rows[0]["complexity"], "M");

    // Nested JSON also consistently projects "type".
    let nested = structured(
        server
            .dispatch_tool_sync(
                "list_tasks",
                &json!({"nested": true, "format": "json", "fields": ["id", "type"]}),
            )
            .unwrap(),
    );
    assert_valid_output_schema("list_tasks", &nested);
    for row in nested["tasks"].as_array().unwrap() {
        assert_eq!(row["type"], "task");
    }

    // Markdown + fields renders a projected markdown table.
    let md_tasks = server
        .dispatch_tool_sync(
            "list_tasks",
            &json!({"format": "markdown", "fields": ["id", "complexity"]}),
        )
        .unwrap();
    let md_tasks_text = text_of(&md_tasks);
    assert!(md_tasks_text.contains("| complexity | id |"));
    assert!(md_tasks_text.contains("| M | t-goals |"));

    // budget_ms: 0 on flat list_tasks sets next_offset = 0 without skipping rows.
    let timed_tasks = structured(
        server
            .dispatch_tool_sync("list_tasks", &json!({"format": "json", "budget_ms": 0}))
            .unwrap(),
    );
    assert_eq!(timed_tasks["showing"], 0);
    assert_eq!(timed_tasks["next_offset"], 0);
    assert_eq!(timed_tasks["has_more"], true);

    // Draft 2020-12 outputSchema validation on get_task(detail="full") with goals: Vec<String>.
    let full_task = structured(
        server
            .dispatch_tool_sync("get_task", &json!({"id": "t-goals", "detail": "full"}))
            .unwrap(),
    );
    assert_valid_output_schema("get_task", &full_task);
    assert_eq!(
        full_task["goals"],
        json!(["Ship clean lookup", "Keep schemas honest"])
    );

    // floor/min_score remain undeclared in search inputSchema (Known gap).
    for undeclared in [
        json!({"query": "goals", "floor": 0.1, "format": "json"}),
        json!({"query": "goals", "min_score": 0.1, "format": "json"}),
    ] {
        let err = server
            .dispatch_tool_sync("search", &undeclared)
            .expect_err("floor/min_score must remain rejected while undeclared in search schema");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    }

    // hydrate outputSchema declares reranker_reason.
    let hyd_schema = PkbSearchServer::output_schema_for_tool("hydrate");
    assert!(
        hyd_schema["properties"].get("reranker_reason").is_some(),
        "hydrate outputSchema must declare reranker_reason"
    );
}

#[test]
fn test_literal_search_honours_all_filters_and_formats() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::create_dir_all(root.join("works")).unwrap();

    std::fs::write(
        root.join("notes/know-1.md"),
        "---\nid: know-1\ntitle: Knowledge Needle\ntype: knowledge\nmodified: 2026-08-10T00:00:00Z\n---\n\nneedle_token in café résumé body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/know-sup.md"),
        "---\nid: know-sup\ntitle: Superseded Needle\ntype: knowledge\nstatus: superseded\nmodified: 2026-08-11T00:00:00Z\n---\n\nneedle_token superseded.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/task-1.md"),
        "---\nid: task-1\ntitle: Task Needle\ntype: task\nstatus: ready\nmodified: 2026-10-05T00:00:00Z\n---\n\nneedle_token task.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("works/tmpl-1.md"),
        "---\nid: tmpl-1\ntitle: Workflow Needle\ntype: work\ngenre: template\nmodified: 2026-08-12T00:00:00Z\n---\n\nneedle_token template.\n",
    )
    .unwrap();

    let server = make_server(root, true);

    // status: superseded excluded by default, included with include_superseded: true.
    let def_res = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "needle_token", "mode": "literal", "format": "json"}),
            )
            .unwrap(),
    );
    assert_valid_output_schema("search", &def_res);
    assert_eq!(def_res["total"], 3);
    assert!(def_res["results"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["id"] != "know-sup"));

    let with_sup = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "needle_token", "mode": "literal", "include_superseded": true, "format": "json"}),
            )
            .unwrap(),
    );
    assert_eq!(with_sup["total"], 4);

    // Shared taxonomic type filtering (`note` -> knowledge, `!=task`), genre, date window, actionable_only.
    let note_family = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "needle_token", "mode": "literal", "type": "note", "format": "json"}),
            )
            .unwrap(),
    );
    assert_eq!(note_family["total"], 1);
    assert_eq!(note_family["results"][0]["id"], "know-1");

    let no_task = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "needle_token", "mode": "literal", "type": "!=task", "format": "json"}),
            )
            .unwrap(),
    );
    assert_eq!(no_task["total"], 2);

    let by_genre = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "needle_token", "mode": "literal", "type": "template", "format": "json"}),
            )
            .unwrap(),
    );
    assert_eq!(by_genre["total"], 1);
    assert_eq!(by_genre["results"][0]["id"], "tmpl-1");

    let by_date = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "needle_token", "mode": "literal", "since": "2026-09-01", "format": "json"}),
            )
            .unwrap(),
    );
    assert_eq!(by_date["total"], 1);
    assert_eq!(by_date["results"][0]["id"], "task-1");

    let actionable = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "needle_token", "mode": "literal", "actionable_only": true, "format": "json"}),
            )
            .unwrap(),
    );
    assert_eq!(actionable["total"], 1);
    assert_eq!(actionable["results"][0]["id"], "task-1");

    // ids_only, detail=metadata, detail=full + UTF-8 safe max_bytes, format=json.
    let ids_res = server
        .dispatch_tool_sync(
            "search",
            &json!({"query": "needle_token", "mode": "literal", "ids_only": true, "format": "json"}),
        )
        .unwrap();
    let ids_val = structured(ids_res);
    assert_valid_output_schema("search", &ids_val);
    assert_eq!(ids_val["ids"].as_array().unwrap().len(), 3);

    let meta_val = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "needle_token", "mode": "literal", "detail": "metadata", "type": "knowledge", "format": "json"}),
            )
            .unwrap(),
    );
    assert!(meta_val["results"][0].get("snippet").is_none());

    let full_trunc = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "needle_token", "mode": "literal", "detail": "snippet", "max_bytes": 19, "type": "knowledge", "format": "json"}),
            )
            .unwrap(),
    );
    assert_eq!(full_trunc["results"][0]["truncated"], true);
    assert!(full_trunc["results"][0]["snippet"].as_str().unwrap().len() <= 19);
    assert!(full_trunc["results"][0].get("body").is_none());

    // detail="full" is not a search detail level: read bodies with get_document / get_task.
    let full_err = server
        .dispatch_tool_sync(
            "search",
            &json!({"query": "needle_token", "mode": "literal", "detail": "full", "format": "json"}),
        )
        .expect_err("literal search must reject detail=full");
    assert!(full_err.message.contains("get_document"));
}

#[test]
fn test_resolve_prompt_extracts_inline_refs_without_spurious_unknown_sentence() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(
        root.join("notes/arch-guide.md"),
        "---\nid: arch-guide\ntitle: System Architecture Guide\ntype: knowledge\n---\n\nBody.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/task-42.md"),
        "---\nid: task_42ab\ntitle: Fix Lookup\ntype: task\nstatus: ready\n---\n\nBody.\n",
    )
    .unwrap();

    let server = make_server(root, true);

    // Multi-word prose with wikilink and inline ID emits NO whole-sentence "unknown" entry.
    let res = structured(
        server
            .dispatch_tool_sync(
                "resolve",
                &json!({
                    "prompt": "Please review [[arch-guide]] and task_42ab before opening the PR."
                }),
            )
            .unwrap(),
    );
    let entries = res["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "expected only inline refs: {entries:?}");
    assert!(entries
        .iter()
        .any(|e| e["id"] == "arch-guide" && e["state"] == "exact"));
    assert!(entries
        .iter()
        .any(|e| e["id"] == "task_42ab" && e["state"] == "exact"));

    // Multi-word prose with no references emits zero entries.
    let empty = structured(
        server
            .dispatch_tool_sync(
                "resolve",
                &json!({"prompt": "How should we structure the upcoming release checklist?"}),
            )
            .unwrap(),
    );
    assert_eq!(empty["entries"].as_array().unwrap().len(), 0);

    // Exact multi-word title still resolves as "title".
    let by_title = structured(
        server
            .dispatch_tool_sync("resolve", &json!({"prompt": "System Architecture Guide"}))
            .unwrap(),
    );
    assert_eq!(by_title["entries"][0]["state"], "title");
    assert_eq!(by_title["entries"][0]["id"], "arch-guide");
}

#[test]
fn test_locate_strictly_enforces_domain_and_abstains_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("engineering")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();

    // Global untagged index router pointing to an untagged note outside "engineering".
    std::fs::write(
        root.join("notes/idx-global.md"),
        "---\nid: idx-global\ntitle: Global Router\ntype: index\n---\n\n## Misc\n- Quantum calibration guide -> [[untagged-item]]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/untagged-item.md"),
        "---\nid: untagged-item\ntitle: Untagged Item Note\ntype: knowledge\n---\n\nQuantum widget calibration notes.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("engineering/idx-eng.md"),
        "---\nid: idx-eng\ntitle: Engineering Index\ntype: index\nproject: engineering\n---\n\n## Guides\n- See also -> [[untagged-item]]\n",
    )
    .unwrap();

    let server = make_server(root, true);

    // Domain-scoped locate must NOT leak untagged-item even via idx-eng or idx-global.
    let scoped = structured(
        server
            .dispatch_tool_sync(
                "locate",
                &json!({"query": "quantum widget calibration", "domain": "engineering"}),
            )
            .unwrap(),
    );
    assert_valid_output_schema("locate", &scoped);
    assert!(scoped["canonical_id"].is_null(), "got: {scoped}");
    assert_eq!(scoped["abstained"], true);
    assert_eq!(scoped["candidates"].as_array().unwrap().len(), 0);

    // Unrelated query with no domain abstains cleanly instead of returning weak fallback hits.
    let unrelated = structured(
        server
            .dispatch_tool_sync(
                "locate",
                &json!({"query": "sourdough fermentation temperature"}),
            )
            .unwrap(),
    );
    assert_valid_output_schema("locate", &unrelated);
    assert!(unrelated["canonical_id"].is_null(), "got: {unrelated}");
    assert_eq!(unrelated["abstained"], true);
    assert_eq!(unrelated["candidates"].as_array().unwrap().len(), 0);
}

#[test]
fn test_locate_abstains_on_incidental_body_overlaps_and_substrings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::create_dir_all(root.join("contacts")).unwrap();

    // Index router linking to a large inventory note and a contact record that each share
    // only incidental tokens or partial substrings with an off-topic multi-word query.
    std::fs::write(
        root.join("notes/idx-supplies.md"),
        "---\nid: idx-supplies\ntitle: Workshop Supplies Index\ntype: index\n---\n\n## Inventory\n- Hardware and fasteners -> [[inv-hardware]]\n- Vendor directory -> [[contact-vendor]]\n- Calibration manual -> [[doc-calibration]]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/inv-hardware.md"),
        "---\nid: inv-hardware\ntitle: Workshop Inventory 2024\ntype: work\n---\n\n| Item | Notes |\n|---|---|\n| Heavy brass bolt M8 | Drawer 2 |\n| Canvas apron | Bench |\n",
    )
    .unwrap();
    std::fs::write(
        root.join("contacts/contact-vendor.md"),
        "---\nid: contact-vendor\ntitle: Sam Rivera\ntype: contact\n---\n\nSupplies compassionate support for local clubs.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/doc-calibration.md"),
        "---\nid: doc-calibration\ntitle: Optical Bench Alignment Guide\ntype: knowledge\n---\n\n## Laser Zeroing\nAlign the optical bench mirror axis and verify alignment tolerances.\n",
    )
    .unwrap();

    let server = make_server(root, true);

    // 1. Off-topic 5-word query where two tokens ("heavy", "brass") appear incidentally in an
    //    indexed inventory body (2/5 < ceil(0.75 * 5) = 4) must abstain cleanly.
    let off_topic = structured(
        server
            .dispatch_tool_sync(
                "locate",
                &json!({"query": "maritime astrolabe heavy brass bezel"}),
            )
            .unwrap(),
    );
    assert_valid_output_schema("locate", &off_topic);
    assert!(off_topic["canonical_id"].is_null(), "got: {off_topic}");
    assert_eq!(off_topic["abstained"], true);
    assert!(
        off_topic["candidates"].as_array().unwrap().is_empty(),
        "incidental 2/5 body overlap must not defeat abstention: {off_topic}"
    );

    // 2. Single-term substring-only collision ("compass" inside "compassionate") must not match.
    let substring_only = structured(
        server
            .dispatch_tool_sync("locate", &json!({"query": "compass"}))
            .unwrap(),
    );
    assert_valid_output_schema("locate", &substring_only);
    assert_eq!(substring_only["abstained"], true, "got: {substring_only}");
    assert!(substring_only["candidates"].as_array().unwrap().is_empty());

    // 3. Genuine multi-term query still routes cleanly through the index router to the canonical doc.
    let on_topic = structured(
        server
            .dispatch_tool_sync(
                "locate",
                &json!({"query": "optical bench alignment calibration"}),
            )
            .unwrap(),
    );
    assert_valid_output_schema("locate", &on_topic);
    assert_eq!(on_topic["abstained"], false, "got: {on_topic}");
    assert_eq!(on_topic["canonical_id"], "doc-calibration");
    let routed: Vec<&str> = on_topic["routed_through"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(routed.contains(&"idx-supplies"), "got: {on_topic}");

    // 4. Exact document ID lookup continues to resolve cleanly.
    let by_id = structured(
        server
            .dispatch_tool_sync("locate", &json!({"query": "inv-hardware"}))
            .unwrap(),
    );
    assert_valid_output_schema("locate", &by_id);
    assert_eq!(by_id["abstained"], false, "got: {by_id}");
    assert_eq!(by_id["canonical_id"], "inv-hardware");

    // 5. Stopword-only queries (`Q == 0`) abstain cleanly instead of matching body stopwords.
    for stopword_q in ["what is it", "how to", "a"] {
        let res = structured(
            server
                .dispatch_tool_sync("locate", &json!({"query": stopword_q}))
                .unwrap(),
        );
        assert_valid_output_schema("locate", &res);
        assert_eq!(res["abstained"], true, "query={stopword_q} got: {res}");
        assert!(res["candidates"].as_array().unwrap().is_empty());
    }
}

#[test]
fn test_locate_multi_router_route_gating_pre_status_floor_and_edge_cases() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();

    // Two routers linking to the same target `doc-target`:
    // - `idx-noisy` has a much higher `router_score` (matches all 4 query words elsewhere in
    //   its body) but links to `doc-target` with a non-qualifying 2/4 route (`ctx = {alpha}`).
    // - `idx-precise` has a lower `router_score`, yet its link context supplies `gamma` so the
    //   route reaches 3/4 >= ceil(0.75 * 4) = 3.
    // Per-route gating must retain `doc-target` routed through `idx-precise` rather than letting
    // `idx-noisy` win `cand_map` and get evicted.
    std::fs::write(
        root.join("notes/idx-noisy.md"),
        "---\nid: idx-noisy\ntitle: Broad Hub\ntype: index\n---\n\n## Overview\nAlpha beta gamma delta summary notes.\n\n## Links\n- Alpha reference -> [[doc-target]]\n- Beta reference -> [[doc-target]]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/idx-precise.md"),
        "---\nid: idx-precise\ntitle: Focused Hub\ntype: index\n---\n\n## Links\n- Gamma protocol -> [[doc-target]]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/doc-target.md"),
        "---\nid: doc-target\ntitle: Target Note\ntype: knowledge\nalias: [target-canon]\n---\n\nAlpha and beta specifications.\n",
    )
    .unwrap();

    // Two-term hyphenated compound doc + non-ASCII case variant doc + `done` unindexed doc
    // for Phase B pre-status floor check.
    std::fs::write(
        root.join("notes/doc-hyphen.md"),
        "---\nid: doc-hyphen\ntitle: Cross Encoder Notes\ntype: knowledge\n---\n\nCross encoder scoring rules and café diagnostics.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/doc-done-phase-b.md"),
        "---\nid: doc-done-phase-b\ntitle: Quartz Prism Spectrometer Calibration\ntype: task\nstatus: done\n---\n\nQuartz prism spectrometer calibration quartz prism spectrometer calibration.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/doc-done-phase-b-secondary.md"),
        "---\nid: doc-done-phase-b-secondary\ntitle: Lab Log Entry\ntype: task\nstatus: done\n---\n\nRecorded one quartz prism spectrometer calibration run.\n",
    )
    .unwrap();

    let server = make_server(root, true);

    // 1. Multi-router per-route gating retains `doc-target` via `idx-precise`.
    let multi = structured(
        server
            .dispatch_tool_sync("locate", &json!({"query": "alpha beta gamma delta"}))
            .unwrap(),
    );
    assert_valid_output_schema("locate", &multi);
    assert_eq!(multi["abstained"], false, "got: {multi}");
    assert_eq!(multi["canonical_id"], "doc-target", "got: {multi}");
    let routed: Vec<&str> = multi["routed_through"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(
        routed,
        vec!["idx-precise"],
        "qualifying route must survive and carry idx-precise provenance: {multi}"
    );

    // 2. Alias lookup resolves cleanly.
    let by_alias = structured(
        server
            .dispatch_tool_sync("locate", &json!({"query": "target-canon"}))
            .unwrap(),
    );
    assert_eq!(by_alias["abstained"], false, "got: {by_alias}");
    assert_eq!(by_alias["canonical_id"], "doc-target");

    // 3. Hyphenated compound matches spaced variant (2/2) while rejecting partial (1/2) dense-silent.
    let hyphen_hit = structured(
        server
            .dispatch_tool_sync("locate", &json!({"query": "cross-encoder"}))
            .unwrap(),
    );
    assert_eq!(hyphen_hit["abstained"], false, "got: {hyphen_hit}");
    assert_eq!(hyphen_hit["canonical_id"], "doc-hyphen");

    let hyphen_partial = structured(
        server
            .dispatch_tool_sync("locate", &json!({"query": "cross submarine"}))
            .unwrap(),
    );
    assert_eq!(hyphen_partial["abstained"], true, "got: {hyphen_partial}");

    // 4. Non-ASCII case variant ("Café diagnostics") matches and receives the +0.5 whole-phrase bonus
    //    (compare against reversed word order "diagnostics Café" which shares both terms without the phrase).
    let unicode_hit = structured(
        server
            .dispatch_tool_sync("locate", &json!({"query": "Café diagnostics"}))
            .unwrap(),
    );
    let unicode_non_phrase = structured(
        server
            .dispatch_tool_sync("locate", &json!({"query": "diagnostics Café"}))
            .unwrap(),
    );
    assert_eq!(unicode_hit["abstained"], false, "got: {unicode_hit}");
    assert_eq!(unicode_hit["canonical_id"], "doc-hyphen");
    assert_eq!(unicode_non_phrase["canonical_id"], "doc-hyphen");
    let phrase_score = unicode_hit["candidates"][0]["score"].as_f64().unwrap();
    let non_phrase_score = unicode_non_phrase["candidates"][0]["score"]
        .as_f64()
        .unwrap();
    assert!(
        phrase_score > non_phrase_score + 0.4,
        "Unicode case-folded exact phrase must earn +0.5 bonus: phrase={phrase_score} vs non_phrase={non_phrase_score}"
    );

    // 5. Phase B pre-status floor: `done` tasks (`m_status = 0.60`, not linked by any index)
    //    matching all 4 terms survive on pre-status >= DEFAULT_FUSED_SEARCH_FLOOR (0.20) even
    //    when a secondary `done` match sits below 0.20 post-status.
    let done_phase_b = structured(
        server
            .dispatch_tool_sync(
                "locate",
                &json!({"query": "quartz prism spectrometer calibration"}),
            )
            .unwrap(),
    );
    assert_eq!(done_phase_b["abstained"], false, "got: {done_phase_b}");
    assert_eq!(done_phase_b["canonical_id"], "doc-done-phase-b");
    let done_ids: Vec<&str> = done_phase_b["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["id"].as_str())
        .collect();
    assert!(
        done_ids.contains(&"doc-done-phase-b-secondary"),
        "secondary done doc clearing pre-status floor must not be dropped by post-status 0.20 check: {done_phase_b}"
    );
}

#[tokio::test]
async fn test_hydrate_execute_tool_call_outer_budget_timeout_returns_overloaded() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(
        root.join("notes/proj-note.md"),
        "---\nid: proj-note\ntitle: Project Notes\ntype: knowledge\n---\n\nProject context body.\n",
    )
    .unwrap();

    let docs: Vec<_> = mem::pkb::scan_directory(root)
        .into_iter()
        .filter_map(|p| parse_file_relative(&p, root))
        .collect();
    let graph = Arc::new(RwLock::new(GraphStore::build(&docs, root)));
    let embedder = Arc::new(Embedder::new_dummy());
    let dim = embedder.encode_query("seed").unwrap().len();
    let mut raw_store = VectorStore::new(dim);
    for doc in &docs {
        let embs = vec![embedder.encode_query(&doc.embedding_text()).unwrap()];
        raw_store.insert_precomputed(doc, vec![doc.embedding_text()], embs);
    }
    let store = Arc::new(RwLock::new(raw_store));
    let server = PkbSearchServer::new(
        store.clone(),
        embedder,
        root.to_path_buf(),
        root.join("db.bin"),
        graph,
    );

    // Invalid hydrate arguments bypass outer timeout and return INVALID_PARAMS.
    let missing_prompt = server
        .execute_tool_call("hydrate", &json!({"budget_ms": 50}), None, None)
        .await
        .expect("INVALID_PARAMS is returned as CallToolResult::error");
    assert_eq!(missing_prompt.is_error, Some(true));

    let bad_budget = server
        .execute_tool_call(
            "hydrate",
            &json!({"prompt": "find project notes", "budget_ms": "bad"}),
            None,
            None,
        )
        .await
        .expect("INVALID_PARAMS is returned as CallToolResult::error");
    assert_eq!(bad_budget.is_error, Some(true));

    // Hold store write lock on a helper thread so foreground hydrate blocks on acquire_store_read().
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let lock_store = store.clone();
    let locker = std::thread::spawn(move || {
        let _guard = lock_store.write();
        locked_tx.send(()).unwrap();
        let _ = release_rx.recv_timeout(std::time::Duration::from_secs(1));
    });
    locked_rx.recv().unwrap();

    let started = std::time::Instant::now();
    let res = server
        .execute_tool_call(
            "hydrate",
            &json!({"prompt": "find project notes", "budget_ms": 60, "prompt_kind": "user"}),
            None,
            None,
        )
        .await
        .expect("hydrate outer timeout must return overloaded abstention, not Err");
    let elapsed = started.elapsed();

    let _ = release_tx.send(());
    locker.join().unwrap();

    assert!(
        elapsed < std::time::Duration::from_millis(500),
        "hydrate should abort near 60ms budget instead of waiting for lock release, took {elapsed:?}"
    );
    assert_ne!(res.is_error, Some(true));
    let text: String = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(
        !text.is_empty(),
        "outer-timeout abstaining hydrate must emit non-empty JSON text"
    );
    let text_json: serde_json::Value =
        serde_json::from_str(&text).expect("valid abstention JSON text");
    assert_eq!(text_json["abstained"], true);
    assert_eq!(text_json["reason"], "overloaded");
    assert_eq!(text_json["reranker_loaded"], false);
    assert!(text_json.get("reranker_reason").is_some());

    let payload = structured(res);
    assert_valid_output_schema("hydrate", &payload);
    assert_eq!(payload["abstained"], true);
    assert_eq!(payload["reason"], "overloaded");
    assert_eq!(payload["degraded"], true);
    assert_eq!(payload["brief"], "");
    assert_eq!(payload["count"], 0);
    assert_eq!(payload["items"], json!([]));
    assert_eq!(payload["ranking"], "none");
    assert_eq!(payload["prompt_kind"], "user");
    assert!(payload.get("reranker_reason").is_some());
}

#[test]
fn test_automatic_reconcile_never_embeds_into_an_empty_vector_store() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(
        root.join("notes/note-a.md"),
        "---\nid: note-a\ntitle: Note Alpha\ntype: knowledge\n---\n\nAlpha body.\n",
    )
    .unwrap();
    let server = make_server(root, false);
    assert!(!server.has_indexed_vectors());

    // An external disk change makes `ensure_graph_fresh` rebuild the graph,
    // which schedules a vector reconcile. On an empty store that must be a
    // no-op so the server stays fail-closed with `index_empty`.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(
        root.join("notes/note-b.md"),
        "---\nid: note-b\ntitle: Note Beta\ntype: knowledge\n---\n\nBeta body.\n",
    )
    .unwrap();
    server
        .dispatch_tool_sync("list_documents", &json!({}))
        .expect("list_documents should succeed on an unindexed server");
    server.schedule_vector_reconcile();
    std::thread::sleep(std::time::Duration::from_millis(300));

    assert!(
        !server.has_indexed_vectors(),
        "automatic reconcile must not embed into an empty vector store"
    );
    let err = server
        .dispatch_tool_sync("search", &json!({"query": "beta"}))
        .expect_err("unindexed server must still fail closed");
    assert!(err.message.contains("index_empty"), "got: {}", err.message);
}

#[test]
fn test_orphan_eviction_keeps_entries_moved_since_the_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(
        root.join("notes/note-a.md"),
        "---\nid: note-a\ntitle: Note Alpha\ntype: knowledge\n---\n\nAlpha body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/note-gone.md"),
        "---\nid: note-gone\ntitle: Note Gone\ntype: knowledge\n---\n\nGone body.\n",
    )
    .unwrap();
    let server = make_server(root, true);
    let gone_path = "notes/note-gone.md".to_string();

    // Stale snapshot: note-a was seen at an old path that is now orphaned,
    // but the live entry has since moved to `notes/note-a.md`.
    let stale = mem::vectordb::OrphanedIndexEntry {
        id: "note-a".to_string(),
        title: "Note Alpha".to_string(),
        doc_type: Some("knowledge".to_string()),
        path: "notes/old-location.md".to_string(),
    };
    let genuine = mem::vectordb::OrphanedIndexEntry {
        id: "note-gone".to_string(),
        title: "Note Gone".to_string(),
        doc_type: Some("knowledge".to_string()),
        path: gone_path,
    };
    let evicted = server.evict_orphans_if_unchanged(vec![stale, genuine]);
    assert_eq!(
        evicted, 1,
        "only the entry still at its orphaned path is evicted"
    );

    let res = structured(
        server
            .dispatch_tool_sync("resolve", &json!({"ids": ["note-a"]}))
            .unwrap(),
    );
    assert_ne!(
        res["entries"][0]["state"], "deleted",
        "a moved entry must not be reported deleted: {res}"
    );
    let status = structured(server.dispatch_tool_sync("status", &json!({})).unwrap());
    assert_eq!(status["index"]["vector_count"], 1);
}

#[test]
fn test_create_task_accepts_spec_named_creation_statuses() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    let server = make_server(root, true);

    for status in ["queued", "review", "someday"] {
        server
            .dispatch_tool_sync(
                "create_task",
                &json!({"title": format!("Task created as {status}"), "slug": format!("created-{status}"), "status": status}),
            )
            .unwrap_or_else(|e| panic!("create_task(status={status}) must succeed: {e:?}"));
    }
    let err = server
        .dispatch_tool_sync(
            "create_task",
            &json!({"title": "Bad status", "slug": "bad-status", "status": "bogus"}),
        )
        .expect_err("an unknown status must be rejected");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(err.message.contains("status"));
}

#[tokio::test]
async fn test_list_documents_fields_schema_enumerates_valid_fields() {
    let expected = [
        "alias",
        "aliases",
        "description",
        "genre",
        "id",
        "modified",
        "parent",
        "project",
        "status",
        "tags",
        "title",
        "type",
    ];
    let tools = PkbSearchServer::get_published_tools();
    let list_docs = tools
        .iter()
        .find(|t| t.name == "list_documents")
        .expect("list_documents must be published");
    let schema = serde_json::to_value(list_docs.input_schema.as_ref()).unwrap();
    let enum_vals: Vec<String> = schema
        .pointer("/properties/fields/items/enum")
        .and_then(|v| v.as_array())
        .expect("list_documents.inputSchema.properties.fields.items.enum must be present")
        .iter()
        .map(|v| v.as_str().expect("enum entry must be string").to_string())
        .collect();
    assert_eq!(enum_vals, expected);

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(
        root.join("notes/sample-note.md"),
        "---\nid: sample-note\ntitle: Sample Note\ntype: knowledge\nproject: engineering\n---\n\nBody.\n",
    )
    .unwrap();
    let server = make_server(root, true);

    let err = server
        .dispatch_tool_sync("list_documents", &json!({"fields": ["permalink"]}))
        .expect_err("fields=['permalink'] must be rejected");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    assert!(
        err.message.contains("permalink"),
        "error must name offending field: {}",
        err.message
    );
    for field in expected {
        assert!(
            err.message.contains(field),
            "error must list valid field '{field}': {}",
            err.message
        );
    }

    let exec_err = server
        .execute_tool_call(
            "list_documents",
            &json!({"fields": ["permalink"]}),
            None,
            None,
        )
        .await
        .expect("execute_tool_call returns isError result");
    assert_eq!(exec_err.is_error, Some(true));
    let exec_text = text_of(&exec_err);
    assert!(exec_text.contains("permalink"), "exec error: {exec_text}");

    // Comma-separated string form remains accepted.
    let ok = structured(
        server
            .dispatch_tool_sync("list_documents", &json!({"fields": "id,title"}))
            .expect("comma-separated fields string must succeed"),
    );
    assert_eq!(ok["total"], 1);
    assert_eq!(ok["documents"][0]["id"], "sample-note");
    assert_eq!(ok["documents"][0]["title"], "Sample Note");
}

#[tokio::test]
async fn test_list_documents_and_search_reject_type_project() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(
        root.join("tasks/task-eng.md"),
        "---\nid: task-eng\ntitle: Engineering Test Task\ntype: task\nstatus: ready\nproject: engineering\n---\n\nTest task body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/note-res.md"),
        "---\nid: note-res\ntitle: Research Test Note\ntype: knowledge\nstatus: active\nproject: research\n---\n\nTest note body.\n",
    )
    .unwrap();
    let server = make_server(root, true);

    let bad_types = [
        "project",
        "PROJECT",
        "=project",
        "!project",
        "!=project",
        "knowledge,project",
    ];
    for bad in bad_types {
        // list_documents
        let ld_err = server
            .dispatch_tool_sync("list_documents", &json!({"type": bad}))
            .expect_err(&format!("list_documents(type={bad:?}) must be rejected"));
        assert_eq!(ld_err.code, ErrorCode::INVALID_PARAMS);
        assert!(ld_err.message.contains("type"), "{}", ld_err.message);
        assert!(ld_err.message.contains("project"), "{}", ld_err.message);
        assert!(
            ld_err.message.contains("index, knowledge, work, workflow, contact, task, target, log"),
            "{}",
            ld_err.message
        );
        let ld_exec = server
            .execute_tool_call("list_documents", &json!({"type": bad}), None, None)
            .await
            .expect("execute_tool_call returns isError result");
        assert_eq!(ld_exec.is_error, Some(true));

        // search (hybrid)
        let sh_err = server
            .dispatch_tool_sync("search", &json!({"query": "test", "type": bad}))
            .expect_err(&format!("search(hybrid, type={bad:?}) must be rejected"));
        assert_eq!(sh_err.code, ErrorCode::INVALID_PARAMS);
        assert!(sh_err.message.contains("project"), "{}", sh_err.message);
        assert!(sh_err.message.contains("list_documents"), "{}", sh_err.message);
        let sh_exec = server
            .execute_tool_call("search", &json!({"query": "test", "type": bad}), None, None)
            .await
            .expect("execute_tool_call returns isError result");
        assert_eq!(sh_exec.is_error, Some(true));

        // search (literal)
        let sl_err = server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "test", "mode": "literal", "type": bad}),
            )
            .expect_err(&format!("search(literal, type={bad:?}) must be rejected"));
        assert_eq!(sl_err.code, ErrorCode::INVALID_PARAMS);
        assert!(sl_err.message.contains("project"), "{}", sl_err.message);
        let sl_exec = server
            .execute_tool_call(
                "search",
                &json!({"query": "test", "mode": "literal", "type": bad}),
                None,
                None,
            )
            .await
            .expect("execute_tool_call returns isError result");
        assert_eq!(sl_exec.is_error, Some(true));
    }

    // Filtering by the `project` parameter still works accurately.
    let by_proj = structured(
        server
            .dispatch_tool_sync(
                "list_documents",
                &json!({"project": "engineering", "format": "json"}),
            )
            .expect("list_documents(project='engineering') must succeed"),
    );
    assert_eq!(by_proj["total"], 1);
    assert_eq!(by_proj["documents"][0]["id"], "task-eng");
}

#[tokio::test]
async fn test_search_and_list_documents_type_schema_documents_valid_types_and_syntax() {
    let tools = PkbSearchServer::get_published_tools();
    for tool_name in ["search", "list_documents"] {
        let tool = tools
            .iter()
            .find(|t| t.name == tool_name)
            .unwrap_or_else(|| panic!("{tool_name} must be published"));
        let schema = serde_json::to_value(tool.input_schema.as_ref()).unwrap();
        jsonschema::draft202012::new(&schema)
            .unwrap_or_else(|e| panic!("{tool_name} inputSchema failed Draft 2020-12: {e}"));

        let type_prop = schema
            .pointer("/properties/type")
            .unwrap_or_else(|| panic!("{tool_name} missing properties.type"));
        assert_eq!(type_prop["type"], "string", "{tool_name}: {type_prop}");
        assert!(
            type_prop.get("enum").is_none(),
            "{tool_name} properties.type must not set strict top-level enum: {type_prop}"
        );

        let examples: Vec<String> = type_prop["examples"]
            .as_array()
            .unwrap_or_else(|| panic!("{tool_name} properties.type.examples missing"))
            .iter()
            .map(|v| v.as_str().expect("example must be string").to_string())
            .collect();
        let expected_types: Vec<String> = mem::graph::VALID_NODE_TYPES
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(examples, expected_types, "{tool_name} type examples");

        let desc = type_prop["description"]
            .as_str()
            .unwrap_or_else(|| panic!("{tool_name} properties.type.description missing"));
        for t in mem::graph::VALID_NODE_TYPES {
            assert!(
                desc.contains(t),
                "{tool_name} type description missing '{t}': {desc}"
            );
        }
        assert!(
            desc.contains("project"),
            "{tool_name} type description must warn about project: {desc}"
        );
        for syntax in ["comma", "=exact", "!negate", "!=exact-negate"] {
            assert!(
                desc.contains(syntax),
                "{tool_name} type description missing syntax '{syntax}': {desc}"
            );
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(
        root.join("tasks/task-one.md"),
        "---\nid: task-one\ntitle: Filter Syntax Task\ntype: task\nstatus: ready\n---\n\nFilter syntax needle.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/note-one.md"),
        "---\nid: note-one\ntitle: Filter Syntax Note\ntype: knowledge\n---\n\nFilter syntax needle.\n",
    )
    .unwrap();
    let server = make_server(root, true);

    for expr in ["knowledge,task", "!task", "!=task", "=knowledge", "note"] {
        server
            .dispatch_tool_sync("list_documents", &json!({"type": expr, "format": "json"}))
            .unwrap_or_else(|e| panic!("list_documents(type={expr:?}) failed: {e:?}"));
        server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "needle", "type": expr, "format": "json"}),
            )
            .unwrap_or_else(|e| panic!("search(hybrid, type={expr:?}) failed: {e:?}"));
        server
            .dispatch_tool_sync(
                "search",
                &json!({"query": "needle", "mode": "literal", "type": expr, "format": "json"}),
            )
            .unwrap_or_else(|e| panic!("search(literal, type={expr:?}) failed: {e:?}"));
    }
}

#[tokio::test]
async fn test_list_tasks_status_schema_enumerates_valid_statuses() {
    let tools = PkbSearchServer::get_published_tools();
    let list_tasks = tools
        .iter()
        .find(|t| t.name == "list_tasks")
        .expect("list_tasks must be published");
    let schema = serde_json::to_value(list_tasks.input_schema.as_ref()).unwrap();
    jsonschema::draft202012::new(&schema)
        .unwrap_or_else(|e| panic!("list_tasks inputSchema failed Draft 2020-12: {e}"));

    let enum_vals: Vec<String> = schema
        .pointer("/properties/status/items/enum")
        .and_then(|v| v.as_array())
        .expect("list_tasks.inputSchema.properties.status.items.enum must be present")
        .iter()
        .map(|v| v.as_str().expect("enum entry must be string").to_string())
        .collect();
    let expected: Vec<String> = mem::graph::VALID_STATUSES
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(enum_vals, expected);

    let desc = schema
        .pointer("/properties/status/description")
        .and_then(|v| v.as_str())
        .expect("list_tasks.inputSchema.properties.status.description must be present");
    assert!(
        desc.contains("active") && desc.contains("blocked"),
        "status description must warn against computed states 'active' and 'blocked': {desc}"
    );

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::write(
        root.join("tasks/t-ready.md"),
        "---\nid: t-ready\ntitle: Ready Task\ntype: task\nstatus: ready\n---\n\nReady.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/t-wip.md"),
        "---\nid: t-wip\ntitle: WIP Task\ntype: task\nstatus: in_progress\n---\n\nWIP.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("tasks/t-inbox.md"),
        "---\nid: t-inbox\ntitle: Inbox Task\ntype: task\nstatus: inbox\n---\n\nInbox.\n",
    )
    .unwrap();
    let server = make_server(root, true);

    for bad_args in [json!({"status": "active"}), json!({"status": ["active"]})] {
        let err = server
            .dispatch_tool_sync("list_tasks", &bad_args)
            .expect_err(&format!("list_tasks({bad_args}) must be rejected"));
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        assert!(err.message.contains("active"), "{}", err.message);
        for st in mem::graph::VALID_STATUSES {
            assert!(
                err.message.contains(st),
                "error for {bad_args} must list valid status '{st}': {}",
                err.message
            );
        }

        let exec_err = server
            .execute_tool_call("list_tasks", &bad_args, None, None)
            .await
            .expect("execute_tool_call returns isError result");
        assert_eq!(exec_err.is_error, Some(true));
        let exec_text = text_of(&exec_err);
        assert!(exec_text.contains("active"), "exec error: {exec_text}");
    }

    let single = structured(
        server
            .dispatch_tool_sync("list_tasks", &json!({"status": "ready", "format": "json"}))
            .expect("single status string must succeed"),
    );
    assert_eq!(single["total"], 1);
    assert_eq!(single["tasks"][0]["id"], "t-ready");

    let csv = structured(
        server
            .dispatch_tool_sync(
                "list_tasks",
                &json!({"status": "ready,in_progress", "format": "json"}),
            )
            .expect("comma-separated status string must succeed"),
    );
    assert_eq!(csv["total"], 2);
    let csv_ids: std::collections::BTreeSet<&str> = csv["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(csv_ids, ["t-ready", "t-wip"].into_iter().collect());

    let arr = structured(
        server
            .dispatch_tool_sync(
                "list_tasks",
                &json!({"status": ["ready", "in_progress"], "format": "json"}),
            )
            .expect("status array must succeed"),
    );
    assert_eq!(arr["total"], 2);
    let arr_ids: std::collections::BTreeSet<&str> = arr["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert_eq!(arr_ids, ["t-ready", "t-wip"].into_iter().collect());
}

#[tokio::test]
async fn test_get_task_fields_schema_enumerates_valid_fields() {
    let expected = [
        "blocked",
        "blocks",
        "blocks_count",
        "body",
        "body_bytes",
        "children",
        "children_count",
        "classification",
        "closes",
        "contributed_by",
        "contributed_by_count",
        "contributes_to",
        "days_until_due",
        "depends_on",
        "display",
        "explanation",
        "flow",
        "frontmatter",
        "goals",
        "id",
        "links_in",
        "links_in_count",
        "links_out",
        "lint_warnings",
        "next_body_offset",
        "parent",
        "parse_warnings",
        "project",
        "routes",
        "routes_truncated",
        "salience",
        "soft_blocks",
        "soft_blocks_count",
        "status",
        "subtasks",
        "subtasks_count",
        "title",
        "truncated",
    ];
    let tools = PkbSearchServer::get_published_tools();
    let get_task = tools
        .iter()
        .find(|t| t.name == "get_task")
        .expect("get_task must be published");
    let schema = serde_json::to_value(get_task.input_schema.as_ref()).unwrap();
    jsonschema::draft202012::new(&schema)
        .unwrap_or_else(|e| panic!("get_task inputSchema failed Draft 2020-12: {e}"));

    let enum_vals: Vec<String> = schema
        .pointer("/properties/fields/items/enum")
        .and_then(|v| v.as_array())
        .expect("get_task.inputSchema.properties.fields.items.enum must be present")
        .iter()
        .map(|v| v.as_str().expect("enum entry must be string").to_string())
        .collect();
    assert_eq!(enum_vals, expected);

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::write(
        root.join("tasks/sample-task.md"),
        "---\nid: sample-task\ntitle: Sample Task\ntype: task\nstatus: ready\n---\n\nTask body.\n",
    )
    .unwrap();
    let server = make_server(root, true);

    for bad_args in [
        json!({"id": "sample-task", "fields": ["closed", "modified"]}),
        json!({"id": "sample-task", "fields": "closed,modified"}),
    ] {
        let err = server
            .dispatch_tool_sync("get_task", &bad_args)
            .expect_err(&format!("get_task({bad_args}) must be rejected"));
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        assert!(
            err.message.contains("closed"),
            "error must name offending field: {}",
            err.message
        );
        for field in expected {
            assert!(
                err.message.contains(field),
                "error must list valid field '{field}': {}",
                err.message
            );
        }

        let exec_err = server
            .execute_tool_call("get_task", &bad_args, None, None)
            .await
            .expect("execute_tool_call returns isError result");
        assert_eq!(exec_err.is_error, Some(true));
        let exec_text = text_of(&exec_err);
        assert!(exec_text.contains("closed"), "exec error: {exec_text}");
    }

    let ok_arr = structured(
        server
            .dispatch_tool_sync(
                "get_task",
                &json!({"id": "sample-task", "fields": ["id", "status", "title"]}),
            )
            .expect("get_task fields array must succeed"),
    );
    assert_eq!(ok_arr["id"], "sample-task");
    assert_eq!(ok_arr["status"], "ready");
    assert_eq!(ok_arr["title"], "Sample Task");
    assert!(ok_arr.get("body").is_none());

    let ok_csv = structured(
        server
            .dispatch_tool_sync(
                "get_task",
                &json!({"id": "sample-task", "fields": "id,status"}),
            )
            .expect("get_task comma-separated fields must succeed"),
    );
    assert_eq!(ok_csv["id"], "sample-task");
    assert_eq!(ok_csv["status"], "ready");
    assert!(ok_csv.get("title").is_none());
}
