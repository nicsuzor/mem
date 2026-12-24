//! TDD integration tests for MCP read bounds, pagination (`next_offset` / `body_offset`),
//! batch `ids` caps, `search` rejecting `detail: "full"`,
//! uncapped `export_graph(allow_full=true)`, and removal of structured `contact` PII fields.

use mem::embeddings::Embedder;
use mem::graph_store::GraphStore;
use mem::mcp_server::PkbSearchServer;
use mem::pkb::parse_file_relative;
use mem::vectordb::VectorStore;
use parking_lot::RwLock;
use rmcp::model::{CallToolResult, ErrorCode};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

const CONTACT_PII_PROPS: &[&str] = &[
    "email", "phone", "org", "handle", "orcid", "kind", "name", "url",
];

fn make_server(root: &Path, preserve_legacy_memory_type: bool) -> PkbSearchServer {
    std::fs::write(
        root.join("polecat.yaml"),
        "projects:\n  engineering: {}\n  research: {}\n",
    )
    .unwrap();
    let docs: Vec<_> = mem::pkb::scan_directory_all(root)
        .into_iter()
        .filter_map(|p| {
            let raw = std::fs::read_to_string(&p).ok();
            let mut doc = parse_file_relative(&p, root)?;
            if preserve_legacy_memory_type {
                if let Some(content) = raw {
                    if content.contains("\ntype: memory\n") {
                        doc.doc_type = Some("memory".to_string());
                    }
                }
            }
            Some(doc)
        })
        .collect();
    let graph = GraphStore::build(&docs, root);
    let embedder = Embedder::new_dummy();
    let dim = embedder.encode_query("seed").unwrap().len();
    let mut store = VectorStore::new(dim);
    for doc in &docs {
        let chunks = mem::chunker::chunk_document(&doc.title, doc.doc_type.as_deref(), &doc.body);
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
    PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        root.join("db"),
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
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("expected JSON output, got: {text}"))
}

fn full_text(res: &CallToolResult) -> String {
    res.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_input_schema(name: &str) -> Value {
    let tool = PkbSearchServer::lookup_tool(name)
        .unwrap_or_else(|| panic!("tool '{name}' must exist in tool registry"));
    Value::Object((*tool.input_schema).clone())
}

/// Declared schema maxima are enforced before the handler runs: an over-max
/// value is rejected with `INVALID_PARAMS` rather than silently clamped.
fn assert_over_max_rejected(server: &PkbSearchServer, tool: &str, args: Value) {
    let err = server
        .dispatch_tool_sync(tool, &args)
        .expect_err(&format!("{tool} must reject over-max arguments: {args}"));
    assert_eq!(
        err.code,
        ErrorCode::INVALID_PARAMS,
        "{tool}: {}",
        err.message
    );
    assert!(
        err.message.contains("must be <="),
        "{tool} over-max error must name the bound: {}",
        err.message
    );
}

fn seed_search_docs(root: &Path, count: usize, token: &str) {
    let dir = root.join("notes");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..count {
        let content = format!(
            "---\nid: sdoc-{i:03}\ntitle: Search Target {i:03}\ntype: knowledge\nmodified: 2026-10-01T00:00:00Z\n---\n\nSynthetic body containing {token} entry number {i:03}.\n"
        );
        std::fs::write(dir.join(format!("sdoc-{i:03}.md")), content).unwrap();
    }
}

fn seed_knowledge_docs(root: &Path, count: usize) {
    let dir = root.join("notes");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..count {
        let content = format!(
            "---\nid: doc-{i:03}\ntitle: Synthetic Doc {i:03}\ntype: knowledge\nmodified: 2026-10-01T00:00:00Z\n---\n\nBody for doc {i:03}.\n"
        );
        std::fs::write(dir.join(format!("doc-{i:03}.md")), content).unwrap();
    }
}

fn seed_ready_tasks(root: &Path, count: usize) {
    let dir = root.join("tasks");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..count {
        let content = format!(
            "---\nid: task-{i:03}\ntitle: Synthetic Task {i:03}\ntype: task\nstatus: ready\nmodified: 2026-10-01T00:00:00Z\n---\n\nBody for task {i:03}.\n"
        );
        std::fs::write(dir.join(format!("task-{i:03}.md")), content).unwrap();
    }
}

fn build_multibyte_45kb_body() -> String {
    let mut s = String::with_capacity(46_000);
    s.push('A');
    while s.len() < 32_767 {
        let remaining = 32_767 - s.len();
        if remaining >= 80 {
            s.push_str(&"a".repeat(79));
            s.push('\n');
        } else {
            s.push_str(&"a".repeat(remaining));
        }
    }
    assert_eq!(s.len(), 32_767);
    // 3-byte UTF-8 character straddling byte 32_768 (bytes 32_767..32_770).
    s.push('€');
    s.push_str("—日本語テスト—");
    while s.len() < 44_999 {
        let remaining = 44_999 - s.len();
        if remaining >= 80 {
            s.push_str(&"b".repeat(79));
            s.push('\n');
        } else {
            s.push_str(&"b".repeat(remaining));
        }
    }
    s.push('Z');
    assert_eq!(s.len(), 45_000);
    s
}

// =========================================================================
// 1. search rejects detail: "full" and omits it from schema
// =========================================================================

#[test]
fn test_search_rejects_full_detail_and_omits_from_schema() {
    let schema = tool_input_schema("search");
    let detail_enum = schema["properties"]["detail"]["enum"]
        .as_array()
        .expect("search schema must declare detail.enum");
    assert!(
        !detail_enum.iter().any(|v| v.as_str() == Some("full")),
        "search schema detail.enum must not include 'full': {detail_enum:?}"
    );

    let tmp = tempfile::tempdir().unwrap();
    seed_search_docs(tmp.path(), 3, "alphatoken");
    let server = make_server(tmp.path(), false);

    let err = server
        .dispatch_tool_sync(
            "search",
            &json!({ "query": "alphatoken", "detail": "full", "format": "json" }),
        )
        .expect_err("search with detail='full' must fail");
    assert_eq!(
        err.code,
        ErrorCode::INVALID_PARAMS,
        "expected INVALID_PARAMS, got {:?}: {}",
        err.code,
        err.message
    );
    let msg = err.message.to_ascii_lowercase();
    assert!(
        msg.contains("get_document") && msg.contains("get_task"),
        "error message must point callers to get_document / get_task, got: {}",
        err.message
    );
}

// =========================================================================
// 2. search default & max limit (50) + paging (next_offset)
// =========================================================================

#[test]
fn test_search_schema_limit_max_is_50() {
    let schema = tool_input_schema("search");
    assert_eq!(
        schema["properties"]["limit"]["maximum"].as_u64(),
        Some(50),
        "search schema must declare limit.maximum == 50, got: {}",
        schema["properties"]["limit"]
    );
}

#[test]
fn test_search_hybrid_clamps_limit_and_pages_without_overlap() {
    let tmp = tempfile::tempdir().unwrap();
    seed_search_docs(tmp.path(), 70, "quartzneedle");
    let server = make_server(tmp.path(), false);

    let page1 = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({ "query": "quartzneedle", "limit": 50, "format": "json" }),
            )
            .expect("hybrid search page 1"),
    );
    assert_over_max_rejected(
        &server,
        "search",
        json!({ "query": "quartzneedle", "limit": 200, "format": "json" }),
    );
    let r1 = page1["results"]
        .as_array()
        .expect("results must be an array");
    assert_eq!(
        r1.len(),
        50,
        "hybrid search must return a full page at the max limit of 50"
    );
    assert_eq!(page1["offset"].as_u64(), Some(0));
    assert_eq!(page1["has_more"].as_bool(), Some(true));
    assert_eq!(
        page1["next_offset"].as_u64(),
        Some(50),
        "hybrid search must emit next_offset=50: {page1}"
    );

    let page2 = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({ "query": "quartzneedle", "limit": 50, "offset": 50, "format": "json" }),
            )
            .expect("hybrid search page 2"),
    );
    let r2 = page2["results"]
        .as_array()
        .expect("results must be an array");
    assert_eq!(r2.len(), 20, "second page should return remaining 20 docs");
    assert_eq!(page2["offset"].as_u64(), Some(50));
    assert_eq!(page2["has_more"].as_bool(), Some(false));
    assert!(
        page2.get("next_offset").is_none_or(Value::is_null),
        "final page must have next_offset=null: {page2}"
    );

    let ids1: HashSet<&str> = r1.iter().filter_map(|v| v["id"].as_str()).collect();
    let ids2: HashSet<&str> = r2.iter().filter_map(|v| v["id"].as_str()).collect();
    assert!(
        ids1.is_disjoint(&ids2),
        "hybrid search pages must not overlap"
    );
    assert_eq!(ids1.len() + ids2.len(), 70);

    // Default limit (omitted) is also bounded <= 50 and exposes paging metadata.
    let default_page = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({ "query": "quartzneedle", "format": "json" }),
            )
            .expect("hybrid search default limit"),
    );
    let rd = default_page["results"].as_array().unwrap();
    assert!(!rd.is_empty() && rd.len() <= 50);
    assert_eq!(default_page["offset"].as_u64(), Some(0));
    assert_eq!(default_page["has_more"].as_bool(), Some(true));
    assert_eq!(default_page["next_offset"].as_u64(), Some(rd.len() as u64));
}

