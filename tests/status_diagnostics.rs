use parking_lot::RwLock;
use serde_json::Value;
use std::sync::Arc;

#[test]
fn test_status_diagnostics_integration() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

    let task_file = root.join("tasks").join("task-init.md");
    std::fs::write(
        &task_file,
        "---\nid: task-init\ntitle: Initial Task\ntype: task\nstatus: ready\n---\n\nInitial task body.",
    )
    .unwrap();

    let doc = mem::pkb::parse_file_relative(&task_file, root).unwrap();
    let graph = mem::graph_store::GraphStore::build(std::slice::from_ref(&doc), root);
    let store = Arc::new(RwLock::new(mem::vectordb::VectorStore::new(3)));
    let embedder = mem::embeddings::Embedder::new_dummy();
    let db_path = root.join("db.bin");

    let server = mem::mcp_server::PkbSearchServer::new(
        Arc::clone(&store),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path.clone(),
        Arc::new(RwLock::new(graph)),
    );

    // Call status tool via dispatch_tool_sync
    let res = server
        .dispatch_tool_sync("status", &serde_json::json!({}))
        .expect("status tool call succeeds");
    let text: String = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let parsed: Value = serde_json::from_str(&text).expect("valid json output");

    // Verify 1: Build identity
    assert_eq!(parsed["name"], "mem");
    assert!(parsed.get("version").is_some());
    assert!(parsed.get("git_hash").is_some());
    assert!(parsed.get("build_profile").is_some());

    // Verify 2: Index state (0 vectors with 1 file-backed doc must report error, not "ok")
    assert_eq!(parsed["index"]["document_count"], 1);
    assert_eq!(parsed["index"]["vector_count"], 0);
    let outcome = parsed["index"]["last_reindex"]["outcome"]
        .as_str()
        .expect("outcome string");
    assert!(
        outcome.starts_with("error:"),
        "expected error outcome when vector_count is 0 for file-backed doc, got: {outcome}"
    );
    assert!(parsed["index"]["last_reindex"]["timestamp"].is_string());

    // Verify recovery to "ok" once the document is indexed and graph rebuilds
    store
        .write()
        .insert_precomputed(&doc, vec![doc.body.clone()], vec![vec![0.1; 3]]);
    server.rebuild_graph();
    let res_ok = server
        .dispatch_tool_sync("status", &serde_json::json!({}))
        .expect("status tool call succeeds after indexing");
    let text_ok: String = res_ok
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let parsed_ok: Value = serde_json::from_str(&text_ok).expect("valid json output");
    assert_eq!(parsed_ok["index"]["last_reindex"]["outcome"], "ok");

    // Verify 3: Queue state
    assert_eq!(parsed["queue"]["depth"], 0);
    assert_eq!(parsed["queue"]["embed_pending"], 0);
    assert_eq!(parsed["queue"]["deferred_paths"], 0);

    // Verify 4: Write state
    assert_eq!(parsed["write_state"]["index_locked"], false);
    assert_eq!(parsed["write_state"]["external_lock_held"], false);
    assert_eq!(parsed["write_state"]["save_in_flight"], false);
    assert_eq!(parsed["write_state"]["embed_worker_running"], false);
    assert_eq!(parsed["write_state"]["graph_rebuild_pending"], false);

    // Verify 5: Freshness
    assert_eq!(parsed["freshness"]["is_fresh"], false);
    assert_eq!(parsed["freshness"]["stale_documents"], 1);
}

#[test]
fn test_status_diagnostics_live_state_mutations() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

    let task_file = root.join("tasks").join("task-a.md");
    std::fs::write(
        &task_file,
        "---\nid: task-a\ntitle: Task A\ntype: task\nstatus: ready\n---\n\nBody A.",
    )
    .unwrap();

    let doc = mem::pkb::parse_file_relative(&task_file, root).unwrap();
    let graph = mem::graph_store::GraphStore::build(std::slice::from_ref(&doc), root);
    let store = Arc::new(RwLock::new(mem::vectordb::VectorStore::new(3)));
    let embedder = mem::embeddings::Embedder::new_dummy();
    let db_path = root.join("db.bin");

    let server = mem::mcp_server::PkbSearchServer::new(
        Arc::clone(&store),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path.clone(),
        Arc::new(RwLock::new(graph)),
    );

    let query_status = || -> Value {
        let res = server
            .dispatch_tool_sync("status", &serde_json::json!({}))
            .expect("status tool call succeeds");
        let text: String = res
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
            .collect();
        serde_json::from_str(&text).expect("valid json output")
    };

    // Live lock mutation test
    {
        let mut lock = mem::vectordb::VectorStore::acquire_lock(&db_path).unwrap();
        let _guard = lock.write().unwrap();
        let s = query_status();
        assert_eq!(s["write_state"]["index_locked"], true);
        assert_eq!(s["write_state"]["external_lock_held"], true);
    }
    let s_after = query_status();
    assert_eq!(s_after["write_state"]["index_locked"], false);
    assert_eq!(s_after["write_state"]["external_lock_held"], false);

    // Live file mutation test
    let task_file_b = root.join("tasks").join("task-b.md");
    std::fs::write(
        &task_file_b,
        "---\nid: task-b\ntitle: Task B\ntype: task\nstatus: ready\n---\n\nBody B.",
    )
    .unwrap();

    let s_file = query_status();
    assert_eq!(s_file["freshness"]["stale_documents"], 2);
    assert_eq!(s_file["freshness"]["is_fresh"], false);

    // Live rebuild_graph test
    let ts_before = s_file["index"]["last_reindex"]["timestamp"]
        .as_str()
        .unwrap()
        .to_string();
    std::thread::sleep(std::time::Duration::from_millis(10));
    server.rebuild_graph();

    let s_refreshed = query_status();
    assert_eq!(s_refreshed["index"]["document_count"], 2);
    assert_ne!(
        s_refreshed["index"]["last_reindex"]["timestamp"]
            .as_str()
            .unwrap(),
        ts_before
    );
}

