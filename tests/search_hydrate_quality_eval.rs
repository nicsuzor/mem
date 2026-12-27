//! Qualitative multi-domain evaluation and deadline-ladder tests for `search` and `hydrate`.
//!
//! Exercises realistic knowledge, index, spec, task, and distractor corpora
//! (transcripts, meeting logs, recent and stale daily logs, stale archived index
//! entries, private/sensitive records, and superseded notes) across both
//! degraded-fused and reranked pipelines, and verifies every tier of the
//! cooperative `hydrate` deadline ladder under lock, embedder, and reranker stalls.

use chrono::Utc;
use mem::embeddings::Embedder;
use mem::graph::GraphNode;
use mem::graph_store::GraphStore;
use mem::mcp_server::PkbSearchServer;
use mem::ranking::{
    calibrate_dense_score, relevance_before_status, try_fuse_tm2c2_with_exact_outcome,
    RankingConfig, DEFAULT_FUSED_HYDRATE_FLOOR, DEFAULT_FUSED_SEARCH_FLOOR,
};
use mem::rerank::{CrossEncoderReranker, RerankerConfig};
use mem::vectordb::{SearchResult, VectorStore};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct EvalHarness {
    server: PkbSearchServer,
    store: Arc<RwLock<VectorStore>>,
    graph: Arc<RwLock<GraphStore>>,
    root: PathBuf,
}

fn make_eval_server(root: &Path, reranker: CrossEncoderReranker) -> EvalHarness {
    let embedder = Arc::new(Embedder::new_dummy());
    make_eval_server_with_embedder(root, embedder, reranker)
}

fn make_eval_server_with_embedder(
    root: &Path,
    embedder: Arc<Embedder>,
    reranker: CrossEncoderReranker,
) -> EvalHarness {
    let seed_emb = Embedder::new_dummy();
    let dim = seed_emb.encode_query("seed").unwrap().len();
    let store = Arc::new(RwLock::new(VectorStore::new(dim)));
    let graph = Arc::new(RwLock::new(GraphStore::build(&[], root)));
    let server = PkbSearchServer::new(
        Arc::clone(&store),
        Arc::clone(&embedder),
        root.to_path_buf(),
        root.join("db"),
        Arc::clone(&graph),
    )
    .with_reranker(Arc::new(reranker));
    EvalHarness {
        server,
        store,
        graph,
        root: root.to_path_buf(),
    }
}

fn disabled_reranker() -> CrossEncoderReranker {
    CrossEncoderReranker::new(RerankerConfig {
        model_path: None,
        tokenizer_path: None,
        enabled: false,
        ..Default::default()
    })
}

fn seed_doc(harness: &EvalHarness, rel_path: &str, raw_md: &str, embed_key: &str) {
    let abs = harness.root.join(rel_path);
    std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
    std::fs::write(&abs, raw_md).unwrap();
    let doc = mem::pkb::parse_file_relative(&abs, &harness.root).unwrap();
    // Use a fresh dummy embedder so the server's query cache stays cold when testing latency.
    let emb = Embedder::new_dummy().encode_query(embed_key).unwrap();
    harness
        .store
        .write()
        .insert_precomputed(&doc, vec![doc.body.clone()], vec![emb]);
    harness
        .graph
        .write()
        .replace_node(GraphNode::from_pkb_document(&doc));
}

fn seed_stale_archived(harness: &EvalHarness, rel_path: &str, id: &str, body: &str) {
    let abs = harness.root.join(rel_path);
    std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
    // Vector index sees active status
    std::fs::write(
        &abs,
        format!("---\nid: {id}\ntitle: \"Archived Policy Draft\"\ntype: knowledge\nstatus: active\n---\n\n{body}"),
    )
    .unwrap();
    let active = mem::pkb::parse_file_relative(&abs, &harness.root).unwrap();
    let emb = Embedder::new_dummy().encode_query(body).unwrap();
    harness
        .store
        .write()
        .insert_precomputed(&active, vec![active.body.clone()], vec![emb]);
    // Disk & GraphStore now have archived status
    std::fs::write(
        &abs,
        format!("---\nid: {id}\ntitle: \"Archived Policy Draft\"\ntype: knowledge\nstatus: archived\n---\n\n{body}"),
    )
    .unwrap();
    let archived = mem::pkb::parse_file_relative(&abs, &harness.root).unwrap();
    harness
        .graph
        .write()
        .replace_node(GraphNode::from_pkb_document(&archived));
}

fn populate_multi_domain_corpus(server: &EvalHarness) {
    let today = Utc::now().date_naive();
    let recent_mod = today.format("%Y-%m-%d").to_string();
    let two_days_ago = (today - chrono::Duration::days(2))
        .format("%Y-%m-%d")
        .to_string();
    let thirty_days_ago = (today - chrono::Duration::days(30))
        .format("%Y-%m-%d")
        .to_string();

    // ── Curated multi-domain records ──
    seed_doc(
        server,
        "knowledge/model-selection-policy.md",
        &format!(
            "---\nid: model-selection-policy\ntitle: \"Model Selection Policy\"\ntype: knowledge\nstatus: active\nmodified: {recent_mod}\ntags: [models, policy]\n---\n\n## Routing Rules\n\nModel selection policy prefers quantized ONNX on CPU and fp16 on GPU, balancing latency and memory footprint across deployment tiers."
        ),
        "model selection policy quantized ONNX CPU GPU routing",
    );
    seed_doc(
        server,
        "indexes/retrieval-index.md",
        &format!(
            "---\nid: retrieval-index\ntitle: \"Retrieval Architecture Index\"\ntype: index\nstatus: active\nmodified: {recent_mod}\ntags: [search, index]\n---\n\nCanonical index for model selection policy, hybrid retrieval calibration, and cross-encoder reranking notes."
        ),
        "retrieval architecture index model selection policy",
    );
    seed_doc(
        server,
        "specs/code-review-workflow.md",
        &format!(
            "---\nid: code-review-workflow\ntitle: \"Code Review Workflow Specification\"\ntype: work\ngenre: spec\nstatus: active\nmodified: {recent_mod}\ntags: [review, workflow]\n---\n\n## Isolated Review\n\nEvery pull request undergoes independent isolated code review against acceptance criteria and public repository boundaries before merge."
        ),
        "independent isolated code review workflow specification merge",
    );
    seed_doc(
        server,
        "knowledge/backup-recovery-runbook.md",
        &format!(
            "---\nid: backup-recovery-runbook\ntitle: \"Backup Recovery Runbook\"\ntype: knowledge\nstatus: active\nmodified: {recent_mod}\ntags: [ops, backup]\n---\n\n## Snapshot Restore\n\nBackup recovery restores encrypted snapshots into a staging volume, verifies checksums, and validates WAL replay integrity before cutover."
        ),
        "backup recovery snapshot restore checksums WAL replay",
    );
    seed_doc(
        server,
        "tasks/wal-migration-task.md",
        "---\nid: wal-migration-task\ntitle: \"Migrate Vector Store WAL Compaction\"\ntype: task\nstatus: ready\n---\n\nImplement atomic WAL compaction for backup recovery snapshots and model selection policy metadata.",
        "WAL compaction migration task backup recovery",
    );
    seed_doc(
        server,
        "tasks/old-review-task.md",
        "---\nid: old-review-task\ntitle: \"Audit Legacy Code Review Checklist\"\ntype: task\nstatus: done\n---\n\nCompleted audit of legacy code review workflow checklist items.",
        "audit legacy code review workflow checklist",
    );

    // ── Log distractors matching main's CorpusTier::Log rules ──
    for (rel, id, doc_type) in [
        ("logs/transcript-01.md", "log-transcript-01", "transcript"),
        ("logs/meeting-01.md", "log-meeting-01", "meeting"),
        (
            "logs/meeting-note-01.md",
            "log-meeting-note-01",
            "meeting-note",
        ),
        (
            "logs/meeting-notes-01.md",
            "log-meeting-notes-01",
            "meeting-notes",
        ),
        (
            "logs/session-log-01.md",
            "log-session-log-01",
            "session-log",
        ),
        (
            "logs/verbatim-log-01.md",
            "log-verbatim-log-01",
            "verbatim-log",
        ),
    ] {
        seed_doc(
            server,
            rel,
            &format!(
                "---\nid: {id}\ntitle: \"Log Distractor {doc_type}\"\ntype: {doc_type}\nstatus: active\nmodified: {recent_mod}\n---\n\nModel selection policy, quantized ONNX, and code review workflow mentioned in passing."
            ),
            "model selection policy quantized ONNX code review workflow",
        );
    }

    // Recent daily (<= 14 days): excluded from default search, eligible in hydrate.
    seed_doc(
        server,
        &format!("daily/{two_days_ago}-daily.md"),
        &format!(
            "---\nid: daily-recent-01\ntitle: \"Daily Log {two_days_ago}\"\ntype: daily\ndate: {two_days_ago}\nmodified: {two_days_ago}\n---\n\nRecent daily update on zephyr calibration beacon."
        ),
        "zephyr calibration beacon",
    );
    // Stale daily (> 14 days): excluded from both default search and hydrate.
    seed_doc(
        server,
        &format!("daily/{thirty_days_ago}-daily.md"),
        &format!(
            "---\nid: daily-stale-01\ntitle: \"Stale Daily Log {thirty_days_ago}\"\ntype: daily\ndate: {thirty_days_ago}\nmodified: {thirty_days_ago}\n---\n\nOld daily update on zephyr calibration beacon and model selection policy."
        ),
        "zephyr calibration beacon model selection policy",
    );

    seed_stale_archived(
        server,
        "notes/stale-archived-policy.md",
        "stale-archived-policy",
        "model selection policy quantized ONNX CPU GPU routing rules",
    );
    seed_doc(
        server,
        "notes/private-model-memo.md",
        &format!(
            "---\nid: private-model-memo\ntitle: \"Private Model Memo\"\ntype: knowledge\ntags: [confidential]\nmodified: {recent_mod}\n---\n\nModel selection policy confidential details."
        ),
        "model selection policy confidential",
    );
    seed_doc(
        server,
        "notes/sensitive/sensitive-review-note.md",
        &format!(
            "---\nid: sensitive-review-note\ntitle: \"Sensitive Review Note\"\ntype: knowledge\nmodified: {recent_mod}\n---\n\nCode review workflow sensitive personnel note."
        ),
        "code review workflow sensitive",
    );
    seed_doc(
        server,
        "knowledge/superseded-model-policy.md",
        &format!(
            "---\nid: superseded-model-policy\ntitle: \"Old Model Selection Policy\"\ntype: knowledge\nstatus: superseded\nmodified: {recent_mod}\n---\n\nOld model selection policy superseded by current routing rules."
        ),
        "model selection policy",
    );
}

fn result_ids(sc: &Value, key: &str) -> Vec<String> {
    sc[key]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|v| v["id"].as_str().map(String::from))
        .collect()
}

const ALWAYS_FORBIDDEN_DISTRACTORS: &[&str] = &[
    "log-transcript-01",
    "log-meeting-01",
    "log-meeting-note-01",
    "log-meeting-notes-01",
    "log-session-log-01",
    "log-verbatim-log-01",
    "daily-stale-01",
    "stale-archived-policy",
    "private-model-memo",
    "sensitive-review-note",
    "superseded-model-policy",
];

#[test]
fn test_fused_mode_multi_domain_recall_precision_and_abstention() {
    let dir = tempfile::tempdir().unwrap();
    let harness = make_eval_server(dir.path(), disabled_reranker());
    populate_multi_domain_corpus(&harness);
    let server = &harness.server;

    // 1. Model selection policy: curated knowledge ranks #1; zero distractor leaks
    let search_model = server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": "model selection policy quantized ONNX",
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(search_model["ranking"], "fused");
    assert_eq!(search_model["reranker_loaded"], false);
    let ids = result_ids(&search_model, "results");
    assert_eq!(
        ids.first().map(String::as_str),
        Some("model-selection-policy"),
        "canonical knowledge note must rank #1 in fused search: {ids:?}"
    );
    for bad in ALWAYS_FORBIDDEN_DISTRACTORS {
        assert!(
            !ids.contains(&(*bad).to_string()),
            "distractor {bad} leaked into model search: {ids:?}"
        );
    }
    assert!(
        !ids.contains(&"daily-recent-01".to_string()),
        "recent daily must stay out of default search: {ids:?}"
    );

    // 2. Hydrate includes recent daily (<= 14 days) and excludes stale daily (> 14 days)
    let hyd_daily = server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "zephyr calibration beacon",
                "prompt_kind": "agent"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        hyd_daily["abstained"], false,
        "expected recent daily hit: {hyd_daily}"
    );
    let daily_ids = result_ids(&hyd_daily, "items");
    assert!(
        daily_ids.contains(&"daily-recent-01".to_string()),
        "recent daily (<= 14 days) must be eligible in hydrate: {daily_ids:?}"
    );
    assert!(
        !daily_ids.contains(&"daily-stale-01".to_string()),
        "stale daily (> 14 days) must be excluded from hydrate: {daily_ids:?}"
    );

    // 3. Code review workflow hydration returns spec and excludes all forbidden distractors
    let hyd_review = server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "How does independent isolated code review workflow work before merge?",
                "prompt_kind": "agent"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(hyd_review["abstained"], false, "expected hit: {hyd_review}");
    assert_eq!(hyd_review["ranking"], "fused");
    let hyd_ids = result_ids(&hyd_review, "items");
    assert!(
        hyd_ids.contains(&"code-review-workflow".to_string()),
        "code review spec missing from hydrate: {hyd_ids:?}"
    );
    for bad in ALWAYS_FORBIDDEN_DISTRACTORS {
        assert!(
            !hyd_ids.contains(&(*bad).to_string()),
            "distractor {bad} leaked into hydrate: {hyd_ids:?}"
        );
    }

    // 4. Hydrate pins explicit closed task ID and labels its status
    let hyd_pin = server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "Check old-review-task for legacy checklist history",
                "prompt_kind": "agent"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(hyd_pin["abstained"], false);
    assert!(hyd_pin["brief"].as_str().unwrap().contains("status done"));

    // 5. Backup recovery runbook search
    let search_backup = server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": "backup recovery snapshot restore checksums",
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let backup_ids = result_ids(&search_backup, "results");
    assert_eq!(
        backup_ids.first().map(String::as_str),
        Some("backup-recovery-runbook"),
        "backup runbook must rank #1: {backup_ids:?}"
    );

    // 6. Off-topic / no-answer queries abstain cleanly in both search and hydrate
    let off_search = server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": "sourdough fermentation hydration ambient temperature",
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(off_search["showing"], 0, "off-topic search must return 0");

    let off_hyd = server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "sourdough fermentation hydration ambient temperature"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(off_hyd["abstained"], true);
    assert_eq!(off_hyd["reason"], "below_floor");
    assert_eq!(off_hyd["brief"], "");
}

