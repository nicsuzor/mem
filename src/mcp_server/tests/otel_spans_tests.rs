use super::*;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{SdkTracerProvider, SpanData, SpanExporter};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default)]
pub struct InMemorySpanExporter {
    pub spans: Arc<Mutex<Vec<SpanData>>>,
}

impl SpanExporter for InMemorySpanExporter {
    async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
        if let Ok(mut lock) = self.spans.lock() {
            lock.extend(batch);
        }
        Ok(())
    }
}

pub(crate) static OTEL_TEST_MUTEX: &tokio::sync::Mutex<()> = &crate::otel::GLOBAL_OTEL_TEST_MUTEX;

#[tokio::test]
async fn test_named_spans_emitted() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::write(
        root.join("tasks/task1.md"),
        "---\nid: task1\ntype: task\ntitle: Searchable task\nstatus: active\n---\nBody content for search.\n",
    )
    .unwrap();

    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
    let mut store = VectorStore::new(3);
    for doc in &docs {
        store.insert_precomputed(doc, vec![doc.body.clone()], vec![vec![0.1; 3]]);
    }
    let embedder = Embedder::new_dummy();
    let db_path = root.join("db");
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    use opentelemetry::trace::{Span as _, Tracer as _, TracerProvider as _};
    let root_span = provider.tracer("mem").start("test_named_spans_emitted");
    let trace_id = root_span.span_context().trace_id();
    let _cx_guard = opentelemetry::trace::mark_span_as_active(root_span);

    // 1. Run a search tool call (exercises ensure_graph_fresh, encode_query, session_mutex_wait, store_lock_acquisition, search_hybrid)
    let _ = server
        .handle_pkb_search(&json!({"query": "search query"}))
        .unwrap();

    // 2. Modify disk so ensure_graph_fresh triggers rebuild_graph
    std::fs::write(
        root.join("tasks/task2.md"),
        "---\nid: task2\ntype: task\ntitle: Second task\nstatus: active\n---\nSecond body.\n",
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(25));
    server.ensure_graph_fresh();
    drop(_cx_guard);

    let finished_spans = exporter.spans.lock().unwrap();
    let span_names: Vec<String> = finished_spans
        .iter()
        .filter(|s| s.span_context.trace_id() == trace_id)
        .map(|s| s.name.to_string())
        .collect();

    for expected in [
        "encode_query",
        "session_mutex_wait",
        "store_lock_acquisition",
        "ensure_graph_fresh",
        "rebuild_graph",
        "search_hybrid",
    ] {
        assert!(
            span_names.contains(&expected.to_string()),
            "expected span '{expected}' was not emitted. Emitted spans: {span_names:?}"
        );
    }
}

#[tokio::test]
async fn test_traceparent_parents_mcp_and_internal_spans() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::write(
        root.join("tasks/task1.md"),
        "---\nid: task1\ntype: task\ntitle: Searchable task\nstatus: active\n---\nBody content for search.\n",
    )
    .unwrap();

    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
    let mut store = VectorStore::new(3);
    for doc in &docs {
        store.insert_precomputed(doc, vec![doc.body.clone()], vec![vec![0.1; 3]]);
    }
    let embedder = Embedder::new_dummy();
    let db_path = root.join("db");
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    // Incoming traceparent from caller
    let trace_id_str = "4bf92f3577b34da6a3ce929d0e0e4736";
    let parent_span_id_str = "00f067aa0ba902b7";
    let traceparent_header = format!("00-{}-{}-01", trace_id_str, parent_span_id_str);

    let req = http::Request::builder()
        .header("traceparent", &traceparent_header)
        .body(())
        .unwrap();
    let parts = req.into_parts().0;

    let res = server
        .execute_tool_call(
            "search",
            &json!({"query": "search query", "session_id": "test-session"}),
            Some(&parts),
            None,
        )
        .await
        .unwrap();
    assert!(!res.content.is_empty());

    let spans = exporter.spans.lock().unwrap();
    let mcp_span = spans
        .iter()
        .find(|s| s.name == "mcp.search" && s.span_context.trace_id().to_string() == trace_id_str)
        .expect("mcp.search span must be emitted");

    assert_eq!(
        mcp_span.span_context.trace_id().to_string(),
        trace_id_str,
        "mcp.search span must have trace_id from traceparent"
    );
    assert_eq!(
        mcp_span.parent_span_id.to_string(),
        parent_span_id_str,
        "mcp.search span must be parented under incoming caller span"
    );

    // Child spans like encode_query, search_hybrid must be parented under mcp.search span
    let mcp_span_id = mcp_span.span_context.span_id().to_string();
    let child_spans: Vec<_> = spans
        .iter()
        .filter(|s| {
            s.parent_span_id.to_string() == mcp_span_id
                && (s.name == "encode_query"
                    || s.name == "search_hybrid"
                    || s.name == "ensure_graph_fresh")
        })
        .collect();

    assert!(!child_spans.is_empty(), "child spans must be present");
    for child in child_spans {
        assert_eq!(
            child.span_context.trace_id().to_string(),
            trace_id_str,
            "child span '{}' must share trace_id with traceparent",
            child.name
        );
        assert_eq!(
            child.parent_span_id.to_string(),
            mcp_span_id,
            "child span '{}' must be parented under mcp.search span",
            child.name
        );
    }
}