#[test]
fn test_health_and_status_expose_real_onnx_liveness_telemetry() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

    let task_file = root.join("tasks").join("task-live.md");
    std::fs::write(
        &task_file,
        "---\nid: task-live\ntitle: Live Task\ntype: task\nstatus: ready\n---\n\nLive body.",
    )
    .unwrap();

    let doc = mem::pkb::parse_file_relative(&task_file, root).unwrap();
    let graph = mem::graph_store::GraphStore::build(std::slice::from_ref(&doc), root);
    let mut store = mem::vectordb::VectorStore::new(mem::embeddings::EMBEDDING_DIM);
    let mut embedder = mem::embeddings::Embedder::new_dummy().with_overrides(1, 1, 1);
    embedder.set_dummy_delay(std::time::Duration::from_millis(40));
    let emb = vec![0.1; mem::embeddings::EMBEDDING_DIM];
    store.insert_precomputed(&doc, vec![doc.body.clone()], vec![emb]);
    let db_path = root.join("db.bin");

    let embedder = Arc::new(embedder);
    let server = Arc::new(mem::mcp_server::PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::clone(&embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    ));

    // Before any embed: liveness fields must exist on both /health and status
    let (_code, health_before) = server.health_status();
    assert!(
        health_before.get("active_waiters").is_some(),
        "/health missing active_waiters: {health_before}"
    );
    assert!(
        health_before.get("last_successful_embed_age_ms").is_some(),
        "/health missing last_successful_embed_age_ms: {health_before}"
    );
    assert!(
        health_before.get("max_mutex_hold_ms").is_some(),
        "/health missing max_mutex_hold_ms: {health_before}"
    );

    let status_res = server
        .dispatch_tool_sync("status", &serde_json::json!({}))
        .expect("status");
    let status_text: String = status_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let status_before: Value = serde_json::from_str(&status_text).unwrap();
    assert!(
        status_before["liveness"].get("active_waiters").is_some(),
        "status.liveness missing active_waiters: {status_before}"
    );
    assert!(
        status_before["liveness"]
            .get("last_successful_embed_age_ms")
            .is_some(),
        "status.liveness missing last_successful_embed_age_ms: {status_before}"
    );
    assert!(
        status_before["liveness"].get("max_mutex_hold_ms").is_some(),
        "status.liveness missing max_mutex_hold_ms: {status_before}"
    );

    // Run a query embed (40ms dummy delay) and verify live telemetry updates
    embedder.encode_query("liveness check").unwrap();

    let (_code, health_after) = server.health_status();
    let age = health_after["last_successful_embed_age_ms"]
        .as_u64()
        .expect("last_successful_embed_age_ms must be populated after embed");
    assert!(age < 5000, "embed age should be recent, got {age}");
    let hold_ms = health_after["max_mutex_hold_ms"]
        .as_u64()
        .expect("max_mutex_hold_ms must be u64");
    assert!(
        hold_ms >= 30,
        "max_mutex_hold_ms should reflect >= 30ms hold, got {hold_ms}"
    );

    // While a session is held and another thread waits, active_waiters >= 1 must surface live
    let srv_bg = Arc::clone(&server);
    let emb_bg = Arc::clone(&embedder);
    let mut emb_long = mem::embeddings::Embedder::new_dummy().with_overrides(1, 1, 1);
    emb_long.set_dummy_delay(std::time::Duration::from_millis(120));
    let emb_long = Arc::new(emb_long);
    let srv_long = Arc::new(mem::mcp_server::PkbSearchServer::new(
        Arc::new(RwLock::new(mem::vectordb::VectorStore::new(
            mem::embeddings::EMBEDDING_DIM,
        ))),
        Arc::clone(&emb_long),
        root.to_path_buf(),
        root.join("db2.bin"),
        Arc::new(RwLock::new(mem::graph_store::GraphStore::build(&[], root))),
    ));
    let e1 = Arc::clone(&emb_long);
    let t1 = std::thread::spawn(move || {
        let _ = e1.encode_query("holder");
    });
    std::thread::sleep(std::time::Duration::from_millis(20));
    let e2 = Arc::clone(&emb_long);
    let t2 = std::thread::spawn(move || {
        let _ = e2.encode_query("waiter");
    });
    std::thread::sleep(std::time::Duration::from_millis(20));
    let (_code, health_contended) = srv_long.health_status();
    let waiters = health_contended["active_waiters"].as_u64().unwrap_or(0);
    let live_hold = health_contended["max_mutex_hold_ms"].as_u64().unwrap_or(0);
    t1.join().unwrap();
    t2.join().unwrap();
    let _ = (srv_bg, emb_bg);
    assert!(
        waiters >= 1,
        "expected active_waiters >= 1 during contention, got {health_contended}"
    );
    assert!(
        live_hold >= 30,
        "expected live max_mutex_hold_ms >= 30 while session held, got {health_contended}"
    );
}