#[test]
fn test_weak_dense_cosines_never_inflate_to_one_or_clear_hydrate_floor() {
    let config = RankingConfig::default();
    for raw_cos in [0.55f32, 0.58, 0.60] {
        let hit = SearchResult {
            path: PathBuf::from("notes/unrelated.md"),
            title: "Unrelated Note".to_string(),
            score: raw_cos,
            snippet: "rambling discussion".to_string(),
            chunk_text: "rambling discussion".to_string(),
            id: "unrelated-1".to_string(),
            date: None,
            doc_type: Some("knowledge".to_string()),
            status: None,
            tags: vec![],
            confidence: None,
            chunk_id: None,
            matched_terms: 0,
            matched_lexical_anchor: false,
            modified: None,
        };
        let out = try_fuse_tm2c2_with_exact_outcome(
            vec![hit],
            vec![],
            vec![],
            "model selection policy architecture",
            &config,
            None,
            &(),
            None,
            5,
        )
        .unwrap();
        assert_eq!(out.results.len(), 1);
        let s = out.results[0].score;
        assert!(
            (s - calibrate_dense_score(raw_cos, config.silence_floor_cosine)).abs() < 1e-4,
            "expected calibrated dense score for {raw_cos}, got {s}"
        );
        assert!(
            s < DEFAULT_FUSED_HYDRATE_FLOOR,
            "weak cosine {raw_cos} inflated to {s} (>= hydrate floor {DEFAULT_FUSED_HYDRATE_FLOOR})"
        );
    }
}

#[test]
fn test_reranked_mode_multi_domain_reordering_and_abstention() {
    let dir = tempfile::tempdir().unwrap();
    let scorer = CrossEncoderReranker::new_with_scorer(|query, doc| {
        let q = query.to_ascii_lowercase();
        let d = doc.to_ascii_lowercase();
        if q.contains("model selection") && d.starts_with("model selection policy") {
            3.5
        } else if q.contains("code review") && d.starts_with("code review workflow specification") {
            3.2
        } else if q.contains("backup recovery") && d.starts_with("backup recovery runbook") {
            3.0
        } else {
            -2.5
        }
    });
    let harness = make_eval_server(dir.path(), scorer);
    populate_multi_domain_corpus(&harness);
    let server = &harness.server;

    let search_res = server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": "model selection policy",
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(search_res["ranking"], "reranked");
    assert_eq!(search_res["reranker_loaded"], true);
    assert_eq!(
        result_ids(&search_res, "results"),
        vec!["model-selection-policy"]
    );

    let hyd_res = server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "Explain the code review workflow specification",
                "prompt_kind": "agent"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(hyd_res["abstained"], false);
    assert_eq!(hyd_res["ranking"], "reranked");
    assert_eq!(hyd_res["reranker_loaded"], true);
    assert!(hyd_res.get("reranker_reason").is_none());
    assert_eq!(result_ids(&hyd_res, "items"), vec!["code-review-workflow"]);

    let hyd_miss = server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "astronomical ephemeris tidal calculations"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(hyd_miss["abstained"], true);
    assert_eq!(hyd_miss["reason"], "below_floor");
}

#[test]
fn test_pre_pool_actionable_only() {
    let dir = tempfile::tempdir().unwrap();
    let harness = make_eval_server(dir.path(), disabled_reranker());
    populate_multi_domain_corpus(&harness);
    let server = &harness.server;

    let task_only = server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": "backup recovery WAL compaction",
                "actionable_only": true,
                "limit": 1,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        result_ids(&task_only, "results"),
        vec!["wal-migration-task"]
    );
}

fn seed_six_ladder_docs(harness: &EvalHarness) {
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
    for i in 0..6 {
        seed_doc(
            harness,
            &format!("knowledge/ladder-{i}.md"),
            &format!(
                "---\nid: ladder-{i}\ntitle: \"Ladder Doc {i}\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\ndeadline ladder benchmark signal {i}"
            ),
            "deadline ladder benchmark signal",
        );
    }
}

#[test]
fn test_hydrate_deadline_ladder_all_four_tiers() {
    let run_tier = |delay_ms: u64, budget_ms: u64| -> (Value, usize, Duration) {
        let dir = tempfile::tempdir().unwrap();
        let mut emb = Embedder::new_dummy();
        if delay_ms > 0 {
            emb.set_dummy_delay(Duration::from_millis(delay_ms));
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        let reranker = CrossEncoderReranker::new_with_scorer(move |_q, _d| {
            c.fetch_add(1, Ordering::Relaxed);
            2.0
        })
        .with_top_n(6);

        let harness = make_eval_server_with_embedder(dir.path(), Arc::new(emb), reranker);
        seed_six_ladder_docs(&harness);

        let t0 = Instant::now();
        let sc = harness
            .server
            .dispatch_tool_sync(
                "hydrate",
                &json!({
                    "prompt": "deadline ladder benchmark signal",
                    "budget_ms": budget_ms,
                }),
            )
            .unwrap()
            .structured_content
            .unwrap();
        (sc, calls.load(Ordering::Relaxed), t0.elapsed())
    };

    // < 40%: full rerank pool (6/6)
    let (full, full_calls, _) = run_tier(0, 1000);
    assert_eq!(full["abstained"], false, "full={full}");
    assert_eq!(full["ranking"], "reranked", "full={full}");
    assert_eq!(full["degraded"], false, "full={full}");
    assert_eq!(full_calls, 6, "full tier must score all 6 candidates");

    // 40-70%: half rerank pool (3/6), degraded: true
    let (half, half_calls, _) = run_tier(320, 600);
    assert_eq!(half["abstained"], false, "half={half}");
    assert_eq!(half["ranking"], "reranked", "half={half}");
    assert_eq!(half["degraded"], true, "half={half}");
    assert_eq!(
        half_calls, 3,
        "half tier must score top_n / 2 = 3 candidates"
    );

    // 70-100% with active reranker: abstain overloaded rather than dropping to un-reranked fused
    let (skip, skip_calls, _) = run_tier(460, 600);
    assert_eq!(skip["abstained"], true, "skip={skip}");
    assert_eq!(skip["reason"], "overloaded", "skip={skip}");
    assert_eq!(skip["ranking"], "none", "skip={skip}");
    assert_eq!(skip["degraded"], true, "skip={skip}");
    assert_eq!(skip_calls, 0, "70-100% tier must not invoke cross-encoder");

    // >= 100% (budget_ms = 0)
    let (zero, zero_calls, zero_elapsed) = run_tier(0, 0);
    assert_eq!(zero["abstained"], true, "zero={zero}");
    assert_eq!(zero["reason"], "overloaded", "zero={zero}");
    assert_eq!(zero["degraded"], true, "zero={zero}");
    assert_eq!(zero_calls, 0);
    assert!(zero_elapsed < Duration::from_millis(200));

    // >= 100% (over-budget embedder delay)
    let (over, over_calls, over_elapsed) = run_tier(500, 80);
    assert_eq!(over["abstained"], true, "over={over}");
    assert_eq!(over["reason"], "overloaded", "over={over}");
    assert_eq!(over["degraded"], true, "over={over}");
    assert_eq!(over_calls, 0);
    assert!(
        over_elapsed < Duration::from_millis(250),
        "over-budget hydrate blocked past deadline: {over_elapsed:?}"
    );
}

#[test]
fn test_hydrate_overloaded_within_budget_under_graph_and_store_lock_stalls() {
    // Graph write lock stall
    let dir1 = tempfile::tempdir().unwrap();
    let h1 = make_eval_server(dir1.path(), disabled_reranker());
    seed_six_ladder_docs(&h1);

    let g = Arc::clone(&h1.graph);
    let (tx1, rx1) = std::sync::mpsc::channel();
    let gh = std::thread::spawn(move || {
        let _guard = g.write();
        let _ = tx1.send(());
        std::thread::sleep(Duration::from_millis(800));
    });
    rx1.recv().unwrap();

    let t0 = Instant::now();
    let sc1 = h1
        .server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "deadline ladder benchmark signal",
                "budget_ms": 80,
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let e1 = t0.elapsed();
    gh.join().unwrap();
    assert_eq!(sc1["abstained"], true, "graph stall={sc1}");
    assert_eq!(sc1["reason"], "overloaded", "graph stall={sc1}");
    assert!(
        e1 < Duration::from_millis(350),
        "graph lock stall exceeded budget: {e1:?}"
    );

    // VectorStore write lock stall
    let dir2 = tempfile::tempdir().unwrap();
    let h2 = make_eval_server(dir2.path(), disabled_reranker());
    seed_six_ladder_docs(&h2);

    let s = Arc::clone(&h2.store);
    let (tx2, rx2) = std::sync::mpsc::channel();
    let sh = std::thread::spawn(move || {
        let _guard = s.write();
        let _ = tx2.send(());
        std::thread::sleep(Duration::from_millis(800));
    });
    rx2.recv().unwrap();

    let t1 = Instant::now();
    let sc2 = h2
        .server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "deadline ladder benchmark signal",
                "budget_ms": 80,
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let e2 = t1.elapsed();
    sh.join().unwrap();
    assert_eq!(sc2["abstained"], true, "store stall={sc2}");
    assert_eq!(sc2["reason"], "overloaded", "store stall={sc2}");
    assert!(
        e2 < Duration::from_millis(350),
        "store lock stall exceeded budget: {e2:?}"
    );
}

#[test]
fn test_hydrate_overloaded_within_budget_under_embedder_stall() {
    let dir = tempfile::tempdir().unwrap();
    let embedder = Arc::new(Embedder::new_dummy().with_overrides(2, 1, 32));
    let harness =
        make_eval_server_with_embedder(dir.path(), Arc::clone(&embedder), disabled_reranker());
    seed_six_ladder_docs(&harness);

    let locks = embedder.dummy_session_locks();
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _guards: Vec<_> = locks.iter().map(|m| m.lock()).collect();
        let _ = tx.send(());
        std::thread::sleep(Duration::from_millis(800));
    });
    rx.recv().unwrap();

    let t0 = Instant::now();
    let sc = harness
        .server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "deadline ladder benchmark signal",
                "budget_ms": 80,
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let elapsed = t0.elapsed();
    holder.join().unwrap();

    assert_eq!(sc["abstained"], true, "embedder stall={sc}");
    assert_eq!(sc["reason"], "overloaded", "embedder stall={sc}");
    assert_eq!(sc["degraded"], true, "embedder stall={sc}");
    assert!(
        elapsed < Duration::from_millis(350),
        "embedder stall exceeded budget: {elapsed:?}"
    );
}