#[test]
fn test_search_literal_clamps_limit_and_pages_without_overlap() {
    let tmp = tempfile::tempdir().unwrap();
    seed_search_docs(tmp.path(), 70, "cobaltspindle");
    let server = make_server(tmp.path(), false);

    let page1 = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({
                    "query": "cobaltspindle",
                    "mode": "literal",
                    "limit": 50,
                    "format": "json"
                }),
            )
            .expect("literal search page 1"),
    );
    assert_over_max_rejected(
        &server,
        "search",
        json!({ "query": "cobaltspindle", "mode": "literal", "limit": 200, "format": "json" }),
    );
    let r1 = page1["results"]
        .as_array()
        .expect("results must be an array");
    assert_eq!(
        r1.len(),
        50,
        "literal search must return a full page at the max limit of 50"
    );
    assert_eq!(page1["offset"].as_u64(), Some(0));
    assert_eq!(page1["has_more"].as_bool(), Some(true));
    assert_eq!(
        page1["next_offset"].as_u64(),
        Some(50),
        "literal search must emit next_offset=50: {page1}"
    );

    let page2 = structured(
        server
            .dispatch_tool_sync(
                "search",
                &json!({
                    "query": "cobaltspindle",
                    "mode": "literal",
                    "limit": 50,
                    "offset": 50,
                    "format": "json"
                }),
            )
            .expect("literal search page 2"),
    );
    let r2 = page2["results"]
        .as_array()
        .expect("results must be an array");
    assert_eq!(r2.len(), 20);
    assert_eq!(page2["offset"].as_u64(), Some(50));
    assert_eq!(page2["has_more"].as_bool(), Some(false));
    assert!(
        page2.get("next_offset").is_none_or(Value::is_null),
        "final literal page must have next_offset=null: {page2}"
    );

    let ids1: HashSet<&str> = r1.iter().filter_map(|v| v["id"].as_str()).collect();
    let ids2: HashSet<&str> = r2.iter().filter_map(|v| v["id"].as_str()).collect();
    assert!(
        ids1.is_disjoint(&ids2),
        "literal search pages must not overlap"
    );
    assert_eq!(ids1.len() + ids2.len(), 70);
}

// =========================================================================
// 3. list_documents default 50, max 100, and paging
// =========================================================================

#[test]
fn test_list_documents_default_max_paging_and_schema() {
    let schema = tool_input_schema("list_documents");
    assert_eq!(
        schema["properties"]["limit"]["maximum"].as_u64(),
        Some(100),
        "list_documents schema must declare limit.maximum == 100, got: {}",
        schema["properties"]["limit"]
    );

    let tmp = tempfile::tempdir().unwrap();
    seed_knowledge_docs(tmp.path(), 120);
    let server = make_server(tmp.path(), false);

    let default_page = structured(
        server
            .dispatch_tool_sync("list_documents", &json!({ "format": "json" }))
            .expect("list_documents default"),
    );
    assert_eq!(
        default_page["documents"].as_array().unwrap().len(),
        50,
        "list_documents default limit must be 50"
    );
    assert_eq!(default_page["has_more"].as_bool(), Some(true));
    assert_eq!(default_page["next_offset"].as_u64(), Some(50));

    let page1 = structured(
        server
            .dispatch_tool_sync("list_documents", &json!({ "limit": 100, "format": "json" }))
            .expect("list_documents max page"),
    );
    assert_over_max_rejected(
        &server,
        "list_documents",
        json!({ "limit": 500, "format": "json" }),
    );
    let d1 = page1["documents"].as_array().unwrap();
    assert_eq!(
        d1.len(),
        100,
        "list_documents must return a full page at the max limit of 100"
    );
    assert_eq!(page1["has_more"].as_bool(), Some(true));
    assert_eq!(page1["next_offset"].as_u64(), Some(100));

    let page2 = structured(
        server
            .dispatch_tool_sync(
                "list_documents",
                &json!({ "limit": 100, "offset": 100, "format": "json" }),
            )
            .expect("list_documents page 2"),
    );
    let d2 = page2["documents"].as_array().unwrap();
    assert_eq!(d2.len(), 20);
    assert_eq!(page2["has_more"].as_bool(), Some(false));
    assert!(page2.get("next_offset").is_none_or(Value::is_null));

    let ids1: HashSet<&str> = d1.iter().filter_map(|v| v["id"].as_str()).collect();
    let ids2: HashSet<&str> = d2.iter().filter_map(|v| v["id"].as_str()).collect();
    assert!(ids1.is_disjoint(&ids2));
    assert_eq!(ids1.len() + ids2.len(), 120);
}

// =========================================================================
// 4. list_tasks default 50, max 100, and paging
// =========================================================================

