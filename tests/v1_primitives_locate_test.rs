//! Regression test suite for the clean-break 8-primitive schema, load-time normalizer,
//! open-ended finite `worth`, `locate()`, `upsert_section()`, and `log`-only `append`.

use mem::embeddings::Embedder;
use mem::graph::{
    derive_tier, is_valid_node_type, parse_worth, validate_worth_value, CorpusTier, GraphNode,
    STRATEGIC_TARGET_TYPES, TASK_TYPES, VALID_NODE_TYPES,
};
use mem::graph_store::GraphStore;
use mem::lint::{lint_file, Diagnostic};
use mem::mcp_server::PkbSearchServer;
use mem::pkb::parse_file_relative;
use mem::vectordb::VectorStore;
use parking_lot::RwLock;
use rmcp::model::{CallToolResult, ErrorCode};
use serde_json::json;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

fn make_server(root: &Path) -> PkbSearchServer {
    std::fs::write(
        root.join("polecat.yaml"),
        "projects:\n  engineering: {}\n  research: {}\n",
    )
    .unwrap();
    let docs: Vec<_> = mem::pkb::scan_directory_all(root)
        .into_iter()
        .filter_map(|p| parse_file_relative(&p, root))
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

fn lint_markdown(content: &str) -> Vec<Diagnostic> {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("probe.md");
    std::fs::write(&p, content).unwrap();
    lint_file(&p, false, None, None, None).diagnostics
}

fn structured(res: CallToolResult) -> serde_json::Value {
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

#[test]
fn test_eight_canonical_primitives_only() {
    let expected: BTreeSet<&str> = [
        "index",
        "knowledge",
        "work",
        "workflow",
        "contact",
        "task",
        "target",
        "log",
    ]
    .into_iter()
    .collect();
    let actual: BTreeSet<&str> = VALID_NODE_TYPES.iter().copied().collect();
    assert_eq!(
        actual, expected,
        "VALID_NODE_TYPES must be strictly the 8 canonical primitives"
    );
    assert_eq!(VALID_NODE_TYPES.len(), 8);

    for t in &expected {
        assert!(
            is_valid_node_type(t),
            "canonical primitive {t} must be valid"
        );
    }

    for legacy in [
        "note",
        "memory",
        "insight",
        "observation",
        "document",
        "reference",
        "review",
        "case",
        "spec",
        "prototype",
        "template",
        "pr",
        "learn",
        "goal",
        "capability",
        "epic",
        "bug",
        "feature",
        "action",
        "subproject",
        "milestone",
        "project",
        "daily",
        "session-log",
        "transcript",
        "verbatim-log",
        "audit-report",
    ] {
        assert!(
            !is_valid_node_type(legacy),
            "legacy type '{legacy}' must NOT be in canonical VALID_NODE_TYPES"
        );
    }

    assert_eq!(TASK_TYPES, &["task"]);
    assert_eq!(STRATEGIC_TARGET_TYPES, &["target"]);
}

#[test]
fn test_load_time_normalizer_maps_all_legacy_types_deterministically() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    let expected_mappings: Vec<(&str, &str)> = vec![
        ("index", "index"),
        ("knowledge", "knowledge"),
        ("note", "knowledge"),
        ("memory", "knowledge"),
        ("insight", "knowledge"),
        ("observation", "knowledge"),
        ("reference", "knowledge"),
        ("prototype", "knowledge"),
        ("work", "work"),
        ("document", "work"),
        ("review", "work"),
        ("case", "work"),
        ("spec", "work"),
        ("audit-report", "work"),
        ("workflow", "workflow"),
        ("template", "workflow"),
        ("contact", "contact"),
        ("task", "task"),
        ("pr", "task"),
        ("learn", "task"),
        ("epic", "task"),
        ("bug", "task"),
        ("feature", "task"),
        ("action", "task"),
        ("subproject", "task"),
        ("milestone", "task"),
        ("project", "task"),
        ("target", "target"),
        ("goal", "target"),
        ("capability", "target"),
        ("log", "log"),
        ("daily", "log"),
        ("session-log", "log"),
        ("transcript", "log"),
        ("verbatim-log", "log"),
        ("meeting", "log"),
        ("archive", "log"),
    ];

    for (idx, (raw_type, expected_canonical)) in expected_mappings.iter().enumerate() {
        let path = root.join(format!("doc_{idx}_{raw_type}.md"));
        let content = format!(
            "---\nid: doc-{idx}\ntitle: Legacy {raw_type}\ntype: {raw_type}\n---\n\nBody text.\n"
        );
        std::fs::write(&path, content).unwrap();

        let doc = parse_file_relative(&path, root).expect("document parses");
        assert_eq!(
            doc.doc_type.as_deref(),
            Some(*expected_canonical),
            "PkbDocument::doc_type for raw '{raw_type}' must normalize to '{expected_canonical}'"
        );

        let node = GraphNode::from_pkb_document(&doc);
        assert_eq!(
            node.node_type.as_deref(),
            Some(*expected_canonical),
            "GraphNode::node_type for raw '{raw_type}' must normalize to '{expected_canonical}'"
        );
        assert_eq!(
            node.raw_node_type.as_deref(),
            Some(*raw_type),
            "GraphNode::raw_node_type must preserve '{raw_type}'"
        );
    }

    let legacy_work_tmpl = root.join("doc_work_genre_template.md");
    std::fs::write(
        &legacy_work_tmpl,
        "---\nid: doc-work-tmpl\ntitle: Legacy Work Template\ntype: work\ngenre: template\n---\n\nBody text.\n",
    )
    .unwrap();
    let doc = parse_file_relative(&legacy_work_tmpl, root).expect("document parses");
    assert_eq!(
        doc.doc_type.as_deref(),
        Some("workflow"),
        "PkbDocument::doc_type for type: work + genre: template must normalize to 'workflow'"
    );
    let node = GraphNode::from_pkb_document(&doc);
    assert_eq!(
        node.node_type.as_deref(),
        Some("workflow"),
        "GraphNode::node_type for type: work + genre: template must normalize to 'workflow'"
    );
    assert_eq!(node.raw_node_type.as_deref(), Some("work"));
    assert!(
        node.parse_warnings.is_empty(),
        "type: work + genre: template should emit no parse warning: {:?}",
        node.parse_warnings
    );

    assert_eq!(derive_tier(Some("log"), None), CorpusTier::Log);
    assert_eq!(derive_tier(Some("knowledge"), None), CorpusTier::Knowledge);
    assert_eq!(derive_tier(Some("work"), None), CorpusTier::Knowledge);
    assert_eq!(derive_tier(Some("workflow"), None), CorpusTier::Knowledge);
    assert_eq!(derive_tier(Some("index"), None), CorpusTier::Knowledge);
    assert_eq!(
        derive_tier(Some("knowledge"), Some("archived")),
        CorpusTier::Archive
    );
}

#[test]
fn test_target_worth_accepts_any_finite_float_and_rejects_nonfinite() {
    for valid in [0.0, 1.0, -1.0, 1.5, -1.5, 6.0, 50.0, -10.0, 1000.0] {
        let parsed = parse_worth(&json!(valid))
            .unwrap_or_else(|e| panic!("worth={valid} must parse cleanly, got err: {e}"));
        assert_eq!(parsed, Some(valid));
        validate_worth_value(&json!(valid))
            .unwrap_or_else(|e| panic!("validate_worth_value({valid}) failed: {e}"));
    }
    assert_eq!(parse_worth(&json!("42.5")).unwrap(), Some(42.5));
    assert_eq!(parse_worth(&json!("high")).unwrap(), Some(0.60));

    assert!(parse_worth(&json!("not-a-worth")).is_err());
    assert!(parse_worth(&json!("NaN")).is_err());
    assert!(parse_worth(&json!("inf")).is_err());

    for valid_yaml in ["6.0", "50.0", "-10.0", "1.5", "-1.5", "high"] {
        let content = format!(
            "---\nid: targ-finite\ntitle: Finite Target\ntype: target\nworth: {valid_yaml}\n---\n\nBody.\n"
        );
        let diags = lint_markdown(&content);
        assert!(
            !diags.iter().any(|d| d.rule == "flow-worth-invalid"),
            "worth={valid_yaml} must not fail flow-worth-invalid: {diags:?}"
        );
    }

    for invalid_yaml in ["not_an_anchor", ".nan", ".inf", "-.inf"] {
        let content = format!(
            "---\nid: targ-bad\ntitle: Bad Target\ntype: target\nworth: {invalid_yaml}\n---\n\nBody.\n"
        );
        let diags = lint_markdown(&content);
        assert!(
            diags.iter().any(|d| d.rule == "flow-worth-invalid"),
            "worth={invalid_yaml} must trigger flow-worth-invalid: {diags:?}"
        );
    }
}

#[test]
fn test_work_uncapped_genre_consolidation_exclusion_and_contact_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let server = make_server(tmp.path());

    // 1. Work primitive accepts uncapped authored content (> 8,000 B) and optional genre
    let long_manuscript = "Authored manuscript paragraph.\n\n".repeat(400); // > 12,000 B
    assert!(long_manuscript.len() > 10_000);
    let create_work = server
        .dispatch_tool_sync(
            "create",
            &json!({
                "id": "work-grant-1",
                "title": "ARC Discovery Grant",
                "slug": "arc-discovery-grant",
                "type": "work",
                "genre": "grant",
                "body": long_manuscript,
            }),
        )
        .expect("uncapped work node with genre must create cleanly");
    let work_created = structured(create_work);
    assert_eq!(work_created["type"], "work");

    let doc_res = server
        .dispatch_tool_sync("get_document", &json!({ "id": "work-grant-1" }))
        .expect("get_document on work node");
    let doc_json = structured(doc_res);
    assert_eq!(doc_json["type"], "work");
    assert!(
        doc_json.get("immutable").is_none() && doc_json["frontmatter"].get("immutable").is_none(),
        "work nodes must not carry an immutable flag: {doc_json}"
    );
    assert_eq!(
        doc_json["frontmatter"]["genre"].as_str(),
        Some("grant"),
        "work node must preserve genre: {doc_json}"
    );

    // Automatic consolidation leaves authored work notes alone
    let mut upd_map = HashMap::new();
    upd_map.insert("body".to_string(), json!("Rewritten by auto-curator."));
    let mut updates = HashMap::new();
    updates.insert("work-grant-1".to_string(), upd_map);
    let consol_res = server.dispatch_tool_sync(
        "apply_consolidation_batch",
        &json!({
            "seed_id": "work-grant-1",
            "updates": updates,
            "dry_run": false,
        }),
    );
    assert!(
        consol_res.is_err(),
        "automatic consolidation must refuse work notes"
    );

    // Automatic consolidation also leaves workflow notes alone
    server
        .dispatch_tool_sync(
            "create",
            &json!({
                "id": "wf-consol-guard",
                "title": "Consolidation Guard Workflow",
                "slug": "consol-guard",
                "type": "workflow",
                "body": "Reusable workflow steps."
            }),
        )
        .expect("workflow node must create cleanly");
    let mut wf_upd_map = HashMap::new();
    wf_upd_map.insert("body".to_string(), json!("Rewritten by auto-curator."));
    let mut wf_updates = HashMap::new();
    wf_updates.insert("wf-consol-guard".to_string(), wf_upd_map);
    let wf_consol_res = server.dispatch_tool_sync(
        "apply_consolidation_batch",
        &json!({
            "seed_id": "wf-consol-guard",
            "updates": wf_updates,
            "dry_run": false,
        }),
    );
    assert!(
        wf_consol_res.is_err(),
        "automatic consolidation must refuse workflow notes"
    );

    // 2. Contact primitive routes to contacts/, stores details in body, and lints cleanly
    server
        .dispatch_tool_sync(
            "create",
            &json!({
                "id": "contact-ada",
                "title": "Ada Lovelace",
                "slug": "ada-lovelace",
                "type": "contact",
                "body": "Key research collaborator.\n\n- Email: ada@example.org\n- Org: Analytical Engines Ltd\n- Role: Chief Mathematician\n- Phone: +61-400-000-001\n- URL: https://example.org/ada\n"
            }),
        )
        .expect("contact node creation with body details must succeed");

    let contact_doc = structured(
        server
            .dispatch_tool_sync("get_document", &json!({ "id": "contact-ada" }))
            .unwrap(),
    );
    assert_eq!(contact_doc["type"], "contact");
    assert!(
        contact_doc.get("contact").is_none(),
        "get_document must not emit structured contact field: {contact_doc}"
    );
    assert!(
        contact_doc["body"]
            .as_str()
            .unwrap_or("")
            .contains("ada@example.org"),
        "contact details must live in markdown body: {contact_doc}"
    );

    let contact_path = mem::pkb::scan_directory_all(tmp.path())
        .into_iter()
        .find(|p| p.to_string_lossy().contains("contact-ada"))
        .expect("created contact file must exist");
    assert!(
        contact_path
            .strip_prefix(tmp.path())
            .unwrap()
            .starts_with("contacts"),
        "contact node must route to contacts/: {}",
        contact_path.display()
    );
    let raw_contact = std::fs::read_to_string(&contact_path).unwrap();
    let contact_diags = lint_markdown(&raw_contact);
    assert!(
        !contact_diags.iter().any(|d| d.rule == "fm-unknown-key"),
        "body-only contact note must not trigger fm-unknown-key: {contact_diags:?}"
    );

    // Legacy contact PII frontmatter keys trigger fm-unknown-key; role remains valid
    let legacy_contact = "---\nid: contact-legacy\ntitle: Legacy Contact\ntype: contact\nname: Ada\nkind: person\nemail: ada@example.org\norg: Analytical Engines\norganization: Analytical Engines\norganisation: Analytical Engines\naffiliation: Analytical Engines\nphone: +61-400-000-001\nurl: https://example.org/ada\nhandle: ada\norcid: 0000-0000-0000-0000\ncontact:\n  email: ada@example.org\nrole: Chief Mathematician\n---\n\nDetails.\n";
    let legacy_diags = lint_markdown(legacy_contact);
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
            legacy_diags
                .iter()
                .any(|d| d.rule == "fm-unknown-key" && d.message.contains(&format!("'{key}'"))),
            "expected fm-unknown-key for removed contact key '{key}', got: {legacy_diags:?}"
        );
    }
    assert!(
        !legacy_diags
            .iter()
            .any(|d| d.rule == "fm-unknown-key" && d.message.contains("'role'")),
        "role must remain a known frontmatter key: {legacy_diags:?}"
    );
}

