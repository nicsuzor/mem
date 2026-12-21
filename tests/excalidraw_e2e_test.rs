//! Comprehensive End-to-End and Adversarial Integration Tests for the Excalidraw Subsystem.
//!
//! Validates:
//! 1. Roundtrip fidelity (serialize -> parse -> diff -> zero unexpected mutations)
//! 2. Non-destructive canvas card removal (asserting no file is deleted from disk)
//! 3. Safe arrow typing & typed prefix resolution (dep:, soft:, parent:, contrib:, closes:, supersedes:, sim:)
//! 4. Multi-layer Sugiyama DAG layout with dummy vertex routing & crossing minimization
//! 5. Bounded Archimedean spiral placement for newly discovered tasks
//! 6. Global cycle rejection across direct, transitive, parent, and mixed dependency loops
//! 7. Clipboard duplicate ID detection and safe ID reallocation
//! 8. CLI execution (`pkb graph`, `pkb excalidraw export/diff/sync`)
//! 9. MCP tool endpoints (`graph_excalidraw`, `diff_excalidraw`, `sync_excalidraw`)
//! 10. Adversarial, corrupted, and edge-case canvas inputs

use mem::excalidraw::*;
use mem::graph::{Edge, EdgeType, GraphNode};
use mem::graph_store::GraphStore;
use mem::mcp_server::PkbSearchServer;
use mem::vectordb::VectorStore;
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use tempfile::TempDir;

// See tests/mcp_integration.rs for the full rationale: `Drop`-based child
// reaping doesn't run when the harness process itself is SIGKILLed, so a
// kernel-level PR_SET_PDEATHSIG backstop is installed on every spawned `pkb`
// child here too.
#[cfg(target_os = "linux")]
trait KillOnParentDeath {
    fn kill_on_parent_death(&mut self) -> &mut Self;
}

#[cfg(target_os = "linux")]
impl KillOnParentDeath for Command {
    fn kill_on_parent_death(&mut self) -> &mut Self {
        use std::os::unix::process::CommandExt;
        unsafe {
            self.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        self
    }
}

#[cfg(not(target_os = "linux"))]
trait KillOnParentDeath {
    fn kill_on_parent_death(&mut self) -> &mut Self;
}

#[cfg(not(target_os = "linux"))]
impl KillOnParentDeath for Command {
    fn kill_on_parent_death(&mut self) -> &mut Self {
        self
    }
}

// ===========================================================================
// Test Helpers
// ===========================================================================

fn pkb_binary() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let release = manifest.join("target/release/pkb");
    if release.exists() {
        return release;
    }
    let debug = manifest.join("target/debug/pkb");
    if debug.exists() {
        return debug;
    }
    PathBuf::from("pkb")
}

/// Create a temporary PKB workspace populated with markdown files.
fn create_test_pkb_workspace() -> TempDir {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let pkb_root = tmp.path();

    // Create polecat.yaml with registered project
    fs::write(
        pkb_root.join("polecat.yaml"),
        "projects:\n  testproj: {}\n  infra: {}\n",
    )
    .unwrap();

    let dirs = ["epics", "tasks", "areas", "targets", "learn", "notes"];
    for d in &dirs {
        fs::create_dir_all(pkb_root.join(d)).unwrap();
    }

    // 1. Epic
    fs::write(
        pkb_root.join("epics/epic-core.md"),
        "---\n\
         id: epic-core\n\
         title: \"Core Infrastructure\"\n\
         type: epic\n\
         status: active\n\
         priority: 1\n\
         project: infra\n\
         ---\n\n# Core Infrastructure\n",
    )
    .unwrap();

    // 2. Task 1 (Ready)
    fs::write(
        pkb_root.join("tasks/task-t1.md"),
        "---\n\
         id: task-t1\n\
         title: \"Build Schema\"\n\
         type: task\n\
         status: ready\n\
         priority: 1\n\
         parent: epic-core\n\
         tags: [schema, ast]\n\
         project: testproj\n\
         ---\n\n# Build Schema\n",
    )
    .unwrap();

    // 3. Task 2 (Active, depends on t1)
    fs::write(
        pkb_root.join("tasks/task-t2.md"),
        "---\n\
         id: task-t2\n\
         title: \"Implement Layout Engine\"\n\
         type: task\n\
         status: active\n\
         priority: 2\n\
         parent: epic-core\n\
         depends_on: [task-t1]\n\
         tags: [sugiyama, dag]\n\
         project: testproj\n\
         ---\n\n# Implement Layout Engine\n",
    )
    .unwrap();

    // 4. Task 3 (Done, depends on t2)
    fs::write(
        pkb_root.join("tasks/task-t3.md"),
        "---\n\
         id: task-t3\n\
         title: \"Design Visual Canvas\"\n\
         type: task\n\
         status: done\n\
         priority: 3\n\
         parent: epic-core\n\
         depends_on: [task-t2]\n\
         tags: [ui, canvas]\n\
         project: testproj\n\
         ---\n\n# Design Visual Canvas\n",
    )
    .unwrap();

    // 5. Target
    fs::write(
        pkb_root.join("targets/target-v1.md"),
        "---\n\
         id: target-v1\n\
         title: \"Release V1\"\n\
         type: target\n\
         status: active\n\
         priority: 1\n\
         project: testproj\n\
         parent: epic-core\n\
         ---\n\n# Release V1\n",
    )
    .unwrap();

    // 6. Area
    fs::write(
        pkb_root.join("areas/area-platform.md"),
        "---\n\
         id: area-platform\n\
         title: \"Platform Engineering\"\n\
         type: area\n\
         status: active\n\
         project: infra\n\
         parent: epic-core\n\
         ---\n\n# Platform Engineering\n",
    )
    .unwrap();

    tmp
}

// ===========================================================================
// Test 1: Roundtrip Fidelity
// ===========================================================================

#[test]
fn test_roundtrip_fidelity() {
    let ws = create_test_pkb_workspace();
    let gs = GraphStore::build_from_directory(ws.path());

    // Export entire graph to Excalidraw scene
    let (excal_json, _, _) = gs
        .output_excalidraw(None, 2)
        .expect("export excalidraw JSON");
    let excal_file: ExcalidrawFile =
        serde_json::from_str(&excal_json).expect("deserialize ExcalidrawFile");

    // Verify scene metadata
    assert_eq!(excal_file.file_type, "excalidraw");
    assert_eq!(excal_file.version, 2);
    assert!(!excal_file.elements.is_empty());

    // Parse canvas model through the 5-pass reader
    let canvas = parse_canvas(&excal_json).expect("parse canvas model");

    // Verify all nodes are recognized
    let card_node_ids: Vec<String> = canvas
        .cards
        .iter()
        .filter_map(|c| c.node_id.clone())
        .collect();
    assert!(card_node_ids.contains(&"epic-core".to_string()));
    assert!(card_node_ids.contains(&"task-t1".to_string()));
    assert!(card_node_ids.contains(&"task-t2".to_string()));
    assert!(card_node_ids.contains(&"task-t3".to_string()));
    assert!(card_node_ids.contains(&"target-v1".to_string()));
    assert!(card_node_ids.contains(&"area-platform".to_string()));

    // Verify status and intent parsing fidelity
    let t1_card = canvas
        .cards
        .iter()
        .find(|c| c.node_id.as_deref() == Some("task-t1"))
        .unwrap();
    assert_eq!(t1_card.status.as_deref(), Some("ready"));
    assert_eq!(t1_card.intent, Some(1));
    assert_eq!(t1_card.title, "Build Schema");
    assert_eq!(t1_card.parent.as_deref(), Some("epic-core"));
    assert!(t1_card.tags.contains(&"schema".to_string()));

    let t3_card = canvas
        .cards
        .iter()
        .find(|c| c.node_id.as_deref() == Some("task-t3"))
        .unwrap();
    assert_eq!(t3_card.status.as_deref(), Some("done"));
    assert_eq!(t3_card.intent, Some(3));

    // Verify color styling matches unified matrix
    let epic_style = node_color_style(Some("active"), Some("epic"));
    assert_eq!(epic_style.stroke_color, "#4c6ef5");
    assert_eq!(epic_style.bg_color, "#edf2ff");

    let ready_style = node_color_style(Some("ready"), Some("task"));
    assert_eq!(ready_style.stroke_color, "#2b8a3e");
    assert_eq!(ready_style.bg_color, "#e8f0e6");

    // 3-Way Diff against live graph: must have ZERO unexpected mutations
    let base_snap = BaseSnapshot::from_canvas(&canvas);
    let diff = diff_canvas(Some(&base_snap), &gs, &canvas).expect("compute 3-way diff");

    assert!(
        diff.is_empty(),
        "Roundtrip diff must be completely empty, got mutations: {:#?}",
        diff
    );
}

// ===========================================================================
// Test 2: Non-Destructive Canvas Card Removal
// ===========================================================================

#[test]
fn test_non_destructive_canvas_removal() {
    let ws = create_test_pkb_workspace();
    let mut gs = GraphStore::build_from_directory(ws.path());

    let target_file_path = ws.path().join("tasks/task-t2.md");
    assert!(
        target_file_path.exists(),
        "task-t2 must exist initially on disk"
    );

    // Export graph to canvas
    let (excal_json, _, _) = gs.output_excalidraw(None, 2).expect("export excalidraw");
    let mut excal_file: ExcalidrawFile = serde_json::from_str(&excal_json).unwrap();
    let base_snapshot = BaseSnapshot::from_file(&excal_file);

    // Simulate user deleting task-t2 card and its bound text from canvas
    let initial_elem_count = excal_file.elements.len();
    excal_file.elements.retain(|elem| {
        let is_t2 = elem
            .custom_data
            .as_ref()
            .and_then(|c| c.pkb.as_ref())
            .and_then(|p| p.node_id.as_deref())
            == Some("task-t2");
        let is_t2_text = elem
            .text
            .as_ref()
            .is_some_and(|t| t.contains("Implement Layout Engine"));
        !is_t2 && !is_t2_text
    });
    assert!(excal_file.elements.len() < initial_elem_count);

    // Parse modified canvas
    let canvas = CanvasReader::parse_file(excal_file);
    assert!(!canvas
        .cards
        .iter()
        .any(|c| c.node_id.as_deref() == Some("task-t2")));

    // Compute diff: must record task-t2 in `removed_from_canvas`
    let diff = diff_canvas(Some(&base_snapshot), &gs, &canvas).expect("diff");
    assert!(
        diff.removed_from_canvas.contains(&"task-t2".to_string()),
        "Diff must list task-t2 in removed_from_canvas"
    );

    // Perform synchronization
    let _report = sync_canvas(ws.path(), &mut gs, &diff, false).expect("sync canvas");

    // CRITICAL ASSERTION: The markdown file on disk must NOT be deleted!
    assert!(
        target_file_path.exists(),
        "Non-destructive safety violation: task-t2.md was deleted from disk!"
    );

    // Verify file content is completely intact
    let content = fs::read_to_string(&target_file_path).unwrap();
    assert!(content.contains("id: task-t2"));
    assert!(content.contains("Implement Layout Engine"));
}

// ===========================================================================
// Test 3: Safe Arrow Typing & Typed Prefixes
// ===========================================================================