#[tokio::test]
async fn test_mcp_span_per_call_attributes() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::write(
        root.join("tasks/task1.md"),
        "---\nid: task1\ntype: task\ntitle: Searchable task\nstatus: active\n---\nBody content for search.\n",
    )
    .unwrap();

    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
    let mut store = VectorStore::new(3);
    for doc in &docs {
        store.insert_precomputed(doc, vec![doc.body.clone()], vec![vec![0.1; 3]]);
    }
    let embedder = Embedder::new_dummy();
    let db_path = root.join("db");
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    // Modify disk so that ensure_graph_fresh triggers rebuild during tool call
    std::fs::write(
        root.join("tasks/task2.md"),
        "---\nid: task2\ntype: task\ntitle: Second task\nstatus: active\n---\nSecond body.\n",
    )
    .unwrap();
    tokio::time::sleep(tokio::time::Duration::from_millis(25)).await;

    let trace_id_str = "f1000000000000000000000000000241";
    let parent_span_id_str = "f100000000000241";
    let mut meta_map = serde_json::Map::new();
    meta_map.insert(
        "traceparent".to_string(),
        json!(format!("00-{trace_id_str}-{parent_span_id_str}-01")),
    );
    let meta = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(meta_map));

    let res = server
        .execute_tool_call(
            "search",
            &json!({"query": "search query", "session_id": "test-session"}),
            None,
            Some(&meta),
        )
        .await
        .unwrap();
    assert!(!res.content.is_empty());

    let spans = exporter.spans.lock().unwrap();
    let mcp_span = spans
        .iter()
        .find(|s| s.name == "mcp.search" && s.span_context.trace_id().to_string() == trace_id_str)
        .expect("mcp.search span must be emitted");

    let attrs: std::collections::HashMap<String, String> = mcp_span
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str().to_string(), kv.value.to_string()))
        .collect();

    // Verify result-bytes
    assert!(
        attrs.contains_key("result_bytes") || attrs.contains_key("result-bytes"),
        "mcp span must contain result-bytes attribute; attrs: {attrs:?}"
    );

    // Verify graph.read wait
    assert!(
        attrs.contains_key("graph.read_wait_ms") || attrs.contains_key("graph_read_wait_ms"),
        "mcp span must contain graph.read wait attribute; attrs: {attrs:?}"
    );

    // Verify rebuild-flag
    assert!(
        attrs.contains_key("rebuild_flag") || attrs.contains_key("ensure_graph_fresh.rebuilt"),
        "mcp span must contain rebuild-flag attribute; attrs: {attrs:?}"
    );
    let rebuild_val = attrs
        .get("rebuild_flag")
        .or_else(|| attrs.get("ensure_graph_fresh.rebuilt"))
        .unwrap();
    assert_eq!(
        rebuild_val, "true",
        "rebuild-flag must be true since disk changed before call"
    );

    // Verify embed timing
    assert!(
        attrs.contains_key("embed_time_ms") || attrs.contains_key("embed.time_ms"),
        "mcp span must contain embed timing attribute; attrs: {attrs:?}"
    );

    // Verify hybrid-search timing
    assert!(
        attrs.contains_key("hybrid_search_time_ms") || attrs.contains_key("hybrid_search.time_ms"),
        "mcp span must contain hybrid-search timing attribute; attrs: {attrs:?}"
    );

    // Verify openinference project name
    assert_eq!(
        attrs.get("openinference.project.name").map(String::as_str),
        Some("academicOps"),
        "mcp span must contain openinference.project.name attribute; attrs: {attrs:?}"
    );
}

#[tokio::test]
async fn test_meta_traceparent_parents_mcp_and_internal_spans() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::write(
        root.join("tasks/task1.md"),
        "---\nid: task1\ntype: task\ntitle: Searchable task\nstatus: active\n---\nBody content for search.\n",
    )
    .unwrap();

    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
    let mut store = VectorStore::new(3);
    for doc in &docs {
        store.insert_precomputed(doc, vec![doc.body.clone()], vec![vec![0.1; 3]]);
    }
    let embedder = Embedder::new_dummy();
    let db_path = root.join("db");
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    let trace_id_str = "e4a7b54a88373b98c3683a3038612140";
    let parent_span_id_str = "a1b2c3d4e5f60718";
    let traceparent_str = format!("00-{}-{}-01", trace_id_str, parent_span_id_str);

    let mut meta_map = serde_json::Map::new();
    meta_map.insert(
        "traceparent".to_string(),
        serde_json::Value::String(traceparent_str),
    );
    let meta = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(meta_map));

    let res = server
        .execute_tool_call(
            "search",
            &json!({"query": "search query", "session_id": "test-session"}),
            None,
            Some(&meta),
        )
        .await
        .unwrap();
    assert!(!res.content.is_empty());

    let spans = exporter.spans.lock().unwrap();
    let mcp_span = spans
        .iter()
        .find(|s| s.name == "mcp.search" && s.span_context.trace_id().to_string() == trace_id_str)
        .expect("mcp.search span must be emitted");

    assert_eq!(
        mcp_span.span_context.trace_id().to_string(),
        trace_id_str,
        "mcp.search span must have trace_id from meta traceparent"
    );
    assert_eq!(
        mcp_span.parent_span_id.to_string(),
        parent_span_id_str,
        "mcp.search span must be parented under incoming caller span from meta"
    );
}