#[test]
fn test_size_caps_on_index_and_knowledge_and_upsert_section_cas() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(
        root.join("notes/know-1.md"),
        "---\nid: know-1\ntitle: Core Knowledge\ntype: knowledge\nmodified: 2026-10-01T00:00:00Z\n---\n\n## Existing Section\nOriginal insight.\n\n## Keep Section\nMust stay untouched.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("notes/idx-1.md"),
        "---\nid: idx-1\ntitle: Root Index\ntype: index\nmodified: 2026-10-01T00:00:00Z\n---\n\n## Routes\n- [[know-1]]\n",
    )
    .unwrap();

    let server = make_server(root);

    // 1. Creating knowledge or index at <= 8,000 B succeeds; exceeding 8,000 B fails cleanly
    let ok_knowledge = "k".repeat(8000);
    server
        .dispatch_tool_sync(
            "create",
            &json!({
                "id": "know-8kb",
                "title": "8KB Knowledge",
                "slug": "know-8kb",
                "type": "knowledge",
                "body": ok_knowledge,
            }),
        )
        .expect("knowledge creation at 8000 B must succeed");

    let ok_index = "r".repeat(8000);
    server
        .dispatch_tool_sync(
            "create",
            &json!({
                "id": "idx-8kb",
                "title": "8KB Index",
                "slug": "idx-8kb",
                "type": "index",
                "body": ok_index,
            }),
        )
        .expect("index creation at 8000 B must succeed");

    let over_knowledge = "k".repeat(8001);
    assert!(
        server
            .dispatch_tool_sync(
                "create",
                &json!({
                    "id": "know-over",
                    "title": "Oversized Knowledge",
                    "slug": "oversized-know",
                    "type": "knowledge",
                    "body": over_knowledge,
                }),
            )
            .is_err(),
        "knowledge creation over 8000 B must be rejected"
    );

    let over_index = "r".repeat(8001);
    assert!(
        server
            .dispatch_tool_sync(
                "create",
                &json!({
                    "id": "idx-over",
                    "title": "Oversized Index",
                    "slug": "oversized-idx",
                    "type": "index",
                    "body": over_index,
                }),
            )
            .is_err(),
        "index creation over 8000 B must be rejected"
    );

    // 2. upsert_section rejects stale expected_modified without modifying disk
    let stale_err = server
        .dispatch_tool_sync(
            "upsert_section",
            &json!({
                "id": "know-1",
                "heading": "Existing Section",
                "content": "Should fail CAS.",
                "expected_modified": "2020-01-01T00:00:00Z",
            }),
        )
        .expect_err("stale expected_modified must reject upsert_section");
    assert_eq!(stale_err.code, ErrorCode::INVALID_PARAMS);
    assert!(std::fs::read_to_string(root.join("notes/know-1.md"))
        .unwrap()
        .contains("Original insight."));

    // 3. upsert_section updates existing heading with matching expected_modified and preserves other sections
    let update_res = structured(
        server
            .dispatch_tool_sync(
                "upsert_section",
                &json!({
                    "id": "know-1",
                    "heading": "Existing Section",
                    "content": "Updated insight.",
                    "expected_modified": "2026-10-01T00:00:00Z",
                }),
            )
            .expect("matching CAS upsert_section must succeed"),
    );
    let mod1 = update_res["modified"].as_str().unwrap().to_string();
    let on_disk = std::fs::read_to_string(root.join("notes/know-1.md")).unwrap();
    assert!(on_disk.contains("Updated insight."));
    assert!(!on_disk.contains("Original insight."));
    assert!(on_disk.contains("## Keep Section\nMust stay untouched."));

    // 4. upsert_section inserts new heading when absent
    let insert_res = structured(
        server
            .dispatch_tool_sync(
                "upsert_section",
                &json!({
                    "id": "know-1",
                    "heading": "New Findings",
                    "content": "Brand new section text.",
                    "expected_modified": mod1,
                }),
            )
            .expect("inserting missing section via upsert_section must succeed"),
    );
    let mod2 = insert_res["modified"].as_str().unwrap().to_string();
    let on_disk_2 = std::fs::read_to_string(root.join("notes/know-1.md")).unwrap();
    assert!(on_disk_2.contains("## New Findings\n\nBrand new section text."));

    // 5. upsert_section enforces <= 8,000 B cap on knowledge nodes
    let too_big = "x".repeat(8000);
    let cap_err = server
        .dispatch_tool_sync(
            "upsert_section",
            &json!({
                "id": "know-1",
                "heading": "New Findings",
                "content": too_big,
                "expected_modified": mod2,
            }),
        )
        .expect_err("knowledge upsert_section exceeding 8000 B must be rejected");
    assert_eq!(cap_err.code, ErrorCode::INVALID_PARAMS);
    assert!(std::fs::read_to_string(root.join("notes/know-1.md"))
        .unwrap()
        .contains("Brand new section text."));
}

