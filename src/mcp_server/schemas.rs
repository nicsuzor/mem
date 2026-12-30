use std::collections::HashMap;
#[cfg(test)]
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use rmcp::model::*;

use super::{
    PkbSearchServer, FEED_MAX_LIMIT, GET_BATCH_MAX_IDS, GOAL_TYPE_ENUM, LIST_DEFAULT_LIMIT,
    LIST_MAX_LIMIT, MAX_READ_MAX_BYTES, RESOLVE_MAX_IDS, SEARCH_MAX_LIMIT,
};

static PUBLISHED_TOOLS: OnceLock<Vec<Tool>> = OnceLock::new();
static ALL_TOOLS_BY_NAME: OnceLock<HashMap<String, Tool>> = OnceLock::new();
#[cfg(test)]
static PUBLISHED_TOOL_PROPS: OnceLock<HashMap<String, HashSet<String>>> = OnceLock::new();
static PUBLISHED_TOOL_SCHEMAS: OnceLock<HashMap<String, JsonObject>> = OnceLock::new();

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
        "genre": { "type": "string", "description": "Subtype (e.g. spec, review, daily)" },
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
        "verdict_id": { "type": ["string", "null"] },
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

fn type_filter_schema(for_search: bool) -> serde_json::Value {
    let types = crate::graph::VALID_NODE_TYPES.join("|");
    let project_hint = if for_search {
        "not a project slug; filter projects via list_documents/list_tasks 'project'"
    } else {
        "not a project slug; use 'project' parameter instead"
    };
    serde_json::json!({
        "type": "string",
        "description": format!(
            "Document type filter ({project_hint}): {types}. Supports comma lists, =exact, !negate, !=exact-negate."
        ),
        "examples": crate::graph::VALID_NODE_TYPES
    })
}

#[cfg(test)]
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

