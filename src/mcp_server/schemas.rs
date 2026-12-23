use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use rmcp::model::*;

use super::{
    PkbSearchServer, FEED_MAX_LIMIT, GET_BATCH_MAX_IDS, GOAL_TYPE_ENUM, LIST_DEFAULT_LIMIT,
    LIST_MAX_LIMIT, MAX_READ_MAX_BYTES, RESOLVE_MAX_IDS, SEARCH_MAX_LIMIT,
};

static PUBLISHED_TOOLS: OnceLock<Vec<Tool>> = OnceLock::new();
static ALL_TOOLS_BY_NAME: OnceLock<HashMap<String, Tool>> = OnceLock::new();
static PUBLISHED_TOOL_PROPS: OnceLock<HashMap<String, HashSet<String>>> = OnceLock::new();

fn link_item_schema() -> serde_json::Value {
    let stored_labels: Vec<&str> = crate::graph::LinkLabel::STORED
        .iter()
        .map(|l| l.as_str())
        .collect();
    serde_json::json!({
        "type": "object",
        "properties": {
            "to": { "type": "string" },
            "from": { "type": "string" },
            "label": { "type": "string", "enum": stored_labels },
            "effect": { "type": "string", "enum": ["helps", "harms"] },
            "quantum": { "type": "number" },
            "probability": { "type": "number" },
            "edge_type": { "type": "string" },
            "set_at": { "type": "string" }
        }
    })
}

fn insert_work_and_role_props(props: &mut serde_json::Map<String, serde_json::Value>) {
    let extra = serde_json::json!({
        "genre": { "type": "string", "description": "Subtype (e.g. template, spec, daily)" },
        "role": { "type": "string" }
    });
    if let Some(obj) = extra.as_object() {
        for (k, v) in obj {
            props.insert(k.clone(), v.clone());
        }
    }
}

fn export_graph_node_item_schema() -> serde_json::Value {
    let mut props = serde_json::Map::new();
    let core = serde_json::json!({
        "id": { "type": "string" },
        "path": { "type": "string" },
        "label": { "type": "string" },
        "tags": { "type": "array", "items": { "type": "string" } },
        "node_type": { "type": ["string", "null"] },
        "raw_node_type": { "type": ["string", "null"] },
        "status": { "type": ["string", "null"] },
        "consolidated": { "type": ["boolean", "null"] },
        "consolidated_at": { "type": ["string", "null"] },
        "intent": { "type": ["integer", "null"] },
        "order": { "type": "integer" },
        "parent": { "type": ["string", "null"] },
        "parent_raw": { "type": ["string", "null"] },
        "closes": { "type": "array", "items": { "type": "string" } },
        "target_ancestors": { "type": "array", "items": { "type": "string" } },
        "depends_on": { "type": "array", "items": { "type": "string" } },
        "soft_depends_on": { "type": "array", "items": { "type": "string" } },
        "blocks": { "type": "array", "items": { "type": "string" } },
        "soft_blocks": { "type": "array", "items": { "type": "string" } },
        "children": { "type": "array", "items": { "type": "string" } },
        "subtasks": { "type": "array", "items": { "type": "string" } },
        "due": { "type": ["string", "null"] },
        "date": { "type": ["string", "null"] },
        "created": { "type": ["string", "null"] },
        "modified": { "type": ["string", "null"] },
        "released_at": { "type": ["string", "null"] }
    });
    let meta = serde_json::json!({
        "handled_at": { "type": ["string", "null"] },
        "handled_by": { "type": ["string", "null"] },
        "pr_url": { "type": ["string", "null"] },
        "branch": { "type": ["string", "null"] },
        "release_summary": { "type": ["string", "null"] },
        "reason": { "type": ["string", "null"] },
        "assignee": { "type": ["string", "null"] },
        "stakeholder": { "type": ["string", "null"] },
        "waiting_since": { "type": ["string", "null"] },
        "project": { "type": ["string", "null"] },
        "permalink": { "type": ["string", "null"] },
        "goals": { "type": "array", "items": { "type": "string" } },
        "contributes_to": { "type": "array", "items": { "type": "object" } },
        "contributed_by": { "type": "array", "items": { "type": "string" } },
        "complexity": { "type": ["string", "null"] },
        "effort": { "type": ["string", "null"] },
        "consequence": { "type": ["string", "null"] },
        "severity": { "type": ["integer", "null"], "minimum": 0, "maximum": 4, "description": "Target-only (0=SEV0..4=SEV4, outside flow maths)" },
        "goal_type": { "type": ["string", "null"] },
        "source": { "type": ["string", "null"] },
        "as_at": { "type": ["string", "null"] },
        "maturity": { "type": ["string", "null"] },
        "confidence": { "type": ["number", "null"] },
        "supersedes": { "type": "array", "items": { "type": "string" } },
        "superseded_by": { "type": "array", "items": { "type": "string" } }
    });
    let graph_and_display = serde_json::json!({
        "depth": { "type": "integer" },
        "word_count": { "type": "integer" },
        "leaf": { "type": "boolean" },
        "task_id": { "type": ["string", "null"] },
        "status_group": { "type": ["string", "null"] },
        "pagerank": { "type": "number" },
        "betweenness": { "type": "number" },
        "indegree": { "type": "integer" },
        "outdegree": { "type": "integer" },
        "backlink_count": { "type": "integer" },
        "reachable": { "type": "boolean" },
        "assumptions": { "type": "array", "items": { "type": "object" } },
        "classification": { "type": ["string", "null"] },
        "has_acceptance_criteria": { "type": "boolean" },
        "has_open_question": { "type": "boolean" },
        "scope": { "type": "integer" },
        "uncertainty": { "type": "number" },
        "edge_template": { "type": ["object", "null"] },
        "links": { "type": "array", "items": link_item_schema() },
        "genre": { "type": ["string", "null"] },
        "role": { "type": ["string", "null"] },
        "worth": { "type": ["number", "null"] },
        "deadline_class": { "type": ["string", "null"] },
        "flow": { "type": ["object", "null"] },
        "tier": { "type": "string" },
        "parse_warnings": { "type": "array", "items": { "type": "object" } },
        "display": {
            "type": ["object", "null"],
            "properties": {
                "ready": { "type": "boolean" },
                "blocked": { "type": "boolean" },
                "on_cliff": { "type": "boolean" },
                "cliff_enters_on": { "type": ["string", "null"] },
                "deadline_class": { "type": ["string", "null"] },
                "days_until_due": { "type": ["integer", "null"] }
            }
        },
        "display_rank": { "type": ["integer", "null"] },
        "salience": { "type": ["number", "null"] }
    });
    for part in [core, meta, graph_and_display] {
        if let serde_json::Value::Object(obj) = part {
            props.extend(obj);
        }
    }
    serde_json::json!({
        "type": "object",
        "properties": props
    })
}

fn export_graph_edge_item_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "source": { "type": "string" },
            "target": { "type": "string" },
            "type": { "type": "string" },
            "label": { "type": ["string", "null"] },
            "effect": { "type": ["string", "null"] },
            "quantum": { "type": ["number", "null"] },
            "probability": { "type": ["number", "null"] },
            "weight": { "type": ["number", "null"] }
        }
    })
}

fn update_link_item_schema() -> serde_json::Value {
    link_item_schema()
}

fn parse_warnings_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": {
                "field": { "type": "string" },
                "message": { "type": "string" }
            },
            "required": ["field", "message"]
        }
    })
}

fn remove_link_item_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "to": { "type": "string" },
            "from": { "type": "string" },
            "label": { "type": "string" }
        }
    })
}

fn lint_warnings_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "array",
        "items": { "type": "object" }
    })
}

pub(crate) fn published_tool_property_set(name: &str) -> Option<&'static HashSet<String>> {
    let map = PUBLISHED_TOOL_PROPS.get_or_init(|| {
        PkbSearchServer::get_all_tools()
            .into_iter()
            .filter(|t| {
                t.input_schema.get("additionalProperties") == Some(&serde_json::json!(false))
            })
            .map(|t| {
                let props = t
                    .input_schema
                    .get("properties")
                    .and_then(|v| v.as_object())
                    .map(|obj| obj.keys().cloned().collect::<HashSet<String>>())
                    .unwrap_or_default();
                (t.name.into_owned(), props)
            })
            .collect()
    });
    map.get(name)
}

impl PkbSearchServer {
    fn attach_output_schemas(tools: &mut [Tool]) {
        for tool in tools {
            if tool.output_schema.is_none() {
                let mut out_val = Self::output_schema_for_tool(&tool.name);
                if let Some(obj) = out_val.as_object_mut() {
                    obj.entry("$schema".to_string()).or_insert_with(|| {
                        serde_json::json!("https://json-schema.org/draft/2020-12/schema")
                    });
                }
                tool.output_schema = Some(std::sync::Arc::new(
                    serde_json::from_value(out_val).unwrap(),
                ));
            } else if let Some(ref existing) = tool.output_schema {
                let mut out_map = (**existing).clone();
                out_map.entry("$schema".to_string()).or_insert_with(|| {
                    serde_json::json!("https://json-schema.org/draft/2020-12/schema")
                });
                tool.output_schema = Some(std::sync::Arc::new(out_map));
            }

            let ann = tool.annotations.get_or_insert_with(ToolAnnotations::new);
            ann.open_world_hint = Some(false);
            if ann.read_only_hint == Some(true) {
                ann.destructive_hint.get_or_insert(false);
                ann.idempotent_hint.get_or_insert(true);
            } else {
                ann.read_only_hint.get_or_insert(false);
                ann.destructive_hint.get_or_insert(false);
                ann.idempotent_hint.get_or_insert(false);
            }
        }
    }