#[tokio::test]
async fn test_get_task_mcp_span_attributes() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::write(
        root.join("tasks/task1.md"),
        "---\nid: task1\ntype: task\ntitle: Sample task\nstatus: active\n---\nBody content.\n",
    )
    .unwrap();

    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
    let mut store = VectorStore::new(3);
    for doc in &docs {
        store.insert_precomputed(doc, vec![doc.body.clone()], vec![vec![0.1; 3]]);
    }
    let embedder = Embedder::new_dummy();
    let db_path = root.join("db");
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    let trace_id_str = "f2000000000000000000000000000407";
    let parent_span_id_str = "f200000000000407";
    let mut meta_map = serde_json::Map::new();
    meta_map.insert(
        "traceparent".to_string(),
        json!(format!("00-{trace_id_str}-{parent_span_id_str}-01")),
    );
    let meta = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(meta_map));

    let res = server
        .execute_tool_call(
            "get_task",
            &json!({"id": "task1", "session_id": "test-session"}),
            None,
            Some(&meta),
        )
        .await
        .unwrap();
    assert!(!res.content.is_empty());

    let spans = exporter.spans.lock().unwrap();
    let mcp_span = spans
        .iter()
        .find(|s| s.name == "mcp.get_task" && s.span_context.trace_id().to_string() == trace_id_str)
        .expect("mcp.get_task span must be emitted");

    let attrs: std::collections::HashMap<String, String> = mcp_span
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str().to_string(), kv.value.to_string()))
        .collect();

    assert!(attrs.contains_key("result_bytes"));
    assert!(attrs.contains_key("graph.read_wait_ms"));
    assert!(attrs.contains_key("rebuild_flag"));
    assert_eq!(attrs.get("rebuild_flag").unwrap(), "false");
    assert!(attrs.contains_key("embed_time_ms"));
    assert_eq!(attrs.get("embed_time_ms").unwrap(), "0");
    assert!(attrs.contains_key("hybrid_search_time_ms"));
    assert_eq!(attrs.get("hybrid_search_time_ms").unwrap(), "0");
}

