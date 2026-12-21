//! Tests that the `export_graph` MCP tool is registered with the schema the
//! `pkb__export_graph` MCP tool doc promises (params, read-only annotation)
//! and that dispatch handles both "dot" and "json" formats.

use mem::graph_store::GraphStore;
use mem::mcp_server::PkbSearchServer;
use parking_lot::RwLock;
use serde_json::Value;
use std::sync::Arc;

#[test]
fn test_export_graph_tool_is_registered_read_only_with_expected_params() {
    let tools = PkbSearchServer::get_all_tools();
    let tool = tools
        .iter()
        .find(|t| t.name.as_ref() == "export_graph")
        .expect("export_graph tool must be registered");

    assert!(
        tool.annotations
            .as_ref()
            .and_then(|a| a.read_only_hint)
            .unwrap_or(false),
        "export_graph must be marked read_only_hint: true"
    );

    let desc = tool.description.as_deref().unwrap_or("").to_lowercase();
    assert!(desc.contains("dot"), "description must mention DOT: {desc}");
    assert!(
        desc.contains("digraph"),
        "description must mention digraph syntax: {desc}"
    );

    let schema_str = serde_json::to_string(&tool.input_schema).unwrap();
    for param in [
        "format",
        "focus",
        "max_depth",
        "project",
        "include_done",
        "allow_full",
    ] {
        assert!(
            schema_str.contains(param),
            "export_graph schema must declare param '{param}', got: {schema_str}"
        );
    }

    // graph_json must be removed completely from get_all_tools
    let all_tools = PkbSearchServer::get_all_tools();
    assert!(
        !all_tools.iter().any(|t| t.name.as_ref() == "graph_json"),
        "graph_json must not be registered"
    );
}