#[test]
fn test_list_tasks_default_max_paging_and_schema() {
    let schema = tool_input_schema("list_tasks");
    assert_eq!(
        schema["properties"]["limit"]["maximum"].as_u64(),
        Some(100),
        "list_tasks schema must declare limit.maximum == 100, got: {}",
        schema["properties"]["limit"]
    );

    let tmp = tempfile::tempdir().unwrap();
    seed_ready_tasks(tmp.path(), 120);
    let server = make_server(tmp.path(), false);

    let default_page = structured(
        server
            .dispatch_tool_sync("list_tasks", &json!({ "format": "json" }))
            .expect("list_tasks default"),
    );
    assert_eq!(default_page["tasks"].as_array().unwrap().len(), 50);
    assert_eq!(default_page["has_more"].as_bool(), Some(true));
    assert_eq!(default_page["next_offset"].as_u64(), Some(50));

    let page1 = structured(
        server
            .dispatch_tool_sync("list_tasks", &json!({ "limit": 100, "format": "json" }))
            .expect("list_tasks max page"),
    );
    assert_over_max_rejected(
        &server,
        "list_tasks",
        json!({ "limit": 500, "format": "json" }),
    );
    let t1 = page1["tasks"].as_array().unwrap();
    assert_eq!(
        t1.len(),
        100,
        "list_tasks must return a full page at the max limit of 100"
    );
    assert_eq!(page1["has_more"].as_bool(), Some(true));
    assert_eq!(page1["next_offset"].as_u64(), Some(100));

    let page2 = structured(
        server
            .dispatch_tool_sync(
                "list_tasks",
                &json!({ "limit": 100, "offset": 100, "format": "json" }),
            )
            .expect("list_tasks page 2"),
    );
    let t2 = page2["tasks"].as_array().unwrap();
    assert_eq!(t2.len(), 20);
    assert_eq!(page2["has_more"].as_bool(), Some(false));
    assert!(page2.get("next_offset").is_none_or(Value::is_null));

    let ids1: HashSet<&str> = t1.iter().filter_map(|v| v["id"].as_str()).collect();
    let ids2: HashSet<&str> = t2.iter().filter_map(|v| v["id"].as_str()).collect();
    assert!(ids1.is_disjoint(&ids2));
    assert_eq!(ids1.len() + ids2.len(), 120);
}

// =========================================================================
// 5. feed max 100
// =========================================================================

#[test]
fn test_feed_max_limit_is_100_and_schema_declares_100() {
    let schema = tool_input_schema("feed");
    assert_eq!(
        schema["properties"]["limit"]["maximum"].as_u64(),
        Some(100),
        "feed schema must declare limit.maximum == 100, got: {}",
        schema["properties"]["limit"]
    );

    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path(), false);

    for i in 0..110 {
        server
            .dispatch_tool_sync(
                "feed",
                &json!({ "post_comment": format!("synthetic event {i:03}") }),
            )
            .expect("post feed comment");
    }

    let res = structured(
        server
            .dispatch_tool_sync("feed", &json!({ "limit": 100 }))
            .expect("query feed with limit=100"),
    );
    assert_over_max_rejected(&server, "feed", json!({ "limit": 500 }));
    let events = res["events"].as_array().expect("events array");
    assert_eq!(
        events.len(),
        100,
        "feed must return 100 events at the max limit"
    );
    assert_eq!(res["count"].as_u64(), Some(100));
}

// =========================================================================
// 6. get_document & get_task ids cap (10), default/max 32_768, body_offset paging
// =========================================================================

#[test]
fn test_get_document_batch_ids_cap_10() {
    let schema = tool_input_schema("get_document");
    assert_eq!(
        schema["properties"]["ids"]["maxItems"].as_u64(),
        Some(10),
        "get_document schema must declare ids.maxItems == 10, got: {}",
        schema["properties"]["ids"]
    );

    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path(), false);
    let eleven_ids: Vec<String> = (0..11).map(|i| format!("doc-{i:02}")).collect();

    let err = server
        .dispatch_tool_sync("get_document", &json!({ "ids": eleven_ids }))
        .expect_err("get_document with 11 ids must fail");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
}

#[test]
fn test_get_task_batch_ids_cap_10() {
    let schema = tool_input_schema("get_task");
    assert_eq!(
        schema["properties"]["ids"]["maxItems"].as_u64(),
        Some(10),
        "get_task schema must declare ids.maxItems == 10, got: {}",
        schema["properties"]["ids"]
    );

    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path(), false);
    let eleven_ids: Vec<String> = (0..11).map(|i| format!("task-{i:02}")).collect();

    let err = server
        .dispatch_tool_sync("get_task", &json!({ "ids": eleven_ids }))
        .expect_err("get_task with 11 ids must fail");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
}

#[test]
fn test_get_document_default_and_max_32k_and_body_offset_paging_utf8() {
    let tmp = tempfile::tempdir().unwrap();
    let works_dir = tmp.path().join("works");
    std::fs::create_dir_all(&works_dir).unwrap();
    let original_body = build_multibyte_45kb_body();
    std::fs::write(
        works_dir.join("work-paged-1.md"),
        format!(
            "---\nid: work-paged-1\ntitle: Large Multibyte Work\ntype: work\n---\n\n{original_body}\n"
        ),
    )
    .unwrap();
    let server = make_server(tmp.path(), false);

    // Default (no max_bytes) caps returned body to <= 32_768 bytes and emits next_body_offset.
    let p1 = structured(
        server
            .dispatch_tool_sync(
                "get_document",
                &json!({ "id": "work-paged-1", "format": "json" }),
            )
            .expect("get_document page 1 default"),
    );
    let b1 = p1["body"].as_str().expect("body string");
    assert!(
        b1.len() <= 32_768,
        "default get_document body must be <= 32768 bytes, got {}",
        b1.len()
    );
    assert_eq!(p1["truncated"].as_bool(), Some(true));
    let next_off = p1["next_body_offset"]
        .as_u64()
        .expect("truncated get_document must emit next_body_offset") as usize;
    assert!(next_off > 0 && next_off <= 32_768);
    assert!(original_body.is_char_boundary(next_off));

    // max_bytes above the declared maximum is rejected; the maximum itself is honoured.
    assert_over_max_rejected(
        &server,
        "get_document",
        json!({ "id": "work-paged-1", "max_bytes": 100_000, "format": "json" }),
    );
    let p1_clamped = structured(
        server
            .dispatch_tool_sync(
                "get_document",
                &json!({ "id": "work-paged-1", "max_bytes": 32_768, "format": "json" }),
            )
            .expect("get_document page 1 at max"),
    );
    let b1_clamped = p1_clamped["body"].as_str().expect("body string");
    assert!(
        b1_clamped.len() <= 32_768,
        "get_document with max_bytes=32768 must keep body <= 32768 bytes, got {}",
        b1_clamped.len()
    );
    assert_eq!(p1_clamped["truncated"].as_bool(), Some(true));
    assert_eq!(
        p1_clamped["next_body_offset"].as_u64(),
        Some(next_off as u64)
    );

    // Paging with body_offset returns the exact UTF-8 remainder.
    let p2 = structured(
        server
            .dispatch_tool_sync(
                "get_document",
                &json!({
                    "id": "work-paged-1",
                    "body_offset": next_off,
                    "format": "json"
                }),
            )
            .expect("get_document page 2"),
    );
    let b2 = p2["body"].as_str().expect("body string");
    assert_eq!(p2["truncated"].as_bool(), Some(false));
    assert!(
        p2.get("next_body_offset").is_none_or(Value::is_null),
        "final page must have next_body_offset=None: {p2}"
    );
    assert_eq!(format!("{b1}{b2}"), original_body);
}