    pub fn published_tools() -> &'static [Tool] {
        PUBLISHED_TOOLS.get_or_init(Self::build_published_tools)
    }

    pub fn canonical_tool_name(name: &str) -> &str {
        match name {
            "pkb_trace" | "pkb_orphans" => name,
            "edit" => "edit_body",
            other => other.strip_prefix("pkb_").unwrap_or(other),
        }
    }

    pub fn lookup_tool(name: &str) -> Option<Tool> {
        let canonical = Self::canonical_tool_name(name);
        let map = ALL_TOOLS_BY_NAME.get_or_init(|| {
            let mut m = HashMap::new();
            for tool in Self::published_tools().iter().cloned() {
                m.insert(tool.name.to_string(), tool);
            }
            for tool in Self::get_retired_tools() {
                m.insert(tool.name.to_string(), tool);
            }
            m
        });
        map.get(canonical).cloned()
    }

    pub fn get_published_tools() -> Vec<Tool> {
        Self::published_tools().to_vec()
    }

    fn build_published_tools() -> Vec<Tool> {
        let mut tools = vec![
            Tool::new(
                "search",
                "ONNX hybrid (retry; 10/20 literal, max 50). chunk|snippet|summary|metadata|ids; full via get_document/get_task.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "mode": { "type": "string", "enum": ["hybrid", "literal"], "default": "hybrid" },
                        "regex": { "type": "boolean" },
                        "case_sensitive": { "type": "boolean" },
                        "limit": { "type": "integer", "minimum": 1, "maximum": SEARCH_MAX_LIMIT },
                        "offset": { "type": "integer", "minimum": 0 },
                        "type": { "type": "string" },
                        "genre": { "type": "string", "description": "Subtype filter." },
                        "tiers": {
                            "description": "knowledge|log|archive|all",
                            "type": ["string", "array"],
                            "items": { "type": "string" }
                        },
                        "include_superseded": { "type": "boolean" },
                        "include_private": { "type": "boolean" },
                        "actionable_only": { "type": "boolean" },
                        "include_done": { "type": "boolean" },
                        "since": { "type": "string" },
                        "before": { "type": "string" },
                        "boost_id": { "type": "string" },
                        "detail": {
                            "type": "string",
                            "enum": ["chunk", "snippet", "summary", "metadata", "ids"],
                            "default": "snippet"
                        },
                        "ids_only": { "type": "boolean" },
                        "max_bytes": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": MAX_READ_MAX_BYTES,
                            "description": "Max bytes (def/max 32768)"
                        },
                        "format": { "type": "string", "enum": ["markdown", "json"] },
                        "caller": { "type": "string" },
                        "surface": { "type": "string" },
                        "prompt_kind": { "type": "string" }
                    },
                    "required": ["query"]
                }))
                .unwrap(),
            )
            .with_title("Hybrid Semantic Search")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "get_document",
                "Read doc (body defaults to 32,768 bytes, max 32,768; page with body_offset/next_body_offset; omits fan-in -> *_count; include_fan_in opts in). detail: full|summary|metadata.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "ids": { "type": "array", "items": { "type": "string" }, "maxItems": GET_BATCH_MAX_IDS },
                        "detail": {
                            "type": "string",
                            "enum": ["metadata", "summary", "full"],
                            "default": "full"
                        },
                        "include_fan_in": { "type": "boolean", "default": false },
                        "fields": {
                            "type": ["string", "array"],
                            "items": { "type": "string" }
                        },
                        "budget_ms": { "type": "integer" },
                        "body_offset": { "type": "integer", "minimum": 0 },
                        "max_bytes": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": MAX_READ_MAX_BYTES,
                            "description": "Max body bytes (default and max 32,768; page with body_offset)"
                        },
                        "metadata_only": { "type": "boolean" },
                        "format": { "type": "string", "enum": ["markdown", "json", "body"] }
                    }
                }))
                .unwrap(),
            )
            .with_title("Get Document Content")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "get_task",
                "Read task/flow (gain; body defaults to 32,768 bytes, max 32,768; page with body_offset/next_body_offset; omits fan-in -> *_count; include_fan_in opts in). detail: full|summary|metadata.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "ids": { "type": "array", "items": { "type": "string" }, "maxItems": GET_BATCH_MAX_IDS },
                        "detail": {
                            "type": "string",
                            "enum": ["metadata", "summary", "full"],
                            "default": "full"
                        },
                        "include_fan_in": { "type": "boolean", "default": false },
                        "budget_ms": { "type": "integer" },
                        "body_offset": { "type": "integer", "minimum": 0 },
                        "max_bytes": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": MAX_READ_MAX_BYTES,
                            "description": "Max body bytes (default and max 32,768; page with body_offset)"
                        },
                        "metadata_only": { "type": "boolean" },
                        "include_routes": { "type": "boolean", "default": false },
                        "fields": {
                            "type": ["string", "array"],
                            "items": { "type": "string" }
                        }
                    }
                }))
                .unwrap(),
            )
            .with_title("Get Task Detail")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "get_task_status",
                "Fast task status lookup (< 150 bytes): id, status, ready, blocked, assignee.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" }
                    },
                    "required": ["id"]
                }))
                .unwrap(),
            )
            .with_title("Get Task Status (Fastpath)")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "list_documents",
                format!("List docs with filters and pagination (default limit {LIST_DEFAULT_LIMIT}, max {LIST_MAX_LIMIT})."),
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "tag": { "type": "string" },
                        "tags": {
                            "type": ["string", "array"],
                            "items": { "type": "string" }
                        },
                        "type": { "type": "string" },
                        "genre": { "type": "string" },
                        "project": { "type": "string" },
                        "parent": { "type": "string" },
                        "status": { "type": "string" },
                        "title_contains": { "type": "string" },
                        "since": { "type": "string" },
                        "before": { "type": "string" },
                        "fields": {
                            "type": ["string", "array"],
                            "items": { "type": "string" }
                        },
                        "limit": { "type": "integer", "minimum": 1, "maximum": LIST_MAX_LIMIT },
                        "offset": { "type": "integer", "minimum": 0 },
                        "budget_ms": { "type": "integer" },
                        "format": { "type": "string", "enum": ["markdown", "json"] }
                    }
                }))
                .unwrap(),
            )
            .with_title("List Documents")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "list_tasks",
                format!("List tasks (gain flow order; limit {LIST_DEFAULT_LIMIT}, max {LIST_MAX_LIMIT})."),
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string" },
                        "parent": { "type": "string" },
                        "status": {
                            "type": ["string", "array"],
                            "items": { "type": "string" }
                        },
                        "intent": { "type": "integer", "description": "intent <= N (0-4)" },
                        "severity": { "type": "integer", "minimum": 0, "maximum": 4 },
                        "goal_type": { "type": "string" },
                        "assignee": { "type": "string" },
                        "type": { "type": "string" },
                        "title_contains": { "type": "string" },
                        "gain_gte": { "type": "number" },
                        "loss_averted_gte": { "type": "number" },
                        "sort": {
                            "type": "string",
                            "enum": ["default", "gain", "loss_averted", "decision_value", "gain_per_effort", "loss_averted_per_effort", "due", "id", "released_at_desc"]
                        },
                        "tags": { "type": "array", "items": { "type": "string" } },
                        "has_superseded_by": { "type": "boolean" },
                        "since": { "type": "string" },
                        "before": { "type": "string" },
                        "released_since": { "type": "string" },
                        "unhandled": { "type": "boolean" },
                        "limit": { "type": "integer", "minimum": 1, "maximum": LIST_MAX_LIMIT },
                        "offset": { "type": "integer", "minimum": 0 },
                        "include_subtasks": { "type": "boolean" },
                        "include_done": { "type": "boolean" },
                        "budget_ms": { "type": "integer" },
                        "fields": {
                            "type": ["string", "array"],
                            "items": { "type": "string" }
                        },
                        "nested": { "type": "boolean" },
                        "view": { "type": "string", "enum": ["flat", "tree"] },
                        "format": {
                            "type": "string",
                            "enum": ["markdown", "json", "tree", "ascii_tree", "nested_json", "json_tree"]
                        }
                    }
                }))
                .unwrap(),
            )
            .with_title("List Tasks")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "create",
                "Create doc (slug required, <= 30 chars; keep contact details in body).",
                {
                    let mut schema = serde_json::from_value::<JsonObject>(serde_json::json!({
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "type": {
                                "type": "string",
                                "enum": ["index", "knowledge", "work", "contact", "task", "target", "log"]
                            },
                            "slug": { "type": "string", "maxLength": 30, "description": "<= 30 chars" },
                            "id": { "type": "string" },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "body": { "type": "string" },
                            "status": { "type": "string", "enum": ["inbox", "ready", "failed"] },
                            "intent": { "type": "integer", "description": "0-4. Default when unset: P4" },
                            "parent": { "type": "string" },
                            "depends_on": { "type": "array", "items": { "type": "string" } },
                            "soft_depends_on": { "type": "array", "items": { "type": "string" } },
                            "assignee": { "type": "string" },
                            "complexity": { "type": "string", "description": "S/M/L (not effort)" },
                            "effort": { "type": "string", "description": "1d/2h (not complexity)" },
                            "consequence": { "type": "string" },
                            "contributes_to": { "type": "array", "items": { "type": "object" } },
                            "source": { "type": "string" },
                            "due": { "type": "string" },
                            "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                            "supersedes": { "type": "string" },
                            "severity": { "type": "integer", "minimum": 0, "maximum": 4, "description": "Target-only (0-4)" },
                            "goal_type": { "type": "string", "enum": GOAL_TYPE_ENUM },
                            "dir": { "type": "string" },
                            "filename": { "type": "string" },
                            "project": { "type": "string" },
                            "stakeholder": { "type": "string" },
                            "waiting_since": { "type": "string" },
                            "links": { "type": "array", "items": link_item_schema() },
                            "_add_links": { "type": "array", "items": link_item_schema() },
                            "worth": { "type": ["number", "string"] },
                            "deadline_class": { "type": "string", "enum": ["fake", "soft", "hard"] }
                        },
                        "required": ["title", "type", "slug"]
                    }))
                    .unwrap();
                    if let Some(props) = schema.get_mut("properties").and_then(|v| v.as_object_mut()) {
                        insert_work_and_role_props(props);
                    }
                    schema
                },
            )
            .with_title("Create Document")
            .with_annotations(ToolAnnotations::new().read_only(false)),
            Tool::new(
                "create_task",
                "Create task (slug required, <= 30 chars).",
                {
                    let mut schema = serde_json::from_value::<JsonObject>(serde_json::json!({
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "slug": { "type": "string", "maxLength": 30, "description": "<= 30 chars" },
                            "task_title": { "type": "string" },
                            "id": { "type": "string" },
                            "parent": { "type": "string" },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "depends_on": { "type": "array", "items": { "type": "string" } },
                            "assignee": { "type": "string" },
                            "complexity": { "type": "string", "description": "S/M/L (not effort)" },
                            "effort": { "type": "string", "description": "1d/2h (not complexity)" },
                            "severity": { "type": "integer", "minimum": 0, "maximum": 4, "description": "Target-only (0-4)" },
                            "goal_type": { "type": "string", "enum": GOAL_TYPE_ENUM },
                            "classification": { "type": "string" },
                            "body": { "type": "string" },
                            "due": { "type": "string" },
                            "project": { "type": "string" },
                            "filename": { "type": "string" },
                            "type": { "type": "string", "enum": ["task", "target"] },
                            "status": { "type": "string", "enum": ["inbox", "ready", "failed"] },
                            "allow_missing_parent": { "type": "boolean" },
                            "force": { "type": "boolean" },
                            "contributes_to": { "type": "array", "items": { "type": "object" } },
                            "links": { "type": "array", "items": link_item_schema() },
                            "_add_links": { "type": "array", "items": link_item_schema() },
                            "worth": { "type": ["number", "string"] },
                            "deadline_class": { "type": "string", "enum": ["fake", "soft", "hard"] },
                            "consequence": { "type": "string" },
                            "waiting_since": { "type": "string" }
                        },
                        "required": ["title", "slug"]
                    }))
                    .unwrap();
                    schema
                        .get_mut("properties")
                        .and_then(|v| v.as_object_mut())
                        .expect("create_task properties map")
                        .insert("role".to_string(), serde_json::json!({ "type": "string" }));
                    schema
                },
            )
            .with_title("Create Task")
            .with_annotations(ToolAnnotations::new().read_only(false)),
            Tool::new(
                "update_task",
                "Patch task (status, type; flat/updates/mixed; conflicts reject; contact in body).",
                {
                    let mut schema: JsonObject = serde_json::from_str(r#"{
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "updates": { "type": "object" },
                            "status": {
                                "type": "string",
                                "enum": ["inbox", "ready", "queued", "in_progress", "review", "done", "paused", "someday", "cancelled", "partial", "failed"]
                            },
                            "type": {
                                "type": "string",
                                "enum": ["index", "knowledge", "work", "contact", "task", "target", "log"]
                            },
                            "priority": { "type": "integer" },
                            "title": { "type": "string" },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "parent": { "type": "string" },
                            "depends_on": { "type": "array", "items": { "type": "string" } },
                            "assignee": { "type": "string" },
                            "handled_at": { "type": "string" },
                            "handled_by": { "type": "string" },
                            "consequence": { "type": "string" },
                            "waiting_since": { "type": "string" },
                            "complexity": { "type": "string", "description": "S/M/L (not effort)" },
                            "effort": { "type": "string", "description": "1d/2h (not complexity)" },
                            "severity": { "type": "integer", "minimum": 0, "maximum": 4, "description": "Target-only (0-4)" },
                            "goal_type": { "type": "string", "enum": ["committed", "aspirational", "learning"] },
                            "body": { "type": "string" },
                            "content": { "type": "string" },
                            "due": { "type": "string" },
                            "project": { "type": "string" },
                            "released_at": { "type": "string" },
                            "contributes_to": { "type": "array", "items": { "type": "object" } },
                            "supersedes": { "type": "string" },
                            "completion_evidence": { "type": "string", "description": "Required for status=done" },
                            "evidence": { "type": "string" },
                            "_add_tags": { "type": "array", "items": { "type": "string" } },
                            "_remove_tags": { "type": "array", "items": { "type": "string" } },
                            "_add_depends_on": { "type": "array", "items": { "type": "string" } },
                            "_remove_depends_on": { "type": "array", "items": { "type": "string" } },
                            "classification": { "type": "string" },
                            "genre": { "type": "string" },
                            "role": { "type": "string" },
                            "worth": { "type": ["number", "string"] },
                            "deadline_class": { "type": "string", "enum": ["fake", "soft", "hard"] },
                            "container": { "type": "string" },
                            "alias": { "type": ["string", "array"], "items": { "type": "string" } },
                            "unparent": { "type": "boolean" },
                            "allow_missing_parent": { "type": "boolean" },
                            "force": { "type": "boolean" },
                            "recursive": { "type": "boolean" }
                        },
                        "required": ["id"]
                    }"#).unwrap();
                    if let Some(props) = schema.get_mut("properties").and_then(|v| v.as_object_mut()) {
                        props.insert("_add_links".to_string(), serde_json::json!({
                            "type": "array",
                            "items": link_item_schema()
                        }));
                        props.insert("_remove_links".to_string(), serde_json::json!({
                            "type": "array",
                            "items": remove_link_item_schema()
                        }));
                        props.insert("links".to_string(), serde_json::json!({
                            "type": "array",
                            "items": update_link_item_schema()
                        }));
                    }
                    schema
                },
            )
            .with_title("Update Task")
            .with_annotations(ToolAnnotations::new().read_only(false).destructive(false).idempotent(false)),
            Tool::new(
                "update_body",
                "Rewrite body, preserving frontmatter (CAS).",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "minLength": 1 },
                        "new_body": { "type": "string", "minLength": 1 },
                        "body": { "type": "string", "minLength": 1 },
                        "preserve_frontmatter": { "type": "boolean" },
                        "expected_modified": { "type": "string" }
                    },
                    "required": ["id"]
                }))
                .unwrap(),
            )
            .with_title("Rewrite Document Body")
            .with_annotations(ToolAnnotations::new().read_only(false).destructive(true).idempotent(true)),
            Tool::new(
                "edit_body",
                "Edit doc body via diff or old_str/new_str (+ optional section).",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "diff": { "type": "string" },
                        "old_str": { "type": "string" },
                        "new_str": { "type": "string" },
                        "section": { "type": "string" },
                        "preserve_frontmatter": { "type": "boolean" },
                        "dry_run": { "type": "boolean" },
                        "expected_modified": { "type": "string" }
                    },
                    "required": ["id"]
                }))
                .unwrap(),
            )
            .with_title("Edit Document Body")
            .with_annotations(ToolAnnotations::new().read_only(false)),
            Tool::new(
                "append",
                "Append entry to 'log' doc (optional section, CAS).",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "content": { "type": "string", "minLength": 1 },
                        "section": { "type": "string" },
                        "expected_modified": { "type": "string" }
                    },
                    "required": ["id", "content"]
                }))
                .unwrap(),
            )
            .with_title("Append to Document")
            .with_annotations(ToolAnnotations::new().read_only(false)),
            Tool::new(
                "locate",
                "Locate canonical doc via index routers.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "minLength": 1 },
                        "domain": { "type": "string" }
                    },
                    "required": ["query"]
                }))
                .unwrap(),
            )
            .with_title("Locate Document via Index")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "upsert_section",
                "Insert/replace section (expected_modified CAS; knowledge/index max 8,000 B).",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "minLength": 1 },
                        "heading": { "type": "string", "minLength": 1 },
                        "content": { "type": "string", "minLength": 1 },
                        "expected_modified": { "type": "string" }
                    },
                    "required": ["id", "heading", "content"]
                }))
                .unwrap(),
            )
            .with_title("Upsert Document Section")
            .with_annotations(ToolAnnotations::new().read_only(false).idempotent(true)),
            Tool::new(
                "delete",
                "Delete docs by `id`/`ids` (optional `type`; refuses settling). Reports `still_linked_from` and `lint_warnings`.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "ids": {
                            "type": "array",
                            "items": { "type": "string" }
                        },
                        "type": { "type": "string" }
                    }
                }))
                .unwrap(),
            )
            .with_title("Delete Document")
            .with_annotations(ToolAnnotations::new().read_only(false).destructive(true).idempotent(true)),
            Tool::new(
                "convert_document",
                "Retype, rename, or move doc.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "type": { "type": "string" },
                        "title": { "type": "string" },
                        "slug": { "type": "string" },
                        "dir": { "type": "string" },
                        "status": { "type": "string" }
                    },
                    "required": ["id"]
                }))
                .unwrap(),
            )
            .with_title("Convert Document")
            .with_annotations(ToolAnnotations::new().read_only(false).destructive(false)),
            Tool::new(
                "claim_task",
                "Claim task (in_progress) or template copy.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "assignee": { "type": "string" }
                    },
                    "required": ["id"]
                }))
                .unwrap(),
            )
            .with_title("Claim Task")
            .with_annotations(ToolAnnotations::new().read_only(false).destructive(false).idempotent(false)),
            Tool::new(
                "release_task",
                "Release task (`summary` required; releasing to done requires all acceptance checklist items in the task body to be ticked (- [x]); verifier defaults `wait: false` -> `settling` 202; non-done needs `reason`). Omit `id` for ad-hoc task (needs `project`).",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "project": { "type": "string" },
                        "status": {
                            "type": "string",
                            "enum": ["done", "review", "cancelled", "partial", "failed"]
                        },
                        "summary": { "type": "string" },
                        "completion_evidence": { "type": "string", "description": "Releasing as done requires all acceptance checklist items to be checked (- [x])." },
                        "handback": { "type": "string", "description": "Natural-language Argdown handback (or summary)." },
                        "wait": { "type": "boolean", "default": false, "description": "True waits for verification; default settling (202)." },
                        "pr_url": { "type": "string" },
                        "branch": { "type": "string" },
                        "reason": { "type": "string" },
                        "body": { "type": "string" },
                        "recursive": { "type": "boolean" }
                    },
                    "required": ["status", "summary"]
                }))
                .unwrap(),
            )
            .with_title("Release Task")
            .with_annotations(ToolAnnotations::new().read_only(false).destructive(false).idempotent(false)),
            Tool::new(
                "decompose_task",
                "Split parent into subtasks with deps.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "parent_id": { "type": "string" },
                        "subtasks": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "title": { "type": "string" },
                                    "id": { "type": "string" },
                                    "depends_on": { "type": "array", "items": { "type": "string" } },
                                    "tags": { "type": "array", "items": { "type": "string" } },
                                    "assignee": { "type": "string" },
                                    "complexity": { "type": "string" },
                                    "body": { "type": "string" },
                                    "waiting_since": { "type": "string" },
                                    "consequence": { "type": "string" },
                                    "goal_type": { "type": "string" },
                                    "project": { "type": "string" },
                                    "role": { "type": "string" }
                                },
                                "required": ["title"]
                            }
                        }
                    },
                    "required": ["parent_id", "subtasks"]
                }))
                .unwrap(),
            )
            .with_title("Decompose Task")
            .with_annotations(ToolAnnotations::new().read_only(false)),
            Tool::new(
                "status",
                "Diagnostics: counts, queue, locks, freshness.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "include_stale_paths": {
                            "type": "boolean",
                            "default": false
                        }
                    }
                }))
                .unwrap(),
            )
            .with_title("Server Status & Diagnostics")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "resolve",
                "Resolve IDs and prompt IDs.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "ids": {
                            "type": ["string", "array"],
                            "items": { "type": "string" },
                            "maxItems": RESOLVE_MAX_IDS
                        },
                        "prompt": { "type": "string" }
                    }
                }))
                .unwrap(),
            )
            .with_title("Deterministic Identifier Resolution")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "hydrate",
                "Build <pkb-context> brief.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "prompt": { "type": "string" },
                        "prompt_kind": { "type": "string" },
                        "budget_ms": { "type": "integer" },
                        "max_items": { "type": "integer" },
                        "max_chars": { "type": "integer" },
                        "caller": { "type": "string" },
                        "surface": { "type": "string" }
                    },
                    "required": ["prompt"]
                }))
                .unwrap(),
            )
            .with_title("Hydrate Prompt Context")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "feed",
                format!("Event feed/comment (limit: 50, max {FEED_MAX_LIMIT}). Omit `since_seq` for newest; returns `next_seq`, `latest_seq`."),
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string" },
                        "since_seq": {
                            "type": "integer",
                            "minimum": 0,
                            "description": "seq > since_seq. Omit for newest (chronological)."
                        },
                        "limit": { "type": "integer", "minimum": 1, "maximum": FEED_MAX_LIMIT },
                        "post_comment": { "type": "string" },
                        "task_id": { "type": "string" },
                        "doc_id": { "type": "string" },
                        "role": { "type": "string" }
                    }
                }))
                .unwrap(),
            )
            .with_title("Event Feed")
            .with_annotations(
                ToolAnnotations::new()
                    .read_only(false)
                    .destructive(false)
                    .idempotent(false)
                    .open_world(false),
            )
        ];
        for tool in &mut tools {
            Arc::make_mut(&mut tool.input_schema)
                .insert("additionalProperties".to_string(), serde_json::json!(false));
        }
        Self::attach_output_schemas(&mut tools);
        tools
    }

    pub fn get_retired_tools() -> Vec<Tool> {
        let mut tools = vec![
            Tool::new(
                "get_consolidation_cluster",
                "Get a subgraph of related notes for a consolidation batch. Returns the seed node and top related notes based on graph proximity, vector similarity, and tag orphans.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "seed_id": { "type": "string", "description": "Optional specific seed node ID" },
                        "max_nodes": { "type": "integer", "minimum": 1, "maximum": GET_BATCH_MAX_IDS, "description": "Max total nodes to return including seed (default: 10, max: 10)" },
                        "vector_top_k": { "type": "integer", "minimum": 1, "maximum": SEARCH_MAX_LIMIT, "description": "Vector nearest neighbors to consider (default: 10, max: 50)" }
                    }
                })).unwrap()
            )
            .with_title("Get Consolidation Cluster")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "apply_consolidation_batch",
                "Applies a batch mutation for a consolidation run across multiple documents with pre-flight checks, atomic per-file writes, and verified rollback on failure. Aborts if any node is a 'work' note.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "seed_id": { "type": "string", "description": "The seed node ID being consolidated" },
                        "updates": {
                            "type": "object",
                            "description": "Map of node ID to frontmatter modifications and/or 'body' replacement."
                        },
                        "dry_run": {
                            "type": "boolean",
                            "description": "Preview only (default: true — must explicitly set false to execute)"
                        }
                    },
                    "required": ["seed_id", "updates"]
                })).unwrap()
            )
            .with_title("Apply Consolidation Batch")
            .with_annotations(ToolAnnotations::new().read_only(false).destructive(true)),
            Tool::new(
                "top_n_by_metric",
                "Return the top N nodes ranked by a specified centrality metric (pagerank, betweenness, degree), or full network metrics for a single node via 'id'.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "metric": {
                            "type": "string",
                            "enum": ["pagerank", "betweenness", "degree", "gain", "loss_averted", "decision_value"],
                            "description": "Centrality or flow metric to rank by (pagerank, betweenness, degree, gain, loss_averted, decision_value). Required unless 'id' is supplied."
                        },
                        "id": {
                            "type": "string",
                            "description": "Optional: node ID to compute full centrality metrics for a single node."
                        },
                        "n": {
                            "type": "integer",
                            "description": "Number of top nodes to return (default: 10, max: 100)",
                            "minimum": 1,
                            "maximum": LIST_MAX_LIMIT
                        },
                        "node_type": {
                            "type": "string",
                            "description": "Optional node type filter (e.g. 'task', 'epic')"
                        }
                    }
                }))
                .unwrap(),
            )
            .with_title("Top N Nodes by Centrality Metric")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "nested_tasks",
                "List tasks in a hierarchical tree view grouped by project and epic (metadata only), mirroring the `pkb tasks` CLI command. Supports ASCII tree or brief JSON output. Ideal for understanding work hierarchy and structure without heavy body text.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string", "description": "Filter by project slug or any polecat.yaml alias (case-insensitive)." },
                        "status": {
                            "anyOf": [
                                { "type": "string" },
                                { "type": "array", "items": { "type": "string" } }
                            ],
                            "description": "Filter by task status (e.g. 'ready', 'blocked', 'in_progress')."
                        },
                        "intent": { "type": "integer", "description": "Filter to tasks whose intent ≤ N." },
                        "severity": { "type": "integer", "minimum": 0, "maximum": 4, "description": "Filter by target-only severity (0=SEV0..4=SEV4)" },
                        "goal_type": { "type": "string", "description": "Filter by goal type" },
                        "assignee": { "type": "string", "description": "Filter by assignee" },
                        "type": { "type": "string", "description": "Filter by document type (e.g. 'task', 'epic')" },
                        "title_contains": { "type": "string", "description": "Filter by title substring (case-insensitive)" },
                        "complexity": { "type": "string", "description": "Filter by complexity (e.g. 'low', 'medium', 'high')" },
                        "tags": { "type": "array", "items": { "type": "string" }, "description": "Filter by tags (all must match)." },
                        "since": { "type": "string", "description": "Filter: return only tasks whose modified date is on or after YYYY-MM-DD or RFC 3339 timestamp." },
                        "before": { "type": "string", "description": "Filter: return only tasks whose modified date is on or before YYYY-MM-DD or RFC 3339 timestamp." },
                        "limit": { "type": "integer", "minimum": 1, "maximum": LIST_MAX_LIMIT, "description": "Max results (default: 50, max: 100)" },
                        "include_subtasks": { "type": "boolean", "description": "Include sub-tasks (type=subtask). Default: false." },
                        "include_done": { "type": "boolean", "description": "Include done and cancelled tasks. Default: false." },
                        "fields": {
                            "description": "Optional: return only specific fields per task in JSON mode to reduce token usage. Comma-separated string or array of field names (e.g. ['id', 'title', 'status']).",
                            "anyOf": [
                                { "type": "string" },
                                { "type": "array", "items": { "type": "string" } }
                            ]
                        },
                        "format": {
                            "type": "string",
                            "enum": ["ascii_tree", "tree", "json", "nested_json", "json_tree"],
                            "description": "Output format: 'ascii_tree' or 'tree' (default: 'ascii_tree') returns an ASCII tree formatted like `pkb tasks`; 'json', 'nested_json', or 'json_tree' returns hierarchical JSON with brief metadata only."
                        }
                    }
                }))
                .unwrap(),
            )
            .with_title("Nested Tasks Tree")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "get_dependency_tree",
                "Visualize the task dependency graph for a specific node. Upstream shows what the task depends on; downstream shows what it blocks; children lists child tasks.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "Task ID" },
                        "direction": { "type": "string", "enum": ["upstream", "downstream", "children"], "description": "Direction: 'upstream' (depends on, default), 'downstream' (blocks), or 'children' (child tasks in hierarchy)" },
                        "recursive": { "type": "boolean", "description": "When direction is 'children', include all descendants, not just direct children (default: false)." },
                        "max_depth": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Maximum traversal depth in hops (default: 10, max: 20; output capped at 100 rows)" },
                        "format": { "type": "string", "enum": ["markdown", "json"], "description": "Output format: 'markdown' (default) or structured 'json'." }
                    },
                    "required": ["id"]
                }))
                .unwrap(),
            )
            .with_title("Get Dependency Tree")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "pkb_trace",
                "Find shortest paths between two nodes in the knowledge graph. Useful for understanding how two seemingly unrelated concepts or tasks are linked.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "from": { "type": "string", "description": "Source node (ID, filename, or title)" },
                        "to": { "type": "string", "description": "Target node (ID, filename, or title)" },
                        "max_paths": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Maximum paths to return (default: 3, max: 20)" }
                    },
                    "required": ["from", "to"]
                }))
                .unwrap(),
            )
            .with_title("PKB Path Trace")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "batch_update",
                "Apply frontmatter updates to multiple tasks simultaneously. Supports complex filters (by parent, subtree, tags, age, etc.) or explicit ID lists. Use _add_tags/_remove_tags to change tag lists without replacing them.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "ids": { "type": "array", "items": { "type": "string" }, "description": "Explicit task IDs (flexible resolution)" },
                        "parent": { "type": "string", "description": "Filter: direct children of parent" },
                        "subtree": { "type": "string", "description": "Filter: all descendants of node" },
                        "status": { "type": "string", "description": "Filter by status" },
                        "intent": { "type": "integer", "description": "Filter by exact intent" },
                        "intent_gte": { "type": "integer", "description": "Filter: intent >= N" },
                        "tags": { "type": "array", "items": { "type": "string" }, "description": "Filter: has ALL listed tags" },
                        "type": { "type": "string", "description": "Filter by document type" },
                        "older_than_days": { "type": "integer", "description": "Filter: created > N days ago" },
                        "stale_days": { "type": "integer", "description": "Filter: not modified in N days" },
                        "orphan": { "type": "boolean", "description": "Filter: no parent and no project" },
                        "title_contains": { "type": "string", "description": "Filter: title substring (case-insensitive)" },
                        "updates": { "type": "object", "description": "Fields to set (null to remove). Special keys: _add_tags, _remove_tags, _add_depends_on, _remove_depends_on, _add_links (omitted label defaults to `serves`), _remove_links (omitted label acts as a wildcard matching any label on that `to`/`from` endpoint). Also accepts `links`, `worth`, `deadline_class`, `intent`, `priority`." },
                        "dry_run": { "type": "boolean", "description": "Preview only (default: true — must explicitly set false to execute)" }
                    },
                    "required": ["updates"]
                }))
                .unwrap(),
            )
            .with_title("Batch Update Tasks")
            .with_annotations(ToolAnnotations::new().read_only(false).destructive(false).idempotent(true)),
            Tool::new(
                "detect_weight_divergence",
                "Detect 'contributes_to' edges with high stated weight but zero interaction on the source task. Captures drift where importance is high but activity is zero.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "threshold_days": { "type": "integer", "description": "Staleness threshold in days (default: 14)" },
                        "limit": { "type": "integer", "minimum": 1, "maximum": LIST_MAX_LIMIT, "description": "Max divergences to return (default: 50, max: 100)" },
                        "offset": { "type": "integer", "minimum": 0, "description": "Offset into divergence list (default: 0)" }
                    }
                }))
                .unwrap(),
            )
            .with_title("Detect Weight Divergence")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "graph_excalidraw",
                "Generates an Excalidraw JSON diagram for an ego neighborhood around node_id, or the union of the top-10 focus picks' ego neighborhoods when node_id is omitted. Returns valid Excalidraw V2 JSON.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "node_id": { "type": "string", "description": "Focus node ID, filename, or title (uses flexible resolution). If omitted, exports the union of the top-10 focus picks' ego neighborhoods." },
                        "hops": { "type": "integer", "minimum": 1, "maximum": 5, "description": "Neighborhood depth in hops (1 to 5, default: 2)" }
                    }
                }))
                .unwrap(),
            )
            .with_title("Export Graph to Excalidraw")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "export_graph",
                "Export the knowledge/task graph as GraphViz DOT syntax (`digraph PKB { ... }`) or structured JSON for external rendering (`dot -Tsvg`, `neato`, `sfdp`), deep structural analysis, or visualization dashboards. Unlike graph_excalidraw (round-trip interactive canvas), this is a static, one-way export. Nodes carry id/title/status/type; edges cover depends_on, contributes_to, supersedes, closes, and parent-child hierarchy (blocks: frontmatter is compiled into depends_on edges, so it needs no separate edge type). Labels are escaped for safe DOT syntax.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "format": {
                            "type": "string",
                            "enum": ["dot", "json", "file"],
                            "description": "Output format: 'dot' (default), 'json' (bounded subgraph or small graph), or 'file' (write full JSON export to disk and return file pointer)."
                        },
                        "focus": { "type": "string", "description": "Focus node ID, filename, or title (flexible resolution). If omitted, exports the full active graph." },
                        "max_depth": { "type": "integer", "description": "Traversal depth in hops from focus (1 to 5, default: 2). Ignored if focus is omitted." },
                        "project": { "type": "string", "description": "Filter to nodes whose project field matches exactly." },
                        "include_done": { "type": "boolean", "description": "Include done/cancelled nodes (default: false)." },
                        "allow_full": {
                            "type": "boolean",
                            "description": "Allow returning the full graph inline above the 100-node limit as compact JSON when format is 'json' (default: false)."
                        }
                    }
                }))
                .unwrap(),
            )
            .with_title("Export Graph")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "diff_excalidraw",
                "Parses an Excalidraw JSON string and returns a structured diff against live PKB. Identifies added/updated/removed nodes, edge mutations, and visual styling changes.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "canvas": { "type": "string", "description": "Excalidraw JSON string representation of the canvas" },
                        "base": { "type": "string", "description": "Optional base snapshot JSON string for 3-way conflict detection" }
                    },
                    "required": ["canvas"]
                }))
                .unwrap(),
            )
            .with_title("Diff Excalidraw Canvas")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "sync_excalidraw",
                "Applies non-destructive modifications from Excalidraw JSON back to PKB markdown files. Safely handles card additions, frontmatter updates, and edge connections.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "canvas": { "type": "string", "description": "Excalidraw JSON string representation of the canvas" },
                        "base": { "type": "string", "description": "Optional base snapshot JSON string for 3-way diff" },
                        "dry_run": { "type": "boolean", "description": "Preview modifications without writing to disk (default: false)" },
                        "sync_edge_removals": { "type": "boolean", "description": "If true, removes deleted dependency edges from frontmatter depends_on (default: false)" }
                    },
                    "required": ["canvas"]
                }))
                .unwrap(),
            )
            .with_title("Sync Excalidraw Canvas to PKB")
            .with_annotations(ToolAnnotations::new().read_only(false)),
            Tool::new(
                "list_excalidraw",
                "List the raw .excalidraw canvas files stored in the PKB, by PKB-relative path, with size and modified time. Canvases are files, not graph nodes: they are not indexed or searchable, so use this (not search/get_document) to find them, then get_excalidraw to read one.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "dir": { "type": "string", "description": "Only list canvases under this PKB-relative directory (e.g. 'knowledge/framework')." },
                        "limit": { "type": "integer", "minimum": 1, "maximum": LIST_MAX_LIMIT, "description": "Max canvases to return (default: 50, max: 100)." },
                        "offset": { "type": "integer", "minimum": 0, "description": "Offset into sorted canvas list (default: 0)." }
                    }
                }))
                .unwrap(),
            )
            .with_title("List Excalidraw Files")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "get_excalidraw",
                "Read a .excalidraw canvas file from the PKB verbatim, by PKB-relative path as returned by list_excalidraw. Returns the raw Excalidraw JSON.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "PKB-relative path ending in .excalidraw (e.g. 'knowledge/framework/academicops.excalidraw')." }
                    },
                    "required": ["path"]
                }))
                .unwrap(),
            )
            .with_title("Read Excalidraw File")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "write_excalidraw",
                "Write a .excalidraw canvas file into the PKB at a PKB-relative path, creating it (and parent directories) or overwriting it. Content must be a valid Excalidraw scene; it is validated before an atomic write and is not indexed. This stores the file as-is; to push canvas edits into PKB notes use sync_excalidraw.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "PKB-relative path ending in .excalidraw." },
                        "content": { "type": "string", "description": "Full Excalidraw scene JSON (top-level type 'excalidraw' and an elements array)." }
                    },
                    "required": ["path", "content"]
                }))
                .unwrap(),
            )
            .with_title("Write Excalidraw File")
            .with_annotations(ToolAnnotations::new().read_only(false).destructive(true)),
            Tool::new(
                "task_summary",
                "Get high-level dashboard metrics: counts of 'ready' vs 'blocked' tasks, and intent breakdowns. Use for situational awareness.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "project": { "type": "string", "description": "Filter summary to a specific project slug or polecat.yaml alias (case-insensitive)" }
                    }
                }))
                .unwrap(),
            )
            .with_title("Task Summary Statistics")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "find_duplicates",
                "Identify potential duplicate tasks using both semantic and title similarity. Returns clusters with a suggested canonical task. Read-only.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "status": { "type": "string", "description": "Filter by status" },
                        "mode": { "type": "string", "description": "Detection mode: title, semantic, or both (default: both)" },
                        "title_threshold": { "type": "number", "description": "Title similarity threshold 0-1 (default: 0.7)" },
                        "similarity_threshold": { "type": "number", "description": "Semantic similarity threshold 0-1 (default: 0.85)" },
                        "limit": { "type": "integer", "minimum": 1, "maximum": LIST_MAX_LIMIT, "description": "Max duplicate clusters to return (default: 50, max: 100). `total_clusters`/`total_duplicates` in the response still report the true totals." }
                    }
                }))
                .unwrap(),
            )
            .with_title("Find Duplicate Tasks")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "batch_merge",
                "Merge multiple duplicate tasks or knowledge nodes into a single canonical task. Deletes merged duplicates outright, leaving no cancelled stub; records the merge as `supersedes: [sources]` on the canonical. Unions tags and depends_on onto the canonical, reparents children and redirects all inbound references (parent/depends_on/soft_depends_on/blocks/soft_blocks/supersedes/closes/links). Source bodies are NOT carried across — write the consolidated body on the canonical yourself. A rejected merge (e.g. dependency cycle) writes nothing. Idempotent.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "canonical": { "type": "string", "description": "ID of the node to keep (alias: canonical_id)" },
                        "canonical_id": { "type": "string", "description": "Alias for canonical: ID of the node to keep" },
                        "merge_ids": { "type": "array", "items": { "type": "string" }, "description": "IDs of duplicates/source nodes to merge into canonical and delete (alias: source_ids)" },
                        "source_ids": { "type": "array", "items": { "type": "string" }, "description": "Alias for merge_ids: IDs of duplicate/source nodes to merge into canonical and delete" },
                        "dry_run": { "type": "boolean", "description": "Preview only (default: true — must explicitly set false to execute)" }
                    },
                    "required": ["canonical", "merge_ids"]
                }))
                .unwrap(),
            )
            .with_title("Batch Merge Tasks")
            .with_annotations(ToolAnnotations::new().read_only(false).destructive(true).idempotent(true)),
            Tool::new(
                "batch_create_epics",
                "Group flat tasks into new epic containers. Use to organize a scattered list of tasks into coherent, parented groups.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "parent": { "type": "string", "description": "Parent for all new epics" },
                        "epics": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "title": { "type": "string", "description": "Epic title (required)" },
                                    "id": { "type": "string", "description": "Optional custom epic ID (auto-generated if omitted)" },
                                    "intent": { "type": "integer", "description": "Intent band 0-4 (P0 Critical .. P4 Backlog). Default when unset: P4 (Backlog)." },
                                    "task_ids": { "type": "array", "items": { "type": "string" }, "description": "Existing task IDs to reparent under this new epic (required; unresolvable IDs are reported as errors, not fatal)" },
                                    "depends_on": { "type": "array", "items": { "type": "string" }, "description": "IDs the epic itself depends on" },
                                    "body": { "type": "string", "description": "Markdown body for the epic. Refer to other PKB files by wikilink (`[[id]]`) or PKB-root-relative path; a machine-specific path such as `~/brain/...` or `/home/user/brain/...` is rejected with error_type `machine_specific_path`." }
                                },
                                "required": ["title", "task_ids"]
                            },
                            "description": "Array of epic definitions with title and task_ids to reparent"
                        },
                        "dry_run": { "type": "boolean", "description": "Preview changes without writing (default: false)" }
                    },
                    "required": ["epics"]
                }))
                .unwrap(),
            )
            .with_title("Batch Create Epics")
            .with_annotations(ToolAnnotations::new().read_only(false)),
            Tool::new(
                "get_stats",
                "Show MCP tool usage telemetry — call counts and response bytes per tool.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {}
                }))
                .unwrap(),
            )
            .with_title("Tool Usage Stats")
            .with_annotations(ToolAnnotations::new().read_only(true)),
            Tool::new(
                "refresh_graph",
                "Synchronously rebuild the in-memory graph index from disk without re-embedding.",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {}
                }))
                .unwrap(),
            )
            .with_title("Refresh Graph Index")
            .with_annotations(ToolAnnotations::new().read_only(false)),
            Tool::new(
                "repair_index_orphans",
                "Detect or purge orphaned semantic-index entries whose files no longer exist on disk (dry_run=true default).",
                serde_json::from_value::<JsonObject>(serde_json::json!({
                    "type": "object",
                    "properties": {
                        "dry_run": {
                            "type": "boolean",
                            "default": true
                        }
                    }
                }))
                .unwrap(),
            )
            .with_title("Repair Orphaned Index Entries")
            .with_annotations(ToolAnnotations::new().read_only(false))
        ];
        for tool in &mut tools {
            Arc::make_mut(&mut tool.input_schema)
                .insert("additionalProperties".to_string(), serde_json::json!(false));
        }
        Self::attach_output_schemas(&mut tools);
        tools
    }

    pub fn get_all_tools() -> Vec<Tool> {
        let mut tools = Self::get_published_tools();
        tools.extend(Self::get_retired_tools());
        tools
    }

    pub fn output_schema_for_tool(name: &str) -> serde_json::Value {
        match name {
            "get_consolidation_cluster" => serde_json::json!({
                "type": "object",
                "properties": {
                    "seed_id": { "type": "string" },
                    "nodes": { "type": "array", "items": { "type": "object" } }
                }
            }),
            "apply_consolidation_batch" | "batch_update" => serde_json::json!({
                "type": "object",
                "properties": {
                    "operation": { "type": "string" },
                    "dry_run": { "type": "boolean" },
                    "total_matched": { "type": "integer" },
                    "total_modified": { "type": "integer" },
                    "total_skipped": { "type": "integer" },
                    "total_failed": { "type": "integer" },
                    "actions": { "type": "array", "items": { "type": "object" } },
                    "errors": { "type": "array", "items": { "type": "string" } }
                }
            }),
            "search" => {
                let search_hit_obj = serde_json::json!({
                    "type": "object",
                    "properties": {
                        "id": { "type": "string" },
                        "title": { "type": "string" },
                        "score": { "type": "number" },
                        "type": { "type": ["string", "null"] },
                        "status": { "type": ["string", "null"] },
                        "intent": { "type": ["integer", "null"] },
                        "project": { "type": ["string", "null"] },
                        "tags": { "type": "array", "items": { "type": "string" } },
                        "snippet": { "type": "string" },
                        "extract": { "type": "string" },
                        "truncated": { "type": "boolean" },
                        "total_bytes": { "type": "integer" },
                        "as_at": { "type": "string" },
                        "maturity": { "type": "string" },
                        "confidence": { "type": "number" },
                        "superseded_by": { "type": "array", "items": { "type": "string" } },
                        "conflict_warnings": { "type": "array", "items": { "type": "string" } },
                        "body": { "type": "string" },
                        "path": { "type": "string" },
                        "salience": { "type": ["number", "null"] }
                    }
                });
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "total": { "type": "integer", "description": "hybrid: candidate-pool size, not a match count" },
                        "pool_limit": { "type": "integer" },
                        "mode": { "type": "string" },
                        "showing": { "type": "integer" },
                        "count": { "type": "integer" },
                        "offset": { "type": "integer" },
                        "has_more": { "type": "boolean" },
                        "next_offset": { "type": ["integer", "null"] },
                        "ranking": { "type": "string" },
                        "reranker_loaded": { "type": "boolean" },
                        "reranker_reason": { "type": "string" },
                        "reranker_degraded": { "type": "boolean" },
                        "ids": { "type": "array", "items": { "type": "string" } },
                        "results": {
                            "type": "array",
                            "items": {
                                "anyOf": [
                                    search_hit_obj,
                                    { "type": "string" }
                                ]
                            }
                        }
                    }
                })
            }
            "get_document" => serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "type": { "type": ["string", "null"] },
                    "status": { "type": ["string", "null"] },
                    "project": { "type": ["string", "null"] },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "salience": { "type": ["number", "null"] },
                    "frontmatter": { "type": "object" },
                    "links_in": { "type": "array", "items": { "type": "object" } },
                    "links_out": { "type": "array", "items": { "type": "object" } },
                    "blocks": { "type": "array", "items": { "type": "object" } },
                    "soft_blocks": { "type": "array", "items": { "type": "object" } },
                    "children": { "type": "array", "items": { "type": "object" } },
                    "subtasks": { "type": "array", "items": { "type": "object" } },
                    "contributed_by": { "type": "array", "items": { "type": "string" } },
                    "links_in_count": { "type": "integer" },
                    "children_count": { "type": "integer" },
                    "subtasks_count": { "type": "integer" },
                    "blocks_count": { "type": "integer" },
                    "soft_blocks_count": { "type": "integer" },
                    "contributed_by_count": { "type": "integer" },
                    "parse_warnings": parse_warnings_schema(),
                    "body": { "type": "string" },
                    "genre": { "type": ["string", "null"] },
                    "truncated": { "type": "boolean" },
                    "body_bytes": { "type": "integer" },
                    "next_body_offset": { "type": ["integer", "null"] },
                    "items": { "type": "array", "items": { "type": "object" } },
                    "not_found": { "type": "array", "items": { "type": "string" } },
                    "timed_out": { "type": "array", "items": { "type": "string" } }
                }
            }),
            "list_documents" => serde_json::json!({
                "type": "object",
                "properties": {
                    "total": { "type": "integer" },
                    "showing": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "has_more": { "type": "boolean" },
                    "next_offset": { "type": ["integer", "null"] },
                    "documents": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "title": { "type": "string" },
                                "type": { "type": ["string", "null"] },
                                "genre": { "type": ["string", "null"] },
                                "status": { "type": ["string", "null"] },
                                "project": { "type": ["string", "null"] },
                                "parent": { "type": ["string", "null"] },
                                "description": { "type": ["string", "null"] },
                                "alias": { "type": "array", "items": { "type": "string" } },
                                "aliases": { "type": "array", "items": { "type": "string" } },
                                "tags": { "type": "array", "items": { "type": "string" } },
                                "modified": { "type": ["string", "null"] },
                                "path": { "type": "string" }
                            }
                        }
                    },
                    "timed_out": { "type": "array", "items": { "type": "string" } }
                }
            }),
            "top_n_by_metric" => serde_json::json!({
                "type": "object",
                "properties": {
                    "metric": { "type": "string" },
                    "count": { "type": "integer" },
                    "nodes": { "type": "array", "items": { "type": "object" } },
                    "id": { "type": "string" },
                    "pagerank": { "type": "number" },
                    "betweenness": { "type": "number" },
                    "degree": { "type": "integer" }
                }
            }),
            "create_task" => serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "path": { "type": "string" },
                    "title": { "type": "string" },
                    "project": { "type": "string" },
                    "status": { "type": ["string", "null"] },
                    "parent": { "type": ["string", "object", "null"] },
                    "blocked": { "type": "boolean" },
                    "body": { "type": "string" },
                    "body_bytes": { "type": "integer" },
                    "truncated": { "type": "boolean" },
                    "salience": { "type": ["number", "null"] },
                    "display": { "type": "object" },
                    "flow": { "type": "object" },
                    "frontmatter": { "type": "object" },
                    "links_out": { "type": "array", "items": { "type": "object" } },
                    "links_in": { "type": "array", "items": { "type": "object" } },
                    "links_in_count": { "type": "integer" },
                    "children_count": { "type": "integer" },
                    "subtasks_count": { "type": "integer" },
                    "blocks_count": { "type": "integer" },
                    "soft_blocks_count": { "type": "integer" },
                    "contributed_by_count": { "type": "integer" },
                    "lint_warnings": lint_warnings_schema(),
                    "message": { "type": "string" },
                    "modified": { "type": "string" }
                }
            }),
            "claim_task" => serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "status": { "type": "string" },
                    "assignee": { "type": "string" },
                    "session_id": { "type": "string" },
                    "modified": { "type": "string" },
                    "message": { "type": "string" },
                    "frontmatter": { "type": "object" },
                    "body": { "type": "string" }
                }
            }),
            "create" => serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "path": { "type": "string" },
                    "title": { "type": "string" },
                    "type": { "type": "string" },
                    "status": { "type": "string" },
                    "message": { "type": "string" },
                    "modified": { "type": "string" },
                    "lint_warnings": lint_warnings_schema()
                }
            }),
            "append" => serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "type": { "type": "string" },
                    "title": { "type": "string" },
                    "modified": { "type": "string" },
                    "message": { "type": "string" },
                    "appended_bytes": { "type": "integer" },
                    "lint_warnings": lint_warnings_schema()
                }
            }),
            "locate" => serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "domain": { "type": ["string", "null"] },
                    "canonical_id": { "type": ["string", "null"] },
                    "id": { "type": ["string", "null"] },
                    "title": { "type": ["string", "null"] },
                    "type": { "type": ["string", "null"] },
                    "modified": { "type": ["string", "null"] },
                    "headings": { "type": "array", "items": { "type": "string" } },
                    "routed_through": { "type": "array", "items": { "type": "string" } },
                    "candidates": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "canonical_id": { "type": "string" },
                                "title": { "type": "string" },
                                "type": { "type": ["string", "null"] },
                                "domain": { "type": ["string", "null"] },
                                "modified": { "type": ["string", "null"] },
                                "headings": { "type": "array", "items": { "type": "string" } },
                                "via_index": { "type": "boolean" },
                                "routed_through": { "type": "array", "items": { "type": "string" } },
                                "score": { "type": "number" }
                            }
                        }
                    }
                },
                "required": ["query", "headings", "routed_through", "candidates"]
            }),
            "upsert_section" => serde_json::json!({
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "id": { "type": "string" },
                    "type": { "type": "string" },
                    "heading": { "type": "string" },
                    "created": { "type": "boolean" },
                    "body_bytes": { "type": "integer" },
                    "modified": { "type": "string" },
                    "message": { "type": "string" },
                    "lint_warnings": lint_warnings_schema()
                }
            }),
            "update_body" => serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "modified": { "type": "string" },
                    "message": { "type": "string" },
                    "bytes_written": { "type": "integer" },
                    "diff": { "type": "string" },
                    "lint_warnings": lint_warnings_schema()
                }
            }),
            "edit_body" | "edit" => serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "modified": { "type": "string" },
                    "message": { "type": "string" },
                    "applied_hunks": { "type": "integer" },
                    "total_hunks": { "type": "integer" },
                    "dry_run": { "type": "boolean" },
                    "diff": { "type": "string" },
                    "lint_warnings": lint_warnings_schema()
                }
            }),
            "delete" => serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "deleted": { "type": "boolean" },
                    "message": { "type": "string" },
                    "deleted_count": { "type": "integer" },
                    "failed_count": { "type": "integer" },
                    "still_linked_from": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "title": { "type": "string" }
                            },
                            "required": ["id", "title"]
                        }
                    },
                    "lint_warnings": lint_warnings_schema(),
                    "results": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "deleted": { "type": "boolean" },
                                "error": { "type": "string" }
                            },
                            "required": ["id", "deleted"]
                        }
                    }
                }
            }),
            "convert_document" => serde_json::json!({
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "old_type": { "type": "string" },
                    "type": { "type": "string" },
                    "status": { "type": ["string", "null"] },
                    "old_path": { "type": "string" },
                    "path": { "type": "string" },
                    "retyped": { "type": "boolean" },
                    "moved": { "type": "boolean" },
                    "lint_warnings": lint_warnings_schema()
                }
            }),
            "release_task" => serde_json::json!({
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "id": { "type": "string" },
                    "type": { "type": "string" },
                    "title": { "type": "string" },
                    "status": { "type": "string" },
                    "accepted": { "type": "boolean" },
                    "http_status": { "type": "integer" },
                    "modified": { "type": "string" },
                    "message": { "type": "string" },
                    "created_id": { "type": "string" },
                    "verdict_id": { "type": ["string", "null"] },
                    "neighborhood": { "type": "object", "description": "Omitted when there is nothing to report." }
                }
            }),
            "complete_task" => serde_json::json!({
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "status": { "type": "string" },
                    "modified": { "type": "string" },
                    "message": { "type": "string" },
                    "neighborhood": { "type": "object", "description": "Omitted when there is nothing to report." }
                }
            }),
            "list_tasks" => serde_json::json!({
                "type": "object",
                "properties": {
                    "total": { "type": "integer" },
                    "showing": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "has_more": { "type": "boolean" },
                    "next_offset": { "type": ["integer", "null"] },
                    "tasks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "title": { "type": "string" },
                                "status": { "type": ["string", "null"] },
                                "type": { "type": ["string", "null"] },
                                "node_type": { "type": ["string", "null"] },
                                "pr_url": { "type": ["string", "null"] },
                                "branch": { "type": ["string", "null"] },
                                "created": { "type": ["string", "null"] },
                                "intent": { "type": ["integer", "null"] },
                                "project": { "type": ["string", "null"] },
                                "parent": { "type": ["string", "null"] },
                                "blocked": { "type": "boolean" },
                                "is_context": { "type": "boolean" },
                                "tags": { "type": "array", "items": { "type": "string" } },
                                "children": { "type": "array", "items": { "type": "object" } }
                            }
                        }
                    },
                    "tree": { "type": "string" },
                    "timed_out": { "type": "array", "items": { "type": "string" } }
                }
            }),
            "nested_tasks" => serde_json::json!({
                "type": "object",
                "properties": {
                    "total": { "type": "integer" },
                    "showing": { "type": "integer" },
                    "projects": { "type": "object" },
                    "tasks": { "type": "array", "items": { "type": "object" } },
                    "items": { "type": "array", "items": { "type": "object" } },
                    "tree": { "type": "string" }
                }
            }),
            "get_task" => {
                let mut props = serde_json::Map::new();
                if let serde_json::Value::Object(m) = serde_json::json!({
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "status": { "type": "string" },
                    "project": { "type": "string" },
                    "classification": { "type": "string" },
                    "frontmatter": { "type": "object" },
                    "depends_on": { "type": "array", "items": { "type": "object" } },
                    "blocks": { "type": "array", "items": { "type": "object" } },
                    "soft_blocks": { "type": "array", "items": { "type": "object" } },
                    "children": { "type": "array", "items": { "type": "object" } },
                    "subtasks": { "type": "array", "items": { "type": "object" } },
                    "parent": { "type": "object" },
                    "closes": { "type": "array", "items": { "type": "object" } },
                    "goals": { "type": "array", "items": { "type": "object" } },
                    "contributes_to": { "type": "array", "items": { "type": "object" } },
                    "contributed_by": { "type": "array", "items": { "type": "string" } }
                }) {
                    props.extend(m);
                }
                if let serde_json::Value::Object(m) = serde_json::json!({
                    "links_in_count": { "type": "integer" },
                    "children_count": { "type": "integer" },
                    "subtasks_count": { "type": "integer" },
                    "blocks_count": { "type": "integer" },
                    "soft_blocks_count": { "type": "integer" },
                    "contributed_by_count": { "type": "integer" },
                    "blocked": { "type": "boolean" },
                    "parse_warnings": parse_warnings_schema(),
                    "days_until_due": { "type": "integer" },
                    "links_out": { "type": "array", "items": { "type": "object" } },
                    "links_in": { "type": "array", "items": { "type": "object" } },
                    "flow": { "type": "object" },
                    "display": { "type": "object" },
                    "salience": { "type": ["number", "null"] },
                    "truncated": { "type": "boolean" },
                    "body_bytes": { "type": "integer" },
                    "next_body_offset": { "type": ["integer", "null"] },
                    "routes": { "type": "object" },
                    "routes_truncated": { "type": "boolean" },
                    "explanation": { "type": "string" },
                    "body": { "type": "string" },
                    "items": { "type": "array", "items": { "type": "object" } },
                    "not_found": { "type": "array", "items": { "type": "string" } },
                    "timed_out": { "type": "array", "items": { "type": "string" } }
                }) {
                    props.extend(m);
                }
                serde_json::json!({ "type": "object", "properties": props })
            }
            "get_task_status" => serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "status": { "type": "string" },
                    "ready": { "type": "boolean" },
                    "blocked": { "type": "boolean" },
                    "assignee": { "type": "string" }
                },
                "required": ["id", "status", "ready", "blocked"]
            }),
            "update_task" => serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "status": { "type": "string" },
                    "modified": { "type": "string" },
                    "message": { "type": "string" },
                    "lint_warnings": lint_warnings_schema()
                }
            }),
            "decompose_task" => serde_json::json!({
                "type": "object",
                "properties": {
                    "parent_id": { "type": "string" },
                    "subtasks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "filename": { "type": "string" },
                                "path": { "type": "string" },
                                "title": { "type": "string" }
                            }
                        }
                    },
                    "created_ids": { "type": "array", "items": { "type": "string" } },
                    "message": { "type": "string" }
                }
            }),
            "get_dependency_tree" => serde_json::json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "direction": { "type": "string" },
                    "depth": { "type": "integer" },
                    "nodes": { "type": "array", "items": { "type": "object" } },
                    "edges": { "type": "array", "items": { "type": "object" } },
                    "tree": { "type": "object" },
                    "truncated": { "type": "boolean" }
                }
            }),
            "pkb_trace" => serde_json::json!({
                "type": "object",
                "properties": {
                    "from": { "type": "string" },
                    "to": { "type": "string" },
                    "paths": { "type": "array", "items": { "type": "object" } },
                    "found": { "type": "boolean" }
                }
            }),
            "detect_weight_divergence" => serde_json::json!({
                "type": "object",
                "properties": {
                    "divergences": { "type": "array", "items": { "type": "object" } },
                    "total": { "type": "integer" },
                    "showing": { "type": "integer" },
                    "count": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "has_more": { "type": "boolean" },
                    "next_offset": { "type": ["integer", "null"] },
                    "threshold_days": { "type": "integer" }
                }
            }),
            "graph_excalidraw" => serde_json::json!({
                "type": "object",
                "properties": {
                    "type": { "type": "string" },
                    "version": { "type": "integer" },
                    "source": { "type": "string" },
                    "elements": { "type": "array", "items": { "type": "object" } },
                    "appState": { "type": "object" },
                    "files": { "type": "object" }
                }
            }),
            "export_graph" => serde_json::json!({
                "type": "object",
                "properties": {
                    "format": { "type": "string" },
                    "path": { "type": "string" },
                    "bytes": { "type": "integer" },
                    "node_count": { "type": "integer" },
                    "edge_count": { "type": "integer" },
                    "nodes": {
                        "type": "array",
                        "items": export_graph_node_item_schema()
                    },
                    "edges": {
                        "type": "array",
                        "items": export_graph_edge_item_schema()
                    },
                    "dot": { "type": "string" },
                    "ready": { "type": "array", "items": { "type": "string" } },
                    "blocked": { "type": "array", "items": { "type": "string" } },
                    "roots": { "type": "array", "items": { "type": "string" } },
                    "cliff": { "type": "array", "items": { "type": "string" } }
                }
            }),
            "diff_excalidraw" => serde_json::json!({
                "type": "object",
                "properties": {
                    "added": { "type": "array", "items": { "type": "object" } },
                    "updated": { "type": "array", "items": { "type": "object" } },
                    "removed": { "type": "array", "items": { "type": "object" } },
                    "edge_mutations": { "type": "array", "items": { "type": "object" } },
                    "conflicts": { "type": "array", "items": { "type": "object" } }
                }
            }),
            "sync_excalidraw" => serde_json::json!({
                "type": "object",
                "properties": {
                    "dry_run": { "type": "boolean" },
                    "applied": { "type": "array", "items": { "type": "object" } },
                    "errors": { "type": "array", "items": { "type": "string" } },
                    "message": { "type": "string" }
                }
            }),
            "list_excalidraw" => serde_json::json!({
                "type": "object",
                "properties": {
                    "canvases": { "type": "array", "items": { "type": "object" } },
                    "count": { "type": "integer" },
                    "showing": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "has_more": { "type": "boolean" },
                    "next_offset": { "type": ["integer", "null"] },
                    "items": { "type": "array", "items": { "type": "object" } },
                    "total": { "type": "integer" }
                }
            }),
            "get_excalidraw" => serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "scene": { "type": "object" },
                    "elements": { "type": "array", "items": { "type": "object" } },
                    "appState": { "type": "object" }
                }
            }),
            "write_excalidraw" => serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "bytes_written": { "type": "integer" },
                    "message": { "type": "string" }
                }
            }),
            "task_summary" => serde_json::json!({
                "type": "object",
                "properties": {
                    "ready": { "type": "integer" },
                    "blocked": { "type": "integer" },
                    "total": { "type": "integer" },
                    "intent_breakdown": { "type": "object" },
                    "project": { "type": "string" }
                }
            }),
            "find_duplicates" => serde_json::json!({
                "type": "object",
                "properties": {
                    "total_clusters": { "type": "integer" },
                    "total_duplicates": { "type": "integer" },
                    "clusters": { "type": "array", "items": { "type": "object" } }
                }
            }),
            "batch_merge" => serde_json::json!({
                "type": "object",
                "properties": {
                    "canonical": { "type": "string" },
                    "merged_ids": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean" },
                    "actions": { "type": "array", "items": { "type": "object" } },
                    "errors": { "type": "array", "items": { "type": "string" } },
                    "message": { "type": "string" }
                }
            }),
            "batch_create_epics" => serde_json::json!({
                "type": "object",
                "properties": {
                    "created_epics": { "type": "array", "items": { "type": "object" } },
                    "dry_run": { "type": "boolean" },
                    "message": { "type": "string" }
                }
            }),
            "get_stats" => serde_json::json!({
                "type": "object",
                "properties": {
                    "tools": { "type": "object" },
                    "total_calls": { "type": "integer" },
                    "total_response_bytes": { "type": "integer" }
                }
            }),
            "status" => serde_json::json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "version": { "type": "string" },
                    "git_hash": { "type": "string" },
                    "build_profile": { "type": "string" },
                    "index": {
                        "type": "object",
                        "properties": {
                            "document_count": { "type": "integer" },
                            "node_count": { "type": "integer" },
                            "ghost_node_count": { "type": "integer" },
                            "disk_file_count": { "type": "integer" },
                            "indexed_file_count": { "type": "integer" },
                            "unparseable_file_count": { "type": "integer" },
                            "vector_count": { "type": "integer" },
                            "last_reindex": { "type": "object" }
                        }
                    },
                    "queue": {
                        "type": "object",
                        "properties": {
                            "depth": { "type": "integer" },
                            "embed_pending": { "type": "integer" },
                            "deferred_paths": { "type": "integer" }
                        }
                    },
                    "write_state": {
                        "type": "object",
                        "properties": {
                            "index_locked": { "type": "boolean" },
                            "external_lock_held": { "type": "boolean" },
                            "save_in_flight": { "type": "boolean" },
                            "embed_worker_running": { "type": "boolean" },
                            "graph_rebuild_pending": { "type": "boolean" }
                        }
                    },
                    "liveness": {
                        "type": "object",
                        "properties": {
                            "active_waiters": { "type": "integer" },
                            "last_successful_embed_age_ms": { "type": ["integer", "null"] },
                            "max_mutex_hold_ms": { "type": "integer" }
                        }
                    },
                    "freshness": {
                        "type": "object",
                        "properties": {
                            "is_fresh": { "type": "boolean" },
                            "stale_documents": { "type": "integer" },
                            "stale_document_paths": { "type": "array", "items": { "type": "string" } },
                            "stale_paths_total": { "type": "integer" },
                            "stale_paths_truncated": { "type": "boolean" }
                        }
                    }
                }
            }),
            "refresh_graph" => serde_json::json!({
                "type": "object",
                "properties": {
                    "nodes_loaded": { "type": "integer" },
                    "elapsed_ms": { "type": "number" },
                    "message": { "type": "string" },
                    "is_fresh": { "type": "boolean" }
                }
            }),
            "repair_index_orphans" => serde_json::json!({
                "type": "object",
                "properties": {
                    "dry_run": { "type": "boolean" },
                    "orphans_found": { "type": "integer" },
                    "orphans_purged": { "type": "integer" },
                    "orphaned_ids": { "type": "array", "items": { "type": "string" } }
                }
            }),
            "task_search" => serde_json::json!({
                "type": "object",
                "properties": {
                    "total": { "type": "integer" },
                    "showing": { "type": "integer" },
                    "items": { "type": "array", "items": { "type": "object" } },
                    "tasks": { "type": "array", "items": { "type": "object" } }
                }
            }),
            "list_memories" | "retrieve_memory" => serde_json::json!({
                "type": "object",
                "properties": {
                    "total": { "type": "integer" },
                    "showing": { "type": "integer" },
                    "items": { "type": "array", "items": { "type": "object" } },
                    "memories": { "type": "array", "items": { "type": "object" } }
                }
            }),
            "search_by_tag" => serde_json::json!({
                "type": "object",
                "properties": {
                    "total": { "type": "integer" },
                    "showing": { "type": "integer" },
                    "items": { "type": "array", "items": { "type": "object" } },
                    "documents": { "type": "array", "items": { "type": "object" } }
                }
            }),
            "resolve" => serde_json::json!({
                "type": "object",
                "properties": {
                    "count": { "type": "integer" },
                    "resolved_ids": { "type": "array", "items": { "type": "string" } },
                    "entries": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "query": { "type": "string" },
                                "state": { "type": "string" },
                                "id": { "type": ["string", "null"] },
                                "title": { "type": ["string", "null"] },
                                "type": { "type": ["string", "null"] },
                                "status": { "type": ["string", "null"] },
                                "tier": { "type": ["string", "null"] },
                                "candidates": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "id": { "type": "string" },
                                            "title": { "type": "string" },
                                            "type": { "type": ["string", "null"] },
                                            "status": { "type": ["string", "null"] },
                                            "tier": { "type": "string" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }),
            "hydrate" => serde_json::json!({
                "type": "object",
                "properties": {
                    "abstained": { "type": "boolean" },
                    "reason": { "type": "string" },
                    "brief": { "type": "string" },
                    "count": { "type": "integer" },
                    "items": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "string" },
                                "title": { "type": "string" },
                                "type": { "type": ["string", "null"] },
                                "status": { "type": ["string", "null"] },
                                "modified": { "type": ["string", "null"] },
                                "heading": { "type": ["string", "null"] },
                                "score": { "type": "number" },
                                "snippet": { "type": "string" },
                                "extract": { "type": "string" },
                                "as_at": { "type": "string" },
                                "maturity": { "type": "string" },
                                "confidence": { "type": "number" },
                                "superseded_by": { "type": "array", "items": { "type": "string" } },
                                "conflict_warnings": { "type": "array", "items": { "type": "string" } },
                                "pinned": { "type": "boolean" }
                            }
                        }
                    },
                    "ranking": { "type": "string" },
                    "reranker_loaded": { "type": "boolean" },
                    "degraded": { "type": "boolean" },
                    "query_truncated": { "type": "boolean" },
                    "prompt_kind": { "type": "string" }
                }
            }),
            "feed" => serde_json::json!({
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "events": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "seq": { "type": "integer" },
                                "timestamp": { "type": "string" },
                                "event_type": { "type": "string" },
                                "project": { "type": ["string", "null"] },
                                "role": { "type": ["string", "null"] },
                                "actor": { "type": ["string", "null"] },
                                "task_id": { "type": ["string", "null"] },
                                "doc_id": { "type": ["string", "null"] },
                                "verdict_id": { "type": ["string", "null"] },
                                "artifacts": { "type": "array", "items": { "type": "string" } },
                                "summary": { "type": "string" }
                            }
                        }
                    },
                    "count": { "type": "integer" },
                    "next_seq": { "type": "integer" },
                    "latest_seq": {
                        "type": "integer",
                        "description": "Current head sequence number in the event feed."
                    },
                    "posted": { "type": "boolean" },
                    "seq": { "type": ["integer", "null"] }
                }
            }),
            _ => serde_json::json!({
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "message": { "type": "string" }
                }
            }),
        }
    }
}