#[test]
fn test_cli_reindex_failed_embed_exits_nonzero_and_preserves_staleness() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("pkb");
    let db_path = tmp.path().join("pkb_vectors.bin");
    let corrupt_models = tmp.path().join("corrupt_models");
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::create_dir_all(&corrupt_models).unwrap();

    let note_a = root.join("notes/alpha.md");
    std::fs::write(
        &note_a,
        "---\nid: alpha\ntitle: Alpha Note\ntype: knowledge\n---\n\nInitial body.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/beta.md"),
        "---\nid: beta\ntitle: Beta Note\ntype: knowledge\n---\n\nBeta body.\n",
    )
    .unwrap();

    let pkb_bin = env!("CARGO_BIN_EXE_pkb");

    // 1. Seed valid index with dummy embedder
    let init = std::process::Command::new(pkb_bin)
        .args(["reindex", "--root"])
        .arg(&root)
        .arg("--db-path")
        .arg(&db_path)
        .env("AOPS_DUMMY_EMBEDDER", "1")
        .env_remove("PKB_DB_PATH")
        .env_remove("PKB_MCP_URL")
        .output()
        .expect("run initial pkb reindex");
    assert!(
        init.status.success(),
        "initial reindex failed: stdout={} stderr={}",
        String::from_utf8_lossy(&init.stdout),
        String::from_utf8_lossy(&init.stderr)
    );

    // 2. Modify an already-indexed doc and add a new doc
    std::fs::write(
        &note_a,
        "---\nid: alpha\ntitle: Alpha Note\ntype: knowledge\n---\n\nUpdated body marker.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/gamma.md"),
        "---\nid: gamma\ntitle: Gamma Note\ntype: knowledge\n---\n\nNew doc body.\n",
    )
    .unwrap();

    // 3. Inject corrupt model + tokenizer so ONNX load fails during encode_batch
    std::fs::write(corrupt_models.join("model_quantized.onnx"), b"corrupt onnx").unwrap();
    std::fs::write(corrupt_models.join("tokenizer.json"), b"{invalid json").unwrap();
    std::fs::write(corrupt_models.join("libonnxruntime.so"), b"fake ort").unwrap();

    let failed = std::process::Command::new(pkb_bin)
        .args(["reindex", "--root"])
        .arg(&root)
        .arg("--db-path")
        .arg(&db_path)
        .env_remove("AOPS_DUMMY_EMBEDDER")
        .env_remove("PKB_DB_PATH")
        .env_remove("PKB_MCP_URL")
        .env("AOPS_OFFLINE", "true")
        .env("AOPS_MODEL_PATH", &corrupt_models)
        .env("AOPS_MODEL_VARIANT", "quantized")
        .env("ORT_DYLIB_PATH", corrupt_models.join("libonnxruntime.so"))
        .output()
        .expect("run failing pkb reindex");
    let stdout = String::from_utf8_lossy(&failed.stdout);
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        !failed.status.success(),
        "pkb reindex must exit non-zero on embed failure, stdout={stdout:?} stderr={stderr:?}"
    );
    assert!(
        !stdout.contains('✓'),
        "failing pkb reindex must not print success checkmark, stdout={stdout:?}"
    );
    assert!(
        stderr.contains("failed"),
        "failing pkb reindex stderr should report failure, stderr={stderr:?}"
    );

    // 4. Subsequent status must still report BOTH modified alpha.md and new gamma.md as stale
    let status = std::process::Command::new(pkb_bin)
        .args(["status", "--root"])
        .arg(&root)
        .arg("--db-path")
        .arg(&db_path)
        .env("AOPS_DUMMY_EMBEDDER", "1")
        .env_remove("PKB_DB_PATH")
        .env_remove("PKB_MCP_URL")
        .output()
        .expect("run pkb status after failed reindex");
    assert!(status.status.success());
    let status_out = String::from_utf8_lossy(&status.stdout);
    assert!(
        status_out.contains("2 document(s) need re-indexing"),
        "expected both modified and new docs to remain stale (no stamp poisoning), got:\n{status_out}"
    );
}