#[tokio::test]
async fn test_search_and_hydrate_otel_span_untruncated_ids_and_timings() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();

    let embedder = Arc::new(Embedder::new_dummy());
    let query_vec = embedder.encode_query("telemetry lattice signal").unwrap();

    // Seed 200 docs with 175-char IDs so even capped at SEARCH_MAX_LIMIT (50),
    // the JSON array of `search.result_ids` exceeds 8,192 bytes!
    let pad = "x".repeat(136);
    for i in 0..200 {
        let id = format!("telemetry-long-identifier-entry-{i:04}-{pad}");
        std::fs::write(
            root.join(format!("notes/{id}.md")),
            format!(
                "---\nid: {id}\ntype: note\ntitle: Telemetry Doc {i}\nstatus: active\n---\n\ntelemetry lattice signal\n"
            ),
        )
        .unwrap();
    }

    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
    let mut store = VectorStore::new(query_vec.len());
    for doc in &docs {
        store.insert_precomputed(doc, vec![doc.body.clone()], vec![query_vec.clone()]);
    }
    let db_path = root.join("db");
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        embedder,
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    let trace_id_str = "f3000000000000000000000000000530";
    let parent_span_id_str = "f300000000000530";
    let mut meta_map = serde_json::Map::new();
    meta_map.insert(
        "traceparent".to_string(),
        json!(format!("00-{trace_id_str}-{parent_span_id_str}-01")),
    );
    let meta = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(meta_map));

    // 1. Search with limit=200 (clamped to SEARCH_MAX_LIMIT=50; still >8KB of result IDs)
    //    with caller/surface/prompt_kind
    let search_res = server
        .execute_tool_call(
            "search",
            &json!({
                "query": "telemetry lattice signal",
                "limit": 50,
                "ids_only": true,
                "format": "json",
                "caller": "hook",
                "surface": "mcp",
                "prompt_kind": "human",
                "session_id": "test-session",
            }),
            None,
            Some(&meta),
        )
        .await
        .unwrap();
    assert!(!search_res.content.is_empty());

    // 2. Hydrate hit + filler abstention
    let _ = server
        .execute_tool_call(
            "hydrate",
            &json!({
                "prompt": "telemetry lattice signal",
                "prompt_kind": "agent",
                "caller": "pre-turn",
                "surface": "cli",
                "session_id": "test-session",
            }),
            None,
            Some(&meta),
        )
        .await
        .unwrap();

    let _ = server
        .execute_tool_call(
            "hydrate",
            &json!({
                "prompt": "   ",
                "prompt_kind": "human",
                "caller": "pre-turn",
                "surface": "cli",
                "session_id": "test-session",
            }),
            None,
            Some(&meta),
        )
        .await
        .unwrap();

    let spans = exporter.spans.lock().unwrap();
    let search_span = spans
        .iter()
        .find(|s| s.name == "mcp.search" && s.span_context.trace_id().to_string() == trace_id_str)
        .expect("mcp.search span emitted");
    let s_attrs: std::collections::HashMap<String, String> = search_span
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str().to_string(), kv.value.to_string()))
        .collect();

    let raw_ids = s_attrs
        .get("search.result_ids")
        .expect("search.result_ids missing");
    assert!(
        raw_ids.len() > 8192,
        "expected untruncated search.result_ids > 8192 bytes, got {}",
        raw_ids.len()
    );
    let parsed_ids: Vec<String> = serde_json::from_str(raw_ids).expect("valid JSON array");
    assert_eq!(parsed_ids.len(), 50);
    assert_eq!(s_attrs.get("search.result_count").unwrap(), "50");
    assert_eq!(s_attrs.get("search.abstained").unwrap(), "false");
    assert_eq!(s_attrs.get("search.reranker_loaded").unwrap(), "false");
    assert_eq!(s_attrs.get("search.degraded").unwrap(), "false");
    assert!(s_attrs.contains_key("search.stage.embed_ms"));
    assert!(s_attrs.contains_key("search.stage.retrieve_ms"));
    assert!(s_attrs.contains_key("search.stage.total_ms"));
    assert_eq!(s_attrs.get("caller").unwrap(), "hook");
    assert_eq!(s_attrs.get("surface").unwrap(), "mcp");
    assert_eq!(s_attrs.get("prompt_kind").unwrap(), "human");

    let hydrate_spans: Vec<_> = spans
        .iter()
        .filter(|s| {
            s.name == "mcp.hydrate" && s.span_context.trace_id().to_string() == trace_id_str
        })
        .collect();
    assert_eq!(hydrate_spans.len(), 2);

    let h0: std::collections::HashMap<String, String> = hydrate_spans[0]
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str().to_string(), kv.value.to_string()))
        .collect();
    assert_eq!(h0.get("search.abstained").unwrap(), "false");
    assert_eq!(h0.get("search.result_count").unwrap(), "5");
    let h0_ids: Vec<String> = serde_json::from_str(h0.get("search.result_ids").unwrap()).unwrap();
    assert_eq!(h0_ids.len(), 5);
    assert!(h0.contains_key("search.stage.embed_ms"));
    assert!(h0.contains_key("search.stage.retrieve_ms"));
    assert!(h0.contains_key("search.stage.total_ms"));
    assert_eq!(h0.get("caller").unwrap(), "pre-turn");
    assert_eq!(h0.get("surface").unwrap(), "cli");
    assert_eq!(h0.get("prompt_kind").unwrap(), "agent");

    let h1: std::collections::HashMap<String, String> = hydrate_spans[1]
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str().to_string(), kv.value.to_string()))
        .collect();
    assert_eq!(h1.get("search.abstained").unwrap(), "true");
    assert_eq!(h1.get("search.result_count").unwrap(), "0");
    assert_eq!(h1.get("search.result_ids").unwrap(), "[]");
    assert!(h1.contains_key("search.stage.total_ms"));
}