#[test]
fn test_locate_traverses_index_routers_first_with_domain_and_headings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("engineering")).unwrap();
    std::fs::create_dir_all(root.join("research")).unwrap();

    // Engineering index router pointing to canonical target know-retry
    std::fs::write(
        root.join("engineering/idx-eng.md"),
        "---\nid: idx-eng\ntitle: Engineering Architecture Index\ntype: index\nproject: engineering\ntags: [router, engineering]\n---\n\n## Resilience & Retries\n- Exponential backoff policy and jitter rules -> [[know-retry]]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("engineering/know-retry.md"),
        "---\nid: know-retry\ntitle: Client Retry Standards\ntype: knowledge\nproject: engineering\nmodified: 2026-10-12T10:00:00Z\n---\n\n## Backoff Policy\nStart at 100ms.\n\n## Jitter Bounds\nFull jitter.\n",
    )
    .unwrap();

    // Research domain index + doc with similar phrasing to test domain filtering
    std::fs::write(
        root.join("research/idx-res.md"),
        "---\nid: idx-res\ntitle: Research Index\ntype: index\nproject: research\n---\n\n## Trials\n- Backoff study -> [[work-trial]]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("research/work-trial.md"),
        "---\nid: work-trial\ntitle: Field Trial Manuscript\ntype: work\ngenre: manuscript\nproject: research\n---\n\n## Methodology\nExponential backoff trial notes.\n",
    )
    .unwrap();

    let server = make_server(root);

    let res = structured(
        server
            .dispatch_tool_sync(
                "locate",
                &json!({
                    "query": "exponential backoff policy",
                    "domain": "engineering",
                }),
            )
            .expect("locate must succeed"),
    );

    assert_eq!(res["canonical_id"].as_str(), Some("know-retry"));
    let headings: Vec<&str> = res["headings"]
        .as_array()
        .expect("locate must return headings array")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        headings.contains(&"Backoff Policy") && headings.contains(&"Jitter Bounds"),
        "locate must return headings of canonical target, got: {headings:?}"
    );
    assert_eq!(res["modified"].as_str(), Some("2026-10-12T10:00:00Z"));
    let routed: Vec<&str> = res["routed_through"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        routed.contains(&"idx-eng"),
        "locate must traverse index router idx-eng first, got: {routed:?}"
    );
    assert!(
        !routed.contains(&"idx-res"),
        "domain='engineering' must exclude research router idx-res: {routed:?}"
    );
}