#[test]
fn test_get_task_default_and_max_32k_and_body_offset_paging_utf8() {
    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    let original_body = build_multibyte_45kb_body();
    std::fs::write(
        tasks_dir.join("task-paged-1.md"),
        format!(
            "---\nid: task-paged-1\ntitle: Large Multibyte Task\ntype: task\nstatus: ready\n---\n\n{original_body}\n"
        ),
    )
    .unwrap();
    let server = make_server(tmp.path(), false);

    let p1 = structured(
        server
            .dispatch_tool_sync("get_task", &json!({ "id": "task-paged-1" }))
            .expect("get_task page 1 default"),
    );
    let b1 = p1["body"].as_str().expect("body string");
    assert!(
        b1.len() <= 32_768,
        "default get_task body must be <= 32768 bytes, got {}",
        b1.len()
    );
    assert_eq!(p1["truncated"].as_bool(), Some(true));
    let next_off = p1["next_body_offset"]
        .as_u64()
        .expect("truncated get_task must emit next_body_offset") as usize;
    assert!(next_off > 0 && next_off <= 32_768);
    assert!(original_body.is_char_boundary(next_off));

    assert_over_max_rejected(
        &server,
        "get_task",
        json!({ "id": "task-paged-1", "max_bytes": 100_000 }),
    );
    let p1_clamped = structured(
        server
            .dispatch_tool_sync(
                "get_task",
                &json!({ "id": "task-paged-1", "max_bytes": 32_768 }),
            )
            .expect("get_task page 1 at max"),
    );
    let b1_clamped = p1_clamped["body"].as_str().expect("body string");
    assert!(
        b1_clamped.len() <= 32_768,
        "get_task with max_bytes=32768 must keep body <= 32768 bytes, got {}",
        b1_clamped.len()
    );
    assert_eq!(p1_clamped["truncated"].as_bool(), Some(true));
    assert_eq!(
        p1_clamped["next_body_offset"].as_u64(),
        Some(next_off as u64)
    );

    let p2 = structured(
        server
            .dispatch_tool_sync(
                "get_task",
                &json!({ "id": "task-paged-1", "body_offset": next_off }),
            )
            .expect("get_task page 2"),
    );
    let b2 = p2["body"].as_str().expect("body string");
    assert_eq!(p2["truncated"].as_bool(), Some(false));
    assert!(
        p2.get("next_body_offset").is_none_or(Value::is_null),
        "final task page must have next_body_offset=None: {p2}"
    );
    assert_eq!(format!("{b1}{b2}"), original_body);
}

// =========================================================================
// 7. resolve batch ids cap (25)
// =========================================================================

#[test]
fn test_resolve_batch_ids_cap_25() {
    let schema = tool_input_schema("resolve");
    assert_eq!(
        schema["properties"]["ids"]["maxItems"].as_u64(),
        Some(25),
        "resolve schema must declare ids.maxItems == 25, got: {}",
        schema["properties"]["ids"]
    );

    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path(), false);
    let twenty_six_ids: Vec<String> = (0..26).map(|i| format!("id-{i:02}")).collect();

    let err = server
        .dispatch_tool_sync("resolve", &json!({ "ids": twenty_six_ids }))
        .expect_err("resolve with 26 ids must fail");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
}

// =========================================================================
// 8. export_graph(allow_full=true) remains unlimited
// =========================================================================

#[test]
fn test_export_graph_allow_full_remains_unlimited() {
    let tmp = tempfile::tempdir().unwrap();
    seed_knowledge_docs(tmp.path(), 125);
    let server = make_server(tmp.path(), false);

    let res = server
        .dispatch_tool_sync(
            "export_graph",
            &json!({ "allow_full": true, "format": "json" }),
        )
        .expect("export_graph allow_full=true");
    let graph_json: Value =
        serde_json::from_str(&full_text(&res)).expect("valid export_graph JSON");
    let nodes = graph_json["nodes"].as_array().expect("nodes array");
    assert_eq!(
        nodes.len(),
        125,
        "export_graph(allow_full=true, format='json') must return all 125 nodes uncapped"
    );
}

// =========================================================================
// 9. contact PII removed from schemas, create, get_document, and export_graph
// =========================================================================

#[test]
fn test_contact_pii_props_removed_from_create_and_update_task_schemas() {
    for tool_name in ["create", "update_task"] {
        let schema = tool_input_schema(tool_name);
        let props = schema["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("{tool_name} schema must have properties"));
        for pii_key in CONTACT_PII_PROPS {
            assert!(
                !props.contains_key(*pii_key),
                "tool '{tool_name}' schema must not publish contact PII property '{pii_key}'"
            );
        }
    }
}

#[test]
fn test_create_contact_accepts_body_and_rejects_pii_frontmatter_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path(), false);

    let created = structured(
        server
            .dispatch_tool_sync(
                "create",
                &json!({
                    "id": "contact-body-1",
                    "type": "contact",
                    "title": "Ada Lovelace",
                    "slug": "ada-lovelace",
                    "body": "Collaborator notes and contact details kept strictly in body."
                }),
            )
            .expect("creating contact with details in body must succeed"),
    );
    assert_eq!(created["type"].as_str(), Some("contact"));

    for pii_key in CONTACT_PII_PROPS {
        let mut args = json!({
            "id": format!("contact-bad-{pii_key}"),
            "type": "contact",
            "title": "Rejected Contact",
            "slug": format!("rejected-{pii_key}"),
            "body": "Details belong in body."
        });
        args[*pii_key] = json!("synthetic-value");
        let err = server
            .dispatch_tool_sync("create", &args)
            .expect_err(&format!(
                "create with contact PII key '{pii_key}' must fail"
            ));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "create with '{pii_key}' must fail with INVALID_PARAMS, got {:?}: {}",
            err.code,
            err.message
        );
    }
}

#[test]
fn test_legacy_contact_frontmatter_not_emitted_by_get_document_or_export_graph() {
    let tmp = tempfile::tempdir().unwrap();
    let contacts_dir = tmp.path().join("contacts");
    std::fs::create_dir_all(&contacts_dir).unwrap();
    std::fs::write(
        contacts_dir.join("contact-legacy.md"),
        "---\nid: contact-legacy\ntitle: Legacy Contact\ntype: contact\nname: Legacy Name\nkind: person\nemail: legacy@example.org\nphone: \"+1-555-0100\"\norg: Example Corp\norganization: Example Corp\norganisation: Example Corp\naffiliation: Example Corp\nurl: https://example.org/legacy\nhandle: legacy_handle\norcid: 0000-0000-0000-0001\ncontact:\n  email: legacy@example.org\nrole: Chief Mathematician\n---\n\nLegacy contact body.\n",
    )
    .unwrap();
    let server = make_server(tmp.path(), false);

    // get_document (json)
    let doc_res = server
        .dispatch_tool_sync(
            "get_document",
            &json!({ "id": "contact-legacy", "format": "json" }),
        )
        .expect("get_document json on legacy contact");
    let doc_text = full_text(&doc_res);
    let doc = structured(doc_res);
    assert!(
        doc.get("contact").is_none(),
        "get_document must not emit a 'contact' object: {doc}"
    );
    assert!(
        !doc_text.contains("legacy@example.org") && !doc_text.contains("+1-555-0100"),
        "get_document json must not leak legacy contact PII: {doc_text}"
    );
    let fm = doc["frontmatter"]
        .as_object()
        .expect("get_document frontmatter object");
    for key in [
        "name",
        "kind",
        "email",
        "org",
        "organization",
        "organisation",
        "affiliation",
        "phone",
        "url",
        "handle",
        "orcid",
        "contact",
    ] {
        assert!(
            !fm.contains_key(key),
            "get_document frontmatter must strip legacy PII key '{key}': {fm:?}"
        );
    }
    assert_eq!(
        fm.get("role").and_then(Value::as_str),
        Some("Chief Mathematician"),
        "role must remain preserved in frontmatter: {fm:?}"
    );

    // get_document (markdown)
    let md_res = server
        .dispatch_tool_sync(
            "get_document",
            &json!({ "id": "contact-legacy", "format": "markdown" }),
        )
        .expect("get_document markdown on legacy contact");
    let md_text = full_text(&md_res);
    assert!(
        !md_text.contains("legacy@example.org") && !md_text.contains("+1-555-0100"),
        "get_document markdown must not leak legacy contact PII: {md_text}"
    );
    assert!(
        md_text.contains("Chief Mathematician"),
        "get_document markdown must preserve role: {md_text}"
    );

    // get_document (summary markdown — must excerpt body, not raw YAML frontmatter)
    let sum_res = server
        .dispatch_tool_sync(
            "get_document",
            &json!({ "id": "contact-legacy", "detail": "summary", "format": "markdown" }),
        )
        .expect("get_document summary on legacy contact");
    let sum_text = full_text(&sum_res);
    assert!(
        !sum_text.contains("legacy@example.org") && !sum_text.contains("+1-555-0100"),
        "get_document summary must not leak legacy contact PII: {sum_text}"
    );
    assert!(
        !sum_text.contains("---\nid:"),
        "get_document summary markdown must excerpt body, not raw frontmatter: {sum_text}"
    );
    assert!(
        sum_text.contains("Legacy contact body."),
        "get_document summary markdown must contain body excerpt: {sum_text}"
    );

    // get_task on legacy contact node
    let task_res = server
        .dispatch_tool_sync("get_task", &json!({ "id": "contact-legacy" }))
        .expect("get_task on legacy contact");
    let task_text = full_text(&task_res);
    assert!(
        !task_text.contains("legacy@example.org") && !task_text.contains("+1-555-0100"),
        "get_task must not leak legacy contact PII: {task_text}"
    );
    let task_json = structured(task_res);
    assert_eq!(
        task_json["frontmatter"]["role"].as_str(),
        Some("Chief Mathematician"),
        "get_task must preserve role in frontmatter: {task_json}"
    );

    // export_graph
    let export_res = server
        .dispatch_tool_sync(
            "export_graph",
            &json!({ "allow_full": true, "format": "json" }),
        )
        .expect("export_graph with legacy contact");
    let export_text = full_text(&export_res);
    let export_json: Value = serde_json::from_str(&export_text).expect("valid export JSON");
    for node in export_json["nodes"].as_array().expect("nodes array") {
        assert!(
            node.get("contact").is_none(),
            "export_graph node must not emit a 'contact' object: {node}"
        );
    }
    assert!(
        !export_text.contains("legacy@example.org"),
        "export_graph must not leak email from legacy contact frontmatter"
    );
    assert!(
        !export_text.contains("+1-555-0100"),
        "export_graph must not leak phone from legacy contact frontmatter"
    );
}