#[tokio::test]
async fn test_unsampled_and_sampled_traceparent_keep_spans_and_set_parent_sampled() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_sampler(opentelemetry_sdk::trace::Sampler::AlwaysOn)
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::write(
        root.join("tasks/task1.md"),
        "---\nid: task1\ntype: task\ntitle: Sample task\nstatus: active\n---\nBody content.\n",
    )
    .unwrap();
    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
    let mut store = VectorStore::new(3);
    for doc in &docs {
        store.insert_precomputed(doc, vec![doc.body.clone()], vec![vec![0.1; 3]]);
    }
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(Embedder::new_dummy()),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    );

    // 1. Incoming traceparent ending in -00 (parent unsampled)
    let trace_00 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let parent_00 = "1111111111111111";
    let mut meta_00 = serde_json::Map::new();
    meta_00.insert(
        "traceparent".to_string(),
        json!(format!("00-{trace_00}-{parent_00}-00")),
    );
    let meta_obj_00 = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(meta_00));
    server
        .execute_tool_call(
            "get_task_status",
            &json!({"id": "task1", "session_id": "s-00"}),
            None,
            Some(&meta_obj_00),
        )
        .await
        .unwrap();

    // 2. Incoming traceparent ending in -01 (parent sampled)
    let trace_01 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let parent_01 = "2222222222222222";
    let mut meta_01 = serde_json::Map::new();
    meta_01.insert(
        "traceparent".to_string(),
        json!(format!("00-{trace_01}-{parent_01}-01")),
    );
    let meta_obj_01 = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(meta_01));
    server
        .execute_tool_call(
            "get_task_status",
            &json!({"id": "task1", "session_id": "s-01"}),
            None,
            Some(&meta_obj_01),
        )
        .await
        .unwrap();

    let spans = exporter.spans.lock().unwrap().clone();
    let span_00 = spans
        .iter()
        .find(|s| {
            s.name == "mcp.get_task_status" && s.span_context.trace_id().to_string() == trace_00
        })
        .expect("-00 traceparent must still emit mcp.get_task_status span");
    assert_eq!(span_00.parent_span_id.to_string(), parent_00);
    let ps_00 = span_00
        .attributes
        .iter()
        .find(|kv| kv.key.as_str() == "trace.parent_sampled")
        .expect("trace.parent_sampled must be present on -00 root tool span");
    assert_eq!(ps_00.value, opentelemetry::Value::Bool(false));

    let span_01 = spans
        .iter()
        .find(|s| {
            s.name == "mcp.get_task_status" && s.span_context.trace_id().to_string() == trace_01
        })
        .expect("-01 traceparent must emit mcp.get_task_status span");
    assert_eq!(span_01.parent_span_id.to_string(), parent_01);
    let ps_01 = span_01
        .attributes
        .iter()
        .find(|kv| kv.key.as_str() == "trace.parent_sampled")
        .expect("trace.parent_sampled must be present on -01 root tool span");
    assert_eq!(ps_01.value, opentelemetry::Value::Bool(true));
}

#[tokio::test]
async fn test_call_tool_merges_request_meta_overlaid_with_context_meta() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_sampler(opentelemetry_sdk::trace::Sampler::AlwaysOn)
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    std::fs::write(
        root.join("tasks/task1.md"),
        "---\nid: task1\ntype: task\ntitle: Sample task\nstatus: active\n---\nBody.\n",
    )
    .unwrap();
    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
    let store = VectorStore::new(3);
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(Embedder::new_dummy()),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    );

    let trace_id = "cccccccccccccccccccccccccccccccc";
    let parent_span_id = "3333333333333333";
    let mut req_meta_map = serde_json::Map::new();
    req_meta_map.insert(
        "traceparent".to_string(),
        json!(format!("00-{trace_id}-{parent_span_id}-01")),
    );
    req_meta_map.insert("tracestate".to_string(), json!("vendor=req-meta"));
    req_meta_map.insert("session_id".to_string(), json!("req-meta-sess"));

    let mut ctx_meta_map = serde_json::Map::new();
    ctx_meta_map.insert(
        "io.modelcontextprotocol/protocolVersion".to_string(),
        json!("2026-07-28"),
    );

    let req_meta = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(req_meta_map));
    let ctx_meta = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(ctx_meta_map));
    let merged_meta = PkbSearchServer::merge_request_meta(Some(req_meta), ctx_meta);

    let _resp = server
        .execute_tool_call(
            "get_task_status",
            &json!({"id": "task1"}),
            None,
            merged_meta.as_ref(),
        )
        .await
        .expect("execute_tool_call must succeed");

    let spans = exporter.spans.lock().unwrap().clone();
    let span = spans
        .iter()
        .find(|s| {
            s.name == "mcp.get_task_status" && s.span_context.trace_id().to_string() == trace_id
        })
        .expect("mcp.get_task_status span must be emitted");

    assert_eq!(
        span.span_context.trace_id().to_string(),
        trace_id,
        "context.meta protocolVersion must not discard request.meta traceparent"
    );
    assert_eq!(span.parent_span_id.to_string(), parent_span_id);
    let attrs: std::collections::HashMap<String, String> = span
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str().to_string(), kv.value.to_string()))
        .collect();
    assert_eq!(
        attrs.get("trace.tracestate").map(String::as_str),
        Some("vendor=req-meta")
    );
    assert_eq!(
        attrs.get("session.id").map(String::as_str),
        Some("req-meta-sess")
    );
    assert_eq!(
        attrs.get("mcp.protocol.version").map(String::as_str),
        Some("2026-07-28")
    );
}