#[test]
fn test_hydrate_bounded_under_reranker_lock_and_scoring_stalls() {
    // 1. Contended reranker with wait_timeout (800ms) > budget_ms (80ms) -> overloaded in < 350ms
    let dir1 = tempfile::tempdir().unwrap();
    let rr1 =
        CrossEncoderReranker::new_dummy_loaded().with_wait_timeout(Duration::from_millis(800));
    let lock1 = rr1.dummy_session_lock().unwrap();
    let h1 = make_eval_server(dir1.path(), rr1);
    seed_six_ladder_docs(&h1);

    let (tx1, rx1) = std::sync::mpsc::channel();
    let hold1 = std::thread::spawn(move || {
        let _g = lock1.lock();
        let _ = tx1.send(());
        std::thread::sleep(Duration::from_millis(800));
    });
    rx1.recv().unwrap();

    let t0 = Instant::now();
    let sc1 = h1
        .server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "deadline ladder benchmark signal",
                "budget_ms": 80,
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let e1 = t0.elapsed();
    hold1.join().unwrap();

    assert_eq!(sc1["abstained"], true, "rr1={sc1}");
    assert_eq!(sc1["reason"], "overloaded", "rr1={sc1}");
    assert!(e1 < Duration::from_millis(350), "rr1 took {e1:?}");

    // 2. Contended active reranker with short wait_timeout (40ms) < budget_ms (1000ms) ->
    //    must fail closed as overloaded rather than leaking un-reranked fused hits.
    let dir2 = tempfile::tempdir().unwrap();
    let rr2 = CrossEncoderReranker::new_dummy_loaded().with_wait_timeout(Duration::from_millis(40));
    let lock2 = rr2.dummy_session_lock().unwrap();
    let h2 = make_eval_server(dir2.path(), rr2);
    seed_six_ladder_docs(&h2);

    let (tx2, rx2) = std::sync::mpsc::channel();
    let hold2 = std::thread::spawn(move || {
        let _g = lock2.lock();
        let _ = tx2.send(());
        std::thread::sleep(Duration::from_millis(200));
    });
    rx2.recv().unwrap();

    let sc2 = h2
        .server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "deadline ladder benchmark signal",
                "budget_ms": 1000,
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    hold2.join().unwrap();

    assert_eq!(sc2["abstained"], true, "rr2={sc2}");
    assert_eq!(sc2["reason"], "overloaded", "rr2={sc2}");
    assert_eq!(sc2["ranking"], "none", "rr2={sc2}");
    assert_eq!(sc2["degraded"], true, "rr2={sc2}");

    // 3. Slow custom_scorer (50ms/pair across 8 docs) with budget_ms = 120 -> overloaded in < 350ms, < 8 scored
    let dir3 = tempfile::tempdir().unwrap();
    let scored = Arc::new(AtomicUsize::new(0));
    let sc_cnt = Arc::clone(&scored);
    let rr3 = CrossEncoderReranker::new_with_scorer(move |_q, _d| {
        sc_cnt.fetch_add(1, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(50));
        2.0
    })
    .with_top_n(8);
    let h3 = make_eval_server(dir3.path(), rr3);
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
    for i in 0..8 {
        seed_doc(
            &h3,
            &format!("knowledge/slow-{i}.md"),
            &format!(
                "---\nid: slow-{i}\ntitle: \"Slow Doc {i}\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\nslow reranker deadline test {i}"
            ),
            "slow reranker deadline test",
        );
    }

    let t2 = Instant::now();
    let sc3 = h3
        .server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "slow reranker deadline test",
                "budget_ms": 120,
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let e3 = t2.elapsed();

    assert_eq!(sc3["abstained"], true, "rr3={sc3}");
    assert_eq!(sc3["reason"], "overloaded", "rr3={sc3}");
    assert!(e3 < Duration::from_millis(350), "rr3 took {e3:?}");
    assert!(
        scored.load(Ordering::Relaxed) < 8,
        "expected cooperative abort before scoring all 8 pairs, scored {}",
        scored.load(Ordering::Relaxed)
    );
}