// =========================================================================
// 10. Revision pass: consolidation, excalidraw, search, fan-in, tree,
//     resolve prompt, status stale paths, divergence paging, markdown cues,
//     schema bounds
// =========================================================================

#[test]
fn test_search_literal_rejects_full_detail_and_max_bytes_zero_and_huge_offset() {
    let schema = tool_input_schema("search");
    assert_eq!(
        schema["properties"]["max_bytes"]["minimum"].as_u64(),
        Some(1)
    );
    assert_eq!(
        schema["properties"]["max_bytes"]["maximum"].as_u64(),
        Some(32_768)
    );

    let tmp = tempfile::tempdir().unwrap();
    seed_search_docs(tmp.path(), 5, "alphatoken");
    let server = make_server(tmp.path(), false);

    let err = server
        .dispatch_tool_sync(
            "search",
            &json!({ "query": "alphatoken", "mode": "literal", "detail": "full" }),
        )
        .expect_err("literal search with detail='full' must fail");
    assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    let msg = err.message.to_ascii_lowercase();
    assert!(msg.contains("get_document") && msg.contains("get_task"));

    for bad_args in [
        json!({ "query": "alphatoken", "max_bytes": 0 }),
        json!({ "query": "alphatoken", "mode": "literal", "max_bytes": 0 }),
        json!({ "query": "alphatoken", "max_bytes": -5 }),
        json!({ "query": "alphatoken", "max_bytes": "big" }),
    ] {
        let err = server
            .dispatch_tool_sync("search", &bad_args)
            .expect_err(&format!(
                "search with invalid max_bytes must fail: {bad_args}"
            ));
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    }

    for huge_args in [
        json!({ "query": "alphatoken", "offset": u64::MAX, "format": "json" }),
        json!({ "query": "alphatoken", "type": "knowledge", "offset": u64::MAX, "format": "json" }),
        json!({ "query": "alphatoken", "mode": "literal", "offset": u64::MAX, "format": "json" }),
    ] {
        let page = structured(
            server
                .dispatch_tool_sync("search", &huge_args)
                .expect(&format!(
                    "search with huge offset must not panic: {huge_args}"
                )),
        );
        assert_eq!(page["results"].as_array().unwrap().len(), 0);
        assert_eq!(page["has_more"].as_bool(), Some(false));
    }
}

#[test]
fn test_get_document_and_get_task_shed_huge_fan_in_under_default_cap() {
    let tmp = tempfile::tempdir().unwrap();
    let notes_dir = tmp.path().join("notes");
    let tasks_dir = tmp.path().join("tasks");
    std::fs::create_dir_all(&notes_dir).unwrap();
    std::fs::create_dir_all(&tasks_dir).unwrap();

    std::fs::write(
        notes_dir.join("hub-doc.md"),
        "---\nid: hub-doc\ntitle: Hub Document\ntype: knowledge\ncustom_marker: keep-me\n---\n\nCompact hub body.\n",
    )
    .unwrap();
    std::fs::write(
        tasks_dir.join("hub-task.md"),
        "---\nid: hub-task\ntitle: Hub Task\ntype: task\nstatus: ready\ncustom_marker: keep-me-task\n---\n\nCompact hub task body.\n",
    )
    .unwrap();

    for i in 0..400 {
        std::fs::write(
            notes_dir.join(format!("ref-{i:03}.md")),
            format!(
                "---\nid: ref-{i:03}\ntitle: Referrer Document With A Long Descriptive Title {i:03}\ntype: knowledge\nlinks:\n  - to: hub-doc\n    label: serves\n---\n\nRef {i:03}.\n"
            ),
        )
        .unwrap();
        std::fs::write(
            tasks_dir.join(format!("child-{i:03}.md")),
            format!(
                "---\nid: child-{i:03}\ntitle: Child Task With A Long Descriptive Title Number {i:03}\ntype: task\nstatus: ready\nparent: hub-task\n---\n\nChild {i:03}.\n"
            ),
        )
        .unwrap();
    }
    let server = make_server(tmp.path(), false);

    let doc_res = server
        .dispatch_tool_sync(
            "get_document",
            &json!({ "id": "hub-doc", "include_fan_in": true, "format": "json" }),
        )
        .expect("get_document hub-doc");
    let doc_text = full_text(&doc_res);
    let doc = structured(doc_res);
    assert!(
        doc_text.len() <= 32_768,
        "default get_document(include_fan_in=true) must stay <= 32768 bytes, got {}",
        doc_text.len()
    );
    assert!(
        doc.get("links_in").is_none(),
        "oversized links_in must be shed under default 32 KiB cap"
    );
    assert_eq!(doc["links_in_count"].as_u64(), Some(400));
    assert_eq!(doc["truncated"].as_bool(), Some(true));
    assert_eq!(
        doc["frontmatter"]["custom_marker"].as_str(),
        Some("keep-me"),
        "compact frontmatter must be preserved on default read"
    );

    let task_res = server
        .dispatch_tool_sync(
            "get_task",
            &json!({ "id": "hub-task", "include_fan_in": true }),
        )
        .expect("get_task hub-task");
    let task_text = full_text(&task_res);
    let task = structured(task_res);
    assert!(
        task_text.len() <= 32_768,
        "default get_task(include_fan_in=true) must stay <= 32768 bytes, got {}",
        task_text.len()
    );
    assert!(
        task.get("children").is_none(),
        "oversized children must be shed under default 32 KiB cap"
    );
    assert_eq!(task["children_count"].as_u64(), Some(400));
    assert_eq!(task["truncated"].as_bool(), Some(true));
    assert_eq!(
        task["frontmatter"]["custom_marker"].as_str(),
        Some("keep-me-task"),
        "compact frontmatter must be preserved on default task read"
    );
}