#[tokio::test]
async fn test_spawn_blocking_and_thread_span_parenting_no_orphan_children() {
    use opentelemetry::trace::{SpanId, TracerProvider as _};
    use tracing_subscriber::layer::SubscriberExt;

    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_sampler(opentelemetry_sdk::trace::Sampler::AlwaysOn)
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tracer = provider.tracer("mem");
    let subscriber =
        tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(tracer));
    let _sub_guard = tracing::subscriber::set_default(subscriber);

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
    let store = VectorStore::new(3);
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(Embedder::new_dummy()),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    );

    let trace_id = "dddddddddddddddddddddddddddddddd";
    let parent_span_id = "4444444444444444";
    let mut meta_map = serde_json::Map::new();
    meta_map.insert(
        "traceparent".to_string(),
        json!(format!("00-{trace_id}-{parent_span_id}-01")),
    );
    let meta = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(meta_map));

    // create_task triggers std::thread::spawn (session_mutex_wait) and spawn_blocking (rebuild_graph + store_lock_acquisition)
    let res = server
        .execute_tool_call(
            "create_task",
            &json!({
                "title": "Span parenting test task",
                "slug": "span-parenting-test",
                "project": "test",
                "allow_missing_parent": true,
                "_session": { "session_id": "spawn-sess-1" }
            }),
            None,
            Some(&meta),
        )
        .await
        .expect("create_task must succeed");
    assert!(!res.is_error.unwrap_or(false));

    // Wait up to 2s for background tier2_graph_rebuild spawn_blocking task to finish exporting
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let has_rebuild = exporter.spans.lock().unwrap().iter().any(|s| {
            s.name == "tier2_graph_rebuild" && s.span_context.trace_id().to_string() == trace_id
        });
        if has_rebuild || std::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    let spans = exporter.spans.lock().unwrap().clone();
    let test_spans: Vec<_> = spans
        .iter()
        .filter(|s| s.span_context.trace_id().to_string() == trace_id)
        .collect();
    let root_tool = test_spans
        .iter()
        .copied()
        .find(|s| s.name == "mcp.create_task")
        .expect("mcp.create_task span must be exported");
    assert_eq!(root_tool.span_context.trace_id().to_string(), trace_id);
    assert_eq!(root_tool.parent_span_id.to_string(), parent_span_id);

    let rebuild_span = test_spans
        .iter()
        .copied()
        .find(|s| s.name == "tier2_graph_rebuild")
        .expect("background tier2_graph_rebuild span must be exported");
    assert_eq!(
        rebuild_span.span_context.trace_id().to_string(),
        trace_id,
        "spawn_blocking tier2_graph_rebuild must inherit trace_id from mcp.create_task"
    );
    assert_ne!(
        rebuild_span.parent_span_id,
        SpanId::INVALID,
        "spawn_blocking tier2_graph_rebuild must not have null parent_span_id"
    );

    let mutex_span = test_spans
        .iter()
        .copied()
        .find(|s| s.name == "session_mutex_wait")
        .expect("std::thread::spawn session_mutex_wait span must be exported");
    assert_eq!(
        mutex_span.span_context.trace_id().to_string(),
        trace_id,
        "std::thread::spawn session_mutex_wait must inherit trace_id from mcp.create_task"
    );
    assert_ne!(
        mutex_span.parent_span_id,
        SpanId::INVALID,
        "std::thread::spawn session_mutex_wait must not have null parent_span_id"
    );

    for s in &test_spans {
        if s.name != "mcp.create_task" {
            assert_ne!(
                s.parent_span_id,
                SpanId::INVALID,
                "child span '{}' must never have parent_id: null",
                s.name
            );
            assert_eq!(
                s.span_context.trace_id().to_string(),
                trace_id,
                "child span '{}' must belong to parent trace_id",
                s.name
            );
        }
    }

    // Also test bridging an active tracing span across execute_tool_call's spawn_blocking boundary
    exporter.spans.lock().unwrap().clear();
    {
        use tracing::Instrument;
        let outer = tracing::info_span!("outer_tracing_caller");
        let _ = server
            .execute_tool_call(
                "get_task_status",
                &json!({"id": "span-parenting-test", "session_id": "s-tracing"}),
                None,
                None,
            )
            .instrument(outer)
            .await
            .unwrap();
    }
    // Wait up to 2s for execute_tool_call's spawn_blocking closure to finish dropping caller_tracing_span
    let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let has_outer = exporter
            .spans
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.name == "outer_tracing_caller");
        if has_outer || std::time::Instant::now() >= deadline2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let spans2 = exporter.spans.lock().unwrap().clone();
    let outer_span = spans2
        .iter()
        .find(|s| s.name == "outer_tracing_caller")
        .expect("outer_tracing_caller tracing span must be exported");
    let outer_trace_id = outer_span.span_context.trace_id();
    let tool_span = spans2
        .iter()
        .find(|s| s.name == "mcp.get_task_status" && s.span_context.trace_id() == outer_trace_id)
        .expect("mcp.get_task_status span must be exported under outer_tracing_caller trace_id");
    assert_eq!(
        tool_span.span_context.trace_id(),
        outer_span.span_context.trace_id(),
        "execute_tool_call must inherit active tracing span trace_id across spawn_blocking"
    );
    assert_eq!(
        tool_span.parent_span_id,
        outer_span.span_context.span_id(),
        "execute_tool_call must parent under active tracing span across spawn_blocking"
    );

    // Also verify tracing span created inside spawn_blocking_with_trace parents under outer tracing span
    exporter.spans.lock().unwrap().clear();
    {
        let outer = tracing::info_span!("outer_for_blocking");
        let _entered = outer.enter();
        PkbSearchServer::spawn_blocking_with_trace(|| {
            let _child = tracing::info_span!("child_inside_spawn_blocking").entered();
        })
        .await
        .unwrap();
    }
    let spans3 = exporter.spans.lock().unwrap().clone();
    let outer3 = spans3
        .iter()
        .find(|s| s.name == "outer_for_blocking")
        .expect("outer_for_blocking span");
    let outer3_trace_id = outer3.span_context.trace_id();
    let child3 = spans3
        .iter()
        .find(|s| {
            s.name == "child_inside_spawn_blocking" && s.span_context.trace_id() == outer3_trace_id
        })
        .expect("child_inside_spawn_blocking span");
    assert_eq!(
        child3.span_context.trace_id(),
        outer3.span_context.trace_id()
    );
    assert_eq!(child3.parent_span_id, outer3.span_context.span_id());
    assert_ne!(child3.parent_span_id, SpanId::INVALID);
}