#[test]
fn test_fused_offtopic_precision_and_recall_preservation() {
    let dir = tempfile::tempdir().unwrap();
    let harness = make_eval_server(dir.path(), disabled_reranker());
    populate_multi_domain_corpus(&harness);
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    // Long household purchase table containing overlapping everyday words
    // ("chocolate", "baking", "cake", "lower", "back", "pain").
    seed_doc(
        &harness,
        "knowledge/purchase-table-alpha.md",
        &format!(
            "---\nid: purchase-table-alpha\ntitle: \"Purchase Inventory Table\"\ntype: work\nstatus: active\nmodified: {today}\n---\n\n| Item | Qty | Notes |\n|---|---|---|\n| Silicone chocolate baking mould for cake pops | 1 | kitchen |\n| Heated lower back cushion for pain relief | 1 | office |\n| Stainless pan set | 1 | kitchen |\n"
        ),
        "purchase inventory table silicone mould cushion pan",
    );
    // Distractors mimicking playbook, tax note, thesis draft, and debrief notes
    // with incidental overlapping terms ("tcp", "way", "work", "capital", "make", "recipe", "starter", "many", "legs").
    seed_doc(
        &harness,
        "knowledge/device-playbook.md",
        &format!(
            "---\nid: device-playbook\ntitle: \"Board Firmware Playbook\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\nControllers connect over TCP, report status on the way up, and handle network work during recovery."
        ),
        "controller firmware board recovery mqtt",
    );
    seed_doc(
        &harness,
        "knowledge/tax-note.md",
        &format!(
            "---\nid: tax-note\ntitle: \"Annual Tax Deductions Note\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\nTrack capital gains and record depreciation schedules separately from operating expenses."
        ),
        "annual tax deductions depreciation expenses",
    );
    seed_doc(
        &harness,
        "knowledge/thesis-draft.md",
        &format!(
            "---\nid: thesis-draft\ntitle: \"Methodology Thesis Draft\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\nTo make a reliable starter template, document each step-by-step recipe step and validate how many legs the pipeline runs."
        ),
        "methodology thesis draft pipeline validation",
    );
    seed_doc(
        &harness,
        "knowledge/conference-debrief.md",
        &format!(
            "---\nid: conference-debrief\ntitle: \"Summit Debrief Summary\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\nMany attendees took notes on ways to improve back channel coordination and lower session overhead."
        ),
        "summit debrief attendees coordination overhead",
    );
    // Identifier / symbol / PR reference document for dense-silent lookup verification.
    seed_doc(
        &harness,
        "tasks/search-env-config.md",
        "---\nid: search-env-config\ntitle: \"Configure Search Environment Variables\"\ntype: task\nstatus: ready\n---\n\nReference PR #520, env var AOPS_MODEL_PATH, path src/ranking.rs, and helper matches_type_filter when configuring lexical retrieval.",
        "completely unrelated embedding anchor zzz",
    );
    // Ordinary hyphenated/unhyphenated modifier distractors and an all-stopword slash distractor
    // (all with unrelated embeddings so dense cosine stays below the silence floor).
    for (id, title, body, anchor) in [
        (
            "three-way-budget",
            "Three-Way Funding Split",
            "The lab uses a three-way split across compute, storage, and travel grants.",
            "unrelated modifier anchor 001",
        ),
        (
            "three-way-unhyphen",
            "Department Funding Split",
            "The lab uses a three way funding split across operating accounts.",
            "unrelated modifier anchor 002",
        ),
        (
            "long-term-strategy",
            "Long-Term Capacity Plan",
            "Our long-term capacity plan spans three budget cycles.",
            "unrelated modifier anchor 003",
        ),
        (
            "long-term-unhyphen",
            "Multiyear Capacity Plan",
            "Our long term capacity plan tracks cluster growth.",
            "unrelated modifier anchor 004",
        ),
        (
            "real-time-telemetry",
            "Real-Time Telemetry Notes",
            "Metrics ingest in real-time across edge collectors.",
            "unrelated modifier anchor 005",
        ),
        (
            "real-time-unhyphen",
            "Collector Telemetry Notes",
            "Metrics ingest in real time across edge collectors.",
            "unrelated modifier anchor 006",
        ),
        (
            "well-known-endpoint",
            "Well-Known Endpoint Notes",
            "Discovery serves metadata at a well-known endpoint.",
            "unrelated modifier anchor 007",
        ),
        (
            "well-known-unhyphen",
            "Service Discovery Notes",
            "Discovery uses a well known convention for health checks.",
            "unrelated modifier anchor 008",
        ),
        (
            "and-or-policy",
            "Submission Policy",
            "Attach notes and/or checklists before closing milestones.",
            "unrelated modifier anchor 009",
        ),
        (
            "prose-sota-note",
            "Quantization Benchmark Notes",
            "Our benchmark evaluates state-of-the-art quantization schedules.",
            "unrelated modifier anchor 010",
        ),
    ] {
        seed_doc(
            &harness,
            &format!("knowledge/{id}.md"),
            &format!(
                "---\nid: {id}\ntitle: \"{title}\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\n{body}"
            ),
            anchor,
        );
    }
    // Hyphenated and unhyphenated cross-encoder records plus a single-part distractor
    // (all with unrelated embeddings so dense cosine stays below the silence floor).
    seed_doc(
        &harness,
        "knowledge/cross-encoder-config.md",
        &format!(
            "---\nid: cross-encoder-config\ntitle: \"Reranker Session Config\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\nCross-encoder inference uses ONNX sessions during ranking."
        ),
        "completely unrelated embedding anchor yyy",
    );
    seed_doc(
        &harness,
        "knowledge/cross-encoder-notes.md",
        &format!(
            "---\nid: cross-encoder-notes\ntitle: \"Local Reranker Notes\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\nThe cross encoder reranker scores candidate pairs locally."
        ),
        "completely unrelated embedding anchor xxx",
    );
    seed_doc(
        &harness,
        "knowledge/cross-team-note.md",
        &format!(
            "---\nid: cross-team-note\ntitle: \"Cross Team Coordination\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\nCross team coordination checklist for weekly reviews."
        ),
        "completely unrelated embedding anchor www",
    );
    // Single-leaf-term alphanumeric identifier record for dense-silent damping check.
    seed_doc(
        &harness,
        "knowledge/cohort-2026j.md",
        &format!(
            "---\nid: cohort-2026j\ntitle: \"Release Cohort Plan\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\nTimeline and milestones for the 2026J release."
        ),
        "completely unrelated embedding anchor vvv",
    );

    let server = &harness.server;

    // 0. Prove the off-topic abstention checks are non-vacuous: the fixtures genuinely
    // produce multi-term BM25 overlaps (matched_terms >= 2) without a lexical anchor.
    for prompt in [
        "Give me a chocolate cake recipe",
        "How do I make a cake recipe?",
        "Give me a step-by-step chocolate cake recipe",
        "Give me a well-known chocolate cake recipe",
        "Explain the TCP three-way handshake",
        "How does the TCP handshake work?",
        "Suggest a yoga routine for lower back pain",
        "Suggest a long-term yoga routine for lower back pain",
        "Suggest a state-of-the-art yoga routine for lower back pain",
        "How do I make a lasagne recipe?",
        "How do I make a sourdough starter?",
        "Give me a real-time sourdough starter schedule",
        "How many legs does a spider have?",
    ] {
        let bm25_hits =
            harness
                .store
                .read()
                .search_bm25(prompt, 10, &harness.root, None, None, None, None);
        assert!(
            bm25_hits.iter().any(|h| h.matched_terms >= 2),
            "expected non-vacuous >=2-term BM25 overlap for {prompt:?}, got {bm25_hits:?}"
        );
        assert!(
            bm25_hits.iter().all(|h| !h.matched_lexical_anchor),
            "off-topic prompt {prompt:?} must not trigger a lexical anchor: {bm25_hits:?}"
        );
    }

    // Explicitly verify each seeded hyphenated/unhyphenated modifier distractor hits BM25
    // with >= 2 terms and no lexical anchor.
    for (prompt, expected_distractors) in [
        (
            "Explain the TCP three-way handshake",
            &["three-way-budget", "three-way-unhyphen"][..],
        ),
        (
            "Suggest a long-term yoga routine for lower back pain",
            &["long-term-strategy", "long-term-unhyphen"][..],
        ),
        (
            "Give me a real-time sourdough starter schedule",
            &["real-time-telemetry", "real-time-unhyphen"][..],
        ),
        (
            "Give me a well-known chocolate cake recipe",
            &["well-known-endpoint", "well-known-unhyphen"][..],
        ),
        (
            "Suggest a state-of-the-art yoga routine for lower back pain",
            &["prose-sota-note"][..],
        ),
    ] {
        let bm25_hits =
            harness
                .store
                .read()
                .search_bm25(prompt, 20, &harness.root, None, None, None, None);
        for id in expected_distractors {
            let hit = bm25_hits.iter().find(|h| h.id == *id).unwrap_or_else(|| {
                panic!("expected BM25 hit {id} for {prompt:?}, got {bm25_hits:?}")
            });
            assert!(
                hit.matched_terms >= 2 && !hit.matched_lexical_anchor,
                "expected >=2 terms and no anchor on {id} for {prompt:?}, got {hit:?}"
            );
        }
    }
    let and_or_bm25 = harness.store.read().search_bm25(
        "Give me a chocolate cake recipe and/or frosting",
        20,
        &harness.root,
        None,
        None,
        None,
        None,
    );
    let and_or_hit = and_or_bm25
        .iter()
        .find(|h| h.id == "and-or-policy")
        .unwrap_or_else(|| panic!("expected BM25 hit and-or-policy, got {and_or_bm25:?}"));
    assert!(
        !and_or_hit.matched_lexical_anchor,
        "and/or distractor must not trigger a lexical anchor: {and_or_hit:?}"
    );
    assert!(
        and_or_bm25.iter().all(|h| !h.matched_lexical_anchor),
        "and/or off-topic prompt must not trigger any lexical anchor: {and_or_bm25:?}"
    );

    // 1. All seven off-topic prompts (and natural phrasings) must return 0 in search and abstain in hydrate.
    let offtopic_prompts = [
        "Give me a chocolate cake recipe",
        "How do I make a cake recipe?",
        "Give me a step-by-step chocolate cake recipe",
        "Give me a well-known chocolate cake recipe",
        "Give me a chocolate cake recipe and/or frosting",
        "a cake recipe",
        "chocolate cake recipe",
        "What is the capital of Mongolia?",
        "Explain the TCP three-way handshake",
        "the TCP handshake",
        "How does the TCP handshake work?",
        "Suggest a yoga routine for lower back pain",
        "Suggest a long-term yoga routine for lower back pain",
        "Suggest a state-of-the-art yoga routine for lower back pain",
        "a yoga routine for back pain",
        "a yoga routine",
        "How do I make a lasagne recipe?",
        "a lasagne recipe",
        "How do I make a sourdough starter?",
        "Give me a real-time sourdough starter schedule",
        "a sourdough starter",
        "How many legs does a spider have?",
    ];
    for prompt in offtopic_prompts {
        let search_res = server
            .dispatch_tool_sync(
                "search",
                &json!({
                    "query": prompt,
                    "format": "json"
                }),
            )
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(
            search_res["showing"], 0,
            "off-topic search must return 0 for {prompt:?}, got {search_res}"
        );

        let hyd_res = server
            .dispatch_tool_sync(
                "hydrate",
                &json!({
                    "prompt": prompt
                }),
            )
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(
            hyd_res["abstained"], true,
            "off-topic hydrate must abstain for {prompt:?}, got {hyd_res}"
        );
        assert_eq!(hyd_res["reason"], "below_floor", "prompt={prompt:?}");
        assert_eq!(hyd_res["brief"], "", "prompt={prompt:?}");
    }

    // 2. Real multi-domain queries keep recall in both search and hydrate.
    for (query, expected_id) in [
        (
            "model selection policy quantized ONNX",
            "model-selection-policy",
        ),
        (
            "How does independent isolated code review workflow work before merge?",
            "code-review-workflow",
        ),
        (
            "backup recovery snapshot restore checksums",
            "backup-recovery-runbook",
        ),
    ] {
        let s = server
            .dispatch_tool_sync(
                "search",
                &json!({
                    "query": query,
                    "limit": 5,
                    "format": "json"
                }),
            )
            .unwrap()
            .structured_content
            .unwrap();
        let s_ids = result_ids(&s, "results");
        assert!(
            s_ids.contains(&expected_id.to_string()),
            "expected {expected_id} in search for {query:?}: {s_ids:?}"
        );

        let h = server
            .dispatch_tool_sync(
                "hydrate",
                &json!({
                    "prompt": query,
                    "prompt_kind": "agent"
                }),
            )
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(
            h["abstained"], false,
            "hydrate abstained for {query:?}: {h}"
        );
        let h_ids = result_ids(&h, "items");
        assert!(
            h_ids.contains(&expected_id.to_string()),
            "expected {expected_id} in hydrate for {query:?}: {h_ids:?}"
        );
    }

    // 3. Bare and wrapped-in-prose identifier, symbol, PR, and single-term anchor lookups
    // survive when dense is below the silence floor.
    for (query, expected_id, forbidden_ids) in [
        ("AOPS_MODEL_PATH", "search-env-config", &[][..]),
        ("matches_type_filter", "search-env-config", &[][..]),
        ("PR #520", "search-env-config", &[][..]),
        (
            "Where is AOPS_MODEL_PATH set in staging deployment?",
            "search-env-config",
            &["model-selection-policy", "backup-recovery-runbook"][..],
        ),
        (
            "How does matches_type_filter handle negation rules?",
            "search-env-config",
            &[][..],
        ),
        (
            "Why did we revert PR #520 last week?",
            "search-env-config",
            &[][..],
        ),
        (
            "Why did we revert PR 520 last week?",
            "search-env-config",
            &[][..],
        ),
        (
            "Why did we revert #520 last week?",
            "search-env-config",
            &[][..],
        ),
        (
            "Check src/ranking.rs for the silence floor setting",
            "search-env-config",
            &[][..],
        ),
        (
            "When is the 2026J milestone scheduled?",
            "cohort-2026j",
            &[][..],
        ),
    ] {
        let s = server
            .dispatch_tool_sync(
                "search",
                &json!({
                    "query": query,
                    "limit": 5,
                    "format": "json"
                }),
            )
            .unwrap()
            .structured_content
            .unwrap();
        let s_ids = result_ids(&s, "results");
        assert_eq!(
            s_ids.first().map(String::as_str),
            Some(expected_id),
            "identifier search failed for {query:?}: {s_ids:?}"
        );
        for bad in forbidden_ids {
            assert!(
                !s_ids.contains(&(*bad).to_string()),
                "unexpected distractor {bad} in search for {query:?}: {s_ids:?}"
            );
        }

        let h = server
            .dispatch_tool_sync(
                "hydrate",
                &json!({
                    "prompt": query,
                    "prompt_kind": "agent"
                }),
            )
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(
            h["abstained"], false,
            "identifier hydrate abstained for {query:?}: {h}"
        );
        let h_ids = result_ids(&h, "items");
        assert!(
            h_ids.contains(&expected_id.to_string()),
            "expected {expected_id} in hydrate for {query:?}: {h_ids:?}"
        );
        for bad in forbidden_ids {
            assert!(
                !h_ids.contains(&(*bad).to_string()),
                "unexpected distractor {bad} in hydrate for {query:?}: {h_ids:?}"
            );
        }
    }

    // 3b. Bare hyphenated term ("cross-encoder") finds both hyphenated and unhyphenated
    // records via coverage_terms_v2 (2/2) while excluding a single-part ("cross"-only) distractor.
    // A multi-term dense-silent query meeting ceil(0.75 * Q) also recalls cross-encoder-config.
    let bare_s = server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": "cross-encoder",
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let bare_s_ids = result_ids(&bare_s, "results");
    assert!(
        bare_s_ids.contains(&"cross-encoder-config".to_string()),
        "missing hyphenated cross-encoder hit in search: {bare_s_ids:?}"
    );
    assert!(
        bare_s_ids.contains(&"cross-encoder-notes".to_string()),
        "missing unhyphenated cross-encoder hit in search: {bare_s_ids:?}"
    );
    assert!(
        !bare_s_ids.contains(&"cross-team-note".to_string()),
        "single-part distractor leaked into search: {bare_s_ids:?}"
    );

    let bare_h = server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "cross-encoder",
                "prompt_kind": "agent"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        bare_h["abstained"], false,
        "cross-encoder hydrate abstained: {bare_h}"
    );
    let bare_h_ids = result_ids(&bare_h, "items");
    assert!(
        bare_h_ids.contains(&"cross-encoder-config".to_string()),
        "missing hyphenated cross-encoder hit in hydrate: {bare_h_ids:?}"
    );
    assert!(
        bare_h_ids.contains(&"cross-encoder-notes".to_string()),
        "missing unhyphenated cross-encoder hit in hydrate: {bare_h_ids:?}"
    );
    assert!(
        !bare_h_ids.contains(&"cross-team-note".to_string()),
        "single-part distractor leaked into hydrate: {bare_h_ids:?}"
    );

    let covered_query = "cross-encoder reranker ONNX sessions";
    let cov_s = server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": covered_query,
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let cov_s_ids = result_ids(&cov_s, "results");
    assert!(
        cov_s_ids.contains(&"cross-encoder-config".to_string()),
        "missing cross-encoder-config in search for {covered_query:?}: {cov_s_ids:?}"
    );
    assert!(
        !cov_s_ids.contains(&"cross-team-note".to_string()),
        "single-part distractor leaked into search for {covered_query:?}: {cov_s_ids:?}"
    );
    let cov_h = server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": covered_query,
                "prompt_kind": "agent"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        cov_h["abstained"], false,
        "covered cross-encoder hydrate abstained: {cov_h}"
    );
    let cov_h_ids = result_ids(&cov_h, "items");
    assert!(
        cov_h_ids.contains(&"cross-encoder-config".to_string()),
        "missing cross-encoder-config in hydrate for {covered_query:?}: {cov_h_ids:?}"
    );
    assert!(
        !cov_h_ids.contains(&"cross-team-note".to_string()),
        "single-part distractor leaked into hydrate for {covered_query:?}: {cov_h_ids:?}"
    );

    // Documented trade-off: a plain hyphenated compound wrapped in longer dense-silent prose
    // (2/5 < ceil(0.75 * 5) = 4, no lexical anchor) abstains so ordinary hyphenated modifiers
    // in off-topic prompts do not bypass the dense-silent gate.
    let wrapped_cross = "Where is cross-encoder configured in staging deployment?";
    let wrapped_s = server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": wrapped_cross,
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        wrapped_s["showing"], 0,
        "expected dense-silent wrapped plain hyphenated query to abstain in search, got {wrapped_s}"
    );
    let wrapped_h = server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": wrapped_cross,
                "prompt_kind": "agent"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        wrapped_h["abstained"], true,
        "expected dense-silent wrapped plain hyphenated query to abstain in hydrate, got {wrapped_h}"
    );
    assert_eq!(wrapped_h["reason"], "below_floor");

    // 4. Exact-ID pin still returns 1.000 even when dense is below the silence floor.
    let exact_search = server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": "search-env-config",
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(exact_search["results"][0]["id"], "search-env-config");
    let exact_score = exact_search["results"][0]["score"].as_f64().unwrap();
    assert!(
        (exact_score - 1.0).abs() < 1e-4,
        "exact-ID search must stay pinned to 1.000, got {exact_score}"
    );

    // 5. Pure-semantic paraphrase (cosine 0.70, zero lexical overlap) in a multi-candidate
    // pool clears both DEFAULT_FUSED_HYDRATE_FLOOR (0.28) and DEFAULT_FUSED_SEARCH_FLOOR (0.20).
    let sem_cfg = RankingConfig {
        apply_type_boost: true,
        ..Default::default()
    };
    let sem_hit = SearchResult {
        path: PathBuf::from("knowledge/paraphrase-note.md"),
        title: "Cluster Split-Brain Safeguards".to_string(),
        score: 0.70,
        snippet: "Nodes elect a single leader using Raft leases and fence stale writes."
            .to_string(),
        chunk_text: "Nodes elect a single leader using Raft leases and fence stale writes."
            .to_string(),
        id: "paraphrase-note".to_string(),
        date: None,
        doc_type: Some("knowledge".to_string()),
        status: Some("active".to_string()),
        tags: vec![],
        confidence: None,
        chunk_id: None,
        matched_terms: 0,
        matched_lexical_anchor: false,
        modified: Some(today.clone()),
    };
    let distractor_hit = SearchResult {
        path: PathBuf::from("knowledge/unrelated-note.md"),
        title: "Unrelated Note".to_string(),
        score: 0.45,
        snippet: "General background notes.".to_string(),
        chunk_text: "General background notes.".to_string(),
        id: "unrelated-note".to_string(),
        date: None,
        doc_type: Some("knowledge".to_string()),
        status: Some("active".to_string()),
        tags: vec![],
        confidence: None,
        chunk_id: None,
        matched_terms: 0,
        matched_lexical_anchor: false,
        modified: Some(today),
    };
    let sem_out = try_fuse_tm2c2_with_exact_outcome(
        vec![sem_hit, distractor_hit],
        vec![],
        vec![],
        "distributed consensus quorum failure recovery",
        &sem_cfg,
        None,
        &(),
        None,
        5,
    )
    .unwrap();
    assert_eq!(sem_out.results[0].id, "paraphrase-note");
    assert!(
        sem_out.results[0].score >= DEFAULT_FUSED_HYDRATE_FLOOR,
        "pure-semantic cosine 0.70 scored {} (< hydrate floor {DEFAULT_FUSED_HYDRATE_FLOOR})",
        sem_out.results[0].score
    );
    assert!(
        sem_out.results[0].score >= mem::ranking::DEFAULT_FUSED_SEARCH_FLOOR,
        "pure-semantic cosine 0.70 scored {} (< search floor {})",
        sem_out.results[0].score,
        mem::ranking::DEFAULT_FUSED_SEARCH_FLOOR
    );
    assert_eq!(
        sem_out.results[1].score, 0.0,
        "sub-floor dense distractor must stay at 0.0"
    );
}