#[test]
fn test_resolve_prompt_caps_extracted_ids_at_25() {
    let tmp = tempfile::tempdir().unwrap();
    seed_knowledge_docs(tmp.path(), 35);
    let server = make_server(tmp.path(), false);

    let prompt = (0..35)
        .map(|i| format!("[[doc-{i:03}]]"))
        .collect::<Vec<_>>()
        .join(" ");
    let res = structured(
        server
            .dispatch_tool_sync("resolve", &json!({ "prompt": prompt }))
            .expect("resolve with 35 prompt wikilinks"),
    );
    let entries = res["entries"].as_array().expect("entries array");
    assert_eq!(
        entries.len(),
        25,
        "resolve(prompt) must cap extracted IDs at 25, got {}",
        entries.len()
    );
}

#[test]
fn test_status_caps_stale_paths_at_100() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path(), false);
    seed_knowledge_docs(tmp.path(), 110);

    let res = structured(
        server
            .dispatch_tool_sync("status", &json!({ "include_stale_paths": true }))
            .expect("status include_stale_paths"),
    );
    let freshness = &res["freshness"];
    let paths = freshness["stale_document_paths"]
        .as_array()
        .expect("stale_document_paths array");
    assert_eq!(
        paths.len(),
        100,
        "status must cap stale_document_paths at 100, got {}",
        paths.len()
    );
    assert_eq!(freshness["stale_paths_truncated"].as_bool(), Some(true));
    assert_eq!(freshness["stale_paths_total"].as_u64(), Some(110));
    assert_eq!(freshness["stale_documents"].as_u64(), Some(110));
}

#[test]
fn test_search_and_list_tasks_markdown_paging_cues() {
    let tmp = tempfile::tempdir().unwrap();
    seed_search_docs(tmp.path(), 25, "pagingtoken");
    seed_ready_tasks(tmp.path(), 60);
    let server = make_server(tmp.path(), false);

    let hybrid_md = full_text(
        &server
            .dispatch_tool_sync(
                "search",
                &json!({ "query": "pagingtoken", "limit": 5, "format": "markdown" }),
            )
            .expect("hybrid markdown search"),
    );
    assert!(
        hybrid_md.contains("offset=5"),
        "hybrid search markdown must include offset=5 cue: {hybrid_md}"
    );

    let ids_md = full_text(
        &server
            .dispatch_tool_sync(
                "search",
                &json!({ "query": "pagingtoken", "limit": 5, "ids_only": true, "format": "markdown" }),
            )
            .expect("ids_only markdown search"),
    );
    assert!(
        ids_md.contains("offset=5"),
        "ids_only search markdown must include offset=5 cue: {ids_md}"
    );

    let literal_md = full_text(
        &server
            .dispatch_tool_sync(
                "search",
                &json!({ "query": "pagingtoken", "mode": "literal", "limit": 5, "format": "markdown" }),
            )
            .expect("literal markdown search"),
    );
    assert!(
        literal_md.contains("offset=5"),
        "literal search markdown must include offset=5 cue: {literal_md}"
    );

    let tasks_md = full_text(
        &server
            .dispatch_tool_sync("list_tasks", &json!({ "limit": 10, "format": "markdown" }))
            .expect("list_tasks markdown"),
    );
    assert!(
        tasks_md.contains("offset=10"),
        "list_tasks markdown must include offset=10 cue: {tasks_md}"
    );
}

#[test]
fn test_published_schema_bounds_and_descriptions() {
    let search_desc = PkbSearchServer::lookup_tool("search")
        .unwrap()
        .description
        .unwrap_or_default();
    assert!(
        search_desc.contains("10") && search_desc.contains("20") && search_desc.contains("50"),
        "search description must note defaults 10 hybrid / 20 literal and max 50: {search_desc}"
    );

    let list_tasks_desc = PkbSearchServer::lookup_tool("list_tasks")
        .unwrap()
        .description
        .unwrap_or_default();
    assert!(
        list_tasks_desc.contains("50") && list_tasks_desc.contains("100"),
        "list_tasks description must note default 50 and max 100: {list_tasks_desc}"
    );

    let feed_desc = PkbSearchServer::lookup_tool("feed")
        .unwrap()
        .description
        .unwrap_or_default();
    assert!(
        feed_desc.contains("50")
            && feed_desc.contains("100")
            && feed_desc.contains("next_seq")
            && feed_desc.contains("latest_seq"),
        "feed description must note default 50, max 100, next_seq, and latest_seq: {feed_desc}"
    );

    let update_task_desc = PkbSearchServer::lookup_tool("update_task")
        .unwrap()
        .description
        .unwrap_or_default();
    assert!(
        update_task_desc.to_ascii_lowercase().contains("contact")
            && update_task_desc.to_ascii_lowercase().contains("body"),
        "update_task description must note contact details live in body: {update_task_desc}"
    );
}

// =========================================================================
// 11. Review regressions: fields truncation metadata, format="body" notice,
//     separate fan-in budget, literal/regex search contact PII stripping
// =========================================================================