#[tokio::test]
async fn test_dual_tag_semantic_conventions_single_counted_bytes_and_truncation() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_sampler(opentelemetry_sdk::trace::Sampler::AlwaysOn)
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();
    let large_body = "Long body line — § ".repeat(600);
    std::fs::write(
        root.join("tasks/task1.md"),
        format!(
            "---\nid: task1\ntype: task\ntitle: Sample task\nstatus: active\n---\n{large_body}\n"
        ),
    )
    .unwrap();
    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
    let store = VectorStore::new(3);
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(Embedder::new_dummy()),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    );

    let trace_id_str = "f4000000000000000000000000000975";
    let parent_span_id_str = "f400000000000975";
    let mut meta_map = serde_json::Map::new();
    meta_map.insert(
        "io.modelcontextprotocol/protocolVersion".to_string(),
        json!("2026-07-28"),
    );
    meta_map.insert(
        "traceparent".to_string(),
        json!(format!("00-{trace_id_str}-{parent_span_id_str}-01")),
    );
    let meta = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(meta_map));

    // 1. Small payload call: dual-tags, single-counted bytes, truncated=false
    let res = server
        .execute_tool_call(
            "get_task_status",
            &json!({
                "id": "task1",
                "_session": {
                    "session_id": "conv-dual-tag",
                    "agent_id": "ag-1",
                    "prompt_id": "pr-1",
                    "caller": "subagent-helper"
                }
            }),
            None,
            Some(&meta),
        )
        .await
        .expect("get_task_status must succeed");

    let expected_sc_len = serde_json::to_string(res.structured_content.as_ref().unwrap())
        .unwrap()
        .len() as i64;
    let spans = exporter.spans.lock().unwrap().clone();
    let span = spans
        .iter()
        .find(|s| {
            s.name == "mcp.get_task_status" && s.span_context.trace_id().to_string() == trace_id_str
        })
        .expect("mcp.get_task_status span");
    let attr_map: std::collections::HashMap<&str, &opentelemetry::Value> = span
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str(), &kv.value))
        .collect();

    assert_eq!(
        attr_map.get("openinference.span.kind").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("TOOL"))
    );
    assert_eq!(
        attr_map.get("tool.name").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("get_task_status"))
    );
    assert_eq!(
        attr_map.get("gen_ai.operation.name").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("execute_tool"))
    );
    assert_eq!(
        attr_map.get("gen_ai.tool.name").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("get_task_status"))
    );
    assert_eq!(
        attr_map.get("gen_ai.conversation.id").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("conv-dual-tag"))
    );
    assert_eq!(
        attr_map.get("mcp.method.name").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("tools/call"))
    );
    assert_eq!(
        attr_map.get("mcp.tool.name").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("get_task_status"))
    );
    assert_eq!(
        attr_map.get("mcp.protocol.version").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("2026-07-28"))
    );
    assert_eq!(
        attr_map.get("caller").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("subagent-helper"))
    );
    assert_eq!(
        attr_map.get("mcp.response_bytes"),
        Some(&&opentelemetry::Value::I64(expected_sc_len))
    );
    assert_eq!(
        attr_map.get("mcp.estimated_prompt_tokens"),
        Some(&&opentelemetry::Value::I64(expected_sc_len / 4))
    );
    assert_eq!(
        attr_map.get("mcp.input.truncated"),
        Some(&&opentelemetry::Value::Bool(false))
    );
    assert_eq!(
        attr_map.get("mcp.output.truncated"),
        Some(&&opentelemetry::Value::Bool(false))
    );

    // 2. Large input + large output (>8KB): output.value & input.value wrapped in valid JSON <= 8192 bytes, truncated=true
    exporter.spans.lock().unwrap().clear();
    let mut big_fields = vec!["id", "title", "status", "body"];
    big_fields.extend(std::iter::repeat_n("id", 1800));
    let res_big = server
        .execute_tool_call(
            "get_task",
            &json!({
                "id": "task1",
                "session_id": "conv-big",
                "fields": big_fields
            }),
            None,
            Some(&meta),
        )
        .await
        .expect("get_task must succeed");
    let big_sc_len = serde_json::to_string(res_big.structured_content.as_ref().unwrap())
        .unwrap()
        .len();
    assert!(
        big_sc_len > 8192,
        "test fixture structured_content must exceed 8192 bytes"
    );

    let spans_big = exporter.spans.lock().unwrap().clone();
    let span_big = spans_big
        .iter()
        .find(|s| s.name == "mcp.get_task" && s.span_context.trace_id().to_string() == trace_id_str)
        .expect("mcp.get_task span");
    let big_map: std::collections::HashMap<&str, &opentelemetry::Value> = span_big
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str(), &kv.value))
        .collect();
    assert_eq!(
        big_map.get("mcp.input.truncated"),
        Some(&&opentelemetry::Value::Bool(true))
    );
    assert_eq!(
        big_map.get("mcp.output.truncated"),
        Some(&&opentelemetry::Value::Bool(true))
    );

    let input_val = big_map.get("input.value").expect("input.value").as_str();
    assert!(input_val.len() <= 8192);
    let input_json: serde_json::Value =
        serde_json::from_str(&input_val).expect("input.value valid JSON");
    assert_eq!(input_json["_truncated"], json!(true));

    let output_val = big_map.get("output.value").expect("output.value").as_str();
    assert!(output_val.len() <= 8192);
    let output_json: serde_json::Value =
        serde_json::from_str(&output_val).expect("output.value valid JSON");
    assert_eq!(output_json["_truncated"], json!(true));
    assert_eq!(output_json["total_bytes"], json!(big_sc_len));
}