#[test]
fn test_espresso_grinder_offtopic_and_weak_dense_outlier_abstention() {
    let dir = tempfile::tempdir().unwrap();
    let harness = make_eval_server(dir.path(), disabled_reranker());
    populate_multi_domain_corpus(&harness);
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    for (id, title, body, anchor) in [
        (
            "workshop-grinder-note",
            "Workshop Bench Grinder Setup",
            "Mount the bench grinder on the heavy steel plate and give clear eye protection rules.",
            "unrelated grinder anchor 001",
        ),
        (
            "three-way-comparison-note",
            "Three-Way Model Comparison",
            "Give a three-way comparison of scoring models across latency and accuracy.",
            "unrelated comparison anchor 002",
        ),
        (
            "three-way-unhyphen-note",
            "Three Way Policy Comparison",
            "Give a three way comparison across budget, storage, and compute allocations.",
            "unrelated comparison anchor 003",
        ),
    ] {
        seed_doc(
            &harness,
            &format!("knowledge/{id}.md"),
            &format!(
                "---\nid: {id}\ntitle: \"{title}\"\ntype: knowledge\nstatus: active\nmodified: {today}\n---\n\n{body}"
            ),
            anchor,
        );
    }

    let query = "Give me a three-way comparison of espresso grinders";
    let search_call = harness
        .server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": query,
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap();
    let search_text: String = search_call
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(
        !search_text.is_empty(),
        "zero-hit format=json search must emit JSON in content[0].text"
    );
    let search_wire: Value = serde_json::from_str(&search_text).expect("valid JSON text");
    assert_eq!(search_wire["showing"], 0, "got {search_wire}");
    assert_eq!(search_wire["reranker_reason"], "disabled by configuration");
    let search_sc = search_call.structured_content.unwrap();
    assert_eq!(search_sc["showing"], 0, "got {search_sc}");

    let hyd_call = harness
        .server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": query
            }),
        )
        .unwrap();
    let hyd_text: String = hyd_call
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(
        !hyd_text.is_empty(),
        "abstaining hydrate must emit JSON in content[0].text"
    );
    let hyd_wire: Value = serde_json::from_str(&hyd_text).expect("valid JSON text");
    assert_eq!(hyd_wire["abstained"], true, "got {hyd_wire}");
    assert_eq!(hyd_wire["reason"], "below_floor");
    assert_eq!(hyd_wire["brief"], "");
    assert_eq!(hyd_wire["reranker_reason"], "disabled by configuration");

    let hyd_sc = hyd_call.structured_content.unwrap();
    assert_eq!(hyd_sc["abstained"], true);
    assert_eq!(hyd_sc["reason"], "below_floor");
    assert_eq!(hyd_sc["brief"], "");
    assert_eq!(hyd_sc["reranker_reason"], "disabled by configuration");

    // Replicate weak dense outlier (0.56-0.59) + dense-silent partial BM25 (0.40, 4/6 terms).
    let cfg = RankingConfig {
        apply_type_boost: true,
        ..Default::default()
    };
    let make_hit = |id: &str, title: &str, score: f32, matched_terms: usize| SearchResult {
        path: PathBuf::from(format!("knowledge/{id}.md")),
        title: title.to_string(),
        score,
        snippet: String::new(),
        chunk_text: String::new(),
        id: id.to_string(),
        date: None,
        doc_type: Some("knowledge".to_string()),
        status: Some("active".to_string()),
        tags: vec![],
        confidence: None,
        chunk_id: None,
        matched_terms,
        matched_lexical_anchor: false,
        modified: Some(today.clone()),
    };
    let out = try_fuse_tm2c2_with_exact_outcome(
        vec![
            make_hit("weak-grinder", "Workshop Grinder", 0.59, 0),
            make_hit("weak-comp", "Model Comparison", 0.56, 0),
            make_hit("silent-partial", "Long Table", 0.40, 0),
        ],
        vec![
            make_hit("weak-grinder", "Workshop Grinder", 8.0, 1),
            make_hit("weak-comp", "Model Comparison", 7.0, 2),
            make_hit("silent-partial", "Long Table", 11.0, 4),
        ],
        vec![],
        query,
        &cfg,
        None,
        &(),
        None,
        10,
    )
    .unwrap();
    for hit in &out.results {
        assert!(
            hit.score < mem::ranking::DEFAULT_FUSED_SEARCH_FLOOR,
            "hit {} scored {} (>= search floor)",
            hit.id,
            hit.score
        );
        assert!(
            hit.score < DEFAULT_FUSED_HYDRATE_FLOOR,
            "hit {} scored {} (>= hydrate floor)",
            hit.id,
            hit.score
        );
    }
    assert_eq!(
        out.results
            .iter()
            .find(|r| r.id == "silent-partial")
            .unwrap()
            .score,
        0.0
    );

    // Moderate-dense real query (cos=0.66 + 2/5 terms) and pure-semantic (cos=0.70) still clear both floors.
    let real_out = try_fuse_tm2c2_with_exact_outcome(
        vec![
            make_hit("real-mod", "Deployment Policy", 0.66, 0),
            make_hit("real-sem", "Paraphrase Note", 0.70, 0),
        ],
        vec![make_hit("real-mod", "Deployment Policy", 9.0, 2)],
        vec![],
        "how does deployment policy handle rollbacks",
        &cfg,
        None,
        &(),
        None,
        5,
    )
    .unwrap();
    for id in ["real-mod", "real-sem"] {
        let s = real_out.results.iter().find(|r| r.id == id).unwrap().score;
        assert!(
            s >= DEFAULT_FUSED_HYDRATE_FLOOR,
            "real hit {id} scored {s} (< hydrate floor {DEFAULT_FUSED_HYDRATE_FLOOR})"
        );
    }
}

#[test]
fn test_exact_id_with_trailing_question_or_bang_pins_in_search_and_hydrate() {
    let dir = tempfile::tempdir().unwrap();
    let harness = make_eval_server(dir.path(), disabled_reranker());
    populate_multi_domain_corpus(&harness);

    seed_doc(
        &harness,
        "tasks/task_9911aabb.md",
        "---\nid: task_9911aabb\ntitle: \"Synthetic Pinning Check\"\ntype: task\nstatus: done\n---\n\nUnrelated body text about widgets.",
        "completely unrelated embedding anchor zzz99",
    );

    for prompt in [
        "What is the status and goal of task_9911aabb?",
        "Check task_9911aabb!",
    ] {
        let s = harness
            .server
            .dispatch_tool_sync(
                "search",
                &json!({
                    "query": prompt,
                    "limit": 5,
                    "format": "json"
                }),
            )
            .unwrap()
            .structured_content
            .unwrap();
        let results = s["results"].as_array().unwrap();
        assert_eq!(
            results[0]["id"], "task_9911aabb",
            "expected task_9911aabb #1 for {prompt:?}, got {s}"
        );
        assert!(
            (results[0]["score"].as_f64().unwrap() - 1.0).abs() < 1e-4,
            "expected score 1.0 for {prompt:?}, got {}",
            results[0]["score"]
        );

        let h = harness
            .server
            .dispatch_tool_sync(
                "hydrate",
                &json!({
                    "prompt": prompt
                }),
            )
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(h["abstained"], false, "prompt={prompt:?}: {h}");
        assert_eq!(h["reranker_reason"], "disabled by configuration");
        let items = h["items"].as_array().unwrap();
        assert_eq!(items[0]["id"], "task_9911aabb", "prompt={prompt:?}: {h}");
        assert_eq!(items[0]["pinned"], true, "prompt={prompt:?}: {h}");
        assert!(
            (items[0]["score"].as_f64().unwrap() - 1.0).abs() < 1e-4,
            "expected hydrate score 1.0 for {prompt:?}, got {}",
            items[0]["score"]
        );
    }
}

#[test]
fn test_multi_chunk_canonical_note_outranks_active_and_done_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let harness = make_eval_server(dir.path(), disabled_reranker());
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    // Long enough body so chunker splits into Chunk 0 (overview) and Chunk 1 (v2 section).
    let filler_paragraph = "This section describes general background context, coordination notes, and architectural terminology for teams building shared software tooling across repositories. ";
    let padding = filler_paragraph.repeat(12); // ~1,800 chars -> forces >= 2 chunks
    let note_body = format!(
        "## Overview\n\nMeridian is the canonical framework for running reproducible research workflows.\n\n{padding}\n\n## Meridian v2 Vision\n\nThe meridian v2 vision eliminates manual steering and verifies outputs at clear boundaries."
    );
    let abs = harness.root.join("knowledge/meridian-guide.md");
    std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
    std::fs::write(
        &abs,
        format!(
            "---\nid: meridian-guide\ntitle: \"Meridian\"\ntype: knowledge\nstatus: ready\nmodified: {today}\n---\n\n{note_body}"
        ),
    )
    .unwrap();
    let doc = mem::pkb::parse_file_relative(&abs, &harness.root).unwrap();
    let body_chunks = mem::chunker::chunk_markdown_clean(&doc.body);
    assert!(
        body_chunks.len() >= 2,
        "fixture must split into >= 2 chunks, got {}",
        body_chunks.len()
    );
    let emb = Embedder::new_dummy()
        .encode_query("meridian v2 vision")
        .unwrap();
    let chunk_embs: Vec<Vec<f32>> = body_chunks.iter().map(|_| emb.clone()).collect();
    harness
        .store
        .write()
        .insert_precomputed(&doc, body_chunks, chunk_embs);
    harness
        .graph
        .write()
        .replace_node(GraphNode::from_pkb_document(&doc));

    // Sibling notes with inbound wikilinks so Chunk 0 of meridian-guide wins raw BM25.
    for i in 0..4 {
        seed_doc(
            &harness,
            &format!("knowledge/ref-{i}.md"),
            &format!(
                "---\nid: ref-{i}\ntitle: \"Reference {i}\"\ntype: knowledge\nstatus: ready\nmodified: {today}\n---\n\nSee [[meridian-guide|meridian]] for details."
            ),
            &format!("unrelated ref anchor {i}"),
        );
    }

    // Competing partial and done tasks mentioning "meridian v2 vision" in their titles.
    seed_doc(
        &harness,
        "tasks/meridian-partial-task.md",
        &format!(
            "---\nid: meridian-partial-task\ntitle: \"Review meridian v2 vision compliance\"\ntype: task\nstatus: partial\nmodified: {today}\n---\n\nTracking ongoing checks for meridian v2 vision."
        ),
        "meridian v2 vision",
    );
    seed_doc(
        &harness,
        "tasks/meridian-done-task.md",
        &format!(
            "---\nid: meridian-done-task\ntitle: \"Align meridian v2 vision specs\"\ntype: task\nstatus: done\nmodified: {today}\n---\n\nCompleted specification updates for meridian v2 vision."
        ),
        "meridian v2 vision",
    );

    // Rebuild BM25 so inbound wikilink anchors populate on Chunk 0.
    harness.store.write().sync_bm25_all();

    let bm25_hits = harness.store.read().search_bm25(
        "meridian v2 vision",
        10,
        &harness.root,
        None,
        None,
        None,
        None,
    );
    let note_bm25 = bm25_hits
        .iter()
        .find(|h| h.id == "meridian-guide")
        .expect("meridian-guide in BM25");
    assert!(
        note_bm25.matched_lexical_anchor,
        "multi-chunk canonical note must preserve lexical anchor 'v2' from Chunk 1: {note_bm25:?}"
    );
    assert!(
        note_bm25.matched_terms >= 2,
        "multi-chunk canonical note must preserve highest single-chunk matched_terms: {note_bm25:?}"
    );

    let search = harness
        .server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": "meridian v2 vision",
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let s_ids = result_ids(&search, "results");
    assert!(
        s_ids.contains(&"meridian-guide".to_string()),
        "multi-chunk canonical note must survive dense-silent gating via Chunk 1 anchor: {search}"
    );
    let done_s_pos = s_ids
        .iter()
        .position(|id| id == "meridian-done-task")
        .expect("done task present in search");
    let partial_s_pos = s_ids
        .iter()
        .position(|id| id == "meridian-partial-task")
        .expect("partial task present in search");
    assert!(
        partial_s_pos < done_s_pos,
        "partial task should outrank done task in search: {s_ids:?}"
    );

    let hydrate = harness
        .server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "meridian v2 vision"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(hydrate["abstained"], false, "hydrate={hydrate}");
    let h_ids = result_ids(&hydrate, "items");
    assert!(
        h_ids.contains(&"meridian-guide".to_string()),
        "canonical note must survive hydrate: {hydrate}"
    );
    let done_h_pos = h_ids
        .iter()
        .position(|id| id == "meridian-done-task")
        .expect("done task must stay surfaceable in hydrate");
    let partial_h_pos = h_ids
        .iter()
        .position(|id| id == "meridian-partial-task")
        .expect("partial task present in hydrate");
    assert!(
        partial_h_pos < done_h_pos,
        "done task must use 0.60 status prior and stay below partial task in hydrate: {h_ids:?}"
    );
    assert!(
        hydrate["brief"].as_str().unwrap().contains("· status done"),
        "done task must remain labelled status done in hydrate brief: {}",
        hydrate["brief"]
    );

    // With realistic dense cosines (dummy embedder emits zero vectors), the canonical
    // multi-chunk note carrying the preserved Chunk 1 lexical anchor outranks both tasks.
    let cfg = RankingConfig {
        apply_type_boost: true,
        include_done: false,
        ..Default::default()
    };
    let make_dense = |id: &str, title: &str, doc_type: &str, status: &str, cos: f32| SearchResult {
        path: PathBuf::from(format!("docs/{id}.md")),
        title: title.to_string(),
        score: cos,
        snippet: String::new(),
        chunk_text: String::new(),
        id: id.to_string(),
        date: None,
        doc_type: Some(doc_type.to_string()),
        status: Some(status.to_string()),
        tags: vec![],
        confidence: None,
        chunk_id: None,
        matched_terms: 0,
        matched_lexical_anchor: false,
        modified: Some(today.clone()),
    };
    let dense_vec = vec![
        make_dense("meridian-guide", "Meridian", "knowledge", "ready", 0.78),
        make_dense(
            "meridian-partial-task",
            "Review meridian v2 vision compliance",
            "task",
            "partial",
            0.66,
        ),
        make_dense(
            "meridian-done-task",
            "Align meridian v2 vision specs",
            "task",
            "done",
            0.66,
        ),
    ];
    let fused = try_fuse_tm2c2_with_exact_outcome(
        dense_vec,
        bm25_hits,
        vec![],
        "meridian v2 vision",
        &cfg,
        None,
        &(),
        None,
        5,
    )
    .unwrap();
    let f_ids: Vec<&str> = fused.results.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        f_ids.iter().copied().take(3).collect::<Vec<_>>(),
        vec!["meridian-guide", "meridian-partial-task", "meridian-done-task"],
        "expected canonical note #1, partial task #2, done task #3: {f_ids:?}"
    );
}