#[test]
fn test_export_graph_dispatch_dot_and_json() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    let task1_file = root.join("task1.md");
    std::fs::write(
        &task1_file,
        "---\nid: task_1\ntitle: Active Task\ntype: task\nstatus: in_progress\nproject: myproj\n---\nBody",
    )
    .unwrap();
    let task2_file = root.join("task2.md");
    std::fs::write(
        &task2_file,
        "---\nid: task_2\ntitle: Done Task\ntype: task\nstatus: done\nproject: myproj\n---\nBody",
    )
    .unwrap();

    let doc1 = mem::pkb::parse_file_relative(&task1_file, root).unwrap();
    let doc2 = mem::pkb::parse_file_relative(&task2_file, root).unwrap();

    let graph = GraphStore::build(&[doc1, doc2], root);
    let store = mem::vectordb::VectorStore::new(3);
    let embedder = mem::embeddings::Embedder::new_dummy();
    let db_path = root.join("db.bin");

    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(store)),
        Arc::new(embedder),
        root.to_path_buf(),
        db_path,
        Arc::new(RwLock::new(graph)),
    );

    // 1. Default format (dot)
    let res_default = server
        .dispatch_tool_sync("export_graph", &serde_json::json!({}))
        .unwrap();
    let text_default: String = res_default
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(text_default.starts_with("digraph PKB {"));

    // 2. Format "dot" explicitly
    let res_dot = server
        .dispatch_tool_sync("export_graph", &serde_json::json!({"format": "dot"}))
        .unwrap();
    let text_dot: String = res_dot
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(text_dot.starts_with("digraph PKB {"));

    // 3. Format "json" with default include_done: false
    let res_json = server
        .dispatch_tool_sync("export_graph", &serde_json::json!({"format": "json"}))
        .unwrap();
    let text_json: String = res_json
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let parsed: Value = serde_json::from_str(&text_json).unwrap();
    // Default include_done: false excludes done tasks
    assert_eq!(parsed["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["nodes"][0]["id"], "task_1");

    // 4. Format "json" with include_done: true
    let res_json_all = server
        .dispatch_tool_sync(
            "export_graph",
            &serde_json::json!({"format": "json", "include_done": true}),
        )
        .unwrap();
    let text_json_all: String = res_json_all
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let parsed_all: Value = serde_json::from_str(&text_json_all).unwrap();
    assert_eq!(parsed_all["nodes"].as_array().unwrap().len(), 2);

    // 5. Invalid format returns error
    let res_err = server.dispatch_tool_sync("export_graph", &serde_json::json!({"format": "xml"}));
    assert!(res_err.is_err());
}

/// `export_graph` JSON carries the flow engine's ranking per node, so
/// consumers (the overwhelm dashboard's `/api/graph`) never re-derive it:
/// `display_rank` is the node's 1-based position under `display_cmp` (the
/// comparator `list_tasks` sorts by), and no retired ranking field is emitted.
#[test]
fn test_export_graph_json_emits_display_rank_and_no_retired_ranking_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let w = |name: &str, body: &str| std::fs::write(root.join(name), body).unwrap();

    w(
        "targ_x.md",
        "---\nid: targ_x\ntitle: Priced Target\ntype: target\nstatus: active\nworth: 1.0\n---\nT\n",
    );
    w(
        "t_valued.md",
        "---\nid: t_valued\ntitle: Valued\ntype: task\nstatus: ready\nlinks:\n  - to: targ_x\n    label: serves\n    quantum: 0.5\n---\nB\n",
    );
    w(
        "t_plain.md",
        "---\nid: t_plain\ntitle: Plain\ntype: task\nstatus: ready\n---\nB\n",
    );
    w(
        "t_other.md",
        "---\nid: t_other\ntitle: Other\ntype: task\nstatus: in_progress\n---\nB\n",
    );
    w(
        "t_done.md",
        "---\nid: t_done\ntitle: Done\ntype: task\nstatus: done\n---\nB\n",
    );
    w(
        "t_sw.md",
        "---\nid: t_sw\ntitle: SW Node\ntype: task\nstatus: ready\nstanding_weight: 0.8\n---\nB\n",
    );
    w(
        "t_uncert.md",
        "---\nid: t_uncert\ntitle: Uncert Node\ntype: task\nstatus: ready\nconfidence: 0.4\n---\nB\n",
    );
    w(
        "t_parented.md",
        "---\nid: t_parented\ntitle: Parented Node\ntype: task\nstatus: ready\nparent: targ_x\n---\nB\n",
    );

    let graph = GraphStore::build_from_directory(&root);
    let shared = Arc::new(RwLock::new(graph));
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(mem::vectordb::VectorStore::new(3))),
        Arc::new(mem::embeddings::Embedder::new_dummy()),
        root.clone(),
        root.join("db.bin"),
        shared.clone(),
    );
    let res = server
        .dispatch_tool_sync(
            "export_graph",
            &serde_json::json!({"format": "json", "include_done": true}),
        )
        .unwrap();
    let text: String = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert!(
        parsed.get("focus").is_none(),
        "retired `focus` list must not be emitted"
    );
    let nodes = parsed["nodes"].as_array().unwrap();
    let by_id = |id: &str| {
        nodes
            .iter()
            .find(|n| n["id"] == id)
            .unwrap_or_else(|| panic!("{id} missing"))
    };

    let retired = [
        "focus_score",
        "focus_tuple",
        "cost_of_delay",
        "severity_gate",
        "queue_rank",
        "effective_intent",
        "downstream_weight",
        "stakeholder_exposure",
        "criticality",
        "urgency",
        "chain_slack",
        "unlock_breadth",
        "value_lineage",
        "voi_value",
        "affordable_loss_filtered",
        "standing_weight",
    ];
    for n in nodes {
        for key in retired {
            assert!(n.get(key).is_none(), "retired field `{key}` emitted: {n}");
        }
    }

    // Nodes with standing_weight have it mapped to worth, but standing_weight is not emitted
    assert_eq!(by_id("t_sw")["worth"].as_f64(), Some(0.8));
    assert!(by_id("t_sw").get("standing_weight").is_none());

    // Retained display fields for the dashboard: uncertainty and target_ancestors
    let uncert_node = by_id("t_uncert");
    let uncert_val = uncert_node["uncertainty"].as_f64().unwrap();
    assert!(
        (uncert_val - 0.6).abs() < 1e-4,
        "uncertainty must be emitted for dashboard: {uncert_node}"
    );

    let parented_node = by_id("t_parented");
    assert_eq!(
        parented_node["target_ancestors"],
        serde_json::json!(["targ_x"]),
        "target_ancestors must be emitted for dashboard: {parented_node}"
    );

    // display_rank is exactly the engine's display order, 1..N contiguous.
    let g = shared.read();
    let mut ranked: Vec<&mem::graph::GraphNode> = nodes
        .iter()
        .filter_map(|n| g.get_node(n["id"].as_str().unwrap()))
        .collect();
    GraphStore::sort_by_display(
        &mut ranked,
        chrono::Utc::now().date_naive(),
        mem::display_rank::DISPLAY_CLIFF_BUFFER_DAYS,
    );
    assert!(ranked.len() >= 4, "fixture should rank several nodes");
    for (i, n) in ranked.iter().enumerate() {
        assert_eq!(
            by_id(&n.id)["display_rank"].as_u64(),
            Some(i as u64 + 1),
            "{} rank must match engine display order",
            n.id
        );
    }
}