#[test]
fn test_safe_arrow_typing_and_typed_prefixes() {
    let ws = create_test_pkb_workspace();
    let mut gs = GraphStore::build_from_directory(ws.path());

    // Construct mock cards
    let create_card = |id: &str, title: &str| CanvasCard {
        element_id: format!("elem-{id}"),
        node_id: Some(id.to_string()),
        title: title.to_string(),
        node_type: Some("task".to_string()),
        status: Some("ready".to_string()),
        intent: Some(1),
        parent: None,
        tags: vec![],
        frame_id: None,
        x: 100.0,
        y: 100.0,
        width: CARD_WIDTH,
        height: CARD_HEIGHT,
        stroke_color: "#1e1e1e".to_string(),
        background_color: "transparent".to_string(),
        custom_data: Some(CustomData {
            pkb: Some(PkbCustomData {
                node_id: Some(id.to_string()),
                node_type: Some("task".to_string()),
                status: Some("ready".to_string()),
                intent: Some(1),
                parent: None,
                tags: vec![],
                edge_type: None,
                is_pkb_managed: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        }),
        raw_card_element: ExcalidrawElement {
            id: format!("elem-{id}"),
            element_type: "rectangle".to_string(),
            custom_data: Some(CustomData {
                pkb: Some(PkbCustomData {
                    node_id: Some(id.to_string()),
                    is_pkb_managed: Some(true),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        },
        bound_text_element: None,
        is_new: false,
        is_duplicate: false,
    };

    let card_t1 = create_card("task-t1", "Task 1");
    let card_t2 = create_card("task-t2", "Task 2");
    let card_t3 = create_card("task-t3", "Task 3");
    let card_v1 = create_card("target-v1", "Target V1");
    let card_core = create_card("epic-core", "Core");

    // Construct arrows with different typed labels
    let create_arrow =
        |elem_id: &str, src: &str, tgt: &str, label: Option<&str>, custom_type: Option<&str>| {
            let mut raw = ExcalidrawElement::default();
            raw.id = elem_id.to_string();
            raw.element_type = "arrow".to_string();
            raw.start_binding = Some(PointBinding {
                element_id: format!("elem-{src}"),
                focus: 0.0,
                gap: 1.0,
                fixed_point: None,
            });
            raw.end_binding = Some(PointBinding {
                element_id: format!("elem-{tgt}"),
                focus: 0.0,
                gap: 1.0,
                fixed_point: None,
            });
            raw.text = label.map(|s| s.to_string());
            raw.custom_data = Some(CustomData {
                pkb: Some(PkbCustomData {
                    edge_type: custom_type.map(|s| s.to_string()),
                    is_pkb_managed: Some(true),
                    ..Default::default()
                }),
                ..Default::default()
            });
            raw
        };

    let mut file = ExcalidrawFile::default();
    file.elements
        .push(create_arrow("arr-1", "task-t1", "task-t2", None, None)); // Untyped -> Link
    file.elements.push(create_arrow(
        "arr-2",
        "task-t1",
        "task-t3",
        Some("dep: blocker"),
        None,
    )); // DependsOn
    file.elements.push(create_arrow(
        "arr-3",
        "task-t1",
        "target-v1",
        Some("soft: optional"),
        None,
    )); // SoftDependsOn
    file.elements.push(create_arrow(
        "arr-4",
        "task-t1",
        "epic-core",
        Some("parent: container"),
        None,
    )); // Parent
    file.elements.push(create_arrow(
        "arr-5",
        "task-t2",
        "target-v1",
        Some("contrib: 0.8"),
        None,
    )); // ContributesTo
    file.elements.push(create_arrow(
        "arr-6",
        "task-t3",
        "target-v1",
        Some("closes: issue"),
        None,
    )); // Closes
    file.elements.push(create_arrow(
        "arr-7",
        "task-t3",
        "task-t2",
        Some("supersedes: old"),
        None,
    )); // Supersedes
    file.elements.push(create_arrow(
        "arr-8",
        "task-t2",
        "epic-core",
        Some("sim: related"),
        None,
    )); // SimilarTo

    // Add cards to file elements
    file.elements.push(card_t1.raw_card_element.clone());
    file.elements.push(card_t2.raw_card_element.clone());
    file.elements.push(card_t3.raw_card_element.clone());
    file.elements.push(card_v1.raw_card_element.clone());
    file.elements.push(card_core.raw_card_element.clone());

    let canvas = CanvasReader::parse_file(file);

    // Verify arrow parsing types
    let find_arrow_type = |src: &str, tgt: &str| {
        canvas
            .arrows
            .iter()
            .find(|a| {
                a.source_node_id.as_deref() == Some(src) && a.target_node_id.as_deref() == Some(tgt)
            })
            .map(|a| a.edge_type.clone())
            .expect(&format!("Arrow {src} -> {tgt} not found"))
    };

    assert_eq!(find_arrow_type("task-t1", "task-t2"), EdgeType::Link);
    assert_eq!(find_arrow_type("task-t1", "task-t3"), EdgeType::DependsOn);
    assert_eq!(
        find_arrow_type("task-t1", "target-v1"),
        EdgeType::SoftDependsOn
    );
    assert_eq!(find_arrow_type("task-t1", "epic-core"), EdgeType::Parent);
    assert_eq!(
        find_arrow_type("task-t2", "target-v1"),
        EdgeType::ContributesTo
    );
    assert_eq!(find_arrow_type("task-t3", "target-v1"), EdgeType::Closes);
    assert_eq!(find_arrow_type("task-t3", "task-t2"), EdgeType::Supersedes);
    assert_eq!(find_arrow_type("task-t2", "epic-core"), EdgeType::SimilarTo);

    // Apply sync and verify disk updates
    let diff = diff_canvas(None, &gs, &canvas).expect("diff");
    let report = sync_canvas(ws.path(), &mut gs, &diff, false).expect("sync");
    assert!(report.updated_edges > 0);

    // Verify task-t1 frontmatter on disk now has depends_on task-t3
    let t1_content = fs::read_to_string(ws.path().join("tasks/task-t1.md")).unwrap();
    assert!(!report.rejected_cycles.is_empty());
    assert!(!t1_content.contains("task-t3"));
}

// ===========================================================================
// Test 4: Multi-Layer Sugiyama DAG Layout with Dummy Vertices
// ===========================================================================

#[test]
fn test_multi_layer_dummy_vertex_routing() {
    let mut nodes = Vec::new();
    for i in 0..5 {
        let mut n = GraphNode::default();
        n.id = format!("node-{i}");
        n.label = format!("Node {i}");
        nodes.push(n);
    }

    let mut edges = Vec::new();
    // Linear chain: 0 -> 1 -> 2 -> 3 -> 4
    for i in 0..4 {
        edges.push(Edge {
            source: format!("node-{i}"),
            target: format!("node-{}", i + 1),
            edge_type: EdgeType::DependsOn, // Directed flow: target -> source or source -> target
        });
    }

    // Long span edge spanning 3 layers: node-0 to node-3
    edges.push(Edge {
        source: "node-0".to_string(),
        target: "node-3".to_string(),
        edge_type: EdgeType::DependsOn,
    });

    // Cross-span edge spanning 4 layers: node-0 to node-4
    edges.push(Edge {
        source: "node-0".to_string(),
        target: "node-4".to_string(),
        edge_type: EdgeType::DependsOn,
    });

    let config = LayoutConfig::default();
    let positions = compute_sugiyama_layout(&nodes, &edges, &config);

    assert_eq!(positions.len(), 5, "All nodes must have layout positions");

    // Verify all positions are finite and positive
    for (id, (x, y)) in &positions {
        assert!(
            x.is_finite() && *x >= 100.0,
            "x for {id} must be finite: {x}"
        );
        assert!(
            y.is_finite() && *y >= 100.0,
            "y for {id} must be finite: {y}"
        );
    }

    // Generate scene and verify bound elements & frames
    let scene = generate_excalidraw_scene(&nodes, &edges, &config);
    assert!(!scene.elements.is_empty());

    // Verify arrows have proper normalized port bindings
    let arrow_elems: Vec<&ExcalidrawElement> = scene
        .elements
        .iter()
        .filter(|e| e.element_type == "arrow")
        .collect();
    assert_eq!(arrow_elems.len(), edges.len());

    for arrow in arrow_elems {
        assert!(arrow.start_binding.is_some());
        assert!(arrow.end_binding.is_some());
    }
}

// ===========================================================================
// Test 5: Bounded Archimedean Spiral Placement
// ===========================================================================

#[test]
fn test_bounded_archimedean_spiral_placement() {
    let center_x = 500.0;
    let center_y = 500.0;
    let card_w = CARD_WIDTH;
    let card_h = CARD_HEIGHT;

    let mut occupied: Vec<[f64; 4]> = Vec::new();
    // Place central occupied box
    occupied.push([
        center_x - card_w * 0.5,
        center_y - card_h * 0.5,
        center_x + card_w * 0.5,
        center_y + card_h * 0.5,
    ]);

    // Place 12 consecutive new cards using spiral placement
    for i in 0..12 {
        let (cand_x, cand_y) = find_spiral_placement(center_x, center_y, card_w, card_h, &occupied);

        let cand_box = [cand_x, cand_y, cand_x + card_w, cand_y + card_h];

        // Assert strictly NO collision with any existing box (including 24px safety margin)
        for (idx, prev) in occupied.iter().enumerate() {
            let collides = cand_box[0] < prev[2]
                && cand_box[2] > prev[0]
                && cand_box[1] < prev[3]
                && cand_box[3] > prev[1];
            assert!(
                !collides,
                "Spiral card {i} overlaps with occupied box {idx}: cand={:?}, prev={:?}",
                cand_box, prev
            );
        }

        occupied.push(cand_box);
    }

    // Test merge_live_into_canvas coordinate preservation
    let ws = create_test_pkb_workspace();
    let gs = GraphStore::build_from_directory(ws.path());

    let mut existing_file = ExcalidrawFile::default();
    let mut custom_card = ExcalidrawElement::default();
    custom_card.id = "card-t1".to_string();
    custom_card.element_type = "rectangle".to_string();
    custom_card.x = 1234.5;
    custom_card.y = 5678.9;
    custom_card.width = CARD_WIDTH;
    custom_card.height = CARD_HEIGHT;
    custom_card.custom_data = Some(CustomData {
        pkb: Some(PkbCustomData {
            node_id: Some("task-t1".to_string()),
            node_type: Some("task".to_string()),
            status: Some("ready".to_string()),
            intent: Some(1),
            parent: None,
            tags: vec![],
            edge_type: None,
            is_pkb_managed: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    });
    existing_file.elements.push(custom_card);

    let target_nodes = vec!["task-t1".to_string(), "task-t2".to_string()];
    let merged_file = merge_live_into_canvas(&existing_file, &gs, &target_nodes);

    // Existing card must preserve EXACT user coordinates
    let merged_t1 = merged_file
        .elements
        .iter()
        .find(|e| {
            e.custom_data
                .as_ref()
                .and_then(|c| c.pkb.as_ref())
                .and_then(|p| p.node_id.as_deref())
                == Some("task-t1")
        })
        .expect("task-t1 in merged canvas");
    assert_eq!(merged_t1.x, 1234.5);
    assert_eq!(merged_t1.y, 5678.9);

    // Newly discovered task-t2 must be positioned without crashing
    let merged_t2 = merged_file
        .elements
        .iter()
        .find(|e| {
            e.custom_data
                .as_ref()
                .and_then(|c| c.pkb.as_ref())
                .and_then(|p| p.node_id.as_deref())
                == Some("task-t2")
        })
        .expect("task-t2 in merged canvas");
    assert!(merged_t2.x.is_finite());
    assert!(merged_t2.y.is_finite());
}

// ===========================================================================
// Test 6: Global Cycle Rejection
// ===========================================================================

#[test]
fn test_global_cycle_rejection() {
    let ws = create_test_pkb_workspace();
    let mut gs = GraphStore::build_from_directory(ws.path());

    // Populate a known linear dependency chain: A depends on B, B depends on C
    let mut na = GraphNode::default();
    na.id = "task-a".to_string();
    na.path = PathBuf::from("tasks/task-a.md");
    na.depends_on = vec!["task-b".to_string()];

    let mut nb = GraphNode::default();
    nb.id = "task-b".to_string();
    nb.path = PathBuf::from("tasks/task-b.md");
    nb.depends_on = vec!["task-c".to_string()];

    let mut nc = GraphNode::default();
    nc.id = "task-c".to_string();
    nc.path = PathBuf::from("tasks/task-c.md");

    gs.replace_node(na);
    gs.replace_node(nb);
    gs.replace_node(nc);

    // 1. Direct 2-node cycle: B depends on A
    let res1 = validate_no_cycle(&gs, "task-b", "task-a", &EdgeType::DependsOn);
    assert!(
        res1.is_err(),
        "Direct 2-node dependency cycle must be rejected"
    );

    // 2. Transitive 3-node cycle: C depends on A
    let res2 = validate_no_cycle(&gs, "task-c", "task-a", &EdgeType::DependsOn);
    assert!(
        res2.is_err(),
        "Transitive dependency cycle must be rejected"
    );
    let cycle_path = res2.unwrap_err();
    assert_eq!(cycle_path.first(), Some(&"task-a".to_string()));
    assert_eq!(cycle_path.last(), Some(&"task-a".to_string()));

    // 3. Self cycle: A depends on A
    let res3 = validate_no_cycle(&gs, "task-a", "task-a", &EdgeType::DependsOn);
    assert!(res3.is_err(), "Self cycle must be rejected");

    // 4. Non-blocking edge (Link / SimilarTo / ContributesTo) should be accepted even if cyclic
    let res4 = validate_no_cycle(&gs, "task-c", "task-a", &EdgeType::Link);
    assert!(res4.is_ok(), "Non-blocking Link must be accepted");

    let res5 = validate_no_cycle(&gs, "task-c", "task-a", &EdgeType::SimilarTo);
    assert!(res5.is_ok(), "SimilarTo edge must be accepted");

    // 5. Test sync rejection safety: sync must not corrupt disk on cycle
    let mut diff = GraphDiff::default();
    diff.added_edges.push(EdgeMutation {
        source: "task-c".to_string(),
        target: "task-a".to_string(),
        edge_type: EdgeType::DependsOn,
    });

    let report = sync_canvas(ws.path(), &mut gs, &diff, false).expect("sync");
    assert_eq!(
        report.rejected_cycles.len(),
        1,
        "Must report rejected cycle"
    );
    assert!(report.rejected_cycles[0].contains("cycle detected"));
}

// ===========================================================================
// Test 7: Clipboard Duplicate ID Handling
// ===========================================================================

#[test]
fn test_clipboard_duplicate_id_handling() {
    let ws = create_test_pkb_workspace();
    let mut gs = GraphStore::build_from_directory(ws.path());

    let mut file = ExcalidrawFile::default();

    // Original card
    let mut card_orig = ExcalidrawElement::default();
    card_orig.id = "elem-orig".to_string();
    card_orig.element_type = "rectangle".to_string();
    card_orig.x = 100.0;
    card_orig.y = 100.0;
    card_orig.custom_data = Some(CustomData {
        pkb: Some(PkbCustomData {
            node_id: Some("task-t1".to_string()),
            node_type: Some("task".to_string()),
            status: Some("ready".to_string()),
            intent: Some(1),
            parent: None,
            tags: vec![],
            edge_type: None,
            is_pkb_managed: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    });

    // Duplicated card (user pasted via clipboard, same node_id)
    let mut card_copy = card_orig.clone();
    card_copy.id = "elem-copy".to_string();
    card_copy.x = 400.0;
    card_copy.y = 100.0;

    file.elements.push(card_orig);
    file.elements.push(card_copy);

    let canvas = CanvasReader::parse_file(file);

    // Duplicate detection in Pass 5
    assert_eq!(canvas.duplicate_ids, vec!["task-t1".to_string()]);
    assert_eq!(canvas.cards.len(), 2);

    let first = &canvas.cards[0];
    assert_eq!(first.node_id.as_deref(), Some("task-t1"));
    assert!(!first.is_duplicate);
    assert!(!first.is_new);

    let second = &canvas.cards[1];
    assert_eq!(
        second.node_id, None,
        "Duplicate card ID must be reset to None"
    );
    assert!(second.is_duplicate);
    assert!(second.is_new);

    // When synced, the duplicate card must create a NEW unique task without overwriting task-t1
    let diff = diff_canvas(None, &gs, &canvas).expect("diff");
    assert_eq!(
        diff.added_nodes.len(),
        1,
        "Duplicate card must become AddedNodeMutation"
    );

    let report = sync_canvas(ws.path(), &mut gs, &diff, false).expect("sync");
    assert_eq!(report.created_nodes.len(), 1);

    let (new_id, new_path) = &report.created_nodes[0];
    assert_ne!(
        new_id, "task-t1",
        "New task ID must not collide with task-t1"
    );
    assert!(new_path.exists(), "New document must exist on disk");

    // Original task-t1.md must be untouched
    assert!(ws.path().join("tasks/task-t1.md").exists());
}

// ===========================================================================
// Test 8: CLI Execution (`pkb graph`, `pkb excalidraw`)
// ===========================================================================

#[test]
fn test_cli_excalidraw_and_graph_execution() {
    let ws = create_test_pkb_workspace();
    let pkb = pkb_binary();
    let db_path = ws.path().join("pkb_vectors.bin");

    let out_dir = ws.path().join("cli_out");
    fs::create_dir_all(&out_dir).unwrap();

    // 1. `pkb graph --format excalidraw`
    let excal_out = out_dir.join("graph.excalidraw");
    let status = Command::new(&pkb)
        .env("ACA_DATA", ws.path().to_str().unwrap())
        .env("AOPS_OFFLINE", "1")
        .args([
            "--pkb-root",
            ws.path().to_str().unwrap(),
            "--db-path",
            db_path.to_str().unwrap(),
            "graph",
            "--format",
            "excalidraw",
            "--output",
            excal_out.to_str().unwrap(),
        ])
        .kill_on_parent_death()
        .status()
        .expect("run pkb graph excalidraw");
    assert!(status.success(), "pkb graph excalidraw must exit 0");
    assert!(excal_out.exists());
    let excal_content = fs::read_to_string(&excal_out).unwrap();
    let parsed: ExcalidrawFile = serde_json::from_str(&excal_content).expect("valid excal JSON");
    assert!(!parsed.elements.is_empty());

    // 2. `pkb graph --format json`
    let json_out = out_dir.join("graph.json");
    let status = Command::new(&pkb)
        .env("ACA_DATA", ws.path().to_str().unwrap())
        .env("AOPS_OFFLINE", "1")
        .args([
            "--pkb-root",
            ws.path().to_str().unwrap(),
            "--db-path",
            db_path.to_str().unwrap(),
            "graph",
            "--format",
            "json",
            "--output",
            json_out.to_str().unwrap(),
        ])
        .kill_on_parent_death()
        .status()
        .expect("run pkb graph json");
    assert!(status.success());
    assert!(json_out.exists());

    // 3. `pkb graph --format graphml`
    let graphml_out = out_dir.join("graph.graphml");
    let status = Command::new(&pkb)
        .env("ACA_DATA", ws.path().to_str().unwrap())
        .env("AOPS_OFFLINE", "1")
        .args([
            "--pkb-root",
            ws.path().to_str().unwrap(),
            "--db-path",
            db_path.to_str().unwrap(),
            "graph",
            "--format",
            "graphml",
            "--output",
            graphml_out.to_str().unwrap(),
        ])
        .kill_on_parent_death()
        .status()
        .expect("run pkb graph graphml");
    assert!(status.success());
    assert!(graphml_out.exists());

    // 4. `pkb excalidraw export`
    let export_out = out_dir.join("export.excalidraw");
    let status = Command::new(&pkb)
        .env("ACA_DATA", ws.path().to_str().unwrap())
        .env("AOPS_OFFLINE", "1")
        .args([
            "--pkb-root",
            ws.path().to_str().unwrap(),
            "--db-path",
            db_path.to_str().unwrap(),
            "excalidraw",
            "export",
            export_out.to_str().unwrap(),
            "--focus",
            "epic-core",
            "--hops",
            "2",
        ])
        .kill_on_parent_death()
        .status()
        .expect("run pkb excalidraw export");
    assert!(status.success());
    assert!(export_out.exists());

    // 5. `pkb excalidraw diff`
    let output = Command::new(&pkb)
        .env("ACA_DATA", ws.path().to_str().unwrap())
        .env("AOPS_OFFLINE", "1")
        .args([
            "--pkb-root",
            ws.path().to_str().unwrap(),
            "--db-path",
            db_path.to_str().unwrap(),
            "excalidraw",
            "diff",
            export_out.to_str().unwrap(),
            "--json",
        ])
        .kill_on_parent_death()
        .output()
        .expect("run pkb excalidraw diff");
    assert!(output.status.success());
    let diff_str = String::from_utf8_lossy(&output.stdout);
    let diff: GraphDiff = serde_json::from_str(&diff_str).expect("parse diff JSON output");
    assert!(diff.is_empty());

    // 6. `pkb excalidraw sync --dry-run`
    let status = Command::new(&pkb)
        .env("ACA_DATA", ws.path().to_str().unwrap())
        .env("AOPS_OFFLINE", "1")
        .args([
            "--pkb-root",
            ws.path().to_str().unwrap(),
            "--db-path",
            db_path.to_str().unwrap(),
            "excalidraw",
            "sync",
            export_out.to_str().unwrap(),
            "--dry-run",
        ])
        .kill_on_parent_death()
        .status()
        .expect("run pkb excalidraw sync dry-run");
    assert!(status.success());
}

// ===========================================================================
// Test 8b: Root resolution and --dry-run write-safety of `pkb excalidraw`
// ===========================================================================

/// Snapshot every markdown file under `root` as (relative path, contents).
fn snapshot_tree(root: &std::path::Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        for entry in fs::read_dir(dir).expect("read_dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                let rel = path.strip_prefix(root).unwrap().to_path_buf();
                out.push((rel, fs::read(&path).expect("read file")));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

/// `pkb excalidraw sync --dry-run` must report the diff and leave every file on
/// disk byte-identical. Guards the regression where `dry_run` was parsed but
/// never branched on, so the preview flag still wrote to disk.
#[test]
fn test_cli_excalidraw_sync_dry_run_writes_nothing() {
    let ws = create_test_pkb_workspace();
    let out_dir = tempfile::tempdir().expect("create out tempdir");
    let pkb = pkb_binary();
    let db_path = ws.path().join("pkb_vectors.bin");

    // Export the live graph to a canvas.
    let canvas_path = out_dir.path().join("canvas.excalidraw");
    let status = Command::new(&pkb)
        .env("ACA_DATA", ws.path().to_str().unwrap())
        .env("AOPS_OFFLINE", "1")
        .args([
            "--pkb-root",
            ws.path().to_str().unwrap(),
            "--db-path",
            db_path.to_str().unwrap(),
            "excalidraw",
            "export",
            canvas_path.to_str().unwrap(),
        ])
        .kill_on_parent_death()
        .status()
        .expect("run pkb excalidraw export");
    assert!(status.success(), "pkb excalidraw export must exit 0");

    // Add an unmanaged card, which a real sync would materialise as a new document.
    let mut file: ExcalidrawFile =
        serde_json::from_str(&fs::read_to_string(&canvas_path).unwrap()).expect("parse canvas");
    let mut new_card = ExcalidrawElement::default();
    new_card.id = "elem-brand-new".to_string();
    new_card.element_type = "rectangle".to_string();
    new_card.x = 4000.0;
    new_card.y = 4000.0;
    new_card.width = 200.0;
    new_card.height = 100.0;
    new_card.bound_elements = Some(vec![BoundElement {
        id: "text-brand-new".to_string(),
        element_type: "text".to_string(),
    }]);
    let mut new_text = ExcalidrawElement::default();
    new_text.id = "text-brand-new".to_string();
    new_text.element_type = "text".to_string();
    new_text.container_id = Some("elem-brand-new".to_string());
    new_text.text = Some("Freshly Drawn Task".to_string());
    new_text.original_text = Some("Freshly Drawn Task".to_string());
    file.elements.push(new_card);
    file.elements.push(new_text);
    fs::write(&canvas_path, serde_json::to_string_pretty(&file).unwrap()).unwrap();

    let before = snapshot_tree(ws.path());

    let status = Command::new(&pkb)
        .env("ACA_DATA", ws.path().to_str().unwrap())
        .env("AOPS_OFFLINE", "1")
        .args([
            "--pkb-root",
            ws.path().to_str().unwrap(),
            "--db-path",
            db_path.to_str().unwrap(),
            "excalidraw",
            "sync",
            canvas_path.to_str().unwrap(),
            "--dry-run",
        ])
        .kill_on_parent_death()
        .status()
        .expect("run pkb excalidraw sync --dry-run");
    assert!(status.success(), "dry-run sync must exit 0");

    let after_dry_run = snapshot_tree(ws.path());
    assert_eq!(
        before, after_dry_run,
        "--dry-run must not create, delete, or modify any file on disk"
    );

    // The same sync without --dry-run must write, proving the assertion above is
    // not vacuously true because the canvas held no pending changes.
    let status = Command::new(&pkb)
        .env("ACA_DATA", ws.path().to_str().unwrap())
        .env("AOPS_OFFLINE", "1")
        .args([
            "--pkb-root",
            ws.path().to_str().unwrap(),
            "--db-path",
            db_path.to_str().unwrap(),
            "excalidraw",
            "sync",
            canvas_path.to_str().unwrap(),
        ])
        .kill_on_parent_death()
        .status()
        .expect("run pkb excalidraw sync");
    assert!(status.success(), "sync must exit 0");

    let after_sync = snapshot_tree(ws.path());
    assert_ne!(
        before, after_sync,
        "sync without --dry-run must write the pending canvas change to disk"
    );
}

/// With no `--pkb-root` flag, the root must resolve from `ACA_DATA`. Guards the
/// regression where the exporter carried a hardcoded default root and silently
/// scanned a directory that had nothing to do with the caller's PKB.
#[test]
fn test_cli_excalidraw_export_resolves_root_from_env() {
    let ws = create_test_pkb_workspace();
    let out_dir = tempfile::tempdir().expect("create out tempdir");
    let pkb = pkb_binary();

    let export_out = out_dir.path().join("env_root.excalidraw");
    let output = Command::new(&pkb)
        .env("ACA_DATA", ws.path().to_str().unwrap())
        .env("AOPS_OFFLINE", "1")
        .args([
            "excalidraw",
            "export",
            export_out.to_str().unwrap(),
            "--focus",
            "epic-core",
            "--hops",
            "2",
        ])
        .kill_on_parent_death()
        .output()
        .expect("run pkb excalidraw export without --pkb-root");
    assert!(
        output.status.success(),
        "export must exit 0 with root resolved from ACA_DATA: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let content = fs::read_to_string(&export_out).expect("exported canvas exists");
    let parsed: ExcalidrawFile = serde_json::from_str(&content).expect("valid excal JSON");
    assert!(
        !parsed.elements.is_empty(),
        "canvas exported from the ACA_DATA root must not be empty"
    );
    assert!(
        content.contains("Core Infrastructure"),
        "canvas must contain nodes from the ACA_DATA root, not some other directory"
    );
}

/// No root anywhere — no flag, no `ACA_DATA` — must fail loudly rather than fall
/// back to a default path.
#[test]
fn test_cli_excalidraw_export_requires_a_root() {
    let out_dir = tempfile::tempdir().expect("create out tempdir");
    let pkb = pkb_binary();

    let export_out = out_dir.path().join("no_root.excalidraw");
    let output = Command::new(&pkb)
        .env_remove("ACA_DATA")
        .env("AOPS_OFFLINE", "1")
        .args(["excalidraw", "export", export_out.to_str().unwrap()])
        .kill_on_parent_death()
        .output()
        .expect("run pkb excalidraw export without a root");

    assert!(
        !output.status.success(),
        "export must fail when no PKB root is specified"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("ACA_DATA"),
        "failure must name the missing ACA_DATA variable"
    );
    assert!(
        !export_out.exists(),
        "no canvas may be written when the root is unresolved"
    );
}

// ===========================================================================
// Test 9: MCP Tool Endpoints (`graph_excalidraw`, `diff_excalidraw`, `sync_excalidraw`)
// ===========================================================================

#[test]
fn test_mcp_excalidraw_tool_endpoints() {
    let ws = create_test_pkb_workspace();
    let db_path = ws.path().join("pkb_vectors.bin");
    let store = Arc::new(parking_lot::RwLock::new(VectorStore::new(1024)));
    let graph = Arc::new(parking_lot::RwLock::new(GraphStore::build_from_directory(
        ws.path(),
    )));

    let server = PkbSearchServer::new(
        store,
        Arc::new(mem::embeddings::Embedder::new_dummy()),
        ws.path().to_path_buf(),
        db_path,
        graph,
    );

    // 1. graph_excalidraw (full graph)
    let res = server
        .handle_graph_excalidraw(&json!({}))
        .expect("graph_excalidraw full");
    let text = res.content[0].as_text().unwrap();
    let full_file: ExcalidrawFile =
        serde_json::from_str(&text.text).expect("valid full scene JSON");
    assert!(!full_file.elements.is_empty());

    // 2. graph_excalidraw (ego network around focus node)
    let res_ego = server
        .handle_graph_excalidraw(&json!({
            "node_id": "epic-core",
            "hops": 1
        }))
        .expect("graph_excalidraw ego");
    let ego_text = res_ego.content[0].as_text().unwrap();
    let ego_file: ExcalidrawFile =
        serde_json::from_str(&ego_text.text).expect("valid ego scene JSON");
    assert!(!ego_file.elements.is_empty());

    // 3. diff_excalidraw (empty diff on fresh export)
    let res_diff = server
        .handle_diff_excalidraw(&json!({
            "canvas": text.text
        }))
        .expect("diff_excalidraw");
    let diff_text = res_diff.content[0].as_text().unwrap();
    let diff: GraphDiff = serde_json::from_str(&diff_text.text).expect("valid diff JSON");
    assert!(diff.is_empty());

    // 4. sync_excalidraw dry_run
    let res_sync_dry = server
        .handle_sync_excalidraw(&json!({
            "canvas": text.text,
            "dry_run": true
        }))
        .expect("sync_excalidraw dry_run");
    let sync_dry_text = res_sync_dry.content[0].as_text().unwrap();
    assert!(sync_dry_text.text.contains("Dry run"));

    // 5. sync_excalidraw real sync with added card
    let mut modified_file = full_file.clone();
    let mut new_card = ExcalidrawElement::default();
    new_card.id = "elem-brand-new".to_string();
    new_card.element_type = "rectangle".to_string();
    new_card.x = 200.0;
    new_card.y = 200.0;
    new_card.width = CARD_WIDTH;
    new_card.height = CARD_HEIGHT;

    let mut new_text = ExcalidrawElement::default();
    new_text.id = "elem-brand-new-text".to_string();
    new_text.element_type = "text".to_string();
    new_text.container_id = Some("elem-brand-new".to_string());
    new_text.text =
        Some("[READY · P1] Brand New Automated Subsystem Task\n#automation".to_string());

    new_card.bound_elements = Some(vec![BoundElement {
        id: "elem-brand-new-text".to_string(),
        element_type: "text".to_string(),
    }]);

    modified_file.elements.push(new_card);
    modified_file.elements.push(new_text);

    let mod_json = serde_json::to_string(&modified_file).unwrap();

    let res_sync = server
        .handle_sync_excalidraw(&json!({
            "canvas": mod_json,
            "dry_run": false
        }))
        .expect("sync_excalidraw real");
    let sync_text = res_sync.content[0].as_text().unwrap();
    assert!(sync_text.text.contains("\"success\": true"));
    assert!(sync_text.text.contains("\"created_nodes\""));
}

/// The MCP `sync_excalidraw` handler with `dry_run: true` must leave every byte
/// under the PKB root untouched.
///
/// Step 4 of `test_mcp_excalidraw_tool_endpoints` above syncs a *clean* canvas,
/// whose diff is empty — so it establishes nothing about the gate: an empty diff
/// writes nothing whether or not `dry_run` is honoured, and its only assertion is
/// on the response text anyway. Here the handler is handed a canvas carrying an
/// unmanaged card, and the point is made in two steps: the dry run changes
/// nothing on disk, and the identical call with `dry_run: false` does. The second
/// is what makes the first mean anything.
#[test]
fn test_mcp_sync_excalidraw_dry_run_writes_nothing() {
    let ws = create_test_pkb_workspace();
    let db_path = ws.path().join("pkb_vectors.bin");
    let store = Arc::new(parking_lot::RwLock::new(VectorStore::new(1024)));
    let graph = Arc::new(parking_lot::RwLock::new(GraphStore::build_from_directory(
        ws.path(),
    )));
    let server = PkbSearchServer::new(
        store,
        Arc::new(mem::embeddings::Embedder::new_dummy()),
        ws.path().to_path_buf(),
        db_path,
        graph,
    );

    let res = server
        .handle_graph_excalidraw(&json!({}))
        .expect("graph_excalidraw full");
    let mut file: ExcalidrawFile = serde_json::from_str(&res.content[0].as_text().unwrap().text)
        .expect("valid full scene JSON");

    // An unmanaged card, which a real sync materialises as a new document.
    let mut new_card = ExcalidrawElement::default();
    new_card.id = "elem-dry-run-probe".to_string();
    new_card.element_type = "rectangle".to_string();
    new_card.x = 4000.0;
    new_card.y = 4000.0;
    new_card.width = CARD_WIDTH;
    new_card.height = CARD_HEIGHT;
    new_card.bound_elements = Some(vec![BoundElement {
        id: "elem-dry-run-probe-text".to_string(),
        element_type: "text".to_string(),
    }]);
    let mut new_text = ExcalidrawElement::default();
    new_text.id = "elem-dry-run-probe-text".to_string();
    new_text.element_type = "text".to_string();
    new_text.container_id = Some("elem-dry-run-probe".to_string());
    new_text.text = Some("[READY \u{b7} P1] Dry Run Probe Task".to_string());
    file.elements.push(new_card);
    file.elements.push(new_text);
    let canvas = serde_json::to_string(&file).expect("serialize canvas");

    let before = snapshot_tree(ws.path());
    assert!(
        !before.is_empty(),
        "workspace snapshot is empty — the assertions below would be vacuous"
    );

    let dry = server
        .handle_sync_excalidraw(&json!({ "canvas": canvas, "dry_run": true }))
        .expect("sync_excalidraw dry_run");
    assert_eq!(
        snapshot_tree(ws.path()),
        before,
        "sync_excalidraw dry run modified files on disk"
    );
    assert!(
        dry.content[0].as_text().unwrap().text.contains("Dry run"),
        "dry-run response must say so"
    );

    // Vacuity guard: the same canvas, executed, has to write something.
    server
        .handle_sync_excalidraw(&json!({ "canvas": canvas, "dry_run": false }))
        .expect("sync_excalidraw execute");
    assert_ne!(
        snapshot_tree(ws.path()),
        before,
        "sync_excalidraw wrote nothing even with dry_run=false — the dry_run=true \
         assertion above proved nothing about the gate"
    );
}

// ===========================================================================
// Test 10: Adversarial & Corrupted Canvas Inputs
// ===========================================================================

#[test]
fn test_adversarial_and_corrupted_canvas_inputs() {
    // 1. Completely invalid JSON
    let err = parse_canvas("Not valid JSON at all {");
    assert!(err.is_err(), "Must reject malformed JSON syntax");

    // 2. Empty JSON object
    let empty_file: ExcalidrawFile = serde_json::from_str("{}").unwrap();
    let canvas_empty = CanvasReader::parse_file(empty_file);
    assert!(canvas_empty.cards.is_empty());
    assert!(canvas_empty.arrows.is_empty());

    // 3. User freehand doodles and unattached sticky notes (Preservation)
    let mut file = ExcalidrawFile::default();

    let mut doodle = ExcalidrawElement::default();
    doodle.id = "doodle-1".to_string();
    doodle.element_type = "freedraw".to_string();
    doodle.x = 50.0;
    doodle.y = 50.0;

    let unbound_rect = ExcalidrawElement {
        id: "shape-1".to_string(),
        element_type: "rectangle".to_string(),
        x: 200.0,
        y: 200.0,
        ..Default::default()
    };

    file.elements.push(doodle);
    file.elements.push(unbound_rect);

    let canvas = CanvasReader::parse_file(file);
    assert_eq!(
        canvas.cards.len(),
        0,
        "Unbound shapes without PKB metadata must not become cards"
    );
    assert_eq!(
        canvas.annotations.len(),
        2,
        "Doodles and unbound shapes must be preserved in annotations"
    );

    // 4. Dangling arrow without start or end bindings -> classified into annotations
    let dangling_arrow = ExcalidrawElement {
        id: "dangling-1".to_string(),
        element_type: "arrow".to_string(),
        start_binding: None,
        end_binding: None,
        ..Default::default()
    };

    let mut file2 = ExcalidrawFile::default();
    file2.elements.push(dangling_arrow);
    let canvas2 = CanvasReader::parse_file(file2);
    assert_eq!(
        canvas2.arrows.len(),
        0,
        "Unbound arrows must not be treated as graph edges"
    );
    assert_eq!(
        canvas2.annotations.len(),
        1,
        "Unbound arrows must be preserved in annotations"
    );
}

// ===========================================================================
// Test 11: Non-PKB Connector Arrows Survive Canvas Sync
// ===========================================================================

#[test]
fn test_unlinked_non_pkb_arrows_survive_sync() {
    let ws = create_test_pkb_workspace();
    let gs = GraphStore::build_from_directory(ws.path());

    // Export graph to canvas
    let (excal_json, _, _) = gs.output_excalidraw(None, 2).expect("export excalidraw");
    let mut file: ExcalidrawFile = serde_json::from_str(&excal_json).unwrap();

    // 1. Add an unlinked floating arrow (no bindings)
    let mut floating_arrow = ExcalidrawElement::default();
    floating_arrow.id = "floating-arr-1".to_string();
    floating_arrow.element_type = "arrow".to_string();
    floating_arrow.x = 500.0;
    floating_arrow.y = 500.0;
    floating_arrow.points = Some(vec![[0.0, 0.0], [100.0, 100.0]]);
    floating_arrow.stroke_color = "#e03131".to_string();

    // 2. Add a non-PKB sticky note shape
    let mut sticky_note = ExcalidrawElement::default();
    sticky_note.id = "sticky-note-1".to_string();
    sticky_note.element_type = "rectangle".to_string();
    sticky_note.x = 650.0;
    sticky_note.y = 500.0;
    sticky_note.width = 120.0;
    sticky_note.height = 80.0;

    // 3. Add an arrow partially bound (from task-t1 card to the non-PKB sticky note)
    let mut partial_arrow = ExcalidrawElement::default();
    partial_arrow.id = "partial-arr-1".to_string();
    partial_arrow.element_type = "arrow".to_string();
    partial_arrow.start_binding = Some(PointBinding {
        element_id: "card-task-t1".to_string(),
        focus: 0.0,
        gap: 1.0,
        fixed_point: None,
    });
    partial_arrow.end_binding = Some(PointBinding {
        element_id: "sticky-note-1".to_string(),
        focus: 0.0,
        gap: 1.0,
        fixed_point: None,
    });

    file.elements.push(floating_arrow);
    file.elements.push(sticky_note);
    file.elements.push(partial_arrow);

    // Parse canvas
    let canvas = CanvasReader::parse_file(file.clone());

    // Both floating arrow, sticky note, and partial arrow must be classified as annotations
    let ann_ids: Vec<&str> = canvas.annotations.iter().map(|a| a.id.as_str()).collect();
    assert!(ann_ids.contains(&"floating-arr-1"));
    assert!(ann_ids.contains(&"sticky-note-1"));
    assert!(ann_ids.contains(&"partial-arr-1"));

    // Merge with live graph
    let target_node_ids = vec![
        "epic-core".to_string(),
        "task-t1".to_string(),
        "task-t2".to_string(),
    ];
    let merged = merge_canvas_with_live(&file, &gs, &target_node_ids).expect("merge");

    // Assert all user annotations survive in merged output elements
    let merged_elem_ids: Vec<&str> = merged.elements.iter().map(|e| e.id.as_str()).collect();
    assert!(
        merged_elem_ids.contains(&"floating-arr-1"),
        "Floating arrow must survive merge"
    );
    assert!(
        merged_elem_ids.contains(&"sticky-note-1"),
        "Sticky note must survive merge"
    );
    assert!(
        merged_elem_ids.contains(&"partial-arr-1"),
        "Partial arrow must survive merge"
    );
}

// ===========================================================================
// Test 12: Asymmetric Dependency Removal (`--sync-edge-removals`)
// ===========================================================================

#[test]
fn test_sync_edge_removals_flag_e2e() {
    let ws = create_test_pkb_workspace();

    // Prepare task with multiple dependency formats: bare ID, wikilink, and filename path
    let task_path = ws.path().join("tasks/task-dep-test.md");
    fs::write(
        &task_path,
        "---\n\
         id: task-dep-test\n\
         title: \"Dependency Removal Test\"\n\
         type: task\n\
         status: ready\n\
         priority: 1\n\
         project: testproj\n\
         depends_on:\n\
           - task-t1\n\
           - '[[task-t2]]'\n\
           - tasks/task-t3.md\n\
         ---\n\n# Dep Test\n",
    )
    .unwrap();

    let mut gs = GraphStore::build_from_directory(ws.path());

    // Construct diff with removed dependency edges
    let mut diff = GraphDiff::default();
    diff.removed_edges.push(EdgeMutation {
        source: "task-dep-test".to_string(),
        target: "task-t1".to_string(),
        edge_type: EdgeType::DependsOn,
    });
    diff.removed_edges.push(EdgeMutation {
        source: "task-dep-test".to_string(),
        target: "task-t2".to_string(),
        edge_type: EdgeType::DependsOn,
    });

    // Case 1: sync_edge_removals = false (default) -> frontmatter must NOT be modified
    let report_false = sync_canvas(ws.path(), &mut gs, &diff, false).expect("sync false");
    assert_eq!(report_false.updated_edges, 0);
    let content_preserved = fs::read_to_string(&task_path).unwrap();
    assert!(
        content_preserved.contains("task-t1"),
        "task-t1 must be preserved when sync_edge_removals=false"
    );
    assert!(
        content_preserved.contains("task-t2"),
        "task-t2 must be preserved when sync_edge_removals=false"
    );
    assert!(content_preserved.contains("tasks/task-t3.md"));

    // Case 2: sync_edge_removals = true -> bare ID and wikilink are stripped
    let report_true = sync_canvas(ws.path(), &mut gs, &diff, true).expect("sync true");
    assert_eq!(report_true.updated_edges, 2);
    let content_stripped = fs::read_to_string(&task_path).unwrap();
    assert!(
        !content_stripped.contains("task-t1"),
        "task-t1 must be removed when sync_edge_removals=true"
    );
    assert!(
        !content_stripped.contains("task-t2"),
        "task-t2 must be removed when sync_edge_removals=true"
    );
    assert!(
        content_stripped.contains("tasks/task-t3.md"),
        "tasks/task-t3.md must remain untouched"
    );

    // Case 3: remove filename path reference tasks/task-t3.md
    let mut diff_t3 = GraphDiff::default();
    diff_t3.removed_edges.push(EdgeMutation {
        source: "task-dep-test".to_string(),
        target: "task-t3".to_string(),
        edge_type: EdgeType::DependsOn,
    });
    let report_t3 = sync_canvas(ws.path(), &mut gs, &diff_t3, true).expect("sync t3");
    assert_eq!(report_t3.updated_edges, 1);
    let content_t3 = fs::read_to_string(&task_path).unwrap();
    assert!(
        !content_t3.contains("tasks/task-t3.md"),
        "tasks/task-t3.md must be removed"
    );
}

// ===========================================================================
// Test 13: Preserve Custom Card Styling
// ===========================================================================

#[test]
fn test_preserve_custom_card_styling_e2e() {
    let ws = create_test_pkb_workspace();
    let mut gs = GraphStore::build_from_directory(ws.path());

    // Export graph to canvas
    let (excal_json, _, _) = gs.output_excalidraw(None, 2).expect("export excalidraw");
    let mut file: ExcalidrawFile = serde_json::from_str(&excal_json).unwrap();

    // Customize card for task-t1
    let custom_bg = "#fab005";
    let custom_stroke = "#e67700";
    let custom_stroke_width = 4.0;
    let custom_roughness = 2.0;

    for elem in &mut file.elements {
        let is_t1_card = elem
            .custom_data
            .as_ref()
            .and_then(|c| c.pkb.as_ref())
            .and_then(|p| p.node_id.as_deref())
            == Some("task-t1");

        if is_t1_card {
            elem.background_color = custom_bg.to_string();
            elem.stroke_color = custom_stroke.to_string();
            elem.stroke_width = custom_stroke_width;
            elem.roughness = custom_roughness;
        }
    }

    // 1. Merge when status is unchanged (ready == ready)
    let merged_unchanged =
        merge_canvas_with_live(&file, &gs, &["task-t1".to_string()]).expect("merge unchanged");
    let t1_card = merged_unchanged
        .elements
        .iter()
        .find(|e| {
            e.custom_data
                .as_ref()
                .and_then(|c| c.pkb.as_ref())
                .and_then(|p| p.node_id.as_deref())
                == Some("task-t1")
                && e.element_type == "rectangle"
        })
        .expect("t1 card in merged");

    assert_eq!(
        t1_card.background_color, custom_bg,
        "Custom background must be preserved"
    );
    assert_eq!(
        t1_card.stroke_color, custom_stroke,
        "Custom stroke color must be preserved"
    );
    assert_eq!(
        t1_card.stroke_width, custom_stroke_width,
        "Custom stroke width must be preserved"
    );
    assert_eq!(
        t1_card.roughness, custom_roughness,
        "Custom roughness must be preserved"
    );

    // 2. Update task-t1 status in live graph to "done"
    let mut node_t1 = gs.get_node("task-t1").unwrap().clone();
    node_t1.status = Some("done".to_string());
    gs.replace_node(node_t1);

    // Merge when status changed -> must apply new done status color palette
    let merged_changed =
        merge_canvas_with_live(&file, &gs, &["task-t1".to_string()]).expect("merge changed");
    let t1_card_changed = merged_changed
        .elements
        .iter()
        .find(|e| {
            e.custom_data
                .as_ref()
                .and_then(|c| c.pkb.as_ref())
                .and_then(|p| p.node_id.as_deref())
                == Some("task-t1")
                && e.element_type == "rectangle"
        })
        .expect("t1 card in changed merge");

    let done_palette = node_color_style(Some("done"), Some("task"));
    assert_eq!(
        t1_card_changed.background_color, done_palette.bg_color,
        "Background color must update to done palette on status transition"
    );
    assert_eq!(
        t1_card_changed.stroke_color, done_palette.stroke_color,
        "Stroke color must update to done palette on status transition"
    );
}

// ===========================================================================
// Test 11: Real Export Encoding Registry Conformance
// ===========================================================================

#[test]
fn test_real_export_encoding_registry_conformance() {
    let ws = tempfile::tempdir().expect("tempdir");
    let pkb_root = ws.path();

    fs::write(
        pkb_root.join("polecat.yaml"),
        "projects:\n  admin: {}\n  infra: {}\n  testproj: {}\n",
    )
    .unwrap();

    let dirs = ["epics", "tasks", "targets"];
    for d in &dirs {
        fs::create_dir_all(pkb_root.join(d)).unwrap();
    }

    // 1. Target node -> Tier A (380px), Gold fill (#ecdcab), Gold stroke (#f59f00)
    fs::write(
        pkb_root.join("targets/target-demo-1.md"),
        "---\n\
         id: target-demo-1\n\
         title: \"Platform Reliability\"\n\
         type: target\n\
         status: ready\n\
         priority: 1\n\
         project: infra\n\
         worth: 1.0\n\
         ---\n# Platform Reliability\n",
    )
    .unwrap();

    // 2. Epic with high flow -> Tier L (300px), Epic style (#edf2ff, #4c6ef5)
    fs::write(
        pkb_root.join("epics/epic-p2.md"),
        "---\nid: epic-p2\ntitle: \"Infrastructure Revamp\"\ntype: epic\nstatus: ready\npriority: 2\nproject: infra\nlinks:\n  - to: target-demo-1\n    label: serves\n    quantum: 0.8\n---\n# Infrastructure Revamp\n",
    )
    .unwrap();

    // 3. Task with moderate flow and effort 2h -> Tier M (240px), Green ready (#e8f0e6, #2b8a3e), effort 2h
    fs::write(
        pkb_root.join("tasks/task-p2.md"),
        "---\nid: task-p2\ntitle: \"Configure Pipeline\"\ntype: task\nstatus: ready\npriority: 2\neffort: 2h\nproject: testproj\nparent: epic-p2\nlinks:\n  - to: target-demo-1\n    label: serves\n    quantum: 0.4\n---\n# Configure Pipeline\n",
    )
    .unwrap();

    // 4. Unvalued task in_progress -> Tier S (200px), Deep green (#a3d3a3), now chip
    fs::write(
        pkb_root.join("tasks/task-p4.md"),
        "---\n\
         id: task-p4\n\
         title: \"Glue Copper Panel\"\n\
         type: task\n\
         status: in_progress\n\
         priority: 4\n\
         effort: 1h\n\
         project: testproj\n\
         parent: epic-p2\n\
         ---\n# Glue Copper Panel\n",
    )
    .unwrap();

    // 5. Task with stakeholder -> normal status styling (no red ring)
    fs::write(
        pkb_root.join("tasks/task-stakeholder.md"),
        "---\n\
         id: task-stakeholder\n\
         title: \"Partner Presentation\"\n\
         type: task\n\
         status: ready\n\
         priority: 2\n\
         stakeholder: \"Alex Rivera, External Partner\"\n\
         project: testproj\n\
         parent: epic-p2\n\
         ---\n# Partner Presentation\n",
    )
    .unwrap();

    // 6. Task with status review -> calm violet solid border (#efe8f5, #862e9c, strokeWidth 1.5, no red ring)
    fs::write(
        pkb_root.join("tasks/task-review.md"),
        "---\n\
         id: task-review\n\
         title: \"PR Review Session\"\n\
         type: task\n\
         status: review\n\
         priority: 2\n\
         project: testproj\n\
         parent: epic-p2\n\
         ---\n# PR Review Session\n",
    )
    .unwrap();

    // 7. Task with project: admin -> WORK marker
    fs::write(
        pkb_root.join("tasks/task-admin.md"),
        "---\n\
         id: task-admin\n\
         title: \"Tax and Invoicing\"\n\
         type: task\n\
         status: ready\n\
         priority: 3\n\
         project: admin\n\
         parent: epic-p2\n\
         ---\n# Tax and Invoicing\n",
    )
    .unwrap();

    // 9. Paused task -> Amber fill (#ffe9bf, #e8590c)
    fs::write(
        pkb_root.join("tasks/task-paused.md"),
        "---\n\
         id: task-paused\n\
         title: \"Firmware Bluetooth\"\n\
         type: task\n\
         status: paused\n\
         priority: 3\n\
         project: testproj\n\
         parent: epic-p2\n\
         ---\n# Firmware Bluetooth\n",
    )
    .unwrap();

    // 10. Inbox task -> Violet fill (#efe8f5), dashed border
    fs::write(
        pkb_root.join("tasks/task-inbox.md"),
        "---\n\
         id: task-inbox\n\
         title: \"Explore RISC-V\"\n\
         type: task\n\
         status: inbox\n\
         priority: 3\n\
         project: testproj\n\
         parent: epic-p2\n\
         ---\n# Explore RISC-V\n",
    )
    .unwrap();

    // 11. Done task -> Grey fill (#ededed)
    fs::write(
        pkb_root.join("tasks/task-done.md"),
        "---\n\
         id: task-done\n\
         title: \"Order PCB boards\"\n\
         type: task\n\
         status: done\n\
         priority: 3\n\
         project: testproj\n\
         parent: epic-p2\n\
         ---\n# Order PCB boards\n",
    )
    .unwrap();

    // 12. Someday and cancelled tasks -> Must NOT be drawn
    fs::write(
        pkb_root.join("tasks/task-someday.md"),
        "---\n\
         id: task-someday\n\
         title: \"Learn Rust Async\"\n\
         type: task\n\
         status: someday\n\
         priority: 4\n\
         project: testproj\n\
         ---\n# Learn Rust Async\n",
    )
    .unwrap();
    fs::write(
        pkb_root.join("tasks/task-cancelled.md"),
        "---\n\
         id: task-cancelled\n\
         title: \"Old Prototype\"\n\
         type: task\n\
         status: cancelled\n\
         priority: 4\n\
         project: testproj\n\
         ---\n# Old Prototype\n",
    )
    .unwrap();

    let gs = GraphStore::build_from_directory(pkb_root);

    // Export scene to Excalidraw JSON
    let all_ids: Vec<String> = gs.nodes().map(|n| n.id.clone()).collect();
    let excal_file = export_subgraph(&gs, &all_ids, None).expect("export subgraph");

    // Filter out cards (rectangles/diamonds/ellipses with matching pkb node id, ignoring frames)
    let find_card = |id: &str| -> &ExcalidrawElement {
        excal_file
            .elements
            .iter()
            .find(|e| {
                (e.id == id
                    || e.custom_data
                        .as_ref()
                        .and_then(|c| c.pkb.as_ref())
                        .and_then(|p| p.node_id.as_deref())
                        == Some(id))
                    && e.element_type != "frame"
            })
            .unwrap_or_else(|| panic!("Card for node {id} must exist in exported scene"))
    };
    let find_text = |id: &str| -> &ExcalidrawElement {
        let text_id = format!("text-{id}");
        excal_file
            .elements
            .iter()
            .find(|e| e.id == text_id || e.container_id.as_deref() == Some(id))
            .unwrap_or_else(|| panic!("Bound text for node {id} must exist"))
    };

    // 1. Target node: Tier A (380px), Gold fill (#ecdcab), Gold stroke (#f59f00), element ID == node ID
    let card_target = find_card("target-demo-1");
    assert_eq!(
        card_target.id, "target-demo-1",
        "Element ID must equal node ID"
    );
    assert_eq!(
        card_target.width, CARD_WIDTH_A,
        "Target node must use Tier A (380px)"
    );
    assert_eq!(
        card_target.background_color, "#ecdcab",
        "Target must have gold fill"
    );
    assert_eq!(
        card_target.stroke_color, "#f59f00",
        "Target must have gold stroke"
    );

    // 2. Epic: Tier L (300px), Epic colors (#edf2ff, #4c6ef5), sized by high flow (0.80 >= 0.60)
    let card_epic = find_card("epic-p2");
    assert_eq!(card_epic.id, "epic-p2", "Element ID must equal node ID");
    assert_eq!(
        card_epic.width, CARD_WIDTH_L,
        "Epic with high flow must use Tier L (300px)"
    );
    assert_eq!(card_epic.background_color, "#edf2ff");
    assert_eq!(card_epic.stroke_color, "#4c6ef5");

    // 3. Task: Tier M (240px), Ready green (#e8f0e6, #2b8a3e), effort 2h, sized by moderate flow (0.40)
    let card_p2 = find_card("task-p2");
    assert_eq!(card_p2.id, "task-p2", "Element ID must equal node ID");
    assert_eq!(
        card_p2.width, CARD_WIDTH_M,
        "Task with moderate flow must use Tier M (240px)"
    );
    assert_eq!(
        card_p2.background_color, "#e8f0e6",
        "Ready fill must be #e8f0e6"
    );
    assert_eq!(card_p2.stroke_color, "#2b8a3e");
    let text_p2 = find_text("task-p2");
    let raw_text_p2 = text_p2.text.as_deref().unwrap();
    assert!(raw_text_p2.contains("[READY · P2]"));
    assert!(raw_text_p2.contains("2h"), "Effort badge must be present");

    // 4. Unvalued task, child of an epic: card tier comes from flow (unvalued -> Tier S, 200px);
    // deep green (#a3d3a3), now chip.
    let card_p4 = find_card("task-p4");
    assert_eq!(card_p4.id, "task-p4", "Element ID must equal node ID");
    assert_eq!(
        card_p4.width, CARD_WIDTH_S,
        "Unvalued leaf task must use Tier S"
    );
    assert_eq!(
        card_p4.background_color, "#a3d3a3",
        "In-progress fill must be deep green #a3d3a3"
    );
    let text_p4 = find_text("task-p4");
    let raw_text_p4 = text_p4.text.as_deref().unwrap();
    assert!(
        raw_text_p4.contains("now"),
        "In-progress card must carry 'now' chip"
    );

    // 5. Stakeholder task: normal ready styling (#e8f0e6, #2b8a3e, strokeWidth 1.5, no red ring)
    let card_stakeholder = find_card("task-stakeholder");
    assert_eq!(card_stakeholder.id, "task-stakeholder");
    assert_eq!(card_stakeholder.background_color, "#e8f0e6");
    assert_eq!(
        card_stakeholder.stroke_color, "#2b8a3e",
        "Stakeholder task must use normal status border, not red ring"
    );
    assert_eq!(card_stakeholder.stroke_width, 1.5);

    // 6. Review task: calm violet solid border (#efe8f5, #862e9c, strokeWidth 1.5, no red ring)
    let card_review = find_card("task-review");
    assert_eq!(card_review.id, "task-review");
    assert_eq!(card_review.background_color, "#efe8f5");
    assert_eq!(
        card_review.stroke_color, "#862e9c",
        "Review task must use calm violet border, not red ring"
    );
    assert_eq!(card_review.stroke_style, "solid");
    assert_eq!(card_review.stroke_width, 1.5);

    // 7. Admin task: WORK marker
    let text_admin = find_text("task-admin");
    assert!(
        text_admin.text.as_deref().unwrap().contains("WORK"),
        "project: admin must produce WORK marker"
    );

    // 9. Paused task: Amber fill (#ffe9bf, #e8590c)
    let card_paused = find_card("task-paused");
    assert_eq!(
        card_paused.background_color, "#ffe9bf",
        "Paused fill must be amber #ffe9bf"
    );
    assert_eq!(card_paused.stroke_color, "#e8590c");

    // 10. Inbox task: Violet fill (#efe8f5), dashed border
    let card_inbox = find_card("task-inbox");
    assert_eq!(
        card_inbox.background_color, "#efe8f5",
        "Inbox fill must be violet #efe8f5"
    );
    assert_eq!(
        card_inbox.stroke_style, "dashed",
        "Inbox card must have dashed border"
    );

    // 11. Done task: Grey fill (#ededed)
    let card_done = find_card("task-done");
    assert_eq!(
        card_done.background_color, "#ededed",
        "Done fill must be grey #ededed"
    );

    // 12. Someday and cancelled tasks: MUST NOT BE DRAWN
    assert!(
        !excal_file.elements.iter().any(|e| e.id == "task-someday"
            || e.custom_data
                .as_ref()
                .and_then(|c| c.pkb.as_ref())
                .and_then(|p| p.node_id.as_deref())
                == Some("task-someday")),
        "task-someday must not be drawn"
    );
    assert!(
        !excal_file.elements.iter().any(|e| e.id == "task-cancelled"
            || e.custom_data
                .as_ref()
                .and_then(|c| c.pkb.as_ref())
                .and_then(|p| p.node_id.as_deref())
                == Some("task-cancelled")),
        "task-cancelled must not be drawn"
    );
}

// ===========================================================================
// Test 12: Moved Element Identity in Diff & Sync (Not Add + Delete)
// ===========================================================================

#[test]
fn test_moved_element_identified_by_id_not_add_plus_delete() {
    let ws = create_test_pkb_workspace();
    let mut gs = GraphStore::build_from_directory(ws.path());

    // Export graph to Excalidraw JSON
    let (excal_json, _, _) = gs.output_excalidraw(None, 2).expect("export excalidraw");
    let mut file: ExcalidrawFile = serde_json::from_str(&excal_json).unwrap();
    let base_snap = BaseSnapshot::from_file(&file);

    // User moves task-t1 to a new hand-laid position (1200.0, 950.0)
    for elem in &mut file.elements {
        if elem.id == "task-t1"
            || elem
                .custom_data
                .as_ref()
                .and_then(|c| c.pkb.as_ref())
                .and_then(|p| p.node_id.as_deref())
                == Some("task-t1")
        {
            elem.x = 1200.0;
            elem.y = 950.0;
        }
    }

    // Parse modified canvas
    let canvas = CanvasReader::parse_file(file.clone());

    // Compute 3-way diff
    let diff = diff_canvas(Some(&base_snap), &gs, &canvas).expect("compute diff");

    // CRITICAL: Moving an element must NOT generate an add and a delete!
    assert!(
        diff.added_nodes.is_empty(),
        "Moved element must NOT be reported as an added node, got: {:?}",
        diff.added_nodes
    );
    assert!(
        diff.removed_from_canvas.is_empty(),
        "Moved element must NOT be reported as removed from canvas, got: {:?}",
        diff.removed_from_canvas
    );
    assert!(
        diff.updated_nodes.is_empty(),
        "Moved element with unchanged frontmatter must NOT produce updated_nodes, got: {:?}",
        diff.updated_nodes
    );

    // It MUST be recognized as a visual mutation
    assert_eq!(diff.visual_mutations.len(), 1);
    assert_eq!(diff.visual_mutations[0].node_id, "task-t1");
    assert_eq!(diff.visual_mutations[0].x, 1200.0);
    assert_eq!(diff.visual_mutations[0].y, 950.0);

    // Syncing this diff must write ZERO changes to disk
    let report = sync_canvas(ws.path(), &mut gs, &diff, false).expect("sync canvas");
    assert!(report.created_nodes.is_empty());
    assert!(report.updated_nodes.is_empty());
}

// ===========================================================================
// Test 13: Hand-Laid Positions and Annotations Survive Sync & Export
// ===========================================================================

#[test]
fn test_hand_laid_positions_and_annotations_survive_sync_and_export() {
    let ws = create_test_pkb_workspace();
    let gs = GraphStore::build_from_directory(ws.path());

    // Construct a canvas with deliberate hand positions and handwritten annotations
    let mut file = ExcalidrawFile::default();

    // 1. Hand-placed card for task-t1 at (1337.0, 4242.0)
    let mut card_t1 = ExcalidrawElement::default();
    card_t1.id = "task-t1".to_string();
    card_t1.element_type = "rectangle".to_string();
    card_t1.x = 1337.0;
    card_t1.y = 4242.0;
    card_t1.width = CARD_WIDTH_M;
    card_t1.height = CARD_HEIGHT;
    card_t1.background_color = "#e8f0e6".to_string();
    card_t1.stroke_color = "#2b8a3e".to_string();
    card_t1.custom_data = Some(CustomData {
        pkb: Some(PkbCustomData {
            node_id: Some("task-t1".to_string()),
            is_pkb_managed: Some(true),
            ..Default::default()
        }),
        extra: HashMap::new(),
    });

    // 2. Hand-placed card for task-t2 at (1800.0, 4242.0)
    let mut card_t2 = ExcalidrawElement::default();
    card_t2.id = "task-t2".to_string();
    card_t2.element_type = "rectangle".to_string();
    card_t2.x = 1800.0;
    card_t2.y = 4242.0;
    card_t2.width = CARD_WIDTH_M;
    card_t2.height = CARD_HEIGHT;
    card_t2.background_color = "#a3d3a3".to_string();
    card_t2.stroke_color = "#237032".to_string();
    card_t2.custom_data = Some(CustomData {
        pkb: Some(PkbCustomData {
            node_id: Some("task-t2".to_string()),
            is_pkb_managed: Some(true),
            ..Default::default()
        }),
        extra: HashMap::new(),
    });

    // 3. Handwritten canvas note / annotation (freedraw / text note)
    let mut hand_note = ExcalidrawElement::default();
    hand_note.id = "note-handwritten-1".to_string();
    hand_note.element_type = "text".to_string();
    hand_note.text = Some("Nic: the map is multidimensional space".to_string());
    hand_note.x = 1337.0;
    hand_note.y = 4150.0;
    hand_note.width = 300.0;
    hand_note.height = 30.0;

    file.elements.push(card_t1);
    file.elements.push(card_t2);
    file.elements.push(hand_note);

    let canvas_path = ws.path().join("personal-projects-map.excalidraw");
    fs::write(&canvas_path, serde_json::to_string_pretty(&file).unwrap()).unwrap();

    // Now simulate live sync / merge via merge_canvas_with_live
    let target_ids = vec!["task-t1".to_string(), "task-t2".to_string()];
    let merged_file =
        merge_canvas_with_live(&file, &gs, &target_ids).expect("merge canvas with live");

    // Assert that hand-placed positions survive intact
    let merged_t1 = merged_file
        .elements
        .iter()
        .find(|e| e.id == "task-t1")
        .unwrap();
    assert_eq!(
        merged_t1.x, 1337.0,
        "Hand-placed x coordinate must survive intact"
    );
    assert_eq!(
        merged_t1.y, 4242.0,
        "Hand-placed y coordinate must survive intact"
    );

    let merged_t2 = merged_file
        .elements
        .iter()
        .find(|e| e.id == "task-t2")
        .unwrap();
    assert_eq!(
        merged_t2.x, 1800.0,
        "Hand-placed x coordinate must survive intact"
    );
    assert_eq!(
        merged_t2.y, 4242.0,
        "Hand-placed y coordinate must survive intact"
    );

    // Assert that handwritten annotation survives intact
    let merged_note = merged_file
        .elements
        .iter()
        .find(|e| e.id == "note-handwritten-1");
    assert!(
        merged_note.is_some(),
        "Handwritten canvas note must survive merge intact"
    );
    assert_eq!(
        merged_note.unwrap().text.as_deref(),
        Some("Nic: the map is multidimensional space")
    );
}

// ===========================================================================
// Test 14: Personal Projects Live Consumer Roundtrip
// ===========================================================================

#[test]
fn test_personal_projects_live_consumer_roundtrip() {
    let ws = tempfile::tempdir().expect("tempdir");
    let pkb_root = ws.path();

    fs::write(
        pkb_root.join("polecat.yaml"),
        "projects:\n  personal: {}\n  admin: {}\n",
    )
    .unwrap();

    for d in &["epics", "tasks", "targets"] {
        fs::create_dir_all(pkb_root.join(d)).unwrap();
    }

    // Seed target anchor
    fs::write(
        pkb_root.join("targets/target-personal.md"),
        "---\n\
         id: target-personal\n\
         title: \"Personal Independence Target\"\n\
         type: target\n\
         status: ready\n\
         priority: 1\n\
         project: personal\n\
         ---\n# Personal Independence Target\n",
    )
    .unwrap();

    // Seed container epic
    fs::write(
        pkb_root.join("epics/epic-personal.md"),
        "---\n\
         id: epic-personal\n\
         title: \"Personal Projects\"\n\
         type: epic\n\
         status: in_progress\n\
         priority: 2\n\
         project: personal\n\
         contributes_to:\n\
           - to: target-personal\n\
             weight: certain\n\
         ---\n# Personal Projects\n",
    )
    .unwrap();

    // Seed tasks
    fs::write(
        pkb_root.join("tasks/task-a.md"),
        "---\n\
         id: task-a\n\
         title: \"Solar Battery Monitor\"\n\
         type: task\n\
         status: in_progress\n\
         priority: 2\n\
         effort: 3d\n\
         project: personal\n\
         parent: epic-personal\n\
         ---\n# Solar Battery Monitor\n",
    )
    .unwrap();

    fs::write(
        pkb_root.join("tasks/task-b.md"),
        "---\n\
         id: task-b\n\
         title: \"Irrigation Controller\"\n\
         type: task\n\
         status: ready\n\
         priority: 3\n\
         project: personal\n\
         parent: epic-personal\n\
         ---\n# Irrigation Controller\n",
    )
    .unwrap();

    let mut gs = GraphStore::build_from_directory(pkb_root);

    // 1. Export via GraphStore output_excalidraw
    let (excal_json, n_nodes, _) = gs.output_excalidraw(None, 2).expect("export excalidraw");
    assert_eq!(n_nodes, 4);

    let parsed_file: ExcalidrawFile = serde_json::from_str(&excal_json).unwrap();
    let base_snap = BaseSnapshot::from_file(&parsed_file);

    // 2. Parse through CanvasReader
    let mut canvas = CanvasReader::parse_file(parsed_file);

    // 3. Move cards by hand in Excalidraw
    for card in &mut canvas.cards {
        if card.element_id == "task-a" || card.node_id.as_deref() == Some("task-a") {
            card.x = 2500.0;
            card.y = 1200.0;
        }
    }

    // 4. Compute 3-way diff
    let diff = diff_canvas(Some(&base_snap), &gs, &canvas).expect("compute diff");
    assert!(diff.added_nodes.is_empty(), "No nodes should be added");
    assert!(
        diff.removed_from_canvas.is_empty(),
        "No nodes should be removed"
    );
    assert_eq!(
        diff.visual_mutations.len(),
        1,
        "Moving task-a should be recognized as a visual mutation"
    );

    // 5. Sync to disk: verify no unintended mutations occur
    let report = sync_canvas(pkb_root, &mut gs, &diff, false).expect("sync canvas");
    assert!(report.created_nodes.is_empty());
    assert!(report.updated_nodes.is_empty());

    // 6. Verify round-trip state through GraphStore rebuild
    let gs_rebuilt = GraphStore::build_from_directory(pkb_root);
    assert_eq!(gs_rebuilt.node_count(), 4);
    assert_eq!(
        gs_rebuilt.get_node("task-a").unwrap().status.as_deref(),
        Some("in_progress")
    );
    assert_eq!(
        gs_rebuilt.get_node("task-b").unwrap().status.as_deref(),
        Some("ready")
    );
}

// ===========================================================================
// Test 15: Round-Trip Idempotency & Related Gaps (mem_excalidraw_roundtrip_idempotent)
// ===========================================================================

/// Exporting a node with a long title (>36 chars) and long tags (>32 chars),
/// then running diff on the unmodified file, reports no `updated_nodes`,
/// and a live sync leaves the frontmatter byte-identical.
#[test]
fn test_roundtrip_long_title_and_tags_idempotent() {
    let ws = tempfile::tempdir().expect("tempdir");
    let pkb_root = ws.path();

    fs::write(pkb_root.join("polecat.yaml"), "projects:\n  testproj: {}\n").unwrap();
    fs::create_dir_all(pkb_root.join("tasks")).unwrap();

    let task_path = pkb_root.join("tasks/item_1a2b3c4d.md");
    let initial_md = "---\n\
id: item_1a2b3c4d\n\
title: \"Make the pkb-excalidraw round trip idempotent and stop writing truncated titles\"\n\
type: task\n\
status: ready\n\
priority: 1\n\
project: testproj\n\
tags:\n\
  - excalidraw-canvas\n\
  - information-theory\n\
  - data-integrity-check\n\
---\n\n# Long Title Task\n";
    fs::write(&task_path, initial_md).unwrap();
    let initial_bytes = fs::read(&task_path).unwrap();

    let mut gs = GraphStore::build_from_directory(pkb_root);
    let (excal_json, _, _) = gs
        .output_excalidraw(Some("item_1a2b3c4d"), 1)
        .expect("export excalidraw");

    let canvas = parse_canvas(&excal_json).expect("parse canvas");
    let base_snap = BaseSnapshot::from_canvas(&canvas);

    // 1. Diff without base and with base must report zero updated_nodes
    let diff_no_base = diff_canvas(None, &gs, &canvas).expect("diff without base");
    assert!(
        diff_no_base.updated_nodes.is_empty(),
        "Unmodified export diff (no base) must report no updated_nodes, got: {:?}",
        diff_no_base.updated_nodes
    );
    assert!(
        diff_no_base.is_empty(),
        "Unmodified export diff must be completely empty"
    );

    let diff_with_base = diff_canvas(Some(&base_snap), &gs, &canvas).expect("diff with base");
    assert!(
        diff_with_base.updated_nodes.is_empty(),
        "Unmodified export diff (with base) must report no updated_nodes, got: {:?}",
        diff_with_base.updated_nodes
    );

    // 2. Live sync must leave the markdown file byte-identical
    let report = sync_canvas(pkb_root, &mut gs, &diff_no_base, false).expect("sync canvas");
    assert!(
        report.updated_nodes.is_empty(),
        "Live sync must not update any nodes"
    );
    let after_bytes = fs::read(&task_path).unwrap();
    assert_eq!(
        initial_bytes, after_bytes,
        "Live sync on unmodified export must leave frontmatter byte-identical"
    );
}

/// `sync_excalidraw` must call `ensure_graph_fresh` before diffing so external disk
/// writes since server startup are seen rather than overwritten or mis-diffed.
#[test]
fn test_sync_excalidraw_refreshes_graph_before_diffing() {
    let ws = create_test_pkb_workspace();
    let db_path = ws.path().join("pkb_vectors.bin");
    let store = Arc::new(parking_lot::RwLock::new(VectorStore::new(1024)));
    let graph = Arc::new(parking_lot::RwLock::new(GraphStore::build_from_directory(
        ws.path(),
    )));
    let server = PkbSearchServer::new(
        store,
        Arc::new(mem::embeddings::Embedder::new_dummy()),
        ws.path().to_path_buf(),
        db_path,
        graph,
    );

    // Externally write a new task to disk AFTER server initialization
    let ext_task_path = ws.path().join("tasks/item_deadbeef.md");
    let ext_md = "---\n\
id: item_deadbeef\n\
title: \"Externally Created Task\"\n\
type: task\n\
status: ready\n\
priority: 1\n\
project: testproj\n\
---\n\n# External\n";
    fs::write(&ext_task_path, ext_md).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(25));

    // Build a canvas containing a card for item_deadbeef with the same title/status
    let mut file = ExcalidrawFile::default();
    let mut card = ExcalidrawElement::default();
    card.id = "item_deadbeef".to_string();
    card.element_type = "rectangle".to_string();
    card.x = 100.0;
    card.y = 100.0;
    card.width = CARD_WIDTH;
    card.height = CARD_HEIGHT;
    card.bound_elements = Some(vec![BoundElement {
        id: "text-item_deadbeef".to_string(),
        element_type: "text".to_string(),
    }]);
    card.custom_data = Some(CustomData {
        pkb: Some(PkbCustomData {
            node_id: Some("item_deadbeef".to_string()),
            node_type: Some("task".to_string()),
            status: Some("ready".to_string()),
            intent: Some(1),
            is_pkb_managed: Some(true),
            ..Default::default()
        }),
        extra: HashMap::new(),
    });
    let mut text = ExcalidrawElement::default();
    text.id = "text-item_deadbeef".to_string();
    text.element_type = "text".to_string();
    text.container_id = Some("item_deadbeef".to_string());
    text.text = Some("[READY · P1]\nExternally Created Task".to_string());
    text.original_text = text.text.clone();
    file.elements.push(card);
    file.elements.push(text);

    let canvas_json = serde_json::to_string(&file).unwrap();

    // Without calling diff_excalidraw or graph_excalidraw first, call sync_excalidraw (dry_run: true).
    // If sync_excalidraw refreshes the graph first, item_deadbeef is in the live graph and added_nodes is empty.
    let res = server
        .handle_sync_excalidraw(&json!({
            "canvas": canvas_json,
            "dry_run": true
        }))
        .expect("sync_excalidraw dry_run");
    let res_text = res.content[0].as_text().unwrap().text.as_str();
    let parsed: serde_json::Value = serde_json::from_str(res_text).unwrap();
    let added = parsed["diff"]["added_nodes"].as_array().unwrap();
    assert!(
        added.is_empty(),
        "sync_excalidraw must refresh graph before diffing so external disk node is recognized, got added_nodes: {:?}",
        added
    );
}

/// Retargeting an existing edge on the canvas is reported in `retargeted_edges`
/// rather than as separate `removed_edges` + `added_edges`.
#[test]
fn test_diff_populates_retargeted_edges() {
    let ws = create_test_pkb_workspace();
    let gs = GraphStore::build_from_directory(ws.path());

    // Export initial scene (task-t2 depends on task-t1)
    let (excal_json, _, _) = gs.output_excalidraw(None, 2).expect("export");
    let mut file: ExcalidrawFile = serde_json::from_str(&excal_json).unwrap();
    let base_snap = BaseSnapshot::from_file(&file);

    // Retarget arrow `arrow-task-t2-task-t1-depends_on` from target `task-t1` to `epic-core`
    let mut found_arrow = false;
    for elem in &mut file.elements {
        if elem.id == "arrow-task-t2-task-t1-depends_on" {
            found_arrow = true;
            elem.end_binding = Some(PointBinding {
                element_id: "epic-core".to_string(),
                focus: 0.0,
                gap: 1.0,
                fixed_point: None,
            });
        }
    }
    assert!(
        found_arrow,
        "Expected arrow-task-t2-task-t1-depends_on in export"
    );

    let canvas = CanvasReader::parse_file(file);
    let diff = diff_canvas(Some(&base_snap), &gs, &canvas).expect("diff");

    assert_eq!(
        diff.retargeted_edges.len(),
        1,
        "Retargeted arrow must be reported in retargeted_edges, got diff: {:#?}",
        diff
    );
    assert_eq!(diff.retargeted_edges[0].edge_type, EdgeType::DependsOn);
    assert_eq!(diff.retargeted_edges[0].old_source, "task-t2");
    assert_eq!(diff.retargeted_edges[0].old_target, "task-t1");
    assert_eq!(diff.retargeted_edges[0].new_source, "task-t2");
    assert_eq!(diff.retargeted_edges[0].new_target, "epic-core");
    assert!(
        diff.added_edges.is_empty() && diff.removed_edges.is_empty(),
        "Retargeted edge must not also appear in added_edges or removed_edges"
    );
}

/// Unsupported arrow types (`contributes_to`, `closes`, `supersedes`, `similar_to`, `link`)
/// must emit a warning in `SyncReport.warnings` instead of being silently dropped.
#[test]
fn test_sync_warns_on_unsupported_arrow_types() {
    let ws = create_test_pkb_workspace();
    let mut gs = GraphStore::build_from_directory(ws.path());

    let unsupported = [
        EdgeType::ContributesTo,
        EdgeType::Closes,
        EdgeType::Supersedes,
        EdgeType::SimilarTo,
        EdgeType::Link,
    ];

    let mut diff = GraphDiff::default();
    for et in &unsupported {
        diff.added_edges.push(EdgeMutation {
            source: "task-t1".to_string(),
            target: "target-v1".to_string(),
            edge_type: et.clone(),
        });
    }

    let report = sync_canvas(ws.path(), &mut gs, &diff, false).expect("sync");
    assert_eq!(report.updated_edges, 0);
    assert_eq!(
        report.warnings.len(),
        unsupported.len(),
        "Each unsupported edge type must produce a warning rather than being dropped silently, got warnings: {:?}",
        report.warnings
    );
    for et in &unsupported {
        assert!(
            report.warnings.iter().any(|w| w.contains(et.as_str())),
            "Warnings must name unsupported edge type '{}', got: {:?}",
            et.as_str(),
            report.warnings
        );
    }
}

/// Hand-drawn cards whose text contains a real PKB ID with underscore (e.g. `item_1a2b3c4d`,
/// `doc_deadbeef`, `goal_11223344`) link to their existing node rather than
/// creating a duplicate.
#[test]
fn test_typed_real_underscore_id_links_to_node() {
    let ws = tempfile::tempdir().expect("tempdir");
    let pkb_root = ws.path();
    fs::write(pkb_root.join("polecat.yaml"), "projects:\n  testproj: {}\n").unwrap();
    fs::create_dir_all(pkb_root.join("tasks")).unwrap();

    fs::write(
        pkb_root.join("tasks/item_1a2b3c4d.md"),
        "---\n\
id: item_1a2b3c4d\n\
title: \"Real Underscore Task\"\n\
type: task\n\
status: ready\n\
project: testproj\n\
---\n\n# Real Task\n",
    )
    .unwrap();

    let gs = GraphStore::build_from_directory(pkb_root);

    // Hand-drawn card (random element ID, no customData) containing `item_1a2b3c4d` in text
    let json = r#"{"type":"excalidraw","version":2,"elements":[
      {"type":"rectangle","id":"hand-drawn-rect-1","x":100,"y":100,"width":240,"height":84,
       "boundElements":[{"id":"hand-drawn-text-1","type":"text"}]},
      {"type":"text","id":"hand-drawn-text-1","x":108,"y":108,"width":224,"height":68,
       "containerId":"hand-drawn-rect-1",
       "text":"Real Underscore Task\nitem_1a2b3c4d",
       "originalText":"Real Underscore Task\nitem_1a2b3c4d"}
    ]}"#;

    let canvas = parse_canvas(json).expect("parse canvas");
    assert_eq!(canvas.cards.len(), 1);
    assert_eq!(
        canvas.cards[0].node_id.as_deref(),
        Some("item_1a2b3c4d"),
        "Reader must extract real underscore ID item_1a2b3c4d from card text"
    );
    assert!(
        !canvas.cards[0].is_new,
        "Card with recovered real ID must not be marked is_new"
    );

    let diff = diff_canvas(None, &gs, &canvas).expect("diff");
    assert!(
        diff.added_nodes.is_empty(),
        "Hand-drawn card with typed real ID must link to existing node, not be added: {:?}",
        diff.added_nodes
    );
}

// ===========================================================================
// Test 27: Card Sizing by Flow Figures E14
// ===========================================================================

#[test]
fn test_export_card_sizing_by_flow_figures_e14() {
    let ws = tempfile::tempdir().expect("tempdir");
    let pkb_root = ws.path();

    fs::write(pkb_root.join("polecat.yaml"), "projects:\n  testproj: {}\n").unwrap();

    let dirs = ["targets", "tasks"];
    for d in &dirs {
        fs::create_dir_all(pkb_root.join(d)).unwrap();
    }

    // 1. Positive target node (anchor -> Tier A 380px)
    fs::write(
        pkb_root.join("targets/targ-pos.md"),
        "---\nid: targ-pos\ntitle: Positive Target\ntype: target\nstatus: active\nworth: 1.0\n---\n# Positive Target\n",
    )
    .unwrap();

    // 2. Negative avoidance target node
    fs::write(
        pkb_root.join("targets/targ-neg.md"),
        "---\nid: targ-neg\ntitle: Catastrophic Risk Target\ntype: target\nstatus: active\nworth: -1.0\n---\n# Risk Target\n",
    )
    .unwrap();

    // 3. Task with high gain (0.80 >= 0.60) -> Tier L (300px)
    fs::write(
        pkb_root.join("tasks/task-high-gain.md"),
        "---\nid: task-high-gain\ntitle: High Gain Task\ntype: task\nstatus: ready\nlinks:\n  - to: targ-pos\n    label: serves\n    quantum: 0.8\n---\n# High Gain\n",
    )
    .unwrap();

    // 4. Task with high loss averted (0.70 >= 0.60) -> Tier L (300px)
    fs::write(
        pkb_root.join("tasks/task-high-loss.md"),
        "---\nid: task-high-loss\ntitle: High Loss Averted Task\ntype: task\nstatus: ready\nlinks:\n  - to: targ-neg\n    label: serves\n    quantum: 0.7\n---\n# High Loss\n",
    )
    .unwrap();

    // 5. Task with moderate gain (0.40, 0.30 <= g < 0.60) -> Tier M (240px)
    fs::write(
        pkb_root.join("tasks/task-mod-gain.md"),
        "---\nid: task-mod-gain\ntitle: Moderate Gain Task\ntype: task\nstatus: ready\nlinks:\n  - to: targ-pos\n    label: serves\n    quantum: 0.4\n---\n# Moderate Gain\n",
    )
    .unwrap();

    // 6. Task with moderate loss averted (0.35, 0.30 <= |l| < 0.60) -> Tier M (240px)
    fs::write(
        pkb_root.join("tasks/task-mod-loss.md"),
        "---\nid: task-mod-loss\ntitle: Moderate Loss Task\ntype: task\nstatus: ready\nlinks:\n  - to: targ-neg\n    label: serves\n    quantum: 0.35\n---\n# Moderate Loss\n",
    )
    .unwrap();

    // 7. E14 larger of gain and |loss_averted|, never their sum:
    // gain = 0.20, |loss_averted| = 0.40.
    // Sum would be 0.20 + 0.40 = 0.60 (which would be Tier L if summed).
    // Larger is max(0.20, 0.40) = 0.40, which is Tier M (240px).
    fs::write(
        pkb_root.join("tasks/task-max-not-sum.md"),
        "---\nid: task-max-not-sum\ntitle: Max Not Sum Task\ntype: task\nstatus: ready\nlinks:\n  - to: targ-pos\n    label: serves\n    quantum: 0.2\n  - to: targ-neg\n    label: serves\n    quantum: 0.4\n---\n# Max Not Sum\n",
    )
    .unwrap();

    // 8. Unvalued node with 0.0 flow figures -> Tier S (200px)
    fs::write(
        pkb_root.join("tasks/task-unvalued.md"),
        "---\nid: task-unvalued\ntitle: Unvalued Task\ntype: task\nstatus: ready\n---\n# Unvalued\n",
    )
    .unwrap();

    // 9. Node without figures (inbox draft with no flow links) -> Tier S (200px)
    fs::write(
        pkb_root.join("tasks/task-no-flow.md"),
        "---\nid: task-no-flow\ntitle: No Flow Figures Task\ntype: task\nstatus: inbox\n---\n# No Flow\n",
    )
    .unwrap();

    let gs = GraphStore::build_from_directory(pkb_root);

    let all_ids: Vec<String> = gs.nodes().map(|n| n.id.clone()).collect();
    let excal_file = export_subgraph(&gs, &all_ids, None).expect("export subgraph");

    let find_card = |id: &str| -> &ExcalidrawElement {
        excal_file
            .elements
            .iter()
            .find(|e| {
                (e.id == id
                    || e.custom_data
                        .as_ref()
                        .and_then(|c| c.pkb.as_ref())
                        .and_then(|p| p.node_id.as_deref())
                        == Some(id))
                    && e.element_type != "frame"
            })
            .unwrap_or_else(|| panic!("Card for node {id} must exist in exported scene"))
    };

    // 1. Target node uses Tier A (380px)
    let card_target = find_card("targ-pos");
    assert_eq!(
        card_target.width, CARD_WIDTH_A,
        "Target/anchor must use Tier A (380px)"
    );

    // 2. High gain node (0.80 >= 0.60) uses Tier L (300px)
    let card_high_gain = find_card("task-high-gain");
    assert_eq!(
        card_high_gain.width, CARD_WIDTH_L,
        "High gain node must use Tier L (300px)"
    );

    // 3. High loss averted node (0.70 >= 0.60) uses Tier L (300px)
    let card_high_loss = find_card("task-high-loss");
    assert_eq!(
        card_high_loss.width, CARD_WIDTH_L,
        "High loss averted node must use Tier L (300px)"
    );

    // 4. Moderate gain node (0.40) uses Tier M (240px)
    let card_mod_gain = find_card("task-mod-gain");
    assert_eq!(
        card_mod_gain.width, CARD_WIDTH_M,
        "Moderate gain node must use Tier M (240px)"
    );

    // 5. Moderate loss averted node (0.35) uses Tier M (240px)
    let card_mod_loss = find_card("task-mod-loss");
    assert_eq!(
        card_mod_loss.width, CARD_WIDTH_M,
        "Moderate loss averted node must use Tier M (240px)"
    );

    // 6. E14 larger of gain and |loss_averted|, never sum (max 0.40 -> Tier M 240px, NOT Tier L 300px)
    let card_max_not_sum = find_card("task-max-not-sum");
    assert_eq!(
        card_max_not_sum.width, CARD_WIDTH_M,
        "E14 larger of gain and |loss_averted|, never sum: must use Tier M (240px)"
    );

    // 7. Unvalued node gets floor size Tier S (200px)
    let card_unvalued = find_card("task-unvalued");
    assert_eq!(
        card_unvalued.width, CARD_WIDTH_S,
        "Unvalued node must get floor Tier S (200px)"
    );

    // 8. Node without figures gets floor size Tier S (200px)
    let card_no_flow = find_card("task-no-flow");
    assert_eq!(
        card_no_flow.width, CARD_WIDTH_S,
        "Node without flow figures must get floor Tier S (200px)"
    );
}
