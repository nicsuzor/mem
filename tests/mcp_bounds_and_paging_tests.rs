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
        "---\nid: contact-legacy\ntitle: Legacy Contact\ntype: contact\nemail: legacy@example.org\nphone: \"+1-555-0100\"\norg: Example Corp\n---\n\nLegacy contact body.\n",
    )
    .unwrap();
    let server = make_server(tmp.path(), false);

    let doc = structured(
        server
            .dispatch_tool_sync(
                "get_document",
                &json!({ "id": "contact-legacy", "format": "json" }),
            )
            .expect("get_document on legacy contact"),
    );
    assert!(
        doc.get("contact").is_none(),
        "get_document must not emit a 'contact' object: {doc}"
    );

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