#[test]
fn test_fields_with_body_preserves_truncation_metadata_and_format_body_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let works_dir = tmp.path().join("works");
    let tasks_dir = tmp.path().join("tasks");
    std::fs::create_dir_all(&works_dir).unwrap();
    std::fs::create_dir_all(&tasks_dir).unwrap();

    let long_body = build_multibyte_45kb_body();
    std::fs::write(
        works_dir.join("work-fields-long.md"),
        format!(
            "---\nid: work-fields-long\ntitle: Long Work Fields\ntype: work\n---\n\n{long_body}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        works_dir.join("work-short.md"),
        "---\nid: work-short\ntitle: Short Work\ntype: work\n---\n\nShort body content.\n",
    )
    .unwrap();
    std::fs::write(
        tasks_dir.join("task-fields-long.md"),
        format!(
            "---\nid: task-fields-long\ntitle: Long Task Fields\ntype: task\nstatus: ready\n---\n\n{long_body}\n"
        ),
    )
    .unwrap();

    let server = make_server(tmp.path(), false);

    // get_document with fields=["id", "body"] retains truncated/body_bytes/next_body_offset
    let doc_p1 = structured(
        server
            .dispatch_tool_sync(
                "get_document",
                &json!({ "id": "work-fields-long", "fields": ["id", "body"] }),
            )
            .expect("get_document fields=[id,body] page 1"),
    );
    assert_eq!(doc_p1["truncated"].as_bool(), Some(true));
    assert_eq!(doc_p1["body_bytes"].as_u64(), Some(long_body.len() as u64));
    let doc_next = doc_p1["next_body_offset"]
        .as_u64()
        .expect("get_document fields=[id,body] must keep next_body_offset")
        as usize;
    let doc_b1 = doc_p1["body"].as_str().expect("page 1 body");

    let doc_p2 = structured(
        server
            .dispatch_tool_sync(
                "get_document",
                &json!({
                    "id": "work-fields-long",
                    "fields": ["id", "body"],
                    "body_offset": doc_next
                }),
            )
            .expect("get_document fields=[id,body] page 2"),
    );
    let doc_b2 = doc_p2["body"].as_str().expect("page 2 body");
    assert_eq!(format!("{doc_b1}{doc_b2}"), long_body);
    assert!(doc_p2.get("truncated").is_none());
    assert!(doc_p2.get("body_bytes").is_none());
    assert!(doc_p2.get("next_body_offset").is_none());

    // get_task with fields=["id", "body"] retains truncated/body_bytes/next_body_offset
    let task_p1 = structured(
        server
            .dispatch_tool_sync(
                "get_task",
                &json!({ "id": "task-fields-long", "fields": ["id", "body"] }),
            )
            .expect("get_task fields=[id,body] page 1"),
    );
    assert_eq!(task_p1["truncated"].as_bool(), Some(true));
    assert_eq!(task_p1["body_bytes"].as_u64(), Some(long_body.len() as u64));
    let task_next = task_p1["next_body_offset"]
        .as_u64()
        .expect("get_task fields=[id,body] must keep next_body_offset")
        as usize;
    let task_b1 = task_p1["body"].as_str().expect("task page 1 body");

    let task_p2 = structured(
        server
            .dispatch_tool_sync(
                "get_task",
                &json!({
                    "id": "task-fields-long",
                    "fields": ["id", "body"],
                    "body_offset": task_next
                }),
            )
            .expect("get_task fields=[id,body] page 2"),
    );
    let task_b2 = task_p2["body"].as_str().expect("task page 2 body");
    assert_eq!(format!("{task_b1}{task_b2}"), long_body);

    // fields without "body" does not emit truncation metadata
    for (tool, id) in [
        ("get_document", "work-fields-long"),
        ("get_task", "task-fields-long"),
    ] {
        let proj = structured(
            server
                .dispatch_tool_sync(tool, &json!({ "id": id, "fields": ["id", "title"] }))
                .expect("fields without body"),
        );
        assert!(
            proj.get("truncated").is_none(),
            "{tool} must omit truncated"
        );
        assert!(
            proj.get("body_bytes").is_none(),
            "{tool} must omit body_bytes"
        );
        assert!(
            proj.get("next_body_offset").is_none(),
            "{tool} must omit next_body_offset"
        );
    }

    // format="body" appends paging notice in content[0].text when truncated, keeping structured body raw
    let body_default = server
        .dispatch_tool_sync(
            "get_document",
            &json!({ "id": "work-fields-long", "format": "body" }),
        )
        .expect("get_document format=body default");
    let body_default_text = full_text(&body_default);
    let body_default_sc = structured(body_default);
    let raw_b1 = body_default_sc["body"].as_str().unwrap();
    let raw_next = body_default_sc["next_body_offset"].as_u64().unwrap();
    assert!(!raw_b1.contains("[truncated:"));
    assert!(
        body_default_text.contains("[truncated:")
            && body_default_text.contains(&format!("body_offset={raw_next}")),
        "format=body text must include truncation/paging notice: {body_default_text}"
    );
    assert!(body_default_text.starts_with(raw_b1));

    let body_small = server
        .dispatch_tool_sync(
            "get_document",
            &json!({ "id": "work-fields-long", "format": "body", "max_bytes": 100 }),
        )
        .expect("get_document format=body max_bytes=100");
    let body_small_text = full_text(&body_small);
    let body_small_sc = structured(body_small);
    let raw_small = body_small_sc["body"].as_str().unwrap();
    let raw_small_next = body_small_sc["next_body_offset"].as_u64().unwrap();
    assert!(!raw_small.contains("[truncated:"));
    assert!(
        body_small_text.contains("[truncated:")
            && body_small_text.contains("max_bytes=100")
            && body_small_text.contains(&format!("body_offset={raw_small_next}")),
        "format=body text must include max_bytes/body_offset notice: {body_small_text}"
    );

    // Final page and short body omit the truncation notice
    let body_final = server
        .dispatch_tool_sync(
            "get_document",
            &json!({
                "id": "work-fields-long",
                "format": "body",
                "body_offset": raw_next
            }),
        )
        .expect("get_document format=body final page");
    let body_final_text = full_text(&body_final);
    assert!(!body_final_text.contains("[truncated:"));

    let body_short = server
        .dispatch_tool_sync(
            "get_document",
            &json!({ "id": "work-short", "format": "body" }),
        )
        .expect("get_document format=body short");
    assert_eq!(full_text(&body_short), "Short body content.");
}