#[test]
fn test_two_term_query_ranks_canonical_note_and_index_ahead_of_dense_silent_task() {
    let dir = tempfile::tempdir().unwrap();
    let harness = make_eval_server(dir.path(), disabled_reranker());
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    let query = "atlas architecture";
    seed_doc(
        &harness,
        "knowledge/atlas.md",
        &format!(
            "---\nid: atlas-note\ntitle: \"Atlas\"\ntype: knowledge\nstatus: ready\nmodified: {today}\n---\n\nAtlas architecture defines the modular storage and query layers."
        ),
        query,
    );
    // Index router matches "atlas" lexically (1/2 terms).
    seed_doc(
        &harness,
        "indexes/atlas-index.md",
        &format!(
            "---\nid: atlas-index\ntitle: \"Atlas -- Index Router\"\ntype: index\nstatus: ready\nmodified: {today}\n---\n\nIndex router for [[atlas-note|Atlas]] studies, methods, and component guides."
        ),
        query,
    );
    // Dense-silent task matching both literal terms.
    seed_doc(
        &harness,
        "tasks/atlas-arch-task.md",
        &format!(
            "---\nid: atlas-arch-task\ntitle: \"Document atlas architecture\"\ntype: task\nstatus: ready\nmodified: {today}\n---\n\nCheck atlas architecture notes during review."
        ),
        "completely unrelated task dense vector zzz",
    );

    // End-to-end with dummy (zero-vector) embedder: dense-silent 1/2 index hit stays gated out,
    // confirming §4.2 dense-silent abstention is preserved.
    let zero_vec_search = harness
        .server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": query,
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let z_ids = result_ids(&zero_vec_search, "results");
    assert!(
        !z_ids.contains(&"atlas-index".to_string()),
        "dense-silent 1/2 index hit must stay gated out when dense is below 0.55: {z_ids:?}"
    );

    // With realistic dense cosines, canonical knowledge note ranks #1 and index router (1/2
    // lexical + dense >= 0.55) ranks #2 ahead of the dense-silent task matching 2/2 terms.
    // Under monotonic 0.5 damping on Q = 2, a 1/2-lexical index router clears
    // DEFAULT_FUSED_HYDRATE_FLOOR (0.28) even at cos = 0.62 and outranks a dense-silent
    // task matching both literal terms in its title once cos >= 0.63 (using 0.64 here),
    // while keeping weak-dense (cos = 0.55) partial hits damped.
    let cfg = RankingConfig {
        apply_type_boost: true,
        include_done: false,
        ..Default::default()
    };
    let make_hit = |id: &str, title: &str, doc_type: &str, score: f32, matched_terms: usize| {
        SearchResult {
            path: PathBuf::from(format!("docs/{id}.md")),
            title: title.to_string(),
            score,
            snippet: String::new(),
            chunk_text: String::new(),
            id: id.to_string(),
            date: None,
            doc_type: Some(doc_type.to_string()),
            status: Some("ready".to_string()),
            tags: vec![],
            confidence: None,
            chunk_id: None,
            matched_terms,
            matched_lexical_anchor: false,
            modified: Some(today.clone()),
        }
    };
    let fused = try_fuse_tm2c2_with_exact_outcome(
        vec![
            make_hit("atlas-note", "Atlas", "knowledge", 0.80, 0),
            make_hit("atlas-index", "Atlas -- Index Router", "index", 0.64, 0),
            make_hit("atlas-arch-task", "Document atlas architecture", "task", 0.40, 0),
        ],
        vec![
            make_hit("atlas-note", "Atlas", "knowledge", 10.0, 2),
            make_hit("atlas-index", "Atlas -- Index Router", "index", 9.0, 1),
            make_hit("atlas-arch-task", "Document atlas architecture", "task", 10.0, 2),
        ],
        vec![],
        query,
        &cfg,
        None,
        &(),
        None,
        5,
    )
    .unwrap();
    let f_ids: Vec<&str> = fused.results.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        f_ids,
        vec!["atlas-note", "atlas-index", "atlas-arch-task"],
        "canonical note #1 and index router #2 must rank ahead of dense-silent task: {f_ids:?}"
    );
    let idx_score = fused.results[1].score;
    assert!(
        idx_score >= DEFAULT_FUSED_HYDRATE_FLOOR,
        "dense-above-floor 1/2 index router ({idx_score}) must clear hydrate floor ({DEFAULT_FUSED_HYDRATE_FLOOR})"
    );
    assert!(
        idx_score > fused.results[2].score,
        "index router ({idx_score}) must outrank dense-silent task ({})",
        fused.results[2].score
    );
}

#[test]
fn test_two_term_weak_dense_partial_hits_stay_damped() {
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
    let cfg = RankingConfig {
        apply_type_boost: true,
        include_done: false,
        ..Default::default()
    };
    let make_hit =
        |id: &str, title: &str, doc_type: &str, score: f32, matched_terms: usize, anchor: bool| {
            SearchResult {
                path: PathBuf::from(format!("docs/{id}.md")),
                title: title.to_string(),
                score,
                snippet: String::new(),
                chunk_text: String::new(),
                id: id.to_string(),
                date: None,
                doc_type: Some(doc_type.to_string()),
                status: Some("ready".to_string()),
                tags: vec![],
                confidence: None,
                chunk_id: None,
                matched_terms,
                matched_lexical_anchor: anchor,
                modified: Some(today.clone()),
            }
        };

    // Weak-dense Q = 2 prose hit (cos = 0.55, 1/2 terms) must stay below hydrate floor
    // (before status prior) and rank below a pure-semantic cos = 0.75 hit.
    let prose_out = try_fuse_tm2c2_with_exact_outcome(
        vec![
            make_hit("weak-prose", "Unrelated Overview", "knowledge", 0.55, 0, false),
            make_hit("strong-sem", "Unrelated Overview", "knowledge", 0.75, 0, false),
        ],
        vec![make_hit("weak-prose", "Unrelated Overview", "knowledge", 10.0, 1, false)],
        vec![],
        "atlas architecture",
        &cfg,
        None,
        &(),
        None,
        5,
    )
    .unwrap();
    let prose_score = |id: &str| prose_out.results.iter().find(|r| r.id == id).unwrap().score;
    let weak_rel_before_status =
        relevance_before_status(prose_score("weak-prose"), Some("ready"), false);
    assert!(
        weak_rel_before_status < DEFAULT_FUSED_HYDRATE_FLOOR,
        "weak-dense Q=2 1/2 prose hit (rel_before_status={weak_rel_before_status}) must stay below hydrate floor ({DEFAULT_FUSED_HYDRATE_FLOOR})"
    );
    assert!(
        prose_score("strong-sem") > prose_score("weak-prose"),
        "pure-semantic cos=0.75 hit ({}) must outrank weak-dense 1/2 prose hit ({})",
        prose_score("strong-sem"),
        prose_score("weak-prose")
    );

    // Weak-dense Q = 2 identifier-like hit (alpha = 0.35, cos = 0.55, 1/2 non-anchor)
    // must rank below a dense-silent lexical anchor hit.
    let id_out = try_fuse_tm2c2_with_exact_outcome(
        vec![
            make_hit("weak-non-anchor", "General Notes", "knowledge", 0.55, 0, false),
            make_hit("anchor-hit", "General Notes", "task", 0.40, 0, false),
        ],
        vec![
            make_hit("weak-non-anchor", "General Notes", "knowledge", 10.0, 1, false),
            make_hit("anchor-hit", "General Notes", "task", 10.0, 1, true),
        ],
        vec![],
        "v2 architecture",
        &cfg,
        None,
        &(),
        None,
        5,
    )
    .unwrap();
    let id_score = |id: &str| id_out.results.iter().find(|r| r.id == id).unwrap().score;
    assert!(
        id_score("anchor-hit") > id_score("weak-non-anchor"),
        "dense-silent anchor hit ({}) must outrank weak-dense 1/2 non-anchor hit ({})",
        id_score("anchor-hit"),
        id_score("weak-non-anchor")
    );
}

#[test]
fn test_search_metadata_detail_includes_optional_epistemic_cues_only_when_present() {
    let dir = tempfile::tempdir().unwrap();
    let harness = make_eval_server(dir.path(), disabled_reranker());
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    seed_doc(
        &harness,
        "knowledge/plain-note.md",
        &format!(
            "---\nid: plain-note\ntitle: \"Plain Metadata Note\"\ntype: knowledge\nstatus: ready\nmodified: {today}\n---\n\nsolstice metadata contract check"
        ),
        "solstice metadata contract check",
    );
    seed_doc(
        &harness,
        "knowledge/epistemic-note.md",
        &format!(
            "---\nid: epistemic-note\ntitle: \"Epistemic Metadata Note\"\ntype: knowledge\nstatus: ready\nas_at: \"2026-11-01\"\nmaturity: seedling\nconfidence: 0.7\nmodified: {today}\n---\n\nsolstice metadata contract check"
        ),
        "solstice metadata contract check",
    );
    seed_doc(
        &harness,
        "knowledge/rival-note.md",
        &format!(
            "---\nid: rival-note\ntitle: \"Rival Note\"\ntype: knowledge\nstatus: ready\nmodified: {today}\nlinks:\n  - to: epistemic-note\n    label: alternative\n---\n\nunrelated rival content"
        ),
        "unrelated rival anchor zzz",
    );

    let res = harness
        .server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": "solstice metadata contract check",
                "detail": "metadata",
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let results = res["results"].as_array().unwrap();

    let plain = results
        .iter()
        .find(|r| r["id"] == "plain-note")
        .expect("plain-note present");
    let mut plain_keys: Vec<&str> = plain
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    plain_keys.sort();
    assert_eq!(
        plain_keys,
        vec!["id", "score", "status", "title", "type"],
        "plain metadata hit must emit only base keys: {plain}"
    );

    let ep = results
        .iter()
        .find(|r| r["id"] == "epistemic-note")
        .expect("epistemic-note present");
    assert_eq!(ep["as_at"], "2026-11-01", "ep={ep}");
    assert_eq!(ep["maturity"], "seedling", "ep={ep}");
    assert_eq!(ep["confidence"], 0.7, "ep={ep}");
    assert!(
        ep["conflict_warnings"]
            .as_array()
            .is_some_and(|w| !w.is_empty()),
        "expected conflict_warnings on epistemic-note: {ep}"
    );
}