#[cfg(test)]
mod annotation_tests {
    use super::*;

    #[tokio::test]
    async fn test_tool_annotations_audit() {
        let tools = PkbSearchServer::get_all_tools();

        for tool in tools {
            // 1. Every tool must have a title
            assert!(
                tool.title.is_some(),
                "Tool '{}' is missing a human-readable title. Use .with_title()",
                tool.name
            );

            // 2. Safety hints check
            // Note: Creation tools (create_*) don't require read_only or destructive hints
            // but they still need a title.
            let annotations = tool.annotations.as_ref();
            let is_creation = tool.name.starts_with("create")
                || tool.name.contains("decompose")
                || tool.name.contains("create_epics");

            if !is_creation {
                let has_hint = annotations
                    .map(|a| a.read_only_hint.is_some() || a.destructive_hint.is_some())
                    .unwrap_or(false);
                // Some tools like 'append', 'complete_task', 'release_task' are writes but NOT destructive nor read-only.
                // The requirement says "read-only OR destructive OR neither explicitly".
                // I'll check that if it's NOT one of those known write tools, it should probably have a hint.
                let is_known_write = [
                    "append",
                    "add_observations",
                    "delete_observations",
                    "claim_task",
                    "complete_task",
                    "release_task",
                    "update_task",
                    "update_body",
                    "edit_body",
                    "edit",
                    "batch_update",
                    "batch_reparent",
                    "batch_merge",
                    "batch_reclassify",
                ]
                .contains(&&*tool.name);

                if !is_known_write {
                    assert!(
                        has_hint,
                        "Tool '{}' should have a safety hint (readOnlyHint or destructiveHint).",
                        tool.name
                    );
                }
            }

            // 3. Contradictory hints check
            if let Some(ann) = annotations {
                assert!(
                    !(ann.read_only_hint == Some(true) && ann.destructive_hint == Some(true)),
                    "Tool '{}' has contradictory hints (read-only AND destructive)",
                    tool.name
                );
            }
        }
    }