pub(crate) fn published_tool_input_schema(name: &str) -> Option<&'static JsonObject> {
    let map = PUBLISHED_TOOL_SCHEMAS.get_or_init(|| {
        PkbSearchServer::get_all_tools()
            .into_iter()
            .filter(|t| {
                t.input_schema.get("additionalProperties") == Some(&serde_json::json!(false))
            })
            .map(|t| (t.name.into_owned(), (*t.input_schema).clone()))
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
        name.strip_prefix("pkb_").unwrap_or(name)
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
                        "type": type_filter_schema(true),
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
                            "items": {
                                "type": "string",
                                "enum": super::handlers_task::GET_TASK_FIELDS
                            }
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
                        "type": type_filter_schema(false),
                        "genre": { "type": "string" },
                        "project": { "type": "string" },
                        "parent": { "type": "string" },
                        "status": { "type": "string" },
                        "title_contains": { "type": "string" },
                        "since": { "type": "string" },
                        "before": { "type": "string" },
                        "fields": {
                            "type": ["string", "array"],
                            "items": {
                                "type": "string",
                                "enum": super::handlers_document::LIST_DOCUMENTS_FIELDS
                            }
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
                            "items": {
                                "type": "string",
                                "enum": crate::graph::VALID_STATUSES
                            },
                            "description": "Stored task status filter (not 'active' or 'blocked'; comma-separated string or array)."
                        },
                        "intent": { "type": "integer", "description": "intent <= N (0-4)" },
                        "severity": { "type": "integer", "minimum": 0, "maximum": 4 },
                        "goal_type": { "type": "string" },
                        "assignee": { "type": "string" },
                        "type": { "type": "string" },
                        "title_contains": { "type": "string" },
                        "complexity": { "type": "string" },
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
                                "enum": ["index", "knowledge", "work", "workflow", "contact", "task", "target", "log"]
                            },
                            "slug": { "type": "string", "maxLength": 30, "description": "<= 30 chars" },
                            "id": { "type": "string" },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "body": { "type": "string" },
                            "status": { "type": "string", "enum": ["inbox", "ready", "queued", "in_progress", "review", "someday", "failed", "archived"] },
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
                            "dir": { "type": "string", "description": "Optional directory override (default: <parent domain>/tasks or <default domain>/tasks)" },
                            "filename": { "type": "string" },
                            "type": { "type": "string", "enum": ["task", "target"] },
                            "status": { "type": "string", "enum": ["inbox", "ready", "queued", "in_progress", "review", "someday", "failed"] },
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
                                "enum": ["inbox", "ready", "queued", "in_progress", "review", "done", "paused", "someday", "cancelled", "partial", "failed", "archived"]
                            },
                            "type": {
                                "type": "string",
                                "enum": ["index", "knowledge", "work", "workflow", "contact", "task", "target", "log"]
                            },
                            "priority": { "type": "integer" },
                            "title": { "type": "string" },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "parent": { "type": "string" },
                            "depends_on": { "type": "array", "items": { "type": "string" } },
                            "assignee": { "type": "string" },
                            "handled_at": { "type": ["string", "null"] },
                            "handled_by": { "type": ["string", "null"] },
                            "verdict_id": { "type": ["string", "null"] },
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
                            "reason": { "type": ["string", "null"] },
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
                "Delete docs by `id`/`ids` (optional `type`). Reports `still_linked_from` and `lint_warnings`.",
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
                "Claim task (in_progress).",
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
                "Release task (`summary` required; releasing to done requires all acceptance checklist items in the task body to be ticked (- [x]); non-done needs `reason`). Omit `id` for ad-hoc task (needs `project`).",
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
            ),
            Tool::new(
                "export_graph",
                "Export the knowledge/task graph as GraphViz DOT syntax (`digraph PKB { ... }`) or structured JSON for external rendering (`dot -Tsvg`, `neato`, `sfdp`), deep structural analysis, or visualization dashboards. Nodes carry id/title/status/type; edges cover depends_on, contributes_to, supersedes, closes, and parent-child hierarchy. Labels are escaped for safe DOT syntax.",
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
        ];
        for tool in &mut tools {
            Arc::make_mut(&mut tool.input_schema)
                .insert("additionalProperties".to_string(), serde_json::json!(false));
        }
        Self::attach_output_schemas(&mut tools);
        tools
    }

    pub fn get_retired_tools() -> Vec<Tool> {
        Vec::new()
    }

    pub fn get_all_tools() -> Vec<Tool> {
        let mut tools = Self::get_published_tools();
        tools.extend(Self::get_retired_tools());
        tools
    }

    pub fn output_schema_for_tool(name: &str) -> serde_json::Value {
        match name {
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
                        "salience": { "type": ["number", "null"] },
                        "matches": { "type": "integer" },
                        "line": { "type": "integer" },
                        "title_match": { "type": "boolean" },
                        "modified": { "type": ["string", "null"] },
                        "genre": { "type": ["string", "null"] }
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
                    "abstained": { "type": "boolean" },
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
            "edit_body" => serde_json::json!({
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
                    "modified": { "type": "string" },
                    "message": { "type": "string" },
                    "created_id": { "type": "string" },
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
                                "complexity": { "type": ["string", "null"] },
                                "blocked": { "type": "boolean" },
                                "is_context": { "type": "boolean" },
                                "tags": { "type": "array", "items": { "type": "string" } },
                                "verdict_id": { "type": ["string", "null"] },
                                "handled_at": { "type": ["string", "null"] },
                                "handled_by": { "type": ["string", "null"] },
                                "children": { "type": "array", "items": { "type": "object" } }
                            }
                        }
                    },
                    "tree": { "type": "string" },
                    "timed_out": { "type": "array", "items": { "type": "string" } }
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
                    "goals": { "type": "array", "items": { "type": "string" } },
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
                    "reranker_reason": { "type": "string" },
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
                                "summary": { "type": "string" },
                                "client_name": { "type": ["string", "null"] },
                                "user_agent": { "type": ["string", "null"] },
                                "session_id": { "type": ["string", "null"] },
                                "trace_id": { "type": ["string", "null"] }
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
                // Some tools like 'append', 'release_task' are writes but NOT destructive nor read-only.
                // The requirement says "read-only OR destructive OR neither explicitly".
                // I'll check that if it's NOT one of those known write tools, it should probably have a hint.
                let is_known_write = [
                    "append",
                    "claim_task",
                    "release_task",
                    "update_task",
                    "update_body",
                    "edit_body",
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