#[test]
fn test_export_graph_bounded_subgraph_weights_serves_polarity_salience_and_file_guard() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let w = |name: &str, body: &str| std::fs::write(root.join(name), body).unwrap();

    w(
        "goal_main.md",
        "---\nid: goal_main\ntitle: Main Goal\ntype: target\nstatus: active\nproject: proj-a\nworth: 10.0\n---\nGoal\n",
    );
    w(
        "t_helps.md",
        "---\nid: t_helps\ntitle: Helpful Task\ntype: task\nstatus: ready\nproject: proj-a\nlinks:\n  - to: goal_main\n    label: serves\n    effect: helps\n    quantum: 0.6\n    probability: 0.75\n---\nHelps\n",
    );
    w(
        "t_harms.md",
        "---\nid: t_harms\ntitle: Harmful Task\ntype: task\nstatus: ready\nproject: proj-a\nlinks:\n  - to: goal_main\n    label: serves\n    effect: harms\n    quantum: 0.4\n    probability: 0.5\n---\nHarms\n",
    );

    let graph = GraphStore::build_from_directory(&root);
    let shared = Arc::new(RwLock::new(graph));
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(mem::vectordb::VectorStore::new(3))),
        Arc::new(mem::embeddings::Embedder::new_dummy()),
        root.clone(),
        root.join("db.bin"),
        shared.clone(),
    );
    // Record salience on t_helps via public get_document MCP retrieval
    server
        .dispatch_tool_sync("get_document", &serde_json::json!({"id": "t_helps"}))
        .unwrap();

    // Bounded subgraph via focus + max_depth: 2 preserves serves edges, effect polarity, quantum, probability, weight, and salience
    let sub_res = server
        .dispatch_tool_sync(
            "export_graph",
            &serde_json::json!({"format": "json", "focus": "t_helps", "max_depth": 2}),
        )
        .unwrap();
    let sub_text: String = sub_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let parsed: Value = serde_json::from_str(&sub_text).unwrap();
    let nodes = parsed["nodes"].as_array().unwrap();
    let helps_node = nodes
        .iter()
        .find(|n| n["id"] == "t_helps")
        .expect("t_helps in subgraph");
    assert!(
        helps_node["salience"].as_f64().unwrap_or(0.0) > 0.0,
        "export_graph node must carry salience: {helps_node}"
    );

    let edges = parsed["edges"].as_array().unwrap();
    let serves_helps = edges
        .iter()
        .find(|e| e["source"] == "t_helps" && e["target"] == "goal_main" && e["label"] == "serves")
        .expect("serves helps edge must be exported in bounded subgraph");
    assert_eq!(serves_helps["effect"].as_str(), Some("helps"));
    assert_eq!(serves_helps["quantum"].as_f64(), Some(0.6));
    assert_eq!(serves_helps["probability"].as_f64(), Some(0.75));
    assert!((serves_helps["weight"].as_f64().unwrap() - 0.45).abs() < 1e-6);

    let serves_harms = edges
        .iter()
        .find(|e| e["source"] == "t_harms" && e["target"] == "goal_main" && e["label"] == "serves")
        .expect("serves harms edge within 2 hops must be exported");
    assert_eq!(serves_harms["effect"].as_str(), Some("harms"));
    assert_eq!(serves_harms["quantum"].as_f64(), Some(0.4));
    assert_eq!(serves_harms["probability"].as_f64(), Some(0.5));
    assert!((serves_harms["weight"].as_f64().unwrap() - 0.2).abs() < 1e-6);

    // Bounded DOT export emits pkb_weight=... rather than Graphviz layout weight=... (GV-D3)
    let dot_res = server
        .dispatch_tool_sync(
            "export_graph",
            &serde_json::json!({"format": "dot", "focus": "t_helps", "max_depth": 2}),
        )
        .unwrap();
    let dot_text: String = dot_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let serves_dot_line = dot_text
        .lines()
        .find(|line| {
            line.contains("\"t_helps\" -> \"goal_main\"") && line.contains("label=\"serves\"")
        })
        .expect("DOT export must contain t_helps -> goal_main serves edge");
    let pkb_weight_val: f64 = serves_dot_line
        .split("pkb_weight=")
        .nth(1)
        .and_then(|s| s.split([',', ']']).next())
        .and_then(|s| s.trim().parse().ok())
        .expect("DOT serves edge must emit numeric pkb_weight=...");
    assert!(
        (pkb_weight_val - 0.45).abs() < 1e-6,
        "DOT serves edge pkb_weight must equal 0.45 (got {pkb_weight_val}): {serves_dot_line}"
    );
    assert!(
        !serves_dot_line.contains(", weight=") && !serves_dot_line.contains("[weight="),
        "DOT serves edge must not collide with Graphviz layout attribute 'weight': {serves_dot_line}"
    );

    // Large unbounded full-graph dump requires format="file" (or focus/project)
    let large_tmp = tempfile::tempdir().unwrap();
    let lroot = large_tmp.path().to_path_buf();
    for i in 0..110 {
        std::fs::write(
            lroot.join(format!("task_{i:03}.md")),
            format!("---\nid: task_{i:03}\ntitle: Large Task {i}\ntype: task\nstatus: ready\n---\nBody {i}\n"),
        )
        .unwrap();
    }
    let lgraph = GraphStore::build_from_directory(&lroot);
    let lserver = PkbSearchServer::new(
        Arc::new(RwLock::new(mem::vectordb::VectorStore::new(3))),
        Arc::new(mem::embeddings::Embedder::new_dummy()),
        lroot.clone(),
        lroot.join("db.bin"),
        Arc::new(RwLock::new(lgraph)),
    );
    let unbounded_err = lserver
        .dispatch_tool_sync("export_graph", &serde_json::json!({"format": "json"}))
        .expect_err(
            "large unbounded full-graph JSON dump must require format='file' or focus/project",
        );
    assert!(
        unbounded_err.message.contains("file"),
        "error should direct caller to format='file': {}",
        unbounded_err.message
    );

    let file_res = lserver
        .dispatch_tool_sync("export_graph", &serde_json::json!({"format": "file"}))
        .expect("format='file' must succeed for large graph");
    let ptr = file_res.structured_content.unwrap();
    assert_eq!(ptr["format"].as_str(), Some("file"));
    let exported_path = std::path::PathBuf::from(ptr["path"].as_str().unwrap());
    assert!(
        exported_path.is_file(),
        "exported pointer path must exist on disk"
    );
    let file_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&exported_path).unwrap()).unwrap();
    assert_eq!(file_json["nodes"].as_array().unwrap().len(), 110);

    // allow_full: false still enforces the 100-node inline cap
    let allow_full_false_err = lserver
        .dispatch_tool_sync(
            "export_graph",
            &serde_json::json!({"format": "json", "allow_full": false}),
        )
        .expect_err("allow_full: false must still enforce inline cap");
    assert_eq!(
        allow_full_false_err.code,
        rmcp::model::ErrorCode::INVALID_PARAMS
    );

    // allow_full: true returns compact full-graph inline JSON above 100 nodes
    let full_res = lserver
        .dispatch_tool_sync(
            "export_graph",
            &serde_json::json!({"format": "json", "allow_full": true}),
        )
        .expect("allow_full: true must allow full-graph inline JSON");
    let full_text: String = full_res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    assert!(
        !full_text.contains('\n'),
        "allow_full: true must emit compact JSON without newlines"
    );
    let full_json: Value = serde_json::from_str(&full_text).unwrap();
    assert_eq!(full_json["nodes"].as_array().unwrap().len(), 110);
}