#[test]
fn test_fan_in_budgeted_separately_from_large_body_and_mixed_fan_in_sizes() {
    let tmp = tempfile::tempdir().unwrap();
    let notes_dir = tmp.path().join("notes");
    let tasks_dir = tmp.path().join("tasks");
    std::fs::create_dir_all(&notes_dir).unwrap();
    std::fs::create_dir_all(&tasks_dir).unwrap();

    let body_32k = "A".repeat(32_000);
    let body_45k = build_multibyte_45kb_body();

    std::fs::write(
        notes_dir.join("doc-32k.md"),
        format!("---\nid: doc-32k\ntitle: Doc 32K\ntype: knowledge\n---\n\n{body_32k}\n"),
    )
    .unwrap();
    std::fs::write(
        notes_dir.join("doc-45k.md"),
        format!("---\nid: doc-45k\ntitle: Doc 45K\ntype: knowledge\n---\n\n{body_45k}\n"),
    )
    .unwrap();
    std::fs::write(
        tasks_dir.join("task-32k.md"),
        format!(
            "---\nid: task-32k\ntitle: Task 32K\ntype: task\nstatus: ready\n---\n\n{body_32k}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        tasks_dir.join("task-45k.md"),
        format!(
            "---\nid: task-45k\ntitle: Task 45K\ntype: task\nstatus: ready\n---\n\n{body_45k}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        tasks_dir.join("task-mixed.md"),
        "---\nid: task-mixed\ntitle: Mixed Fan-in Task\ntype: task\nstatus: ready\n---\n\nMixed body.\n",
    )
    .unwrap();

    for i in 0..10 {
        for target in ["doc-32k", "doc-45k"] {
            std::fs::write(
                notes_dir.join(format!("ref-{target}-{i:02}.md")),
                format!(
                    "---\nid: ref-{target}-{i:02}\ntitle: Ref {i:02}\ntype: knowledge\nlinks:\n  - to: {target}\n    label: serves\n---\n\nRef.\n"
                ),
            )
            .unwrap();
        }
        for target in ["task-32k", "task-45k"] {
            std::fs::write(
                tasks_dir.join(format!("child-{target}-{i:02}.md")),
                format!(
                    "---\nid: child-{target}-{i:02}\ntitle: Child {i:02}\ntype: task\nstatus: ready\nparent: {target}\n---\n\nChild.\n"
                ),
            )
            .unwrap();
        }
    }

    // Mixed fan-in: 400 children (> 32 KiB, also populates links_in via part_of) + 3 blocks (~300 bytes)
    for i in 0..400 {
        std::fs::write(
            tasks_dir.join(format!("mixed-child-{i:03}.md")),
            format!(
                "---\nid: mixed-child-{i:03}\ntitle: Very Long Mixed Child Task Title Number {i:03}\ntype: task\nstatus: ready\nparent: task-mixed\n---\n\nChild.\n"
            ),
        )
        .unwrap();
    }
    for i in 0..3 {
        std::fs::write(
            tasks_dir.join(format!("mixed-blocked-{i:02}.md")),
            format!(
                "---\nid: mixed-blocked-{i:02}\ntitle: Mixed Blocked {i:02}\ntype: task\nstatus: ready\ndepends_on: [task-mixed]\n---\n\nBlocked.\n"
            ),
        )
        .unwrap();
    }

    let server = make_server(tmp.path(), false);

    // ~32 KiB body fits cleanly: modest fan-in kept and truncated=false
    let doc_32k = structured(
        server
            .dispatch_tool_sync(
                "get_document",
                &json!({ "id": "doc-32k", "include_fan_in": true, "format": "json" }),
            )
            .expect("get_document doc-32k"),
    );
    assert_eq!(doc_32k["truncated"].as_bool(), Some(false));
    assert_eq!(doc_32k["links_in"].as_array().unwrap().len(), 10);

    let task_32k = structured(
        server
            .dispatch_tool_sync(
                "get_task",
                &json!({ "id": "task-32k", "include_fan_in": true }),
            )
            .expect("get_task task-32k"),
    );
    assert_eq!(task_32k["truncated"].as_bool(), Some(false));
    assert_eq!(task_32k["children"].as_array().unwrap().len(), 10);

    // 45 KiB body is sliced to <= 32 KiB, yet modest fan-in arrays are kept (both default & explicit max_bytes=32768)
    for max_bytes_opt in [None, Some(32_768)] {
        let mut doc_args = json!({ "id": "doc-45k", "include_fan_in": true, "format": "json" });
        let mut task_args = json!({ "id": "task-45k", "include_fan_in": true });
        if let Some(mb) = max_bytes_opt {
            doc_args["max_bytes"] = json!(mb);
            task_args["max_bytes"] = json!(mb);
        }

        let doc_45k = structured(
            server
                .dispatch_tool_sync("get_document", &doc_args)
                .expect("get_document doc-45k"),
        );
        assert_eq!(doc_45k["truncated"].as_bool(), Some(true));
        assert!(doc_45k["next_body_offset"].as_u64().is_some());
        assert!(doc_45k["body"].as_str().unwrap().len() <= 32_768);
        assert_eq!(
            doc_45k["links_in"].as_array().unwrap().len(),
            10,
            "modest links_in must not be shed due to large body (max_bytes={max_bytes_opt:?})"
        );

        let task_45k = structured(
            server
                .dispatch_tool_sync("get_task", &task_args)
                .expect("get_task task-45k"),
        );
        assert_eq!(task_45k["truncated"].as_bool(), Some(true));
        assert!(task_45k["next_body_offset"].as_u64().is_some());
        assert!(task_45k["body"].as_str().unwrap().len() <= 32_768);
        assert_eq!(
            task_45k["children"].as_array().unwrap().len(),
            10,
            "modest children must not be shed due to large body (max_bytes={max_bytes_opt:?})"
        );
    }

    // Mixed fan-in sizes: huge children/links_in shed, modest blocks kept
    let mixed = structured(
        server
            .dispatch_tool_sync(
                "get_task",
                &json!({ "id": "task-mixed", "include_fan_in": true }),
            )
            .expect("get_task task-mixed"),
    );
    assert_eq!(mixed["truncated"].as_bool(), Some(true));
    assert!(
        mixed.get("children").is_none(),
        "huge children array must be shed"
    );
    assert!(
        mixed.get("links_in").is_none(),
        "huge links_in array (400 part_of + 3 needs) must be shed"
    );
    assert_eq!(mixed["children_count"].as_u64(), Some(400));
    assert_eq!(
        mixed["blocks"].as_array().unwrap().len(),
        3,
        "modest blocks must be kept when only children/links_in exceed budget"
    );
}

#[test]
fn test_literal_and_regex_search_strip_contact_pii_frontmatter() {
    let tmp = tempfile::tempdir().unwrap();
    let contacts_dir = tmp.path().join("contacts");
    std::fs::create_dir_all(&contacts_dir).unwrap();

    // Line numbers (1-based) are checked below:
    // line 22: "Body email: body-public@example.org"
    // line 23: "Body phone: +1-555-0177"
    let content = [
        "---",                                       // 1
        "id: contact-literal-pii",                   // 2
        "title: Literal Contact Test",               // 3
        "type: contact",                             // 4
        "name: HiddenFmName",                        // 5
        "kind: person",                              // 6
        "email: hidden-fm@example.org",              // 7
        "phone: \"+1-555-0199\"",                    // 8
        "org: HiddenFmOrg",                          // 9
        "organization: HiddenFmOrganization",        // 10
        "organisation: HiddenFmOrganisation",        // 11
        "affiliation: HiddenFmAffiliation",          // 12
        "url:",                                      // 13
        "- https://example.org/hidden-list-url",     // 14
        "handle: hidden_fm_handle",                  // 15
        "orcid: 0000-0000-0000-9999",                // 16
        "contact:",                                  // 17
        "  nested_email: nested-hidden@example.org", // 18
        "  nested_phone: \"+1-555-0188\"",           // 19
        "role: Chief Mathematician",                 // 20
        "---",                                       // 21
        "Body email: body-public@example.org",       // 22
        "Body phone: +1-555-0177",                   // 23
    ]
    .join("\n");
    std::fs::write(contacts_dir.join("contact-literal-pii.md"), content).unwrap();

    let server = make_server(tmp.path(), false);

    let pii_queries = [
        ("HiddenFmName", false),
        ("hidden-fm@example.org", false),
        ("+1-555-0199", false),
        ("HiddenFmOrg", false),
        ("HiddenFmOrganization", false),
        ("HiddenFmOrganisation", false),
        ("HiddenFmAffiliation", false),
        ("hidden-list-url", false),
        ("hidden_fm_handle", false),
        ("0000-0000-0000-9999", false),
        ("nested-hidden@example.org", false),
        ("+1-555-0188", false),
        (r"hidden-fm@example\.org", true),
        (r"\+1-555-0199", true),
        (r"nested-hidden@example\.org", true),
        (r"0000-0000-0000-9999", true),
    ];
    for (q, is_regex) in pii_queries {
        let res = structured(
            server
                .dispatch_tool_sync(
                    "search",
                    &json!({
                        "query": q,
                        "mode": "literal",
                        "regex": is_regex,
                        "format": "json"
                    }),
                )
                .expect("literal search"),
        );
        assert_eq!(
            res["total"].as_u64(),
            Some(0),
            "literal search (regex={is_regex}) must strip frontmatter PII for query '{q}': {res}"
        );
    }

    // Non-PII frontmatter key (role) and body contact details remain searchable with exact line numbers.
    for (q, is_regex, expected_line) in [
        ("Chief Mathematician", false, 20),
        (r"Chief\s+Mathematician", true, 20),
        ("body-public@example.org", false, 22),
        (r"body-public@example\.org", true, 22),
        ("+1-555-0177", false, 23),
        (r"\+1-555-0177", true, 23),
    ] {
        let res = structured(
            server
                .dispatch_tool_sync(
                    "search",
                    &json!({
                        "query": q,
                        "mode": "literal",
                        "regex": is_regex,
                        "format": "json"
                    }),
                )
                .expect("literal search"),
        );
        assert_eq!(
            res["total"].as_u64(),
            Some(1),
            "literal search (regex={is_regex}) must still match '{q}': {res}"
        );
        assert_eq!(
            res["results"][0]["line"].as_u64(),
            Some(expected_line),
            "literal search (regex={is_regex}) must preserve original 1-based line number for '{q}': {res}"
        );
    }
}