#[test]
fn test_search_and_hydrate_agree_on_salient_partial_and_done_records() {
    let dir = tempfile::tempdir().unwrap();
    let harness = make_eval_server(dir.path(), disabled_reranker());
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    // Multi-candidate prose pool where dense is below 0.55 (dummy embedder emits zero vectors):
    //   - salient-done (0.60): shortest body sets max_lex_non_exact (s_norm_lex = 1.0),
    //     pre_status = 0.35 >= 0.28, unboosted post_status = 0.21 in [0.20, 0.28).
    //   - salient-partial & cold-partial (0.85): identical longer bodies lower BM25 via length
    //     normalisation into ~0.82-0.90 of max_lex_non_exact so pre_status sits in [0.28, 0.3294)
    //     and unboosted post_status sits strictly in [0.20, 0.28).
    // With elevated salience on salient-done and salient-partial (cold-partial unread),
    // BOTH search (floor 0.20) and hydrate (floor 0.28) must apply the exact same recent-read
    // boost and emit identical scores because floor invariance compares pre-status score to `floor`.
    let query = "cobalt harbor lantern beacon";
    let partial_filler = "reference neutral archive context memo";
    seed_doc(
        &harness,
        "tasks/salient-done.md",
        &format!(
            "---\nid: salient-done\ntitle: \"Unrelated Done Title\"\ntype: task\nstatus: done\nmodified: {today}\n---\n\ncobalt harbor lantern beacon reference"
        ),
        "unrelated dense vector aaa",
    );
    seed_doc(
        &harness,
        "tasks/salient-partial.md",
        &format!(
            "---\nid: salient-partial\ntitle: \"Unrelated Warm Partial Title\"\ntype: task\nstatus: partial\nmodified: {today}\n---\n\ncobalt harbor lantern beacon {partial_filler}"
        ),
        "unrelated dense vector bbb",
    );
    seed_doc(
        &harness,
        "tasks/cold-partial.md",
        &format!(
            "---\nid: cold-partial\ntitle: \"Unrelated Cold Partial Title\"\ntype: task\nstatus: partial\nmodified: {today}\n---\n\ncobalt harbor lantern beacon {partial_filler}"
        ),
        "unrelated dense vector ddd",
    );
    // Low-overlap distractor ensures a multi-candidate pool (p_len > 1).
    seed_doc(
        &harness,
        "knowledge/distractor.md",
        &format!(
            "---\nid: distractor\ntitle: \"Unrelated Note\"\ntype: knowledge\nstatus: ready\nmodified: {today}\n---\n\ncobalt background summary without other terms"
        ),
        "unrelated dense vector ccc",
    );

    for _ in 0..10 {
        harness
            .server
            .dispatch_tool_sync("get_document", &json!({ "id": "salient-done" }))
            .unwrap();
        harness
            .server
            .dispatch_tool_sync("get_document", &json!({ "id": "salient-partial" }))
            .unwrap();
    }

    let search = harness
        .server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": query,
                "limit": 5,
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let hydrate = harness
        .server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": query
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();

    assert_eq!(hydrate["abstained"], false, "hydrate={hydrate}");
    let s_results = search["results"].as_array().unwrap();
    let h_items = hydrate["items"].as_array().unwrap();

    for id in ["salient-partial", "cold-partial", "salient-done"] {
        let s_score = s_results
            .iter()
            .find(|r| r["id"] == id)
            .unwrap_or_else(|| panic!("{id} missing from search: {search}"))["score"]
            .as_f64()
            .unwrap();
        let h_score = h_items
            .iter()
            .find(|r| r["id"] == id)
            .unwrap_or_else(|| panic!("{id} missing from hydrate: {hydrate}"))["score"]
            .as_f64()
            .unwrap();
        assert!(
            (s_score - h_score).abs() < 1e-6,
            "{id}: search score ({s_score}) and hydrate score ({h_score}) must match"
        );
    }

    let cold_partial_score = h_items
        .iter()
        .find(|r| r["id"] == "cold-partial")
        .unwrap()["score"]
        .as_f64()
        .unwrap();
    let cold_partial_pre =
        relevance_before_status(cold_partial_score as f32, Some("partial"), false);
    assert!(
        cold_partial_pre >= DEFAULT_FUSED_HYDRATE_FLOOR,
        "cold-partial pre-status score ({cold_partial_pre}) must clear hydrate floor ({DEFAULT_FUSED_HYDRATE_FLOOR})"
    );
    assert!(
        (DEFAULT_FUSED_SEARCH_FLOOR as f64..DEFAULT_FUSED_HYDRATE_FLOOR as f64)
            .contains(&cold_partial_score),
        "cold-partial post-status score ({cold_partial_score}) must sit in [0.20, 0.28) to exercise the partial gap"
    );

    let salient_partial_score = h_items
        .iter()
        .find(|r| r["id"] == "salient-partial")
        .unwrap()["score"]
        .as_f64()
        .unwrap();
    assert!(
        salient_partial_score > cold_partial_score + 0.01,
        "salient-partial ({salient_partial_score}) must retain recent-read boost over cold-partial ({cold_partial_score}) in hydrate"
    );

    let done_score = h_items
        .iter()
        .find(|r| r["id"] == "salient-done")
        .unwrap()["score"]
        .as_f64()
        .unwrap();
    // Undamped boosted score is ~0.35 * boost * 0.60 (~0.24+), strictly above unboosted 0.21
    // and strictly below DEFAULT_FUSED_HYDRATE_FLOOR (0.28).
    assert!(
        done_score > 0.215 && done_score < DEFAULT_FUSED_HYDRATE_FLOOR as f64,
        "expected boosted done score in (0.215, 0.28), got {done_score}"
    );
    assert!(
        !result_ids(&hydrate, "items").contains(&"distractor".to_string()),
        "low-overlap distractor must stay out of hydrate: {hydrate}"
    );
}