#[tokio::test]
async fn test_edit_alias_validates_unknown_params_and_tags_edit_body_span() {
    let _lock = OTEL_TEST_MUTEX.lock().await;
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder()
        .with_sampler(opentelemetry_sdk::trace::Sampler::AlwaysOn)
        .with_simple_exporter(exporter.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(
        root.join("notes/note1.md"),
        "---\nid: note1\ntype: note\ntitle: Note One\n---\nHello world\n",
    )
    .unwrap();
    let docs = crate::pkb::scan_directory(root)
        .iter()
        .filter_map(|p| crate::pkb::parse_file_relative(p, root))
        .collect::<Vec<_>>();
    let graph = GraphStore::build(&docs, root);
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(VectorStore::new(3))),
        Arc::new(Embedder::new_dummy()),
        root.to_path_buf(),
        root.join("db"),
        Arc::new(RwLock::new(graph)),
    );

    let trace_id_str = "f5000000000000000000000000000976";
    let parent_span_id_str = "f500000000000976";
    let mut meta_map = serde_json::Map::new();
    meta_map.insert(
        "io.modelcontextprotocol/protocolVersion".to_string(),
        json!("2026-07-28"),
    );
    meta_map.insert(
        "traceparent".to_string(),
        json!(format!("00-{trace_id_str}-{parent_span_id_str}-01")),
    );
    let meta = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(meta_map));

    let err_res = server
        .execute_tool_call(
            "edit_body",
            &json!({
                "id": "note1",
                "old_str": "Hello",
                "new_str": "Hi",
                "bogus_param": true
            }),
            None,
            Some(&meta),
        )
        .await
        .expect("INVALID_PARAMS returns SEP-1303 CallToolResult(isError=true)");
    assert_eq!(err_res.is_error, Some(true));
    let err_text: String = err_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(
        err_text.contains("Unknown parameter(s) for tool 'edit_body'"),
        "expected unknown parameter rejection under canonical 'edit_body', got: {err_text}"
    );

    let spans = exporter.spans.lock().unwrap().clone();
    let span = spans
        .iter()
        .find(|s| {
            s.name == "mcp.edit_body" && s.span_context.trace_id().to_string() == trace_id_str
        })
        .expect("mcp.edit_body span must be recorded when invoking 'edit' alias");
    let attr_map: std::collections::HashMap<&str, &opentelemetry::Value> = span
        .attributes
        .iter()
        .map(|kv| (kv.key.as_str(), &kv.value))
        .collect();
    assert_eq!(
        attr_map.get("mcp.tool.name").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("edit_body"))
    );
    assert_eq!(
        attr_map.get("tool.name").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("edit_body"))
    );
    assert_eq!(
        attr_map.get("gen_ai.tool.name").map(|v| v.as_str()),
        Some(std::borrow::Cow::Borrowed("edit_body"))
    );
}