    #[tokio::test]
    async fn test_no_top_level_composition_keywords() {
        // Anthropic rejects tool schemas that have anyOf/allOf/oneOf at the top level of
        // inputSchema. They are only allowed nested inside a property.
        let tools = PkbSearchServer::get_all_tools();
        for tool in &tools {
            let schema = serde_json::to_value(&tool.input_schema).unwrap();
            for keyword in ["anyOf", "allOf", "oneOf"] {
                assert!(
                    !schema.as_object().map(|o| o.contains_key(keyword)).unwrap_or(false),
                    "Tool '{}' has '{}' at the top level of inputSchema — Anthropic rejects this (HTTP 400). Nest it inside a property instead.",
                    tool.name,
                    keyword,
                );
            }
        }
    }

    /// Full embedding reindex (pkb reindex --force) must remain CLI-only.
    /// No MCP tool name may suggest a full reindex path.
    #[test]
    fn test_no_full_reindex_tool_on_mcp_surface() {
        let tools = PkbSearchServer::get_all_tools();
        let suspect: Vec<String> = tools
            .iter()
            .filter(|t| {
                t.name.contains("reindex")
                    || t.name.contains("force_index")
                    || t.name.contains("embed_all")
                    || t.name.contains("full_index")
            })
            .map(|t| t.name.to_string())
            .collect();
        assert!(
            suspect.is_empty(),
            "Full reindex must remain CLI-only (pkb reindex --force). \
             These MCP tool names look like full reindex paths: {suspect:?}",
        );
    }
}
