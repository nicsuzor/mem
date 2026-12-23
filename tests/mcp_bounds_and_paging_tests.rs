//! TDD integration tests for MCP read bounds, pagination (`next_offset` / `body_offset`),
//! batch `ids` caps, `search` rejecting `detail: "full"`, retired read shims,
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
                &json!({ "query": "quartzneedle", "limit": 200, "format": "json" }),
            )
            .expect("hybrid search page 1"),
    );
    let r1 = page1["results"]
        .as_array()
        .expect("results must be an array");
    assert_eq!(r1.len(), 50, "hybrid search must clamp limit=200 to 50");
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
                    "limit": 200,
                    "format": "json"
                }),
            )
            .expect("literal search page 1"),
    );
    let r1 = page1["results"]
        .as_array()
        .expect("results must be an array");
    assert_eq!(r1.len(), 50, "literal search must clamp limit=200 to 50");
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
            .dispatch_tool_sync("list_documents", &json!({ "limit": 500, "format": "json" }))
            .expect("list_documents clamped"),
    );
    let d1 = page1["documents"].as_array().unwrap();
    assert_eq!(d1.len(), 100, "list_documents must clamp limit=500 to 100");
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
            .dispatch_tool_sync("list_tasks", &json!({ "limit": 500, "format": "json" }))
            .expect("list_tasks clamped"),
    );
    let t1 = page1["tasks"].as_array().unwrap();
    assert_eq!(t1.len(), 100, "list_tasks must clamp limit=500 to 100");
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
            .dispatch_tool_sync("feed", &json!({ "limit": 500 }))
            .expect("query feed with limit=500"),
    );
    let events = res["events"].as_array().expect("events array");
    assert_eq!(events.len(), 100, "feed must cap limit=500 at 100 events");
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

    // Passing max_bytes > 32_768 still clamps to <= 32_768 bytes.
    let p1_clamped = structured(
        server
            .dispatch_tool_sync(
                "get_document",
                &json!({ "id": "work-paged-1", "max_bytes": 100_000, "format": "json" }),
            )
            .expect("get_document page 1 clamped"),
    );
    let b1_clamped = p1_clamped["body"].as_str().expect("body string");
    assert!(
        b1_clamped.len() <= 32_768,
        "get_document with max_bytes=100000 must clamp body to <= 32768 bytes, got {}",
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

    let p1_clamped = structured(
        server
            .dispatch_tool_sync(
                "get_task",
                &json!({ "id": "task-paged-1", "max_bytes": 100_000 }),
            )
            .expect("get_task page 1 clamped"),
    );
    let b1_clamped = p1_clamped["body"].as_str().expect("body string");
    assert!(
        b1_clamped.len() <= 32_768,
        "get_task with max_bytes=100000 must clamp body to <= 32768 bytes, got {}",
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
// 8. Retired read shims bounded; export_graph(allow_full=true) remains unlimited
// =========================================================================

#[test]
fn test_retrieve_memory_is_bounded_and_does_not_dump_full_bodies() {
    let tmp = tempfile::tempdir().unwrap();
    let mem_dir = tmp.path().join("memories");
    std::fs::create_dir_all(&mem_dir).unwrap();
    let long_payload = "ambercobalt payload sentence. ".repeat(150); // ~4,500 bytes
    for i in 0..65 {
        let content = format!(
            "---\nid: mem-{i:03}\ntitle: Memory Entry {i:03}\ntype: memory\nmodified: 2026-10-01T00:00:00Z\n---\n\n{long_payload}TAIL_SENTINEL_END_4KB_{i:03}\n"
        );
        std::fs::write(mem_dir.join(format!("mem-{i:03}.md")), content).unwrap();
    }
    let server = make_server(tmp.path(), true);

    let res = server
        .dispatch_tool_sync(
            "retrieve_memory",
            &json!({ "query": "ambercobalt", "limit": 200 }),
        )
        .expect("retrieve_memory call");
    let text = full_text(&res);
    let hit_count = if let Some(sc) = &res.structured_content {
        sc.get("showing")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .or_else(|| sc.get("items").and_then(Value::as_array).map(Vec::len))
            .or_else(|| sc.get("memories").and_then(Value::as_array).map(Vec::len))
            .or_else(|| sc.get("results").and_then(Value::as_array).map(Vec::len))
            .unwrap_or_else(|| text.lines().filter(|l| l.starts_with("### ")).count())
    } else {
        text.lines().filter(|l| l.starts_with("### ")).count()
    };

    assert!(
        hit_count > 0 && hit_count <= 50,
        "retrieve_memory must return 1..=50 hits for limit=200, got {hit_count}"
    );
    assert!(
        !text.contains("TAIL_SENTINEL_END_4KB"),
        "retrieve_memory must not dump uncapped full 4.5 KB bodies"
    );
    assert!(
        text.len() <= 50 * 1_200,
        "retrieve_memory total payload must be bounded (<= 60000 bytes), got {} bytes",
        text.len()
    );
}

fn count_orphan_bullets(text: &str) -> usize {
    text.lines()
        .take_while(|l| !l.contains("nodes with lint warnings"))
        .filter(|l| l.starts_with("- **"))
        .count()
}

#[test]
fn test_pkb_orphans_default_50_max_100_and_paging_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    seed_ready_tasks(tmp.path(), 120);
    let server = make_server(tmp.path(), false);

    let default_res = server
        .dispatch_tool_sync("pkb_orphans", &json!({}))
        .expect("pkb_orphans default");
    let default_text = full_text(&default_res);
    let default_bullets = count_orphan_bullets(&default_text);
    let default_sc = default_res
        .structured_content
        .as_ref()
        .expect("pkb_orphans must return structured paging metadata");
    let default_showing = default_sc["showing"]
        .as_u64()
        .map(|n| n as usize)
        .unwrap_or(default_bullets);
    assert_eq!(default_showing, 50, "pkb_orphans default must show 50");
    assert_eq!(default_sc["has_more"].as_bool(), Some(true));
    assert_eq!(default_sc["next_offset"].as_u64(), Some(50));

    let clamped_res = server
        .dispatch_tool_sync("pkb_orphans", &json!({ "limit": 500 }))
        .expect("pkb_orphans limit=500");
    let clamped_text = full_text(&clamped_res);
    let clamped_bullets = count_orphan_bullets(&clamped_text);
    let clamped_sc = clamped_res
        .structured_content
        .as_ref()
        .expect("pkb_orphans must return structured paging metadata");
    let clamped_showing = clamped_sc["showing"]
        .as_u64()
        .map(|n| n as usize)
        .unwrap_or(clamped_bullets);
    assert_eq!(
        clamped_showing, 100,
        "pkb_orphans must cap limit=500 at 100"
    );
    assert_eq!(clamped_sc["has_more"].as_bool(), Some(true));
    assert_eq!(clamped_sc["next_offset"].as_u64(), Some(100));
}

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
fn test_get_consolidation_cluster_bounds_exclusions_and_pii_strip() {
    let schema = tool_input_schema("get_consolidation_cluster");
    assert_eq!(schema["properties"]["max_nodes"]["minimum"].as_u64(), Some(1));
    assert_eq!(schema["properties"]["max_nodes"]["maximum"].as_u64(), Some(10));
    assert_eq!(
        schema["properties"]["vector_top_k"]["minimum"].as_u64(),
        Some(1)
    );
    assert_eq!(
        schema["properties"]["vector_top_k"]["maximum"].as_u64(),
        Some(50)
    );

    let tmp = tempfile::tempdir().unwrap();
    let notes_dir = tmp.path().join("notes");
    let works_dir = tmp.path().join("works");
    let contacts_dir = tmp.path().join("contacts");
    std::fs::create_dir_all(&notes_dir).unwrap();
    std::fs::create_dir_all(&works_dir).unwrap();
    std::fs::create_dir_all(&contacts_dir).unwrap();

    // Seed node carries legacy PII keys + role + tag + long body
    let long_body = format!("{}€€€TAIL_SENTINEL_CONSOL", "x".repeat(4_095));
    std::fs::write(
        notes_dir.join("seed-note.md"),
        format!(
            "---\nid: seed-note\ntitle: Seed Note\ntype: note\ntags: [cluster-tag]\nemail: seed@example.org\nphone: \"+1-555-0188\"\nrole: Lead Editor\n---\n\n{long_body}\n"
        ),
    )
    .unwrap();

    for i in 0..15 {
        let links = if i < 12 { "depends_on: [seed-note]\n" } else { "" };
        std::fs::write(
            notes_dir.join(format!("cand-{i:02}.md")),
            format!(
                "---\nid: cand-{i:02}\ntitle: Candidate {i:02}\ntype: note\ntags: [cluster-tag]\n{links}---\n\n{long_body}\n"
            ),
        )
        .unwrap();
    }

    for i in 0..2 {
        std::fs::write(
            works_dir.join(format!("work-ex-{i}.md")),
            format!(
                "---\nid: work-ex-{i}\ntitle: Work Excluded {i}\ntype: work\ntags: [cluster-tag]\ndepends_on: [seed-note]\n---\n\nAuthored work body {i}.\n"
            ),
        )
        .unwrap();
        std::fs::write(
            contacts_dir.join(format!("contact-ex-{i}.md")),
            format!(
                "---\nid: contact-ex-{i}\ntitle: Contact Excluded {i}\ntype: contact\ntags: [cluster-tag]\ndepends_on: [seed-note]\nemail: cluster-contact@example.org\nphone: \"+1-555-0199\"\n---\n\nPrivate contact body {i}.\n"
            ),
        )
        .unwrap();
    }

    let server = make_server(tmp.path(), false);
    let res = server
        .dispatch_tool_sync(
            "get_consolidation_cluster",
            &json!({ "seed_id": "seed-note", "max_nodes": 50, "vector_top_k": 200 }),
        )
        .expect("get_consolidation_cluster");
    let text = full_text(&res);
    let payload: Value = serde_json::from_str(&text).expect("valid consolidation JSON");
    let nodes = payload["nodes"].as_array().expect("nodes array");

    assert!(
        nodes.len() <= 10,
        "get_consolidation_cluster must cap total returned nodes (including seed) at 10, got {}",
        nodes.len()
    );
    assert_eq!(nodes.len(), 10, "expected seed + 9 eligible candidates");
    assert!(
        !text.contains("cluster-contact@example.org") && !text.contains("+1-555-0199"),
        "consolidation cluster must not dump excluded contact notes: {text}"
    );
    assert!(
        !text.contains("seed@example.org") && !text.contains("+1-555-0188"),
        "consolidation cluster must strip legacy contact PII from seed frontmatter: {text}"
    );
    assert!(
        !text.contains("TAIL_SENTINEL_CONSOL"),
        "consolidation cluster must truncate oversized node bodies"
    );

    for n in nodes {
        let id = n["id"].as_str().unwrap_or("");
        assert!(
            !id.starts_with("work-ex-") && !id.starts_with("contact-ex-"),
            "consolidation cluster must exclude work and contact candidates, got {id}"
        );
        if let Some(body) = n.get("body").and_then(Value::as_str) {
            assert!(
                body.len() <= 4_096,
                "consolidation node '{id}' body must be <= 4096 bytes, got {}",
                body.len()
            );
        }
    }
    assert_eq!(
        nodes[0]["frontmatter"]["role"].as_str(),
        Some("Lead Editor"),
        "seed role must remain intact after PII stripping"
    );

    // max_nodes=0 clamps to 1 (seed only)
    let res_min = server
        .dispatch_tool_sync(
            "get_consolidation_cluster",
            &json!({ "seed_id": "seed-note", "max_nodes": 0 }),
        )
        .expect("get_consolidation_cluster max_nodes=0");
    let payload_min: Value =
        serde_json::from_str(&full_text(&res_min)).expect("valid consolidation JSON");
    assert_eq!(payload_min["nodes"].as_array().unwrap().len(), 1);
}

#[test]
fn test_graph_excalidraw_clamps_hops_and_schema() {
    let schema = tool_input_schema("graph_excalidraw");
    assert_eq!(schema["properties"]["hops"]["minimum"].as_u64(), Some(1));
    assert_eq!(schema["properties"]["hops"]["maximum"].as_u64(), Some(5));

    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    for i in 0..=6 {
        let dep = if i > 0 {
            format!("depends_on: [chain-{prev}]\n", prev = i - 1)
        } else {
            String::new()
        };
        std::fs::write(
            tasks_dir.join(format!("chain-{i}.md")),
            format!(
                "---\nid: chain-{i}\ntitle: Chain Node {i}\ntype: task\nstatus: ready\n{dep}---\n\nNode {i}.\n"
            ),
        )
        .unwrap();
    }
    let server = make_server(tmp.path(), false);

    let hi_res = server
        .dispatch_tool_sync(
            "graph_excalidraw",
            &json!({ "node_id": "chain-0", "hops": 999 }),
        )
        .expect("graph_excalidraw hops=999");
    let hi_text = full_text(&hi_res);
    assert!(
        hi_text.contains("chain-5"),
        "hops=999 clamped to 5 must include 5-hop neighbor chain-5"
    );
    assert!(
        !hi_text.contains("chain-6"),
        "hops=999 clamped to 5 must exclude 6-hop neighbor chain-6"
    );

    let lo_res = server
        .dispatch_tool_sync(
            "graph_excalidraw",
            &json!({ "node_id": "chain-0", "hops": 0 }),
        )
        .expect("graph_excalidraw hops=0");
    let lo_text = full_text(&lo_res);
    assert!(
        lo_text.contains("chain-1"),
        "hops=0 clamped to 1 must include 1-hop neighbor chain-1"
    );
    assert!(
        !lo_text.contains("chain-2"),
        "hops=0 clamped to 1 must exclude 2-hop neighbor chain-2"
    );
}

#[test]
fn test_search_literal_rejects_full_detail_and_max_bytes_zero_and_huge_offset() {
    let schema = tool_input_schema("search");
    assert_eq!(schema["properties"]["max_bytes"]["minimum"].as_u64(), Some(1));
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
            .expect_err(&format!("search with invalid max_bytes must fail: {bad_args}"));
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
                .expect(&format!("search with huge offset must not panic: {huge_args}")),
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
fn test_get_dependency_tree_cycle_and_row_cap() {
    let schema = tool_input_schema("get_dependency_tree");
    assert_eq!(schema["properties"]["max_depth"]["maximum"].as_u64(), Some(20));

    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();

    // Cyclic parent pair
    std::fs::write(
        tasks_dir.join("cyc-a.md"),
        "---\nid: cyc-a\ntitle: Cycle A\ntype: task\nstatus: ready\nparent: cyc-b\n---\n\nA.\n",
    )
    .unwrap();
    std::fs::write(
        tasks_dir.join("cyc-b.md"),
        "---\nid: cyc-b\ntitle: Cycle B\ntype: task\nstatus: ready\nparent: cyc-a\n---\n\nB.\n",
    )
    .unwrap();

    // Wide parent with 120 children
    std::fs::write(
        tasks_dir.join("wide-root.md"),
        "---\nid: wide-root\ntitle: Wide Root\ntype: task\nstatus: ready\n---\n\nRoot.\n",
    )
    .unwrap();
    for i in 0..120 {
        std::fs::write(
            tasks_dir.join(format!("wchild-{i:03}.md")),
            format!(
                "---\nid: wchild-{i:03}\ntitle: Wide Child {i:03}\ntype: task\nstatus: ready\nparent: wide-root\n---\n\nChild {i:03}.\n"
            ),
        )
        .unwrap();
    }

    let server = make_server(tmp.path(), false);

    let cyc = structured(
        server
            .dispatch_tool_sync(
                "get_dependency_tree",
                &json!({ "id": "cyc-a", "direction": "children", "recursive": true, "max_depth": 10, "format": "json" }),
            )
            .expect("cyclic get_dependency_tree must terminate"),
    );
    assert!(cyc["tree"].as_array().unwrap().len() <= 2);

    let wide = structured(
        server
            .dispatch_tool_sync(
                "get_dependency_tree",
                &json!({ "id": "wide-root", "direction": "children", "recursive": true, "format": "json" }),
            )
            .expect("wide get_dependency_tree json"),
    );
    assert_eq!(wide["tree"].as_array().unwrap().len(), 100);
    assert_eq!(wide["truncated"].as_bool(), Some(true));

    let wide_md = full_text(
        &server
            .dispatch_tool_sync(
                "get_dependency_tree",
                &json!({ "id": "wide-root", "direction": "children", "recursive": true, "format": "markdown" }),
            )
            .expect("wide get_dependency_tree markdown"),
    );
    assert!(
        wide_md.to_ascii_lowercase().contains("truncated"),
        "wide markdown tree must include truncation notice: {wide_md}"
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
fn test_detect_weight_divergence_paging_and_schema() {
    let schema = tool_input_schema("detect_weight_divergence");
    assert_eq!(schema["properties"]["limit"]["minimum"].as_u64(), Some(1));
    assert_eq!(schema["properties"]["limit"]["maximum"].as_u64(), Some(100));
    assert_eq!(schema["properties"]["offset"]["minimum"].as_u64(), Some(0));

    let tmp = tempfile::tempdir().unwrap();
    let tasks_dir = tmp.path().join("tasks");
    std::fs::create_dir_all(&tasks_dir).unwrap();
    std::fs::write(
        tasks_dir.join("target-div.md"),
        "---\nid: target-div\ntitle: Divergence Target\ntype: target\nstatus: ready\nseverity: 1\n---\n\nTarget.\n",
    )
    .unwrap();
    for i in 0..60 {
        std::fs::write(
            tasks_dir.join(format!("div-{i:02}.md")),
            format!(
                "---\nid: div-{i:02}\ntitle: Divergent Task {i:02}\ntype: task\nstatus: ready\nmodified: 2020-01-01T00:00:00Z\ncontributes_to:\n  - to: target-div\n    weight: Certain\n    why: Crucial contribution\n---\n\nTask {i:02}.\n"
            ),
        )
        .unwrap();
    }
    let server = make_server(tmp.path(), false);

    let p1_res = server
        .dispatch_tool_sync("detect_weight_divergence", &json!({ "threshold_days": 1 }))
        .expect("detect_weight_divergence default");
    let p1_text = full_text(&p1_res);
    let p1 = p1_res
        .structured_content
        .as_ref()
        .expect("detect_weight_divergence must return structured paging metadata");
    assert_eq!(p1["total"].as_u64(), Some(60));
    assert_eq!(p1["showing"].as_u64(), Some(50));
    assert_eq!(p1["offset"].as_u64(), Some(0));
    assert_eq!(p1["has_more"].as_bool(), Some(true));
    assert_eq!(p1["next_offset"].as_u64(), Some(50));
    assert!(
        p1_text.contains("offset=50"),
        "markdown output must include paging cue: {p1_text}"
    );

    let p2 = structured(
        server
            .dispatch_tool_sync(
                "detect_weight_divergence",
                &json!({ "threshold_days": 1, "limit": 20, "offset": 50 }),
            )
            .expect("detect_weight_divergence page 2"),
    );
    assert_eq!(p2["total"].as_u64(), Some(60));
    assert_eq!(p2["showing"].as_u64(), Some(10));
    assert_eq!(p2["offset"].as_u64(), Some(50));
    assert_eq!(p2["has_more"].as_bool(), Some(false));
    assert!(p2.get("next_offset").is_none_or(Value::is_null));
}

#[test]
fn test_search_and_list_tasks_and_orphans_markdown_paging_cues() {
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

    let orphans_md = full_text(
        &server
            .dispatch_tool_sync("pkb_orphans", &json!({ "limit": 10 }))
            .expect("pkb_orphans markdown"),
    );
    assert!(
        orphans_md.contains("offset=10"),
        "pkb_orphans markdown must include offset=10 cue: {orphans_md}"
    );
}

#[test]
fn test_retired_and_published_schema_bounds_and_descriptions() {
    let find_dup = tool_input_schema("find_duplicates");
    assert_eq!(find_dup["properties"]["limit"]["minimum"].as_u64(), Some(1));
    assert_eq!(find_dup["properties"]["limit"]["maximum"].as_u64(), Some(100));
    let find_dup_desc = find_dup["properties"]["limit"]["description"]
        .as_str()
        .unwrap_or("");
    assert!(
        find_dup_desc.contains("default: 50") && find_dup_desc.contains("max: 100"),
        "find_duplicates limit description must document default 50 and max 100: {find_dup_desc}"
    );

    assert_eq!(
        tool_input_schema("top_n_by_metric")["properties"]["n"]["maximum"].as_u64(),
        Some(100)
    );
    assert_eq!(
        tool_input_schema("nested_tasks")["properties"]["limit"]["maximum"].as_u64(),
        Some(100)
    );
    assert_eq!(
        tool_input_schema("get_dependency_tree")["properties"]["max_depth"]["maximum"].as_u64(),
        Some(20)
    );
    assert_eq!(
        tool_input_schema("pkb_trace")["properties"]["max_paths"]["maximum"].as_u64(),
        Some(20)
    );
    assert_eq!(
        tool_input_schema("graph_excalidraw")["properties"]["hops"]["minimum"].as_u64(),
        Some(1)
    );
    assert_eq!(
        tool_input_schema("graph_excalidraw")["properties"]["hops"]["maximum"].as_u64(),
        Some(5)
    );
    assert_eq!(
        tool_input_schema("detect_weight_divergence")["properties"]["limit"]["maximum"].as_u64(),
        Some(100)
    );
    assert_eq!(
        tool_input_schema("detect_weight_divergence")["properties"]["offset"]["minimum"].as_u64(),
        Some(0)
    );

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