#[test]
fn test_two_term_overview_ranking_and_off_topic_abstention() {
    let dir = tempfile::tempdir().unwrap();
    let harness = make_eval_server(dir.path(), disabled_reranker());
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    let cfg = RankingConfig {
        apply_type_boost: true,
        include_done: false,
        floor: DEFAULT_FUSED_HYDRATE_FLOOR as f64,
        ..Default::default()
    };
    let make_hit = |id: &str, title: &str, doc_type: &str, status: &str, score: f32, m: usize| {
        SearchResult {
            path: PathBuf::from(format!("docs/{id}.md")),
            title: title.to_string(),
            score,
            snippet: String::new(),
            chunk_text: String::new(),
            id: id.to_string(),
            date: None,
            doc_type: Some(doc_type.to_string()),
            status: Some(status.to_string()),
            tags: vec![],
            confidence: None,
            chunk_id: None,
            matched_terms: m,
            matched_lexical_anchor: false,
            modified: Some(today.clone()),
        }
    };

    // Finding 1 regression: canonical knowledge note #1 and descriptive 6-word index router #2
    // clear DEFAULT_FUSED_HYDRATE_FLOOR and outrank dense-silent active task, consumer note,
    // and generic root index.
    let overview = try_fuse_tm2c2_with_exact_outcome(
        vec![
            make_hit("atlas-note", "Atlas", "knowledge", "ready", 0.60, 0),
            make_hit(
                "atlas-index",
                "Atlas Research Pipeline Infrastructure Map Content",
                "index",
                "ready",
                0.595,
                0,
            ),
            make_hit("study-task", "Conduct benchmark study", "task", "ready", 0.45, 0),
            make_hit("consumer-note", "Downstream Data Plane", "knowledge", "ready", 0.42, 0),
            make_hit("root-index", "Knowledge Map Content", "index", "ready", 0.40, 0),
        ],
        vec![
            make_hit("atlas-note", "Atlas", "knowledge", "ready", 9.0, 1),
            make_hit(
                "atlas-index",
                "Atlas Research Pipeline Infrastructure Map Content",
                "index",
                "ready",
                8.5,
                1,
            ),
            make_hit("study-task", "Conduct benchmark study", "task", "ready", 10.0, 2),
            make_hit("consumer-note", "Downstream Data Plane", "knowledge", "ready", 9.8, 2),
            make_hit("root-index", "Knowledge Map Content", "index", "ready", 9.5, 2),
        ],
        vec![],
        "atlas overview",
        &cfg,
        None,
        &(),
        None,
        10,
    )
    .unwrap();
    let ids: Vec<&str> = overview.results.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids[..2], ["atlas-note", "atlas-index"], "ids={ids:?}");
    let idx_score = overview.results[1].score;
    assert!(
        relevance_before_status(idx_score, Some("ready"), false) >= DEFAULT_FUSED_HYDRATE_FLOOR,
        "index router must clear hydrate floor, got {idx_score}"
    );
    assert!(idx_score > overview.results[2].score);

    // Weak-dense cos = 0.55 title-matching 1/2 knowledge note must stay below hydrate floor.
    let weak_out = try_fuse_tm2c2_with_exact_outcome(
        vec![make_hit(
            "weak-title-note",
            "Atlas Alpha Beta Gamma Delta Epsilon",
            "knowledge",
            "ready",
            0.55,
            0,
        )],
        vec![make_hit(
            "weak-title-note",
            "Atlas Alpha Beta Gamma Delta Epsilon",
            "knowledge",
            "ready",
            10.0,
            1,
        )],
        vec![],
        "atlas overview",
        &cfg,
        None,
        &(),
        None,
        5,
    )
    .unwrap();
    let weak_pre = relevance_before_status(weak_out.results[0].score, Some("ready"), false);
    assert!(
        weak_pre < DEFAULT_FUSED_HYDRATE_FLOOR,
        "weak-dense cos=0.55 1/2 title-matching note must stay below hydrate floor, got {weak_pre}"
    );

    // End-to-end off-topic abstention check on the MCP search & hydrate surface.
    seed_doc(
        &harness,
        "knowledge/atlas-overview.md",
        &format!(
            "---\nid: atlas-overview\ntitle: \"Atlas Overview\"\ntype: knowledge\nstatus: ready\nmodified: {today}\n---\n\nAtlas modular storage and query engine architecture."
        ),
        "atlas modular storage architecture",
    );
    let off_search = harness
        .server
        .dispatch_tool_sync(
            "search",
            &json!({
                "query": "sourdough hydration baking temperature",
                "format": "json"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(off_search["showing"], 0, "off_search={off_search}");
    let off_hydrate = harness
        .server
        .dispatch_tool_sync(
            "hydrate",
            &json!({
                "prompt": "sourdough hydration baking temperature"
            }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(off_hydrate["abstained"], true, "off_hydrate={off_hydrate}");
    assert_eq!(off_hydrate["reason"], "below_floor", "off_hydrate={off_hydrate}");
}

#[test]
fn test_reranked_two_word_offtopic_abstains_even_with_tail_and_preserves_project_overviews() {
    let dir = tempfile::tempdir().unwrap();
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    // Cross-encoder distinguishes genuinely relevant pairs from both single-term hub
    // overlaps and incidental 2/2 lexical co-occurrences, with top_n smaller than the
    // fused candidate pool to exercise un-reranked tail protection.
    let reranker = CrossEncoderReranker::new_with_scorer(|query, doc| {
        let q = query.to_ascii_lowercase();
        let d = doc.to_ascii_lowercase();
        if q.contains("atlas") && d.contains("atlas") {
            if d.contains("modular storage") {
                3.6
            } else if d.contains("map of content") {
                0.8
            } else {
                -4.0
            }
        } else {
            -4.5
        }
    })
    .with_top_n(4);

    let harness = make_eval_server(dir.path(), reranker);

    // Canonical project note (2/2 lexical so dummy-embedder §4.2 passes) and dedicated
    // index router (1/2 lexical, dense-silent s_fused = 0.0, ID sorts after "aaa-*" noise,
    // exercising pre-rerank raw-BM25 tie-breaking into the top_n = 4 rerank pool).
    seed_doc(
        &harness,
        "knowledge/atlas-core.md",
        &format!(
            "---\nid: atlas-core\ntitle: \"Atlas\"\ntype: knowledge\nstatus: ready\nmodified: {today}\n---\n\nAtlas modular storage summary for empirical research."
        ),
        "atlas summary",
    );
    seed_doc(
        &harness,
        "knowledge/zeta-atlas-index.md",
        &format!(
            "---\nid: zeta-atlas-index\ntitle: \"Atlas Pipeline -- Map of Content\"\ntype: index\nstatus: ready\nmodified: {today}\n---\n\nWhat Atlas is for and the studies that use it."
        ),
        "completely orthogonal embedding target",
    );

    // 6 hub records sharing "ledger" + "quokka" (exceeding top_n = 4 so tail items #5-#6
    // remain un-reranked) and mentioning "summary" (creating 6 alphabetically earlier
    // s_fused = 0.0 distractors on "atlas summary"), plus an incidental 2/2 co-occurrence
    // record ("cobalt" flag + "charter" quote).
    for i in 0..6 {
        seed_doc(
            &harness,
            &format!("knowledge/aaa-ledger-{i}.md"),
            &format!(
                "---\nid: aaa-ledger-{i}\ntitle: \"Universal Ledger {i}\"\ntype: index\nstatus: ready\nmodified: {today}\n---\n\nLedger summary reference {i} with incidental quokka mention."
            ),
            "quokka ledger",
        );
    }
    seed_doc(
        &harness,
        "tasks/aaa-incidental-flag.md",
        &format!(
            "---\nid: aaa-incidental-flag\ntitle: \"Review flag output\"\ntype: task\nstatus: done\nmodified: {today}\n---\n\nRan `tool --cobalt` cleanly; confirmed charter text."
        ),
        "unrelated review embedding",
    );

    // 1. Two-word off-topic hub-overlap query with > top_n fused hits abstains in search & hydrate.
    let hub_search = harness
        .server
        .dispatch_tool_sync(
            "search",
            &json!({ "query": "quokka ledger", "format": "json" }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(hub_search["ranking"], "reranked", "hub_search={hub_search}");
    assert_eq!(hub_search["reranker_loaded"], true, "hub_search={hub_search}");
    assert_eq!(hub_search["showing"], 0, "hub_search={hub_search}");

    let hub_hydrate = harness
        .server
        .dispatch_tool_sync("hydrate", &json!({ "prompt": "quokka ledger" }))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(hub_hydrate["abstained"], true, "hub_hydrate={hub_hydrate}");
    assert_eq!(hub_hydrate["reason"], "below_floor", "hub_hydrate={hub_hydrate}");
    assert_eq!(hub_hydrate["ranking"], "reranked", "hub_hydrate={hub_hydrate}");

    // 2. Two-word off-topic incidental 2/2 lexical co-occurrence abstains in search & hydrate.
    let lex_search = harness
        .server
        .dispatch_tool_sync(
            "search",
            &json!({ "query": "cobalt charter", "format": "json" }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(lex_search["ranking"], "reranked", "lex_search={lex_search}");
    assert_eq!(lex_search["showing"], 0, "lex_search={lex_search}");

    let lex_hydrate = harness
        .server
        .dispatch_tool_sync("hydrate", &json!({ "prompt": "cobalt charter" }))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(lex_hydrate["abstained"], true, "lex_hydrate={lex_hydrate}");
    assert_eq!(lex_hydrate["reason"], "below_floor", "lex_hydrate={lex_hydrate}");

    // 3. Real two-word project overview finds BOTH canonical note and dense-silent index router.
    let real_search = harness
        .server
        .dispatch_tool_sync(
            "search",
            &json!({ "query": "atlas summary", "format": "json" }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(real_search["ranking"], "reranked", "real_search={real_search}");
    let search_ids: Vec<&str> = real_search["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["id"].as_str())
        .collect();
    assert_eq!(
        search_ids,
        vec!["atlas-core", "zeta-atlas-index"],
        "real_search={real_search}"
    );

    let real_hydrate = harness
        .server
        .dispatch_tool_sync("hydrate", &json!({ "prompt": "atlas summary" }))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(real_hydrate["abstained"], false, "real_hydrate={real_hydrate}");
    assert_eq!(real_hydrate["ranking"], "reranked", "real_hydrate={real_hydrate}");
    let hydrate_ids: Vec<&str> = real_hydrate["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["id"].as_str())
        .collect();
    assert_eq!(
        hydrate_ids,
        vec!["atlas-core", "zeta-atlas-index"],
        "real_hydrate={real_hydrate}"
    );
}

#[test]
fn test_overlapping_search_and_hydrate_abstain_offtopic_and_keep_project_overviews() {
    let dir = tempfile::tempdir().unwrap();
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    // Realistic per-candidate rerank latency (30ms × 4 candidates = 120ms per call)
    // with the default 2500ms wait timeout so overlapping search and hydrate calls
    // serialize cleanly through the cross-encoder without degrading or overflowing budget_ms.
    let reranker = CrossEncoderReranker::new_with_scorer(|query, doc| {
        std::thread::sleep(Duration::from_millis(30));
        let q = query.to_ascii_lowercase();
        let d = doc.to_ascii_lowercase();
        if q.contains("atlas") && d.contains("atlas") {
            if d.contains("modular storage") {
                3.6
            } else if d.contains("map of content") {
                0.8
            } else {
                -4.0
            }
        } else {
            -4.5
        }
    })
    .with_top_n(4);

    let harness = make_eval_server(dir.path(), reranker);
    seed_doc(
        &harness,
        "knowledge/atlas-core.md",
        &format!(
            "---\nid: atlas-core\ntitle: \"Atlas\"\ntype: knowledge\nstatus: ready\nmodified: {today}\n---\n\nAtlas modular storage summary for empirical research."
        ),
        "atlas summary",
    );
    seed_doc(
        &harness,
        "knowledge/zeta-atlas-index.md",
        &format!(
            "---\nid: zeta-atlas-index\ntitle: \"Atlas Pipeline -- Map of Content\"\ntype: index\nstatus: ready\nmodified: {today}\n---\n\nWhat Atlas is for and the studies that use it."
        ),
        "orthogonal index vector",
    );
    for i in 0..6 {
        seed_doc(
            &harness,
            &format!("knowledge/aaa-ledger-{i}.md"),
            &format!(
                "---\nid: aaa-ledger-{i}\ntitle: \"Universal Ledger {i}\"\ntype: index\nstatus: ready\nmodified: {today}\n---\n\nLedger summary reference {i} with incidental quokka mention."
            ),
            "quokka ledger",
        );
    }

    let srv = harness.server.clone();
    let t_start = Instant::now();
    let (h_off, s_off, h_real, s_real) = std::thread::scope(|scope| {
        let s1 = srv.clone();
        let t1 = scope.spawn(move || {
            s1.dispatch_tool_sync(
                "hydrate",
                &json!({ "prompt": "quokka ledger", "budget_ms": 2500 }),
            )
            .unwrap()
            .structured_content
            .unwrap()
        });
        let s2 = srv.clone();
        let t2 = scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            s2.dispatch_tool_sync(
                "search",
                &json!({ "query": "quokka ledger", "format": "json" }),
            )
            .unwrap()
            .structured_content
            .unwrap()
        });
        let s3 = srv.clone();
        let t3 = scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            s3.dispatch_tool_sync(
                "hydrate",
                &json!({ "prompt": "atlas summary", "budget_ms": 2500 }),
            )
            .unwrap()
            .structured_content
            .unwrap()
        });
        let s4 = srv.clone();
        let t4 = scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            s4.dispatch_tool_sync(
                "search",
                &json!({ "query": "atlas summary", "format": "json" }),
            )
            .unwrap()
            .structured_content
            .unwrap()
        });
        (
            t1.join().unwrap(),
            t2.join().unwrap(),
            t3.join().unwrap(),
            t4.join().unwrap(),
        )
    });
    let wall = t_start.elapsed();
    assert!(
        wall < Duration::from_millis(2000),
        "4 overlapping calls must complete well inside budget_ms, took {wall:?}"
    );

    // Both overlapping off-topic calls abstain cleanly via cross-encoder (no fused fallback)
    assert_eq!(h_off["abstained"], true, "h_off={h_off}");
    assert_eq!(h_off["reason"], "below_floor", "h_off={h_off}");
    assert_eq!(h_off["ranking"], "reranked", "h_off={h_off}");
    assert_eq!(h_off["degraded"], false, "h_off={h_off}");

    assert_eq!(s_off["showing"], 0, "s_off={s_off}");
    assert_eq!(s_off["results"], json!([]), "s_off={s_off}");
    assert_eq!(s_off["ranking"], "reranked", "s_off={s_off}");
    assert_eq!(s_off["reranker_degraded"], false, "s_off={s_off}");

    // Both overlapping real two-word project overview calls still find note + dense-silent index
    assert_eq!(h_real["abstained"], false, "h_real={h_real}");
    assert_eq!(h_real["ranking"], "reranked", "h_real={h_real}");
    assert_eq!(h_real["degraded"], false, "h_real={h_real}");
    assert_eq!(
        result_ids(&h_real, "items"),
        vec!["atlas-core", "zeta-atlas-index"],
        "h_real={h_real}"
    );

    assert_eq!(s_real["ranking"], "reranked", "s_real={s_real}");
    assert_eq!(s_real["reranker_degraded"], false, "s_real={s_real}");
    assert_eq!(
        result_ids(&s_real, "results"),
        vec!["atlas-core", "zeta-atlas-index"],
        "s_real={s_real}"
    );
}

#[test]
fn test_search_honours_reranker_top_n_and_fails_closed_under_extreme_contention() {
    let dir = tempfile::tempdir().unwrap();
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
    let scored_count = Arc::new(AtomicUsize::new(0));
    let cnt = Arc::clone(&scored_count);
    let reranker = CrossEncoderReranker::new_with_scorer(move |_q, _doc| {
        cnt.fetch_add(1, Ordering::Relaxed);
        -4.0
    })
    .with_top_n(2)
    .with_wait_timeout(Duration::from_millis(50));
    let lock = reranker.dummy_session_lock().expect("scorer session lock");

    let harness = make_eval_server(dir.path(), reranker);
    for i in 0..5 {
        seed_doc(
            &harness,
            &format!("knowledge/hub-{i}.md"),
            &format!(
                "---\nid: hub-{i}\ntitle: \"Hub Ledger {i}\"\ntype: index\nstatus: ready\nmodified: {today}\n---\n\nquokka ledger hub {i}"
            ),
            "quokka ledger",
        );
    }

    // 1. Search honours reranker.config().top_n_candidates (2, not hardcoded 40)
    let uncontended = harness
        .server
        .dispatch_tool_sync(
            "search",
            &json!({ "query": "quokka ledger", "format": "json" }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(uncontended["showing"], 0, "uncontended={uncontended}");
    assert_eq!(
        scored_count.load(Ordering::Relaxed),
        2,
        "search must pass reranker.config().top_n_candidates (2) to ranking"
    );

    // 2. Under extreme contention past wait_timeout, search fails closed (no fused leak)
    //    while exact-ID lookup still pins 1.000.
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _g = lock.lock();
        let _ = tx.send(());
        std::thread::sleep(Duration::from_millis(250));
    });
    rx.recv().unwrap();

    let contended_off = harness
        .server
        .dispatch_tool_sync(
            "search",
            &json!({ "query": "quokka ledger", "format": "json" }),
        )
        .unwrap()
        .structured_content
        .unwrap();
    let contended_exact = harness
        .server
        .dispatch_tool_sync("search", &json!({ "query": "hub-0", "format": "json" }))
        .unwrap()
        .structured_content
        .unwrap();
    holder.join().unwrap();

    assert_eq!(contended_off["showing"], 0, "contended_off={contended_off}");
    assert_eq!(contended_off["ranking"], "none", "contended_off={contended_off}");
    assert_eq!(
        contended_off["reranker_degraded"], true,
        "contended_off={contended_off}"
    );

    assert_eq!(
        result_ids(&contended_exact, "results"),
        vec!["hub-0"],
        "contended_exact={contended_exact}"
    );
    assert_eq!(
        contended_exact["reranker_degraded"], true,
        "contended_exact={contended_exact}"
    );
}

#[test]
fn test_reranked_recall_preserves_section_after_link_dense_paragraph() {
    let dir = tempfile::tempdir().unwrap();
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();

    // Simulate a token-capped cross-encoder that inspects only the first 80 alphanumeric
    // tokens (roughly modelling BERT WordPiece truncation after a link-dense prior paragraph
    // bleeds across a section boundary).
    let reranker = CrossEncoderReranker::new_with_scorer(|query, doc| {
        let q = query.to_ascii_lowercase();
        let truncated: String = doc
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .take(80)
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        if q.contains("tidal")
            && truncated.contains("estuary")
            && truncated.contains("salinity")
            && truncated.contains("monitoring")
        {
            3.5
        } else {
            -4.5
        }
    });

    let harness = make_eval_server(dir.path(), reranker);
    let link_dense_prior = "Background archival procedures connect [[guide_alpha_11223344|sampling ledger]], \
        [[guide_beta_55667788|calibration manual]], [[guide_gamma_99aabbcc|buoy maintenance notes]], \
        [[guide_delta_ddeeff00|sensor drift checklist]], [[guide_epsilon_12345678|station metadata spec]], \
        [[guide_zeta_87654321|field intake form]], and [[guide_eta_abcdef12|historical migration provenance]] \
        so field technicians can cross-check instrument history across seasonal campaigns, calibration checks, \
        sensor replacements, mooring deployments, coastal transect audits, and archived station logs.";
    let section_one = format!(
        "# Coastal Field Notebook\n\n## Archival Conventions\n\n\
         Standard field entries stay current in one note per station with consistent instrument labels, \
         station coordinates, seasonal deployment manifests, and periodic verification dates across \
         regional coastal monitoring sites.\n\n\
         {link_dense_prior}"
    );
    assert!(
        section_one.len() <= mem::chunker::CHUNK_TARGET_CHARS
            && section_one.len() > mem::chunker::CHUNK_TARGET_CHARS - 180,
        "section_one len={}",
        section_one.len()
    );
    let body = format!(
        "{section_one}\n\n\
         ## Tidal Salinity Monitoring\n\n\
         The estuary salinity monitoring schedule tracks tidal inflow across four automated stations \
         so researchers can separate seasonal freshwater runoff from coastal storm surge events.\n\n\
         - **Baseline logging**: hourly conductivity and temperature readings recorded at fixed depths.\n\
         - **Drift checks**: weekly reference probe verification against calibrated sea-water standards.\n\
         - **Alert thresholds**: sudden brackish excursions trigger follow-up sampling along the upper channel."
    );
    let content = format!(
        "---\nid: coastal-field-guide\ntitle: \"Coastal Field Notebook\"\ntype: knowledge\nstatus: ready\nmodified: {today}\n---\n\n{body}\n"
    );

    // Seed with real chunk_document chunks (not single-chunk insert_precomputed) so the
    // chunking boundary before `## Tidal Salinity Monitoring` is exercised end to end.
    let abs = harness.root.join("knowledge/coastal-field-guide.md");
    std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
    std::fs::write(&abs, &content).unwrap();
    let doc = mem::pkb::parse_file_relative(&abs, &harness.root).unwrap();
    let chunks = mem::chunker::chunk_document(&doc.title, doc.doc_type.as_deref(), &doc.body);
    assert!(chunks.len() >= 2, "expected multi-chunk split");
    let target_chunk = chunks
        .iter()
        .find(|c| c.body.contains("estuary salinity monitoring"))
        .expect("target section chunk must exist");
    assert!(
        target_chunk.body.starts_with("## Tidal Salinity Monitoring"),
        "target section chunk must not carry prior-section link-dense overlap: {:?}",
        target_chunk.body
    );
    let query = "tidal estuary salinity monitoring";
    let chunk_texts: Vec<String> = chunks.iter().map(|c| c.text.clone()).collect();
    let dummy_emb = Embedder::new_dummy();
    let query_emb = dummy_emb.encode_query(query).unwrap();
    let background_emb = dummy_emb
        .encode_query("unrelated archival background conventions")
        .unwrap();
    let chunk_embs: Vec<Vec<f32>> = chunks
        .iter()
        .map(|c| {
            if c.body.contains("estuary salinity monitoring") {
                query_emb.clone()
            } else {
                background_emb.clone()
            }
        })
        .collect();
    harness
        .store
        .write()
        .insert_precomputed(&doc, chunk_texts, chunk_embs);
    harness
        .graph
        .write()
        .replace_node(GraphNode::from_pkb_document(&doc));
    harness.server.rebuild_graph();

    let search = harness
        .server
        .dispatch_tool_sync("search", &json!({ "query": query, "format": "json" }))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(search["ranking"], "reranked", "search={search}");
    assert_eq!(
        result_ids(&search, "results"),
        vec!["coastal-field-guide"],
        "section following link-dense paragraph must be found in search: {search}"
    );

    let hydrate = harness
        .server
        .dispatch_tool_sync("hydrate", &json!({ "prompt": query }))
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(hydrate["abstained"], false, "hydrate={hydrate}");
    assert_eq!(hydrate["ranking"], "reranked", "hydrate={hydrate}");
    assert_eq!(
        result_ids(&hydrate, "items"),
        vec!["coastal-field-guide"],
        "section following link-dense paragraph must survive in hydrate: {hydrate}"
    );
}