#[test]
fn test_export_graph_retains_bridge_notes_and_excludes_virtual_ghosts() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();

    std::fs::write(
        root.join("task_a.md"),
        "---\nid: task_a\ntitle: Task A\ntype: task\nstatus: ready\ndepends_on:\n  - ghost-dep\n---\nBody\n",
    )
    .unwrap();
    // On-disk markdown note without explicit frontmatter `id`
    std::fs::write(
        root.join("notes/bridge-note.md"),
        "---\ntitle: Bridge Note\ntype: knowledge\n---\nConnects [[task_a]] and [[unresolved-ghost]].\n",
    )
    .unwrap();

    let graph = GraphStore::build_from_directory(root);
    let expected_count = graph.count_filtered_export_nodes(None, 2, None, false);
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(mem::vectordb::VectorStore::new(3))),
        Arc::new(mem::embeddings::Embedder::new_dummy()),
        root.to_path_buf(),
        root.join("db.bin"),
        Arc::new(RwLock::new(graph)),
    );

    let res = server
        .dispatch_tool_sync("export_graph", &serde_json::json!({"format": "json"}))
        .unwrap();
    let text: String = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let parsed: Value = serde_json::from_str(&text).unwrap();
    let nodes = parsed["nodes"].as_array().unwrap();
    let node_ids: std::collections::HashSet<&str> =
        nodes.iter().filter_map(|n| n["id"].as_str()).collect();

    assert_eq!(
        nodes.len(),
        expected_count,
        "count_filtered_export_nodes and JSON export must match in lockstep"
    );
    assert!(
        node_ids.contains("task_a"),
        "must include task_a: {node_ids:?}"
    );
    assert!(
        node_ids.contains("bridge-note"),
        "must include non-id on-disk bridge note: {node_ids:?}"
    );
    assert!(
        !node_ids.contains("unresolved-ghost"),
        "must exclude unresolved virtual ghost: {node_ids:?}"
    );
    assert!(
        !node_ids.contains("ghost-dep"),
        "must exclude dangling depends_on ghost: {node_ids:?}"
    );

    let edges = parsed["edges"].as_array().unwrap();
    assert!(
        edges
            .iter()
            .any(|e| e["source"] == "bridge-note" && e["target"] == "task_a"),
        "must retain edge from on-disk bridge note to task_a: {edges:?}"
    );
    assert!(
        edges.iter().all(|e| {
            e["source"] != "unresolved-ghost"
                && e["target"] != "unresolved-ghost"
                && e["source"] != "ghost-dep"
                && e["target"] != "ghost-dep"
        }),
        "must exclude edges touching virtual ghosts: {edges:?}"
    );
}