#[test]
fn test_append_restricted_exclusively_to_log_nodes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::create_dir_all(root.join("logs")).unwrap();
    std::fs::create_dir_all(root.join("tasks")).unwrap();

    let non_log_cases = [
        ("know-append", "knowledge", "notes/know-append.md"),
        ("idx-append", "index", "notes/idx-append.md"),
        ("work-append", "work", "notes/work-append.md"),
        ("contact-append", "contact", "notes/contact-append.md"),
        ("task-append", "task", "tasks/task-append.md"),
        ("target-append", "target", "tasks/target-append.md"),
        ("legacy-note-append", "note", "notes/legacy-note-append.md"),
    ];
    for (id, ty, rel) in &non_log_cases {
        std::fs::write(
            root.join(rel),
            format!("---\nid: {id}\ntitle: {id}\ntype: {ty}\n---\n\nInitial text.\n"),
        )
        .unwrap();
    }
    std::fs::write(
        root.join("logs/log-1.md"),
        "---\nid: log-1\ntitle: Daily Log\ntype: log\n---\n\nStarted day.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("logs/daily-legacy.md"),
        "---\nid: daily-legacy\ntitle: Legacy Daily\ntype: daily\n---\n\nMorning.\n",
    )
    .unwrap();

    let server = make_server(root);

    // Every non-log primitive must reject append via both MCP and document_crud
    for (id, ty, rel) in &non_log_cases {
        let abs = root.join(rel);
        let before = std::fs::read_to_string(&abs).unwrap();

        let mcp_err = server
            .dispatch_tool_sync(
                "append",
                &json!({ "id": id, "content": "Forbidden append." }),
            )
            .expect_err(&format!("MCP append must reject type '{ty}'"));
        assert_eq!(mcp_err.code, ErrorCode::INVALID_PARAMS);

        let crud_res =
            mem::document_crud::append_to_document(&abs, "Forbidden append.", None, None);
        assert!(
            crud_res.is_err(),
            "document_crud::append_to_document must reject type '{ty}'"
        );
        assert_eq!(
            std::fs::read_to_string(&abs).unwrap(),
            before,
            "rejected append must leave disk untouched for {id}"
        );
    }

    // Both canonical log and normalized legacy daily log accept append cleanly
    for (id, rel) in [
        ("log-1", "logs/log-1.md"),
        ("daily-legacy", "logs/daily-legacy.md"),
    ] {
        server
            .dispatch_tool_sync("append", &json!({ "id": id, "content": "Appended entry." }))
            .unwrap_or_else(|e| panic!("append must succeed on log '{id}': {e:?}"));
        let on_disk = std::fs::read_to_string(root.join(rel)).unwrap();
        assert!(on_disk.contains("Appended entry."));
    }
}