#[test]
fn test_export_graph_serializes_set_by_provenance() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    std::fs::write(
        root.join("target_a.md"),
        "---\nid: target_a\ntitle: Target A\ntype: target\nstatus: active\nworth: 1.0\n---\nT\n",
    )
    .unwrap();
    std::fs::write(
        root.join("t_proposed.md"),
        "---\nid: t_proposed\ntitle: Proposed Task\ntype: task\nstatus: ready\nlinks:\n  - to: target_a\n    label: serves\n    set_by: agent-proposed\n    quantum: 0.5\n    probability: 0.8\n---\nB\n",
    )
    .unwrap();
    std::fs::write(
        root.join("t_owner.md"),
        "---\nid: t_owner\ntitle: Owner Task\ntype: task\nstatus: ready\nlinks:\n  - to: target_a\n    label: serves\n    set_by: nic\n    quantum: 0.7\n    probability: 1.0\n---\nB\n",
    )
    .unwrap();
    std::fs::write(
        root.join("t_default.md"),
        "---\nid: t_default\ntitle: Default Task\ntype: task\nstatus: ready\nlinks:\n  - to: target_a\n    label: serves\n    quantum: 0.3\n    probability: 0.5\n---\nLink [[t_owner]]\n",
    )
    .unwrap();

    let graph = GraphStore::build_from_directory(root);
    let server = PkbSearchServer::new(
        Arc::new(RwLock::new(mem::vectordb::VectorStore::new(3))),
        Arc::new(mem::embeddings::Embedder::new_dummy()),
        root.to_path_buf(),
        root.join("db.bin"),
        Arc::new(RwLock::new(graph)),
    );
    let res = server
        .dispatch_tool_sync("export_graph", &serde_json::json!({"format": "json"}))
        .unwrap();
    let text: String = res
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
        .collect();
    let parsed: Value = serde_json::from_str(&text).unwrap();
    let edges = parsed["edges"].as_array().unwrap();

    let find_edge = |src: &str, dst: &str, etype: &str| {
        edges
            .iter()
            .find(|e| e["source"] == src && e["target"] == dst && e["type"] == etype)
            .unwrap_or_else(|| panic!("missing edge {src} -> {dst} ({etype}): {edges:?}"))
    };

    assert!(
        find_edge("t_proposed", "target_a", "contributes_to")
            .get("set_by")
            .is_none(),
        "export_graph must omit set_by"
    );
    assert!(
        find_edge("t_owner", "target_a", "contributes_to")
            .get("set_by")
            .is_none(),
        "export_graph must omit set_by"
    );
    assert!(
        find_edge("t_default", "target_a", "contributes_to")
            .get("set_by")
            .is_none(),
        "export_graph must omit set_by"
    );
    assert!(
        find_edge("t_default", "t_owner", "link")
            .get("set_by")
            .is_none(),
        "non-flow structural link edge must omit set_by"
    );
}

#[test]
fn test_export_graph_similar_to_weight_survives_tier1_rebuild() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    let f_a = root.join("note_a.md");
    let f_b = root.join("note_b.md");
    std::fs::write(
        &f_a,
        "---\ntitle: Note A\ntype: knowledge\n---\nAlpha topic content.\n",
    )
    .unwrap();
    std::fs::write(
        &f_b,
        "---\ntitle: Note B\ntype: knowledge\n---\nRelated alpha topic content.\n",
    )
    .unwrap();

    let doc_a = mem::pkb::parse_file_relative(&f_a, root).unwrap();
    let doc_b = mem::pkb::parse_file_relative(&f_b, root).unwrap();

    // Cosine similarity between [1.0, 0.0, 0.0] and [0.95, sqrt(1 - 0.95^2), 0.0] == 0.95
    let mut embeddings = std::collections::HashMap::new();
    embeddings.insert("note_a.md".to_string(), vec![1.0_f32, 0.0, 0.0]);
    embeddings.insert("note_b.md".to_string(), vec![0.95_f32, 0.3122499, 0.0]);

    let graph = GraphStore::build_with_embeddings(&[doc_a, doc_b], root, &embeddings);
    let (json_before, _, _) = graph
        .output_json_filtered_with_salience(None, 2, None, true, None)
        .unwrap();
    let parsed_before: Value = serde_json::from_str(&json_before).unwrap();
    let sim_before = parsed_before["edges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "similar_to")
        .expect("build_with_embeddings must emit similar_to edge");
    let weight_before = sim_before["weight"]
        .as_f64()
        .expect("similar_to edge must include numeric weight");
    assert!(
        (weight_before - 0.95).abs() < 1e-4,
        "expected similarity weight ~0.95, got {weight_before}"
    );
    assert!(sim_before.get("set_by").is_none());

    // Simulate a Tier-1 incremental rebuild preserving similarity edges and weights
    let mut nodes = graph.nodes_cloned();
    if let Some(n) = nodes.get_mut("note_a") {
        n.label = "Note A Updated".to_string();
    }
    let prior_edges = graph.similarity_edges_cloned();
    let prior_weights = graph.similarity_weights_cloned();
    let rebuilt =
        GraphStore::rebuild_from_nodes_skip_similarity(nodes, root, prior_edges, prior_weights);

    let (json_after, _, _) = rebuilt
        .output_json_filtered_with_salience(None, 2, None, true, None)
        .unwrap();
    let parsed_after: Value = serde_json::from_str(&json_after).unwrap();
    let sim_after = parsed_after["edges"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "similar_to")
        .expect("Tier-1 rebuild must retain similar_to edge");
    let weight_after = sim_after["weight"]
        .as_f64()
        .expect("Tier-1 rebuild must preserve numeric similar_to weight");
    assert!(
        (weight_after - weight_before).abs() < 1e-9,
        "weight drifted across Tier-1 rebuild: before={weight_before}, after={weight_after}"
    );
}
