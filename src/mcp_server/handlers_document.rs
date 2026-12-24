use rmcp::model::*;
use rmcp::ErrorData as McpError;
use serde_json::Value as JsonValue;
use std::borrow::Cow;
use std::path::{Path, PathBuf};

use super::{PkbSearchServer, MAX_RESULTS};

fn type_guard_matches(node_type: &str, guard: &str) -> bool {
    !node_type.is_empty()
        && (node_type.eq_ignore_ascii_case(guard)
            || matches!(
                (
                    crate::graph::try_normalize_node_type(guard),
                    crate::graph::try_normalize_node_type(node_type),
                ),
                (Some(g), Some(n)) if g == n
            ))
}

pub(crate) const GET_DOCUMENT_FIELDS: &[&str] = &[
    "blocks",
    "blocks_count",
    "body",
    "body_bytes",
    "children",
    "children_count",
    "contact",
    "contributed_by",
    "contributed_by_count",
    "frontmatter",
    "genre",
    "id",
    "links_in",
    "links_in_count",
    "parse_warnings",
    "salience",
    "soft_blocks",
    "soft_blocks_count",
    "subtasks",
    "subtasks_count",
    "title",
    "truncated",
    "type",
];

pub(super) fn resolve_type_and_genre_filter<'a>(
    doc_type: Option<&'a str>,
    explicit_genre: Option<&'a str>,
) -> (Option<&'a str>, Option<&'a str>) {
    let explicit_is_template = explicit_genre.is_some_and(|g| g.eq_ignore_ascii_case("template"));
    if let Some(raw) = doc_type {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !trimmed.contains(',') && !trimmed.starts_with('!') {
            let exact = trimmed.strip_prefix('=').unwrap_or(trimmed).trim();
            if exact.eq_ignore_ascii_case("template") || exact.eq_ignore_ascii_case("workflow") {
                let genre = if explicit_is_template {
                    None
                } else {
                    explicit_genre
                };
                return (Some("workflow"), genre);
            }
            if exact.eq_ignore_ascii_case("work") && explicit_is_template {
                return (Some("workflow"), None);
            }
        }
        (doc_type, explicit_genre)
    } else if explicit_is_template {
        (Some("workflow"), None)
    } else {
        (None, explicit_genre)
    }
}

pub(super) fn matches_genre_filter(
    node_genre: Option<&str>,
    effective_genre: Option<&str>,
) -> bool {
    match effective_genre {
        Some(req) => node_genre.is_some_and(|g| g.eq_ignore_ascii_case(req)),
        None => true,
    }
}

pub(crate) const LIST_DOCUMENTS_FIELDS: &[&str] = &[
    "alias",
    "aliases",
    "description",
    "genre",
    "id",
    "modified",
    "parent",
    "project",
    "status",
    "tags",
    "title",
    "type",
];

impl PkbSearchServer {
    pub(crate) fn handle_get_document(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        if let Some(raw_detail) = args.get("detail") {
            const VALID_DOC_DETAILS: &[&str] = &["metadata", "summary", "full"];
            if let Some(d) = raw_detail.as_str() {
                if !VALID_DOC_DETAILS.contains(&d.to_ascii_lowercase().as_str()) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Invalid detail '{d}'. Valid values: metadata, summary, full"
                        )),
                        data: None,
                    });
                }
            } else {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Invalid detail. Valid values: metadata, summary, full"),
                    data: None,
                });
            }
        }
        if args.get("path").is_some() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("The 'path' parameter is no longer supported. Please use 'id' instead (supports ID, filename stem, or title)."),
                data: None,
            });
        }
        super::parse_and_validate_fields_param(args, "get_document", GET_DOCUMENT_FIELDS)?;

        if let Some(id_array) = args.get("ids").and_then(|v| v.as_array()) {
            let mut items = Vec::new();
            let mut not_found = Vec::new();
            let mut timed_out = Vec::new();
            let budget_ms = args.get("budget_ms").and_then(|v| v.as_u64());
            let start = std::time::Instant::now();

            for (idx, id_val) in id_array.iter().enumerate() {
                let id_str = id_val.as_str().unwrap_or_default();
                if let Some(b) = budget_ms {
                    if start.elapsed().as_millis() as u64 >= b {
                        for rem in &id_array[idx..] {
                            let s = rem.as_str().unwrap_or_default();
                            timed_out.push(serde_json::json!(s));
                        }
                        break;
                    }
                }
                let mut single_args = args.clone();
                if let Some(obj) = single_args.as_object_mut() {
                    obj.remove("ids");
                    obj.insert("id".to_string(), serde_json::json!(id_str));
                }
                match self.handle_get_document_single(&single_args) {
                    Ok(res) => {
                        if let Some(val) = res.structured_content {
                            items.push(val);
                        } else if let Some(first) = res.content.first().and_then(|c| c.as_text()) {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&first.text) {
                                items.push(v);
                            }
                        }
                    }
                    Err(_) => {
                        not_found.push(serde_json::json!(id_str));
                    }
                }
            }
            let mut res_obj = serde_json::json!({
                "items": items,
                "not_found": not_found,
            });
            if budget_ms.is_some() || !timed_out.is_empty() {
                res_obj["timed_out"] = serde_json::json!(timed_out);
            }
            let text = serde_json::to_string(&res_obj).unwrap_or_default();
            return Ok(Self::structured_result(text, res_obj));
        }

        self.handle_get_document_single(args)
    }

    pub(crate) fn handle_get_document_single(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let fields_filter =
            super::parse_and_validate_fields_param(args, "get_document", GET_DOCUMENT_FIELDS)?;
        let query = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        if let Some(res) = super::served_resource(query) {
            let doc = serde_json::json!({
                "id": res.uri,
                "title": res.name,
                "type": "work",
                "body": res.content,
            });
            let text = serde_json::to_string(&doc).unwrap_or_default();
            return Ok(Self::structured_result(text, doc));
        }

        // Try ID/flexible resolution first (covers IDs, filename stems, titles, permalinks)
        let (path, label, node_id, node_type, node_genre, node_contact) = {
            let graph = self.graph.read();
            if let Some(node) = graph.resolve(query) {
                let abs_path = self.abs_path_for_node(node, Some(&graph))?;
                (
                    abs_path,
                    node.label.clone(),
                    node.id.clone(),
                    node.node_type.clone(),
                    node.genre.clone(),
                    node.contact.clone(),
                )
            } else {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!("Document not found: {query}")),
                    data: None,
                });
            }
        };

        if !path.exists() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("File not found for ID '{query}'")),
                data: None,
            });
        }

        // A resolved path that exists but is a directory (a document/directory
        // name collision) must not fall through to a bare EISDIR from
        // read_to_string below.
        if path.is_dir() {
            let rel = path.strip_prefix(&self.pkb_root).unwrap_or(&path).display();
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "'{query}' resolves to a directory, not a file, at '{rel}' — a document/directory \
                     name collision. There is no file to read for this id. Rename or remove the \
                     colliding directory, or repair the index entry for '{query}'."
                )),
                data: None,
            });
        }

        let content = std::fs::read_to_string(&path).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to read file: {e}")),
            data: None,
        })?;

        let detail = args.get("detail").and_then(|v| v.as_str());
        if let Some(raw_detail) = args.get("detail") {
            const VALID_DOC_DETAILS: &[&str] = &["metadata", "summary", "full"];
            if let Some(d) = raw_detail.as_str() {
                if !VALID_DOC_DETAILS.contains(&d.to_ascii_lowercase().as_str()) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(format!(
                            "Invalid detail '{d}'. Valid values: metadata, summary, full"
                        )),
                        data: None,
                    });
                }
            } else {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Invalid detail. Valid values: metadata, summary, full"),
                    data: None,
                });
            }
        }

        let max_bytes = args
            .get("max_bytes")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        let metadata_only = args
            .get("metadata_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || detail == Some("metadata");
        let include_fan_in = args
            .get("include_fan_in")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let is_lean_detail = metadata_only || detail == Some("summary");
        let wants_count = |k: &str| -> bool {
            !is_lean_detail || fields_filter.as_ref().is_some_and(|f| f.contains(k))
        };
        let wants_fan_in = |k: &str| -> bool {
            (include_fan_in && !is_lean_detail)
                || fields_filter.as_ref().is_some_and(|f| f.contains(k))
        };
        let default_fmt = if args.get("fields").is_some() || args.get("budget_ms").is_some() {
            "json"
        } else {
            "markdown"
        };
        let format =
            super::validate_format_param(args, &["markdown", "json", "body"], default_fmt)?;
        if metadata_only && format.eq_ignore_ascii_case("body") {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Cannot combine metadata_only=true with format='body'"),
                data: None,
            });
        }

        let matter = gray_matter::Matter::<gray_matter::engine::YAML>::new();
        let parsed = matter.parse(&content);
        let mut frontmatter = parsed
            .data
            .as_ref()
            .and_then(|d| d.deserialize::<JsonValue>().ok())
            .unwrap_or(JsonValue::Object(serde_json::Map::new()));
        if metadata_only {
            Self::prune_null_and_empty_preserving_arrays(&mut frontmatter);
        } else {
            Self::prune_null_and_empty(&mut frontmatter);
        }

        let body = parsed.content.trim().to_string();
        let (truncated_body, truncated, total_bytes) = if detail == Some("summary") {
            let limit = max_bytes.unwrap_or(300).min(300);
            let (exc, was_cut) = Self::excerpt_body(&body, limit);
            let total = body.len();
            (exc, was_cut, total)
        } else {
            Self::truncate_body_with_info(body, max_bytes)
        };

        let salience_score = self
            .salience_store
            .write()
            .record_access(&node_id, crate::salience::AccessType::McpRetrieval);

        let mut structured = serde_json::json!({
            "id": node_id,
            "title": label,
            "frontmatter": frontmatter,
            "truncated": truncated,
            "body_bytes": total_bytes,
            "salience": salience_score,
        });
        if let Some(ref nt) = node_type {
            structured["type"] = serde_json::json!(nt);
        }
        if let Some(ref g) = node_genre {
            structured["genre"] = serde_json::json!(g);
        }
        if let Some(ref cf) = node_contact {
            structured["contact"] = serde_json::json!(cf);
        }

        {
            let graph = self.graph.read();
            let links_in_vec = graph.links_in(&node_id);
            let node_opt = graph.resolve(&node_id);
            let resolve_ref = |rid: &str| -> serde_json::Value {
                if let Some(n) = graph.resolve(rid) {
                    serde_json::json!({
                        "id": n.id,
                        "title": n.label,
                        "status": n.status,
                    })
                } else {
                    serde_json::json!({ "id": rid })
                }
            };
            let children_ids: &[String] = node_opt.map(|n| n.children.as_slice()).unwrap_or(&[]);
            let subtasks_ids: &[String] = node_opt.map(|n| n.subtasks.as_slice()).unwrap_or(&[]);
            let blocks_ids: &[String] = node_opt.map(|n| n.blocks.as_slice()).unwrap_or(&[]);
            let soft_blocks_ids: &[String] =
                node_opt.map(|n| n.soft_blocks.as_slice()).unwrap_or(&[]);
            let contributed_by_ids: &[String] =
                node_opt.map(|n| n.contributed_by.as_slice()).unwrap_or(&[]);

            if wants_count("links_in_count") {
                structured["links_in_count"] = serde_json::json!(links_in_vec.len());
            }
            if wants_count("children_count") {
                structured["children_count"] = serde_json::json!(children_ids.len());
            }
            if wants_count("subtasks_count") {
                structured["subtasks_count"] = serde_json::json!(subtasks_ids.len());
            }
            if wants_count("blocks_count") {
                structured["blocks_count"] = serde_json::json!(blocks_ids.len());
            }
            if wants_count("soft_blocks_count") {
                structured["soft_blocks_count"] = serde_json::json!(soft_blocks_ids.len());
            }
            if wants_count("contributed_by_count") {
                structured["contributed_by_count"] = serde_json::json!(contributed_by_ids.len());
            }
            if wants_fan_in("links_in") {
                structured["links_in"] = serde_json::json!(links_in_vec);
            }
            if wants_fan_in("children") {
                structured["children"] = serde_json::json!(children_ids
                    .iter()
                    .map(|c| {
                        if let Some(n) = graph.resolve(c) {
                            serde_json::json!({
                                "id": n.id,
                                "title": n.label,
                                "status": n.status,
                                "assignee": n.assignee,
                            })
                        } else {
                            serde_json::json!({ "id": c })
                        }
                    })
                    .collect::<Vec<_>>());
            }
            if wants_fan_in("subtasks") {
                structured["subtasks"] = serde_json::json!(subtasks_ids
                    .iter()
                    .map(|sid| resolve_ref(sid))
                    .collect::<Vec<_>>());
            }
            if wants_fan_in("blocks") {
                structured["blocks"] = serde_json::json!(blocks_ids
                    .iter()
                    .map(|b| resolve_ref(b))
                    .collect::<Vec<_>>());
            }
            if wants_fan_in("soft_blocks") {
                structured["soft_blocks"] = serde_json::json!(soft_blocks_ids
                    .iter()
                    .map(|b| resolve_ref(b))
                    .collect::<Vec<_>>());
            }
            if wants_fan_in("contributed_by") {
                structured["contributed_by"] = serde_json::json!(contributed_by_ids);
            }
            if wants_count("parse_warnings") {
                if let Some(node) = node_opt {
                    if !node.parse_warnings.is_empty() {
                        structured["parse_warnings"] = serde_json::json!(node.parse_warnings);
                    }
                }
            }
        }

        if !metadata_only {
            structured["body"] = serde_json::json!(truncated_body);
        }

        if let Some(ref filter) = fields_filter {
            if let Some(map) = structured.as_object_mut() {
                map.retain(|k, _| filter.contains(k));
            }
        }

        Self::prune_null_and_empty(&mut structured);
        if metadata_only
            && fields_filter
                .as_ref()
                .is_none_or(|f| f.contains("frontmatter"))
            && !frontmatter.as_object().is_some_and(|m| m.is_empty())
        {
            structured["frontmatter"] = frontmatter.clone();
        }
        Self::enforce_item_max_bytes(
            &mut structured,
            max_bytes,
            fields_filter
                .as_ref()
                .is_none_or(|f| f.contains("truncated")),
        );

        if format.eq_ignore_ascii_case("json") {
            let json_str = serde_json::to_string(&structured).unwrap_or_default();
            return Ok(Self::structured_result(json_str, structured));
        }

        if format.eq_ignore_ascii_case("body") {
            return Ok(Self::structured_result(truncated_body, structured));
        }

        if metadata_only {
            let fm_yaml = serde_yaml::to_string(
                &structured
                    .get("frontmatter")
                    .unwrap_or(&serde_json::json!({})),
            )
            .unwrap_or_default();
            return Ok(Self::structured_result(
                format!(
                    "## {} (metadata only)\n\n```yaml\n{}\n```",
                    label,
                    fm_yaml.trim()
                ),
                structured,
            ));
        }

        let (truncated_content, _, _) = if detail == Some("summary") {
            let limit = max_bytes.unwrap_or(300).min(300);
            let (exc, was_cut) = Self::excerpt_body(&content, limit);
            (exc, was_cut, content.len())
        } else {
            Self::truncate_body_with_info(content, max_bytes)
        };
        Ok(Self::structured_result(
            format!("## {}\n\n{}", label, truncated_content),
            structured,
        ))
    }

    pub(crate) fn handle_list_documents(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let tag = args.get("tag").and_then(|v| v.as_str());
        let tags_vec: Option<Vec<String>> = args.get("tags").and_then(|v| {
            if let Some(arr) = v.as_array() {
                Some(
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_ascii_lowercase()))
                        .collect(),
                )
            } else {
                v.as_str().map(|s| {
                    s.split(',')
                        .map(|x| x.trim().to_ascii_lowercase())
                        .filter(|x| !x.is_empty())
                        .collect()
                })
            }
        });
        let doc_type = args.get("type").and_then(|v| v.as_str());
        let explicit_genre = args
            .get("genre")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (effective_doc_type, effective_genre) =
            resolve_type_and_genre_filter(doc_type, explicit_genre);
        let raw_project = args
            .get("project")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resolved_project = self.canonicalize_project_opt(raw_project);
        let parent_filter = args
            .get("parent")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let status = args.get("status").and_then(|v| v.as_str());
        let title_contains = args.get("title_contains").and_then(|v| v.as_str());
        let date_filter =
            crate::date_filter::DateFilter::from_args(args).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Invalid date filter: {e}")),
                data: None,
            })?;
        let default_fmt = if args.get("fields").is_some() || args.get("budget_ms").is_some() {
            "json"
        } else {
            "markdown"
        };
        let format = super::validate_format_param(args, &["markdown", "json"], default_fmt)?;
        let fields_filter =
            super::parse_and_validate_fields_param(args, "list_documents", LIST_DOCUMENTS_FIELDS)?;
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;

        let graph = self.graph.read();
        let resolved_parent_id = parent_filter
            .map(|p| graph.resolve(p).map(|n| n.id.clone()).unwrap_or_else(|| p.to_string()));
        let tc_lower = title_contains.map(|tc| tc.to_lowercase());

        let get_effective_mod = |node: &crate::graph::GraphNode, abs_path: &Path| -> String {
            if let Some(ref fm_mod) = node.modified {
                if !fm_mod.trim().is_empty() {
                    return fm_mod.clone();
                }
            }
            if let Ok(m) = std::fs::metadata(abs_path) {
                if let Ok(sys_time) = m.modified() {
                    let dt: chrono::DateTime<chrono::Utc> = sys_time.into();
                    return dt.to_rfc3339();
                }
            }
            chrono::Utc::now().to_rfc3339()
        };

        let mut results: Vec<(&crate::graph::GraphNode, PathBuf)> = graph
            .nodes_map()
            .values()
            .filter_map(|node| {
                if node.path.as_os_str().is_empty() {
                    return None;
                }
                let abs_path = if node.path.is_absolute() {
                    node.path.clone()
                } else {
                    self.pkb_root.join(&node.path)
                };
                if !abs_path.is_file() {
                    return None;
                }
                if let Some(t) = tag {
                    if !node.tags.iter().any(|have| have.eq_ignore_ascii_case(t)) {
                        return None;
                    }
                }
                if let Some(ref req_tags) = tags_vec {
                    if !req_tags
                        .iter()
                        .all(|want| node.tags.iter().any(|have| have.eq_ignore_ascii_case(want)))
                    {
                        return None;
                    }
                }
                let display_type = node
                    .raw_node_type
                    .as_ref()
                    .and(node.node_type.as_deref());
                if !crate::vectordb::matches_type_filter(display_type, effective_doc_type) {
                    return None;
                }
                if !matches_genre_filter(node.genre.as_deref(), effective_genre) {
                    return None;
                }
                if let Some(ref want_proj) = resolved_project {
                    let raw = raw_project.unwrap_or(want_proj.as_str());
                    if !node
                        .project
                        .as_deref()
                        .is_some_and(|p| p.eq_ignore_ascii_case(want_proj) || p.eq_ignore_ascii_case(raw))
                    {
                        return None;
                    }
                }
                if let Some(ref want_par) = resolved_parent_id {
                    let raw_par = parent_filter.unwrap_or(want_par.as_str());
                    let matched = node
                        .parent
                        .as_deref()
                        .is_some_and(|p| {
                            p.eq_ignore_ascii_case(want_par) || p.eq_ignore_ascii_case(raw_par)
                        })
                        || node.parent_raw.as_deref().is_some_and(|p| {
                            p.eq_ignore_ascii_case(want_par) || p.eq_ignore_ascii_case(raw_par)
                        });
                    if !matched {
                        return None;
                    }
                }
                if let Some(st) = status {
                    if !node
                        .status
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(st))
                    {
                        return None;
                    }
                }
                if let Some(ref needle) = tc_lower {
                    if !node.label.to_lowercase().contains(needle) {
                        return None;
                    }
                }
                if date_filter.is_active() {
                    let mod_time = get_effective_mod(node, &abs_path);
                    if !date_filter.matches(Some(&mod_time)) {
                        return None;
                    }
                }
                Some((node, abs_path))
            })
            .collect();

        results.sort_by(|a, b| a.0.label.cmp(&b.0.label).then_with(|| a.0.id.cmp(&b.0.id)));

        let total = results.len();

        if total == 0 {
            drop(graph);
            let zero = serde_json::json!({
                "total": 0,
                "showing": 0,
                "offset": offset,
                "has_more": false,
                "next_offset": serde_json::Value::Null,
                "documents": [],
            });
            return Ok(Self::structured_result(
                "No documents found matching filters.".to_string(),
                zero,
            ));
        }

        // Default is "all matching" but always capped at MAX_RESULTS so a giant
        // PKB can't blow up a client's context in one response — use `offset`
        // to page through the rest.
        let page: Vec<_> = results
            .into_iter()
            .skip(offset)
            .take(limit.unwrap_or(total).min(MAX_RESULTS))
            .collect();

        let build_doc_obj =
            |node: &crate::graph::GraphNode, abs_path: &Path| -> serde_json::Value {
                let effective_mod = get_effective_mod(node, abs_path);
                let display_type = node
                    .raw_node_type
                    .as_ref()
                    .and(node.node_type.as_deref());
                let mut obj = serde_json::json!({
                    "id": node.id,
                    "title": node.label,
                    "type": display_type,
                    "tags": node.tags,
                    "modified": effective_mod,
                });
                if let Some(ref st) = node.status {
                    obj["status"] = serde_json::json!(st);
                }
                if let Some(ref filter) = fields_filter {
                    if filter.contains("genre") {
                        if let Some(ref genre) = node.genre {
                            obj["genre"] = serde_json::json!(genre);
                        }
                    }
                    if filter.contains("project") {
                        if let Some(ref proj) = node.project {
                            obj["project"] = serde_json::json!(proj);
                        }
                    }
                    if filter.contains("parent") {
                        if let Some(ref par) = node.parent {
                            obj["parent"] = serde_json::json!(par);
                        }
                    }
                    if filter.contains("description") {
                        if let Some(ref desc) = node.description {
                            obj["description"] = serde_json::json!(desc);
                        }
                    }
                    if filter.contains("alias") || filter.contains("aliases") {
                        let mut exact: std::collections::HashSet<String> =
                            std::collections::HashSet::new();
                        exact.insert(node.id.to_lowercase());
                        if let Some(ref tid) = node.task_id {
                            exact.insert(tid.to_lowercase());
                        }
                        if let Some(ref pl) = node.permalink {
                            exact.insert(pl.to_lowercase());
                        }
                        let aliases: Vec<&String> = node
                            .permalinks
                            .iter()
                            .filter(|p| !exact.contains(*p))
                            .collect();
                        if filter.contains("alias") {
                            obj["alias"] = serde_json::json!(aliases);
                        }
                        if filter.contains("aliases") {
                            obj["aliases"] = serde_json::json!(aliases);
                        }
                    }
                    if let Some(map) = obj.as_object_mut() {
                        map.retain(|k, _| filter.contains(k));
                    }
                }
                obj
            };

        let budget_ms = args.get("budget_ms").and_then(|v| v.as_u64());
        let start_time = std::time::Instant::now();
        let mut timed_out: Vec<String> = Vec::new();

        if format.eq_ignore_ascii_case("json") {
            let mut docs: Vec<serde_json::Value> = Vec::new();
            for (idx, (node, abs_path)) in page.iter().enumerate() {
                if let Some(b) = budget_ms {
                    if start_time.elapsed().as_millis() as u64 >= b {
                        for (rem_node, _) in &page[idx..] {
                            timed_out.push(rem_node.id.clone());
                        }
                        break;
                    }
                }
                docs.push(build_doc_obj(node, abs_path));
            }
            drop(graph);

            let showing = docs.len();
            let has_more = offset + showing < total;
            let next_offset = if has_more {
                serde_json::json!(offset + showing)
            } else {
                serde_json::Value::Null
            };

            let mut payload = serde_json::json!({
                "total": total,
                "showing": showing,
                "offset": offset,
                "has_more": has_more,
                "next_offset": next_offset,
                "documents": docs,
            });
            if budget_ms.is_some() || !timed_out.is_empty() {
                payload["timed_out"] = serde_json::json!(timed_out);
            }
            let json_str = serde_json::to_string(&payload).unwrap_or_default();
            return Ok(Self::structured_result(json_str, payload));
        }

        let mut lines = String::new();
        let mut rendered_items = Vec::new();
        for (idx, (node, abs_path)) in page.iter().enumerate() {
            if let Some(b) = budget_ms {
                if start_time.elapsed().as_millis() as u64 >= b {
                    for (rem_node, _) in &page[idx..] {
                        timed_out.push(rem_node.id.clone());
                    }
                    break;
                }
            }
            let obj = build_doc_obj(node, abs_path);
            if let Some(ref filter) = fields_filter {
                let mut parts: Vec<String> = Vec::new();
                for key in [
                    "id",
                    "title",
                    "type",
                    "status",
                    "genre",
                    "project",
                    "parent",
                    "tags",
                    "modified",
                    "description",
                    "alias",
                    "aliases",
                ] {
                    if !filter.contains(key) {
                        continue;
                    }
                    if let Some(v) = obj.get(key) {
                        let formatted = match v {
                            serde_json::Value::String(s) => s.clone(),
                            serde_json::Value::Array(arr) => arr
                                .iter()
                                .filter_map(|x| x.as_str())
                                .collect::<Vec<_>>()
                                .join(", "),
                            serde_json::Value::Null => "-".to_string(),
                            other => other.to_string(),
                        };
                        parts.push(format!("{key}={formatted}"));
                    }
                }
                lines.push_str(&format!("- {}\n", parts.join(" | ")));
            } else {
                lines.push_str(&format!("- **{}**", node.label));
                if let Some(dt) = node.raw_node_type.as_ref().and(node.node_type.as_deref()) {
                    lines.push_str(&format!(" [{dt}]"));
                }
                if !node.tags.is_empty() {
                    lines.push_str(&format!(" ({})", node.tags.join(", ")));
                }
                lines.push_str(&format!(" — `{}`", node.id));
                if let Some(ref st) = node.status {
                    lines.push_str(&format!(" [{st}]"));
                }
                lines.push('\n');
            }
            rendered_items.push(obj);
        }
        drop(graph);

        let showing = rendered_items.len();
        let has_more = offset + showing < total;
        let next_offset = if has_more {
            serde_json::json!(offset + showing)
        } else {
            serde_json::Value::Null
        };
        let output =
            format!("**{total} documents found** (showing {showing}, offset {offset})\n\n{lines}");

        let mut payload = serde_json::json!({
            "total": total,
            "showing": showing,
            "offset": offset,
            "has_more": has_more,
            "next_offset": next_offset,
            "documents": rendered_items,
        });
        if budget_ms.is_some() || !timed_out.is_empty() {
            payload["timed_out"] = serde_json::json!(timed_out);
        }
        Ok(Self::structured_result(output, payload))
    }

    // =========================================================================
    // GRAPH/TASK TOOLS (7)
    // =========================================================================

    pub(crate) fn handle_create_memory(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        if args.get("path").is_some() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "The 'path' parameter is no longer supported. Please use 'dir' instead.",
                ),
                data: None,
            });
        }

        let slug = super::parse_and_validate_slug(args)?;

        let filename = args
            .get("filename")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: title"),
                data: None,
            })?;

        if let Some(body) = args.get("body").and_then(|v| v.as_str()) {
            self.reject_machine_paths(body, None)?;
        }

        let fields = crate::document_crud::MemoryFields {
            title: title.to_string(),
            id: args.get("id").and_then(|v| v.as_str()).map(String::from),
            filename,
            slug: Some(slug),
            tags: args
                .get("tags")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            body: args.get("body").and_then(|v| v.as_str()).map(String::from),
            memory_type: args
                .get("memory_type")
                .and_then(|v| v.as_str())
                .map(String::from),
            source: args
                .get("source")
                .and_then(|v| v.as_str())
                .map(String::from),
            confidence: args.get("confidence").and_then(|v| v.as_f64()),
            supersedes: args
                .get("supersedes")
                .and_then(|v| v.as_str())
                .map(String::from),
            project: args
                .get("project")
                .and_then(|v| v.as_str())
                .map(String::from),
            dir: args.get("dir").and_then(|v| v.as_str()).map(String::from),
        };

        if fields.id.is_some() {
            let (explicit_id, target_path) =
                crate::document_crud::preview_memory_path(&self.pkb_root, &fields).map_err(
                    |e| McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(e.to_string()),
                        data: None,
                    },
                )?;
            self.check_create_duplicate_id(Some(&explicit_id), &target_path)?;
        }

        let doc_project = fields.project.clone();
        let t_total = std::time::Instant::now();

        let t = std::time::Instant::now();
        let path = crate::document_crud::create_memory(&self.pkb_root, fields).map_err(|e| {
            let msg = e.to_string();
            let code = if e
                .downcast_ref::<crate::document_crud::ValidationError>()
                .is_some()
                || msg.contains("is too long")
                || msg.contains("exceeds")
                || msg.contains("Invalid memory type")
            {
                ErrorCode::INVALID_PARAMS
            } else {
                ErrorCode::INTERNAL_ERROR
            };
            McpError {
                code,
                message: Cow::from(format!("Failed to create memory: {msg}")),
                data: None,
            }
        })?;
        let elapsed_write = t.elapsed();
        tracing::debug!(target: "perf::create_memory", phase = "write_file", elapsed_ms = elapsed_write.as_secs_f64() * 1000.0);

        let t = std::time::Instant::now();
        let parsed = crate::pkb::parse_file_relative(&path, &self.pkb_root);
        let elapsed_parse = t.elapsed();
        tracing::debug!(target: "perf::create_memory", phase = "parse", elapsed_ms = elapsed_parse.as_secs_f64() * 1000.0);

        let filename = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mem_id = parsed
            .as_ref()
            .map(|d| d.id())
            .unwrap_or_else(|| filename.clone());

        if let Some(doc) = parsed {
            let t = std::time::Instant::now();
            self.rebuild_graph_for_pkb_document(&doc);
            let elapsed_graph = t.elapsed();
            tracing::debug!(target: "perf::create_memory", phase = "rebuild_graph_fast", elapsed_ms = elapsed_graph.as_secs_f64() * 1000.0);

            let t = std::time::Instant::now();
            self.try_upsert_document(&doc);
            let elapsed_upsert = t.elapsed();
            tracing::debug!(target: "perf::create_memory", phase = "vector_upsert_and_save", elapsed_ms = elapsed_upsert.as_secs_f64() * 1000.0);
        } else {
            tracing::warn!(
                "Incremental parse failed for {:?}, doing full rebuild",
                path
            );
            let t = std::time::Instant::now();
            self.rebuild_graph();
            tracing::debug!(target: "perf::create_memory", phase = "rebuild_graph_full", elapsed_ms = t.elapsed().as_secs_f64() * 1000.0);
        }

        tracing::debug!(target: "perf::create_memory", phase = "TOTAL", elapsed_ms = t_total.elapsed().as_secs_f64() * 1000.0);

        self.emit_knowledge_updated(
            &mem_id,
            doc_project.as_deref(),
            format!("Created memory {mem_id}"),
        );

        Ok(CallToolResult::success(vec![ContentBlock::text(format!(
            "Memory created: `{filename}` (`{mem_id}`)"
        ))]))
    }

    pub(crate) fn handle_create_document(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        if args.get("path").is_some() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "The 'path' parameter is no longer supported. Please use 'dir' instead.",
                ),
                data: None,
            });
        }

        let slug = super::parse_and_validate_slug(args)?;

        let filename = args
            .get("filename")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: title"),
                data: None,
            })?;

        let doc_type = args
            .get("type")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: type"),
                data: None,
            })?;

        if let Some(body) = args.get("body").and_then(|v| v.as_str()) {
            self.reject_machine_paths(body, None)?;
        }

        let links_opt = super::prepare_tool_links_create(args)?;
        if let Some(worth_val) = args.get("worth") {
            crate::graph::validate_worth_value(worth_val).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            })?;
        }
        if let Some(dc_val) = args.get("deadline_class") {
            crate::graph::validate_deadline_class_value(dc_val).map_err(|e| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(e),
                data: None,
            })?;
        }

        let fields = crate::document_crud::DocumentFields {
            title: title.to_string(),
            doc_type: doc_type.to_string(),
            id: args.get("id").and_then(|v| v.as_str()).map(String::from),
            filename,
            slug: Some(slug),
            tags: args
                .get("tags")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            body: args.get("body").and_then(|v| v.as_str()).map(String::from),
            status: args
                .get("status")
                .and_then(|v| v.as_str())
                .map(String::from),
            intent: args
                .get("intent")
                .or_else(|| args.get("priority"))
                .and_then(|v| v.as_i64())
                .map(|v| v as i32),
            parent: args
                .get("parent")
                .and_then(|v| v.as_str())
                .map(String::from),
            depends_on: args
                .get("depends_on")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            soft_depends_on: args
                .get("soft_depends_on")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            assignee: args
                .get("assignee")
                .and_then(|v| v.as_str())
                .map(String::from),
            complexity: args
                .get("complexity")
                .and_then(|v| v.as_str())
                .map(String::from),
            effort: args
                .get("effort")
                .and_then(|v| v.as_str())
                .map(String::from),
            consequence: args
                .get("consequence")
                .and_then(|v| v.as_str())
                .map(String::from),
            source: args
                .get("source")
                .and_then(|v| v.as_str())
                .map(String::from),
            due: args.get("due").and_then(|v| v.as_str()).map(String::from),
            confidence: args.get("confidence").and_then(|v| v.as_f64()),
            supersedes: args
                .get("supersedes")
                .and_then(|v| v.as_str())
                .map(String::from),
            severity: super::parse_target_severity_arg(
                args,
                crate::graph::normalize_node_type(doc_type) == "target",
            )?,
            goal_type: args
                .get("goal_type")
                .and_then(|v| v.as_str())
                .map(String::from),
            dir: args.get("dir").and_then(|v| v.as_str()).map(String::from),
            project: args
                .get("project")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
            stakeholder: args
                .get("stakeholder")
                .and_then(|v| v.as_str())
                .map(String::from),
            waiting_since: args
                .get("waiting_since")
                .and_then(|v| v.as_str())
                .map(String::from),
            contributes_to: args
                .get("contributes_to")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default(),
            links: links_opt
                .as_ref()
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default(),
            worth: args.get("worth").cloned(),
            deadline_class: args
                .get("deadline_class")
                .and_then(|v| v.as_str())
                .map(String::from),
            genre: args.get("genre").and_then(|v| v.as_str()).map(String::from),
            name: args.get("name").and_then(|v| v.as_str()).map(String::from),
            kind: args.get("kind").and_then(|v| v.as_str()).map(String::from),
            email: args.get("email").and_then(|v| v.as_str()).map(String::from),
            org: args
                .get("org")
                .or_else(|| args.get("organization"))
                .and_then(|v| v.as_str())
                .map(String::from),
            role: args.get("role").and_then(|v| v.as_str()).map(String::from),
            phone: args.get("phone").and_then(|v| v.as_str()).map(String::from),
            url: args.get("url").and_then(|v| v.as_str()).map(String::from),
            handle: args
                .get("handle")
                .and_then(|v| v.as_str())
                .map(String::from),
            orcid: args.get("orcid").and_then(|v| v.as_str()).map(String::from),
        };

        // Hierarchy validation: task and target can be root-level.
        let warnings: Vec<String> = Vec::new();
        if let Some(ref parent_id) = fields.parent {
            if !parent_id.trim().is_empty() {
                let graph = self.graph.read();
                if let Err(msg) = graph.reject_target_as_parent(parent_id) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(msg),
                        data: None,
                    });
                }
                if let Err(msg) = graph.reject_non_task_child_of_task(parent_id, doc_type) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(msg),
                        data: None,
                    });
                }
            }
        }

        if fields.id.is_some() {
            let (explicit_id, target_path) =
                crate::document_crud::preview_document_path(&self.pkb_root, &fields).map_err(
                    |e| McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(e.to_string()),
                        data: None,
                    },
                )?;
            self.check_create_duplicate_id(Some(&explicit_id), &target_path)?;
        }

        let doc_project = fields.project.clone();
        let doc_role = fields.role.clone();
        let created_type = crate::graph::normalize_node_type(doc_type);
        let is_task = created_type == "task";
        let t_total = std::time::Instant::now();

        let t = std::time::Instant::now();
        let path = crate::document_crud::create_document(&self.pkb_root, fields).map_err(|e| {
            let msg = e.to_string();
            let code = if e
                .downcast_ref::<crate::document_crud::ValidationError>()
                .is_some()
                || msg.contains("is too long")
                || msg.contains("exceeds")
                || msg.contains("Invalid node type")
                || msg.contains("Invalid status")
                || msg.contains("Invalid intent")
                || msg.contains("Invalid effort")
            {
                ErrorCode::INVALID_PARAMS
            } else {
                ErrorCode::INTERNAL_ERROR
            };
            McpError {
                code,
                message: Cow::from(format!("Failed to create document: {msg}")),
                data: None,
            }
        })?;
        let elapsed_write = t.elapsed();
        tracing::debug!(target: "perf::create_document", phase = "write_file", elapsed_ms = elapsed_write.as_secs_f64() * 1000.0);

        let t = std::time::Instant::now();
        let parsed = crate::pkb::parse_file_relative(&path, &self.pkb_root);
        let elapsed_parse = t.elapsed();
        tracing::debug!(target: "perf::create_document", phase = "parse", elapsed_ms = elapsed_parse.as_secs_f64() * 1000.0);

        let filename = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let doc_id = parsed
            .as_ref()
            .map(|d| d.id())
            .unwrap_or_else(|| filename.clone());

        let newly_ready = if let Some(doc) = parsed {
            let t = std::time::Instant::now();
            let ready = self.rebuild_graph_for_pkb_document_diff(&doc);
            let elapsed_graph = t.elapsed();
            tracing::debug!(target: "perf::create_document", phase = "rebuild_graph_fast", elapsed_ms = elapsed_graph.as_secs_f64() * 1000.0);

            let t = std::time::Instant::now();
            self.try_upsert_document(&doc);
            let elapsed_upsert = t.elapsed();
            tracing::debug!(target: "perf::create_document", phase = "vector_upsert_and_save", elapsed_ms = elapsed_upsert.as_secs_f64() * 1000.0);
            ready
        } else {
            tracing::warn!(
                "Incremental parse failed for {:?}, doing full rebuild",
                path
            );
            let pre_ready = is_task.then(|| self.snapshot_ready_ids());
            let t = std::time::Instant::now();
            self.rebuild_graph();
            tracing::debug!(target: "perf::create_document", phase = "rebuild_graph_full", elapsed_ms = t.elapsed().as_secs_f64() * 1000.0);
            pre_ready
                .map(|pre| self.newly_ready_since(&pre))
                .unwrap_or_default()
        };

        tracing::debug!(target: "perf::create_document", phase = "TOTAL", elapsed_ms = t_total.elapsed().as_secs_f64() * 1000.0);

        if is_task {
            let (ev_project, ev_role) = {
                let g = self.graph.read();
                let proj = self
                    .resolve_node_project_in_graph(&g, &doc_id)
                    .or_else(|| self.canonicalize_project_opt(doc_project.as_deref()));
                let r = g
                    .get_node(&doc_id)
                    .and_then(|n| n.contact.as_ref())
                    .and_then(|c| c.role.clone())
                    .filter(|s| !s.trim().is_empty())
                    .or(doc_role);
                (proj, r)
            };
            self.emit_feed_event(crate::event_feed::NewEvent {
                event_type: "task.created".to_string(),
                project: ev_project,
                role: ev_role,
                actor: self.current_actor_opt(),
                task_id: Some(doc_id.clone()),
                doc_id: None,
                verdict_id: None,
                artifacts: Vec::new(),
                summary: format!("Created {created_type} {doc_id}: {title}"),
            });
            self.emit_task_ready_events(&newly_ready);
        } else {
            self.emit_knowledge_updated(
                &doc_id,
                doc_project.as_deref(),
                format!("Created {doc_type} {doc_id}: {title}"),
            );
        }

        let type_title = Self::capitalize_first(doc_type);
        let lint_warnings =
            self.collect_post_mutation_lint_warnings(&[(doc_id.clone(), path.clone())]);
        let mut msg = format!("{type_title} created: `{filename}` (`{doc_id}`)");
        if !warnings.is_empty() {
            msg.push_str("\n\nHierarchy warnings:\n");
            for w in &warnings {
                msg.push_str(&format!("- {}\n", w));
            }
        }
        msg.push_str(&Self::format_lint_warnings_sentence(&lint_warnings));

        let mut payload = serde_json::json!({
            "id": doc_id,
            "title": title,
            "type": doc_type,
            "message": msg,
        });
        if !warnings.is_empty() {
            payload["warnings"] = serde_json::json!(warnings);
        }
        Self::attach_lint_warnings_to_payload(&mut payload, &lint_warnings);

        Ok(Self::structured_result(msg, payload))
    }

    /// Convert a `document_crud` write error into an `McpError`, giving a
    /// stale-write (CAS precondition failure) a distinct, structured shape so
    /// a caller can check whether the newer snapshot supersedes its premise
    /// before merging — see `document_crud::StaleWrite`.
    pub(crate) fn write_error_to_mcp(action: &str, e: anyhow::Error) -> McpError {
        if let Some(stale) = e.downcast_ref::<crate::document_crud::StaleWrite>() {
            return McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Stale write rejected: the document changed since your read \
                     (expected_modified={}, current modified={}). Read the newer \
                     revision first: if it supersedes or contradicts your premise, \
                     halt rather than overwriting; otherwise merge your changes \
                     against the current revision before retrying.",
                    stale.expected_modified, stale.actual_modified
                )),
                data: Some(serde_json::json!({
                    "error_type": "stale_write",
                    "expected_modified": stale.expected_modified,
                    "actual_modified": stale.actual_modified,
                })),
            };
        }
        if let Some(not_found) = e.downcast_ref::<crate::document_crud::SelectorNotFound>() {
            return McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Observation selector not found: {:?} — selector matched no lines in the document",
                    not_found.0
                )),
                data: Some(serde_json::json!({
                    "error_type": "selector_not_found",
                    "selector": not_found.0,
                })),
            };
        }
        if let Some(diff_err) = e.downcast_ref::<crate::udiff::UdiffError>() {
            return McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("diff_application_failed: {diff_err}")),
                data: Some(serde_json::json!({
                    "error_type": "diff_application_failed",
                    "details": diff_err.to_string(),
                })),
            };
        }
        if let Some(val_err) = e.downcast_ref::<crate::document_crud::ValidationError>() {
            return McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(val_err.0.clone()),
                data: Some(serde_json::json!({
                    "error_type": "validation_error",
                })),
            };
        }
        McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to {action}: {e}")),
            data: None,
        }
    }

    pub(crate) fn handle_append_to_document(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        if args.get("path").is_some() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "The 'path' parameter is no longer supported. Please use 'id' instead.",
                ),
                data: None,
            });
        }

        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: content"),
                data: None,
            })?;

        let section = args.get("section").and_then(|v| v.as_str());
        let expected_modified = args.get("expected_modified").and_then(|v| v.as_str());

        self.reject_machine_paths(content, None)?;

        // Resolve ID to path via graph
        let graph = self.graph.read();
        let node = graph.resolve(id).ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Document not found: {id}")),
            data: None,
        })?;
        if node.status.as_deref() == Some("settling") {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Failed: task \"{id}\" is currently settling (release verification in flight) and cannot be appended to until settlement completes."
                )),
                data: None,
            });
        }

        let abs_path = self.abs_path_for_node(node, Some(&graph))?;
        let canonical_id = node.id.clone();
        let node_project = self.resolve_node_project_in_graph(&graph, &canonical_id);
        let label = node.label.clone();
        let node_type = node.node_type.as_deref().unwrap_or("untyped").to_string();
        drop(graph);

        if node_type != "log" {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "append is restricted exclusively to 'log' documents (got type '{node_type}' for '{id}'); use upsert_section or edit_body instead."
                )),
                data: Some(serde_json::json!({
                    "error_type": "validation_error",
                })),
            });
        }

        let t_total = std::time::Instant::now();

        let t = std::time::Instant::now();
        let new_modified = crate::document_crud::append_to_document(
            &abs_path,
            content,
            section,
            expected_modified,
        )
        .map_err(|e| Self::write_error_to_mcp("append", e))?;
        let elapsed_write = t.elapsed();
        tracing::debug!(target: "perf::append_to_document", phase = "write_file", elapsed_ms = elapsed_write.as_secs_f64() * 1000.0);

        let t = std::time::Instant::now();
        let parsed = crate::pkb::parse_file_relative(&abs_path, &self.pkb_root);
        let elapsed_parse = t.elapsed();
        tracing::debug!(target: "perf::append_to_document", phase = "parse", elapsed_ms = elapsed_parse.as_secs_f64() * 1000.0);

        if let Some(doc) = parsed {
            let t = std::time::Instant::now();
            self.rebuild_graph_for_pkb_document(&doc);
            let elapsed_graph = t.elapsed();
            tracing::debug!(target: "perf::append_to_document", phase = "rebuild_graph_fast", elapsed_ms = elapsed_graph.as_secs_f64() * 1000.0);

            let t = std::time::Instant::now();
            self.try_upsert_document(&doc);
            let elapsed_upsert = t.elapsed();
            tracing::debug!(target: "perf::append_to_document", phase = "vector_upsert_and_save", elapsed_ms = elapsed_upsert.as_secs_f64() * 1000.0);
        } else {
            tracing::warn!(
                "Incremental parse failed for {:?}, doing full rebuild",
                abs_path
            );
            let t = std::time::Instant::now();
            self.rebuild_graph();
            tracing::debug!(target: "perf::append_to_document", phase = "rebuild_graph_full", elapsed_ms = t.elapsed().as_secs_f64() * 1000.0);
        }

        tracing::debug!(target: "perf::append_to_document", phase = "TOTAL", elapsed_ms = t_total.elapsed().as_secs_f64() * 1000.0);

        self.emit_knowledge_updated(
            &canonical_id,
            node_project.as_deref(),
            format!("Appended to {node_type} {canonical_id}: {label}"),
        );

        let section_msg = section
            .map(|s| format!(" under ## {s}"))
            .unwrap_or_default();
        let lint_warnings =
            self.collect_post_mutation_lint_warnings(&[(canonical_id.clone(), abs_path.clone())]);
        let mut msg = format!(
            "Appended to {node_type}: {} (`{}`){section_msg}\nmodified: {}",
            label, id, new_modified
        );
        msg.push_str(&Self::format_lint_warnings_sentence(&lint_warnings));
        let mut summary = serde_json::json!({
            "id": id,
            "title": label,
            "type": node_type,
            "modified": new_modified,
            "message": msg,
        });
        Self::attach_lint_warnings_to_payload(&mut summary, &lint_warnings);
        Ok(Self::structured_result(msg, summary))
    }

    pub(crate) fn handle_update_body(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        let new_body_param = args.get("new_body").and_then(|v| v.as_str());
        let body_alias = args.get("body").and_then(|v| v.as_str());
        let new_body = match (new_body_param, body_alias) {
            (Some(a), Some(b)) if a != b => {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(
                        "Conflicting parameters: both 'new_body' and 'body' provided with different values",
                    ),
                    data: None,
                });
            }
            (Some(a), _) => a,
            (None, Some(b)) => b,
            (None, None) => {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Missing required parameter: new_body (or body)"),
                    data: None,
                });
            }
        };

        if new_body.trim().is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Parameter 'new_body' cannot be empty or whitespace only. To delete a document, use 'delete'.",
                ),
                data: None,
            });
        }

        let preserve_frontmatter = args
            .get("preserve_frontmatter")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let expected_modified = args.get("expected_modified").and_then(|v| v.as_str());

        let (abs_path, canonical_id, label, node_type) = {
            let graph = self.graph.read();
            let node = graph.resolve(id).ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Document not found: {id}")),
                data: None,
            })?;
            if node.status.as_deref() == Some("settling") {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Failed: task \"{id}\" is currently settling (release verification in flight); body cannot be updated until settlement completes."
                    )),
                    data: None,
                });
            }
            (
                self.abs_path_for_node(node, Some(&graph))?,
                node.id.clone(),
                node.label.clone(),
                node.node_type.as_deref().unwrap_or("document").to_string(),
            )
        };

        let existing_body = std::fs::read_to_string(&abs_path)
            .map(|s| crate::document_crud::extract_body_content(&s).to_string())
            .unwrap_or_default();
        self.reject_machine_paths(new_body, Some(&existing_body))?;

        let result = crate::document_crud::rewrite_body(
            &abs_path,
            new_body,
            preserve_frontmatter,
            expected_modified,
        )
        .map_err(|e| Self::write_error_to_mcp("rewrite body", e))?;

        if let Some(doc) = crate::pkb::parse_file_relative(&abs_path, &self.pkb_root) {
            self.rebuild_graph_for_pkb_document(&doc);
            self.try_upsert_document(&doc);
        } else {
            tracing::warn!(
                "Incremental parse failed for {:?}, doing full rebuild",
                abs_path
            );
            self.rebuild_graph();
        }

        self.emit_knowledge_updated(
            &canonical_id,
            None,
            format!("Updated body of {node_type} {canonical_id}: {label}"),
        );

        let type_title = Self::capitalize_first(&node_type);
        let lint_warnings =
            self.collect_post_mutation_lint_warnings(&[(canonical_id.clone(), abs_path.clone())]);
        let mut msg = format!("{type_title} body updated: `{id}`");
        msg.push_str(&Self::format_lint_warnings_sentence(&lint_warnings));
        let mut response_payload = serde_json::json!({
            "ok": true,
            "id": id,
            "title": label,
            "type": node_type,
            "message": msg,
            "body_chars_before": result.body_chars_before,
            "body_chars_after": result.body_chars_after,
            "preserve_frontmatter": preserve_frontmatter,
            "modified": result.modified,
            "diff": result.diff
        });
        Self::attach_lint_warnings_to_payload(&mut response_payload, &lint_warnings);
        let response_text = serde_json::to_string(&response_payload).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to serialize response: {e}")),
            data: None,
        })?;
        Ok(Self::structured_result(response_text, response_payload))
    }

    pub(crate) fn handle_edit_body(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        let diff = args
            .get("diff")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty());
        let old_str = args.get("old_str").and_then(|v| v.as_str());
        let new_str = args.get("new_str").and_then(|v| v.as_str());
        let section = args
            .get("section")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty());

        if diff.is_some() && (old_str.is_some() || new_str.is_some() || section.is_some()) {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Cannot combine 'diff' with 'old_str', 'new_str', or 'section'"),
                data: None,
            });
        }

        if diff.is_none() {
            if new_str.is_none() {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(
                        "Missing edit parameters: provide 'diff', or 'old_str'+'new_str', or 'section'+'new_str'",
                    ),
                    data: None,
                });
            }
            if old_str.is_some_and(str::is_empty) {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Parameter 'old_str' cannot be empty"),
                    data: None,
                });
            }
            if old_str.is_none() && section.is_none() {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(
                        "When 'diff' is omitted, provide 'old_str' with 'new_str' or 'section' with 'new_str'",
                    ),
                    data: None,
                });
            }
        }

        let preserve_frontmatter = args
            .get("preserve_frontmatter")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let dry_run = args
            .get("dry_run")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let expected_modified = args.get("expected_modified").and_then(|v| v.as_str());

        let (abs_path, canonical_id, label, node_type) = {
            let graph = self.graph.read();
            let node = graph.resolve(id).ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Document not found: {id}")),
                data: None,
            })?;
            if node.status.as_deref() == Some("settling") {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Failed: task \"{id}\" is currently settling (release verification in flight); body cannot be edited until settlement completes."
                    )),
                    data: None,
                });
            }
            (
                self.abs_path_for_node(node, Some(&graph))?,
                node.id.clone(),
                node.label.clone(),
                node.node_type.as_deref().unwrap_or("document").to_string(),
            )
        };

        let result = if let Some(d) = diff {
            self.reject_machine_paths(&crate::path_lint::added_lines_of_diff(d), None)?;
            crate::document_crud::edit_body(
                &abs_path,
                d,
                preserve_frontmatter,
                expected_modified,
                dry_run,
            )
        } else {
            let replacement = new_str.expect("checked new_str.is_some()");
            let existing_body = std::fs::read_to_string(&abs_path)
                .map(|s| crate::document_crud::extract_body_content(&s).to_string())
                .unwrap_or_default();
            self.reject_machine_paths(replacement, Some(&existing_body))?;
            crate::document_crud::edit_body_exact(
                &abs_path,
                old_str,
                replacement,
                section,
                preserve_frontmatter,
                expected_modified,
                dry_run,
            )
        }
        .map_err(|e| Self::write_error_to_mcp("edit body", e))?;

        if !dry_run {
            if let Some(doc) = crate::pkb::parse_file_relative(&abs_path, &self.pkb_root) {
                self.rebuild_graph_for_pkb_document(&doc);
                self.try_upsert_document(&doc);
            } else {
                tracing::warn!(
                    "Incremental parse failed for {:?}, doing full rebuild",
                    abs_path
                );
                self.rebuild_graph();
            }
            self.emit_knowledge_updated(
                &canonical_id,
                None,
                format!("Edited body of {node_type} {canonical_id}: {label}"),
            );
        }

        let type_title = Self::capitalize_first(&node_type);
        let lint_warnings = if dry_run {
            Vec::new()
        } else {
            self.collect_post_mutation_lint_warnings(&[(canonical_id.clone(), abs_path.clone())])
        };
        let mut msg = format!("{type_title} edited: `{id}`");
        msg.push_str(&Self::format_lint_warnings_sentence(&lint_warnings));
        let mut response_payload = serde_json::json!({
            "ok": true,
            "id": id,
            "title": label,
            "type": node_type,
            "message": msg,
            "dry_run": dry_run,
            "body_chars_before": result.body_chars_before,
            "body_chars_after": result.body_chars_after,
            "hunks_applied": result.hunks_applied,
            "preserve_frontmatter": preserve_frontmatter,
            "modified": result.modified,
            "diff": result.diff
        });
        Self::attach_lint_warnings_to_payload(&mut response_payload, &lint_warnings);
        let response_text = serde_json::to_string(&response_payload).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to serialize response: {e}")),
            data: None,
        })?;
        Ok(Self::structured_result(response_text, response_payload))
    }

    pub(crate) fn handle_add_observations(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        let lines = args
            .get("lines")
            .and_then(|v| v.as_array())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Missing required parameter: lines (must be an array of strings)",
                ),
                data: None,
            })?;

        let lines_vec: Vec<String> = lines
            .iter()
            .map(|v| {
                v.as_str().map(|s| s.to_string()).ok_or_else(|| McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Each item in 'lines' must be a string"),
                    data: None,
                })
            })
            .collect::<Result<Vec<String>, McpError>>()?;

        if lines_vec.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Parameter 'lines' must contain at least one observation line"),
                data: None,
            });
        }

        let section = args.get("section").and_then(|v| v.as_str());
        let timestamped = args
            .get("timestamped")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let expected_modified = args.get("expected_modified").and_then(|v| v.as_str());

        let (abs_path, canonical_id, label) = {
            let graph = self.graph.read();
            let node = graph.resolve(id).ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Document not found: {id}")),
                data: None,
            })?;
            (
                self.abs_path_for_node(node, Some(&graph))?,
                node.id.clone(),
                node.label.clone(),
            )
        };

        self.reject_machine_paths(&lines_vec.join("\n"), None)?;

        let result = crate::document_crud::add_observations(
            &abs_path,
            &lines_vec,
            section,
            timestamped,
            expected_modified,
        )
        .map_err(|e| Self::write_error_to_mcp("add observations", e))?;

        if let Some(doc) = crate::pkb::parse_file_relative(&abs_path, &self.pkb_root) {
            self.rebuild_graph_for_pkb_document(&doc);
            self.try_upsert_document(&doc);
        } else {
            tracing::warn!(
                "Incremental parse failed for {:?}, doing full rebuild",
                abs_path
            );
            self.rebuild_graph();
        }

        self.emit_knowledge_updated(
            &canonical_id,
            None,
            format!(
                "Added {} observation(s) to {canonical_id}: {label}",
                result.added_count
            ),
        );

        let response_payload = serde_json::json!({
            "ok": true,
            "id": id,
            "title": label,
            "added_count": result.added_count,
            "body_chars_before": result.body_chars_before,
            "body_chars_after": result.body_chars_after,
            "modified": result.modified
        });
        let response_text = serde_json::to_string(&response_payload).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to serialize response: {e}")),
            data: None,
        })?;
        Ok(CallToolResult::success(vec![ContentBlock::text(
            response_text,
        )]))
    }

    pub(crate) fn handle_delete_observations(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        let selectors = args
            .get("selectors")
            .and_then(|v| v.as_array())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "Missing required parameter: selectors (must be an array of strings)",
                ),
                data: None,
            })?;

        let selectors_vec: Vec<String> = selectors
            .iter()
            .map(|v| {
                v.as_str().map(|s| s.to_string()).ok_or_else(|| McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Each item in 'selectors' must be a string"),
                    data: None,
                })
            })
            .collect::<Result<Vec<String>, McpError>>()?;

        if selectors_vec.is_empty() {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Parameter 'selectors' must contain at least one selector"),
                data: None,
            });
        }

        let expected_modified = args.get("expected_modified").and_then(|v| v.as_str());

        let (abs_path, canonical_id, label) = {
            let graph = self.graph.read();
            let node = graph.resolve(id).ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Document not found: {id}")),
                data: None,
            })?;
            (
                self.abs_path_for_node(node, Some(&graph))?,
                node.id.clone(),
                node.label.clone(),
            )
        };

        let result =
            crate::document_crud::delete_observations(&abs_path, &selectors_vec, expected_modified)
                .map_err(|e| Self::write_error_to_mcp("delete observations", e))?;

        if let Some(doc) = crate::pkb::parse_file_relative(&abs_path, &self.pkb_root) {
            self.rebuild_graph_for_pkb_document(&doc);
            self.try_upsert_document(&doc);
        } else {
            tracing::warn!(
                "Incremental parse failed for {:?}, doing full rebuild",
                abs_path
            );
            self.rebuild_graph();
        }

        self.emit_knowledge_updated(
            &canonical_id,
            None,
            format!(
                "Deleted {} observation(s) from {canonical_id}: {label}",
                result.deleted_count
            ),
        );

        let response_payload = serde_json::json!({
            "ok": true,
            "id": id,
            "title": label,
            "deleted_count": result.deleted_count,
            "body_chars_before": result.body_chars_before,
            "body_chars_after": result.body_chars_after,
            "modified": result.modified
        });
        let response_text = serde_json::to_string(&response_payload).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("Failed to serialize response: {e}")),
            data: None,
        })?;
        Ok(CallToolResult::success(vec![ContentBlock::text(
            response_text,
        )]))
    }

    pub(crate) fn handle_delete_document(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let type_guard = args.get("type").and_then(|v| v.as_str());

        // Check if batch deletion (`ids`) was passed:
        let ids_opt: Option<Vec<String>> = args.get("ids").and_then(|v| v.as_array()).map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        });

        if let Some(ids) = ids_opt {
            let mut deleted_count = 0;
            let mut failed_count = 0;
            let mut results = Vec::new();
            let mut deleted_node_ids: Vec<String> = Vec::new();
            let mut deleted_events: Vec<(String, Option<String>, String)> = Vec::new();
            let mut deleted_set: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            let mut batch_linkers: Vec<String> = Vec::new();

            for id in ids {
                let graph = self.graph.read();
                let node = match graph.resolve(&id) {
                    Some(n) if !deleted_set.contains(&n.id) => n.clone(),
                    _ => {
                        results.push(serde_json::json!({
                            "id": id,
                            "deleted": false,
                            "error": format!("Document not found: {id}"),
                        }));
                        failed_count += 1;
                        continue;
                    }
                };

                if let Some(guard) = type_guard {
                    let node_type = node.node_type.as_deref().unwrap_or("");
                    if !type_guard_matches(node_type, guard) {
                        results.push(serde_json::json!({
                            "id": id,
                            "deleted": false,
                            "error": format!(
                                "Failed: type guard mismatch for document {id}: expected '{guard}', got {:?}",
                                node.node_type
                            ),
                        }));
                        failed_count += 1;
                        continue;
                    }
                }

                if node.status.as_deref() == Some("settling") {
                    results.push(serde_json::json!({
                        "id": id,
                        "deleted": false,
                        "error": format!(
                            "Failed: task \"{id}\" is currently settling (release verification in flight) and cannot be deleted until settlement completes."
                        ),
                    }));
                    failed_count += 1;
                    continue;
                }

                let abs_path = match self.abs_path_for_node(&node, Some(&graph)) {
                    Ok(p) => p,
                    Err(e) => {
                        results.push(serde_json::json!({
                            "id": id,
                            "deleted": false,
                            "error": format!("Could not resolve path: {e}"),
                        }));
                        failed_count += 1;
                        continue;
                    }
                };
                let node_id = node.id.clone();
                let node_project = self.resolve_node_project_in_graph(&graph, &node_id);
                let node_label = node.label.clone();
                let linkers = inbound_linker_ids(&graph, &node_id);
                drop(graph);

                if let Err(e) = crate::document_crud::delete_document(&abs_path) {
                    results.push(serde_json::json!({
                        "id": id,
                        "deleted": false,
                        "error": format!("Failed to delete: {e}"),
                    }));
                    failed_count += 1;
                    continue;
                }

                deleted_set.insert(node_id.clone());
                for linker in linkers {
                    if !batch_linkers.contains(&linker) {
                        batch_linkers.push(linker);
                    }
                }
                deleted_node_ids.push(node_id.clone());
                deleted_events.push((node_id.clone(), node_project, node_label));
                self.try_remove_document(&node_id, Some(&abs_path));

                results.push(serde_json::json!({
                    "id": id,
                    "deleted": true,
                }));
                deleted_count += 1;
            }

            self.batch_remove_and_rebuild(&deleted_node_ids);

            for (nid, proj, lbl) in deleted_events {
                self.emit_knowledge_updated(
                    &nid,
                    proj.as_deref(),
                    format!("Deleted document {nid}: {lbl}"),
                );
            }

            batch_linkers.retain(|l| !deleted_set.contains(l));
            let still_linked_from = {
                let graph = self.graph.read();
                linkers_with_titles(&graph, &batch_linkers)
            };
            let lint_targets = self.resolve_lint_targets(&batch_linkers);
            let lint_warnings = self.collect_post_mutation_lint_warnings(&lint_targets);
            let mut payload = serde_json::json!({
                "deleted_count": deleted_count,
                "failed_count": failed_count,
                "results": results,
            });
            let mut text = format!("Deleted {deleted_count} document(s), {failed_count} failed.");
            if !batch_linkers.is_empty() {
                text.push_str(&still_linked_sentence(&batch_linkers, "them"));
                payload["still_linked_from"] = serde_json::json!(still_linked_from);
            }
            text.push_str(&Self::attach_lint_warnings_to_payload(
                &mut payload,
                &lint_warnings,
            ));
            return Ok(Self::structured_result(text, payload));
        }

        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        let graph = self.graph.read();
        let node = graph.resolve(id).ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Document not found: {id}")),
            data: None,
        })?;
        if node.status.as_deref() == Some("settling") {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Failed: task \"{id}\" is currently settling (release verification in flight) and cannot be deleted until settlement completes."
                )),
                data: None,
            });
        }

        // Optional type guard: matches canonical primitive or normalized legacy alias
        // without coercing unrecognized guard names to `"work"`.
        if let Some(guard) = args.get("type").and_then(|v| v.as_str()) {
            let node_type = node.node_type.as_deref().unwrap_or("");
            if !type_guard_matches(node_type, guard) {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Failed: type guard mismatch for document {id}: expected '{guard}', got {:?}",
                        node.node_type
                    )),
                    data: None,
                });
            }
        }

        let abs_path = self.abs_path_for_node(node, Some(&graph))?;
        let label = node.label.clone();
        let node_id = node.id.clone();
        let node_type = node.node_type.as_deref().unwrap_or("document").to_string();
        let node_project = self.resolve_node_project_in_graph(&graph, &node_id);
        let linkers = inbound_linker_ids(&graph, &node_id);
        let still_linked_from = linkers_with_titles(&graph, &linkers);
        drop(graph); // release read lock before write operations

        let t_total = std::time::Instant::now();

        let t = std::time::Instant::now();
        crate::document_crud::delete_document(&abs_path)
            .map_err(|e| Self::write_error_to_mcp("delete", e))?;
        let elapsed_delete = t.elapsed();
        tracing::debug!(target: "perf::delete_document", phase = "delete_file", elapsed_ms = elapsed_delete.as_secs_f64() * 1000.0);

        // Incremental graph update — remove the deleted node
        let t = std::time::Instant::now();
        self.rebuild_graph_remove(&node_id);
        let elapsed_graph = t.elapsed();
        tracing::debug!(target: "perf::delete_document", phase = "rebuild_graph_remove", elapsed_ms = elapsed_graph.as_secs_f64() * 1000.0);

        // Remove from vector store (skipped if reindex holds the lock)
        let t = std::time::Instant::now();
        self.try_remove_document(&node_id, Some(&abs_path));
        let elapsed_remove = t.elapsed();
        tracing::debug!(target: "perf::delete_document", phase = "vector_remove", elapsed_ms = elapsed_remove.as_secs_f64() * 1000.0);

        tracing::debug!(target: "perf::delete_document", phase = "TOTAL", elapsed_ms = t_total.elapsed().as_secs_f64() * 1000.0);

        self.emit_knowledge_updated(
            &node_id,
            node_project.as_deref(),
            format!("Deleted {node_type} {node_id}: {label}"),
        );

        let lint_targets = self.resolve_lint_targets(&linkers);
        let lint_warnings = self.collect_post_mutation_lint_warnings(&lint_targets);
        let mut msg = format!("Deleted {node_type}: {} (`{}`)", label, node_id);
        if !linkers.is_empty() {
            msg.push_str(&still_linked_sentence(&linkers, "it"));
        }
        let mut payload = serde_json::json!({
            "id": node_id,
            "type": node_type,
            "deleted": true,
            "message": msg,
        });
        if !linkers.is_empty() {
            payload["still_linked_from"] = serde_json::json!(still_linked_from);
        }
        let warn_suffix = Self::attach_lint_warnings_to_payload(&mut payload, &lint_warnings);
        if !warn_suffix.is_empty() {
            msg.push_str(&warn_suffix);
            payload["message"] = serde_json::json!(msg);
        }
        Ok(Self::structured_result(msg, payload))
    }

    pub(crate) fn handle_convert_document(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let required = |key: &str| {
            args.get(key)
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!("Missing required parameter: {key}")),
                    data: None,
                })
        };
        let id = required("id")?;
        let new_type = args
            .get("type")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty());
        let new_title = args
            .get("title")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty());
        let slug = args
            .get("slug")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty());
        let dir = args.get("dir").and_then(|v| v.as_str());
        let status = args.get("status").and_then(|v| v.as_str());

        let (abs_path, node_id, label, node_parent) = {
            let graph = self.graph.read();
            let node = graph.resolve(id).ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Document not found: {id}")),
                data: None,
            })?;
            if node.status.as_deref() == Some("settling") {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Failed: task \"{id}\" is currently settling (release verification in flight) and cannot be converted until settlement completes."
                    )),
                    data: None,
                });
            }
            if let (Some(t), Some(ref parent_id)) = (new_type, &node.parent) {
                if let Err(msg) = graph.reject_non_task_child_of_task(parent_id, t) {
                    return Err(McpError {
                        code: ErrorCode::INVALID_PARAMS,
                        message: Cow::from(msg),
                        data: None,
                    });
                }
            }
            (
                self.abs_path_for_node(node, Some(&graph))?,
                node.id.clone(),
                node.label.clone(),
                node.parent.clone(),
            )
        };
        let _ = node_parent;

        let result = crate::document_crud::convert_document(
            &self.pkb_root,
            &abs_path,
            &node_id,
            &label,
            new_type,
            new_title,
            slug,
            dir,
            status,
        )
        .map_err(|e| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(format!("Failed to convert document: {e}")),
            data: None,
        })?;

        // The vector entry carries the file path, so a moved document is
        // dropped and re-embedded under its new path.
        if result.moved {
            self.try_remove_document(&node_id, Some(&result.old_path));
        }
        let newly_ready =
            if let Some(doc) = crate::pkb::parse_file_relative(&result.new_path, &self.pkb_root) {
                let ready = self.rebuild_graph_for_pkb_document_diff(&doc);
                self.try_upsert_document(&doc);
                ready
            } else {
                tracing::warn!(
                    "Incremental parse failed for {:?}, doing full rebuild",
                    result.new_path
                );
                let pre_ready = self.snapshot_ready_ids();
                self.rebuild_graph();
                self.newly_ready_since(&pre_ready)
            };

        self.emit_knowledge_updated(
            &result.id,
            None,
            format!(
                "Converted {} {} -> {}",
                result.id,
                result.old_type.as_deref().unwrap_or("untyped"),
                result.new_type
            ),
        );
        self.emit_task_ready_events(&newly_ready);

        let rel = |p: &Path| {
            p.strip_prefix(&self.pkb_root)
                .unwrap_or(p)
                .to_string_lossy()
                .into_owned()
        };
        let lint_warnings =
            self.collect_post_mutation_lint_warnings(&[(result.id.clone(), result.new_path.clone())]);
        let mut payload = serde_json::json!({
            "ok": true,
            "id": result.id,
            "title": result.title,
            "old_type": result.old_type,
            "type": result.new_type,
            "status": result.status,
            "old_path": rel(&result.old_path),
            "path": rel(&result.new_path),
            "retyped": result.retyped,
            "moved": result.moved,
        });
        Self::attach_lint_warnings_to_payload(&mut payload, &lint_warnings);
        Ok(Self::structured_result(payload.to_string(), payload))
    }

    /// Build the compact "mutation neighborhood" returned by `complete_task` and
    /// `release_task`. See `specs/mutation-neighborhood.md`. Computed against the
    /// post-write graph, so statuses, `siblings_open`, and `unblocked` reflect the
    /// just-applied close. Returns `Value::Null` when no field carries signal.
    ///
    /// `cascade_closed` is the number of descendants closed by a recursive cascade
    /// (0 when the close was non-recursive).
    pub(crate) fn handle_retrieve_memory(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: query"),
                data: None,
            })?;
        let limit =
            (args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize).min(MAX_RESULTS);
        let tags: Option<Vec<String>> = args.get("tags").and_then(|v| v.as_array()).map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        });

        let query_embedding = self.embedder.encode(query).map_err(|e| McpError {
            code: ErrorCode::INTERNAL_ERROR,
            message: Cow::from(format!("embedder_unavailable: {e}")),
            data: None,
        })?;

        let store = self.store.read();
        let results = store.search(
            &query_embedding,
            limit * 3,
            &self.pkb_root,
            None,
            None,
            None,
            None,
        );

        let graph = self.graph.read();

        let memory_types = ["memory", "note", "insight", "observation"];
        let mut scored_results = Vec::new();

        for r in results {
            let is_memory = r
                .doc_type
                .as_deref()
                .map(|t| memory_types.iter().any(|mt| t.eq_ignore_ascii_case(mt)))
                .unwrap_or(false);
            if !is_memory {
                continue;
            }

            if let Some(ref required_tags) = tags {
                let has_all = required_tags
                    .iter()
                    .all(|rt| r.tags.iter().any(|t| t.eq_ignore_ascii_case(rt)));
                if !has_all {
                    continue;
                }
            }

            let confidence = graph
                .get_node(&r.id)
                .and_then(|n| n.confidence)
                .unwrap_or(1.0);

            // Adjust score by confidence (tie-breaker)
            let combined_score = r.score + (confidence as f32 * 0.0001);
            scored_results.push((r, combined_score, confidence));
        }

        // Re-sort by combined score
        scored_results.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let mut output = String::new();
        let mut count = 0;

        for (r, _score, confidence) in scored_results {
            if count >= limit {
                break;
            }

            count += 1;
            output.push_str(&format!(
                "### {}. {} (score: {:.3}, confidence: {:.2})\n",
                count, r.title, r.score, confidence
            ));

            // Check if superseded and get display ID
            let display_id = if let Some(node) = graph.get_node(&r.id) {
                let incoming = graph.get_incoming_edges(&node.id);
                let superseders: Vec<_> = incoming
                    .iter()
                    .filter(|e| e.edge_type == crate::graph::EdgeType::Supersedes)
                    .collect();
                for edge in &superseders {
                    let superseder_label = graph
                        .get_node(&edge.source)
                        .map(|n| n.label.as_str())
                        .unwrap_or("?");
                    output.push_str(&format!(
                        "⚠️ **SUPERSEDED BY:** `{}` ({})\n",
                        edge.source, superseder_label
                    ));
                }
                node.task_id.as_deref().unwrap_or(&node.id).to_string()
            } else {
                "?".to_string()
            };
            output.push_str(&format!("**ID:** `{display_id}`\n"));
            if !r.tags.is_empty() {
                output.push_str(&format!("**Tags:** {}\n", r.tags.join(", ")));
            }
            // Show full body for memories (typically short)
            let abs_path = graph
                .get_node(&r.id)
                .and_then(|n| self.abs_path_for_node(n, Some(&graph)).ok())
                .unwrap_or_else(|| {
                    if r.path.as_os_str().is_empty() {
                        PathBuf::new()
                    } else {
                        r.path.clone()
                    }
                });
            if !abs_path.as_os_str().is_empty() {
                if let Ok(content) = std::fs::read_to_string(&abs_path) {
                    let body = if content.starts_with("---") {
                        content.splitn(3, "---").nth(2).unwrap_or("").trim()
                    } else {
                        content.trim()
                    };
                    if !body.is_empty() {
                        output.push_str(&format!("\n{body}\n"));
                    }
                }
            }
            output.push('\n');
        }

        if count == 0 {
            let zero = serde_json::json!({
                "total": 0,
                "showing": 0,
                "items": [],
                "memories": [],
            });
            return Ok(Self::structured_result(
                "No memories found matching query.".to_string(),
                zero,
            ));
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(format!(
            "**Found {count} memories for:** \"{query}\"\n\n{output}"
        ))]))
    }

    pub(crate) fn handle_list_memories(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let limit =
            (args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize).min(MAX_RESULTS);
        let tags: Option<Vec<String>> = args.get("tags").and_then(|v| v.as_array()).map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        });

        let memory_types = ["memory", "note", "insight", "observation"];
        let store = self.store.read();

        let mut memories: Vec<_> = store
            .list_documents(None, None, None, &self.pkb_root)
            .into_iter()
            .filter(|r| {
                r.doc_type
                    .as_deref()
                    .map(|t| memory_types.iter().any(|mt| t.eq_ignore_ascii_case(mt)))
                    .unwrap_or(false)
            })
            .collect();

        if let Some(ref required_tags) = tags {
            memories.retain(|r| {
                required_tags
                    .iter()
                    .all(|rt| r.tags.iter().any(|t| t.eq_ignore_ascii_case(rt)))
            });
        }

        memories.truncate(limit);

        if memories.is_empty() {
            let zero = serde_json::json!({
                "total": 0,
                "showing": 0,
                "items": [],
                "memories": [],
            });
            return Ok(Self::structured_result(
                "No memories found.".to_string(),
                zero,
            ));
        }

        let total = memories.len();
        let mut output = format!("**{total} memories**\n\n");

        for r in &memories {
            output.push_str(&format!("- **{}**", r.title));
            if !r.tags.is_empty() {
                output.push_str(&format!(" ({})", r.tags.join(", ")));
            }
            let id = &r.id;
            output.push_str(&format!(" — `{id}`\n"));
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(output)]))
    }

    pub(crate) fn handle_upsert_section(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: id"),
                data: None,
            })?;

        let heading = args
            .get("heading")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().trim_start_matches('#').trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing or empty required parameter: heading"),
                data: None,
            })?;

        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing or empty required parameter: content"),
                data: None,
            })?;

        let expected_modified = args.get("expected_modified").and_then(|v| v.as_str());

        let (abs_path, canonical_id, label, node_type) = {
            let graph = self.graph.read();
            let node = graph.resolve(id).ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!("Document not found: {id}")),
                data: None,
            })?;
            if node.status.as_deref() == Some("settling") {
                return Err(McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from(format!(
                        "Failed: task \"{id}\" is currently settling (release verification in flight); section cannot be updated until settlement completes."
                    )),
                    data: None,
                });
            }
            (
                self.abs_path_for_node(node, Some(&graph))?,
                node.id.clone(),
                node.label.clone(),
                node.node_type.as_deref().unwrap_or("knowledge").to_string(),
            )
        };

        let existing_body = std::fs::read_to_string(&abs_path)
            .map(|s| crate::document_crud::extract_body_content(&s).to_string())
            .unwrap_or_default();
        self.reject_machine_paths(content, Some(&existing_body))?;

        let res =
            crate::document_crud::upsert_section(&abs_path, heading, content, expected_modified)
                .map_err(|e| Self::write_error_to_mcp("upsert_section", e))?;

        if let Some(doc) = crate::pkb::parse_file_relative(&abs_path, &self.pkb_root) {
            self.rebuild_graph_for_pkb_document(&doc);
            self.try_upsert_document(&doc);
        } else {
            tracing::warn!(
                "Incremental parse failed for {:?}, doing full rebuild",
                abs_path
            );
            self.rebuild_graph();
        }

        let verb = if res.created { "Inserted" } else { "Updated" };
        self.emit_knowledge_updated(
            &canonical_id,
            None,
            format!(
                "{verb} section '{}' in {canonical_id}: {label}",
                res.heading
            ),
        );
        let lint_warnings =
            self.collect_post_mutation_lint_warnings(&[(canonical_id.clone(), abs_path.clone())]);
        let mut msg = format!(
            "{verb} section `## {}` in {node_type}: {} (`{canonical_id}`)\nmodified: {} ({} B)",
            res.heading, label, res.modified, res.body_bytes
        );
        msg.push_str(&Self::format_lint_warnings_sentence(&lint_warnings));
        let mut payload = serde_json::json!({
            "ok": true,
            "id": canonical_id,
            "type": node_type,
            "heading": res.heading,
            "created": res.created,
            "body_bytes": res.body_bytes,
            "modified": res.modified,
            "message": msg,
        });
        Self::attach_lint_warnings_to_payload(&mut payload, &lint_warnings);
        Ok(Self::structured_result(msg, payload))
    }

    pub(crate) fn handle_locate(&self, args: &JsonValue) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Missing required parameter: query"),
                data: None,
            })?;
        let domain = args
            .get("domain")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let domain_canonical = self.canonicalize_project_opt(domain);

        const STOPWORDS: &[&str] = &[
            "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "how", "in", "into",
            "is", "it", "of", "on", "or", "that", "the", "this", "to", "what", "when", "where",
            "which", "who", "why", "with", "do", "does", "did", "can", "could", "should", "would",
            "about", "have", "has", "had", "not", "no", "my", "our", "your", "their",
        ];
        let query_lower = query.to_ascii_lowercase();
        let all_tokens: Vec<String> = query_lower
            .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
            .filter(|t| t.len() >= 2)
            .map(String::from)
            .collect();
        let meaningful_tokens: Vec<String> = all_tokens
            .iter()
            .filter(|t| !STOPWORDS.contains(&t.as_str()))
            .cloned()
            .collect();
        let tokens: Vec<String> = if meaningful_tokens.is_empty() {
            all_tokens
        } else {
            meaningful_tokens
        };

        // Precompute query embedding outside `graph` / `store` locks so ONNX
        // inference never runs while holding any read lock.
        let store_has_entries = {
            let store = self.acquire_store_read();
            !store.is_empty()
        };
        let query_embedding = if store_has_entries {
            self.embedder.encode_query(query).ok()
        } else {
            None
        };

        // Lock ordering: always acquire `graph.read()` BEFORE `acquire_store_read()`.
        let graph = self.graph.read();

        #[derive(Clone)]
        struct LocateCand {
            id: String,
            title: String,
            node_type: Option<String>,
            domain: Option<String>,
            modified: Option<String>,
            headings: Vec<String>,
            via_index: bool,
            routed_through: Vec<String>,
            score: f64,
        }

        let mut cand_map: std::collections::HashMap<String, LocateCand> =
            std::collections::HashMap::new();

        struct CachedLocateFile {
            raw: String,
            body: String,
            headings: Vec<String>,
        }
        let mut file_cache: std::collections::HashMap<PathBuf, Option<CachedLocateFile>> =
            std::collections::HashMap::new();

        fn parse_atx_headings_from_body(body: &str) -> Vec<String> {
            let mut headings = Vec::new();
            let mut in_fence = false;
            for line in body.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                    in_fence = !in_fence;
                    continue;
                }
                if !in_fence {
                    if let Some((_lvl, title)) = crate::chunker::parse_atx_heading(line) {
                        headings.push(title);
                    }
                }
            }
            headings
        }

        fn get_file_data<'a>(
            cache: &'a mut std::collections::HashMap<PathBuf, Option<CachedLocateFile>>,
            abs_path: &Path,
        ) -> Option<&'a CachedLocateFile> {
            if !cache.contains_key(abs_path) {
                let entry = std::fs::read_to_string(abs_path).ok().map(|raw| {
                    let body = crate::document_crud::extract_body_content(&raw).to_string();
                    let headings = parse_atx_headings_from_body(&body);
                    CachedLocateFile {
                        raw,
                        body,
                        headings,
                    }
                });
                cache.insert(abs_path.to_path_buf(), entry);
            }
            cache.get(abs_path).and_then(|o| o.as_ref())
        }

        let extract_index_refs_from_body = |body: &str,
                                            node: &crate::graph::GraphNode|
         -> Vec<(String, String)> {
            let mut refs: Vec<(String, String)> = Vec::new();
            let mut seen_refs: std::collections::HashSet<(String, String)> =
                std::collections::HashSet::new();
            let mut current_heading = String::new();
            let mut in_fence = false;
            for line in body.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                    in_fence = !in_fence;
                    continue;
                }
                if !in_fence {
                    if let Some((_lvl, title)) = crate::chunker::parse_atx_heading(line) {
                        current_heading = title;
                    }
                    let mut rest = line;
                    while let Some(open) = rest.find("[[") {
                        let after_open = &rest[open + 2..];
                        if let Some(close) = after_open.find("]]") {
                            let inner = &after_open[..close];
                            let target_ref = inner.split(['|', '#']).next().unwrap_or("").trim();
                            if !target_ref.is_empty() {
                                let ctx = format!("{} {}", current_heading, line);
                                if seen_refs.insert((target_ref.to_string(), ctx.clone())) {
                                    refs.push((target_ref.to_string(), ctx));
                                }
                            }
                            rest = &after_open[close + 2..];
                        } else {
                            break;
                        }
                    }
                }
            }
            for child in &node.children {
                if seen_refs.insert((child.clone(), node.label.clone())) {
                    refs.push((child.clone(), node.label.clone()));
                }
            }
            for link in &node.links {
                if let Some(ref target) = link.to {
                    if seen_refs.insert((target.clone(), node.label.clone())) {
                        refs.push((target.clone(), node.label.clone()));
                    }
                }
            }
            for ct in &node.contributes_to {
                if seen_refs.insert((ct.to.clone(), node.label.clone())) {
                    refs.push((ct.to.clone(), node.label.clone()));
                }
            }
            refs
        };

        let is_eligible_node = |node: &crate::graph::GraphNode| -> bool {
            !node.path.as_os_str().is_empty()
                && crate::graph::effective_tier(node.tier, &node.path, &self.pkb_root)
                    != crate::graph::CorpusTier::Archive
                && !crate::graph::is_private_doc(&node.tags, &node.path, &self.pkb_root)
        };

        let node_domain = |node: &crate::graph::GraphNode| -> Option<String> {
            node.project.clone().or_else(|| {
                let rel = node.path.strip_prefix(&self.pkb_root).unwrap_or(&node.path);
                let mut comps = rel.components();
                match (comps.next(), comps.next()) {
                    (Some(std::path::Component::Normal(first)), Some(_)) => {
                        Some(first.to_string_lossy().to_string())
                    }
                    _ => None,
                }
            })
        };

        let matches_single_domain = |node: &crate::graph::GraphNode, dom: &str| -> bool {
            let dom_l = dom.to_ascii_lowercase();
            if node
                .project
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(&dom_l))
            {
                return true;
            }
            if node.tags.iter().any(|t| t.eq_ignore_ascii_case(&dom_l)) {
                return true;
            }
            let rel_l = node
                .path
                .strip_prefix(&self.pkb_root)
                .unwrap_or(&node.path)
                .to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase();
            if rel_l.starts_with(&format!("{dom_l}/")) || rel_l.contains(&format!("/{dom_l}/")) {
                return true;
            }
            node.id.eq_ignore_ascii_case(&dom_l)
                || node
                    .id
                    .to_ascii_lowercase()
                    .starts_with(&format!("{dom_l}-"))
        };
        let matches_domain = |node: &crate::graph::GraphNode| -> bool {
            let Some(dom) = domain else {
                return true;
            };
            matches_single_domain(node, dom)
                || domain_canonical
                    .as_deref()
                    .is_some_and(|canon| matches_single_domain(node, canon))
        };

        let keyword_match_score = |text: &str| -> f64 {
            if tokens.is_empty() && query_lower.is_empty() {
                return 0.0;
            }
            let lower = text.to_ascii_lowercase();
            let exact_sub = if lower.contains(&query_lower) {
                0.5
            } else {
                0.0
            };
            if tokens.is_empty() {
                return exact_sub;
            }
            let hits = tokens.iter().filter(|t| lower.contains(t.as_str())).count();
            (hits as f64 / tokens.len() as f64) + exact_sub
        };

        let abs_for = |node: &crate::graph::GraphNode| -> Option<PathBuf> {
            let p = if node.path.is_absolute() {
                node.path.clone()
            } else {
                self.pkb_root.join(&node.path)
            };
            p.is_file().then_some(p)
        };

        // Phase A: Traverse `index` routers first (depth <= 3, cycle-safe).
        let mut index_nodes: Vec<&crate::graph::GraphNode> = graph
            .nodes()
            .filter(|n| {
                n.node_type.as_deref() == Some("index")
                    && is_eligible_node(n)
                    && (domain.is_none() || matches_domain(n) || n.project.is_none())
            })
            .collect();
        index_nodes.sort_by(|a, b| a.id.cmp(&b.id));

        for root_idx in index_nodes {
            let mut stack: Vec<(String, Vec<String>)> =
                vec![(root_idx.id.clone(), vec![root_idx.id.clone()])];
            let mut visited_routers: std::collections::HashSet<String> =
                std::collections::HashSet::new();

            while let Some((router_id, chain)) = stack.pop() {
                if !visited_routers.insert(router_id.clone()) || chain.len() > 3 {
                    continue;
                }
                let Some(router_node) = graph.get_node(&router_id) else {
                    continue;
                };
                let Some(router_abs) = abs_for(router_node) else {
                    continue;
                };
                let (router_raw, router_body, router_headings) =
                    match get_file_data(&mut file_cache, &router_abs) {
                        Some(d) => (d.raw.as_str(), d.body.as_str(), d.headings.clone()),
                        None => ("", "", Vec::new()),
                    };
                let router_base_text = format!(
                    "{} {} {} {}",
                    router_node.id,
                    router_node.label,
                    router_node.tags.join(" "),
                    router_raw
                );
                let router_score = keyword_match_score(&router_base_text);
                let index_refs = extract_index_refs_from_body(router_body, router_node);

                // Include matched index router itself (scored below specific targets unless exact ID match)
                if domain.is_none() || matches_domain(router_node) {
                    let id_exact = router_node.id.eq_ignore_ascii_case(query);
                    if id_exact || router_score > 0.0 {
                        let headings = router_headings;
                        let sc = if id_exact { 50.0 } else { 2.0 + router_score };
                        let entry =
                            cand_map
                                .entry(router_node.id.clone())
                                .or_insert_with(|| LocateCand {
                                    id: router_node.id.clone(),
                                    title: router_node.label.clone(),
                                    node_type: router_node.node_type.clone(),
                                    domain: node_domain(router_node),
                                    modified: router_node.modified.clone(),
                                    headings: headings.clone(),
                                    via_index: false,
                                    routed_through: Vec::new(),
                                    score: sc,
                                });
                        if sc > entry.score {
                            entry.score = sc;
                        }
                    }
                }

                for (ref_target, line_ctx) in index_refs {
                    let Some(target) = graph.resolve(&ref_target) else {
                        continue;
                    };
                    if !is_eligible_node(target) {
                        continue;
                    }
                    let target_matches_dom = matches_domain(target);
                    if target.node_type.as_deref() == Some("index") {
                        if domain.is_some() && !target_matches_dom && target.project.is_some() {
                            continue;
                        }
                        let mut next_chain = chain.clone();
                        next_chain.push(target.id.clone());
                        stack.push((target.id.clone(), next_chain));
                        continue;
                    }

                    if domain.is_some() && !target_matches_dom {
                        continue;
                    }
                    let Some(target_abs) = abs_for(target) else {
                        continue;
                    };
                    let (target_headings, target_body) =
                        match get_file_data(&mut file_cache, &target_abs) {
                            Some(d) => (d.headings.clone(), d.body.as_str()),
                            None => (Vec::new(), ""),
                        };
                    let target_text = format!(
                        "{} {} {} {} {}",
                        target.id,
                        target.label,
                        target.tags.join(" "),
                        target_headings.join(" "),
                        target_body
                    );
                    let ctx_score = keyword_match_score(&line_ctx);
                    let target_score = keyword_match_score(&target_text);
                    let id_exact = target.id.eq_ignore_ascii_case(query);
                    if !id_exact && ctx_score == 0.0 && target_score == 0.0 {
                        continue;
                    }
                    let total_score = if id_exact {
                        100.0
                    } else {
                        10.0 + ctx_score * 3.0 + target_score * 2.0 + router_score * 0.5
                    };

                    let replace = cand_map
                        .get(&target.id)
                        .is_none_or(|prev| (!prev.via_index) || (total_score > prev.score));
                    if replace {
                        cand_map.insert(
                            target.id.clone(),
                            LocateCand {
                                id: target.id.clone(),
                                title: target.label.clone(),
                                node_type: target.node_type.clone(),
                                domain: node_domain(target),
                                modified: target.modified.clone(),
                                headings: target_headings,
                                via_index: true,
                                routed_through: chain.clone(),
                                score: total_score,
                            },
                        );
                    }
                }
            }
        }

        // Phase B: Acquire VectorStore read lock AFTER GraphStore read lock for exact/hybrid fallback.
        let store = self.acquire_store_read();
        if let Some(exact) = graph.resolve(query) {
            if is_eligible_node(exact) && matches_domain(exact) {
                if let Some(abs) = abs_for(exact) {
                    let headings = get_file_data(&mut file_cache, &abs)
                        .map(|d| d.headings.clone())
                        .unwrap_or_default();
                    let entry = cand_map
                        .entry(exact.id.clone())
                        .or_insert_with(|| LocateCand {
                            id: exact.id.clone(),
                            title: exact.label.clone(),
                            node_type: exact.node_type.clone(),
                            domain: node_domain(exact),
                            modified: exact.modified.clone(),
                            headings,
                            via_index: false,
                            routed_through: Vec::new(),
                            score: 90.0,
                        });
                    if entry.score < 90.0 {
                        entry.score = 90.0;
                    }
                }
            }
        }

        if !store.is_empty() {
            if let Some(ref q_emb) = query_embedding {
                let mut rank_cfg = crate::ranking::RankingConfig::default();
                rank_cfg.rerank_top_n = 0;
                if let Ok(outcome) = store.try_search_hybrid_with_config_outcome(
                    query,
                    q_emb,
                    20,
                    &self.pkb_root,
                    None,
                    None,
                    None,
                    None,
                    None,
                    &*graph,
                    None,
                    &rank_cfg,
                ) {
                    for hit in outcome.results {
                        let Some(node) = graph.get_node(&hit.id) else {
                            continue;
                        };
                        if !is_eligible_node(node) || !matches_domain(node) {
                            continue;
                        }
                        if cand_map.contains_key(&node.id) {
                            continue;
                        }
                        if let Some(abs) = abs_for(node) {
                            let (headings, hit_body) = match get_file_data(&mut file_cache, &abs) {
                                Some(d) => (d.headings.clone(), d.body.as_str()),
                                None => (Vec::new(), ""),
                            };
                            let kw = keyword_match_score(&format!(
                                "{} {} {} {}",
                                node.id,
                                node.label,
                                headings.join(" "),
                                hit_body
                            ));
                            if kw == 0.0 && hit.matched_terms == 0 {
                                if self.embedder.is_dummy() {
                                    continue;
                                }
                                let raw_cos =
                                    store.max_cosine_for_id(&node.id, q_emb).unwrap_or(0.0);
                                if raw_cos < 0.72 {
                                    continue;
                                }
                            }
                            cand_map.insert(
                                node.id.clone(),
                                LocateCand {
                                    id: node.id.clone(),
                                    title: node.label.clone(),
                                    node_type: node.node_type.clone(),
                                    domain: node_domain(node),
                                    modified: node.modified.clone(),
                                    headings,
                                    via_index: false,
                                    routed_through: Vec::new(),
                                    score: (hit.score as f64) + kw,
                                },
                            );
                        }
                    }
                }
            }
        }
        drop(store);
        drop(graph);

        let mut candidates: Vec<LocateCand> = cand_map.into_values().collect();
        candidates.sort_by(|a, b| {
            b.via_index
                .cmp(&a.via_index)
                .then_with(|| {
                    b.score
                        .partial_cmp(&a.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.id.cmp(&b.id))
        });
        candidates.truncate(10);

        let top = candidates.first().cloned();
        let canonical_id = top.as_ref().map(|c| c.id.clone());
        let top_title = top.as_ref().map(|c| c.title.clone());
        let top_type = top.as_ref().and_then(|c| c.node_type.clone());
        let top_modified = top.as_ref().and_then(|c| c.modified.clone());
        let top_headings = top.as_ref().map(|c| c.headings.clone()).unwrap_or_default();
        let top_routed = top
            .as_ref()
            .map(|c| c.routed_through.clone())
            .unwrap_or_default();

        let cand_json: Vec<JsonValue> = candidates
            .iter()
            .map(|c| {
                serde_json::json!({
                    "id": c.id,
                    "canonical_id": c.id,
                    "title": c.title,
                    "type": c.node_type,
                    "domain": c.domain,
                    "modified": c.modified,
                    "headings": c.headings,
                    "via_index": c.via_index,
                    "routed_through": c.routed_through,
                    "score": c.score,
                })
            })
            .collect();

        let payload = serde_json::json!({
            "query": query,
            "domain": domain,
            "canonical_id": canonical_id,
            "id": canonical_id,
            "title": top_title,
            "type": top_type,
            "modified": top_modified,
            "headings": top_headings,
            "routed_through": top_routed,
            "abstained": candidates.is_empty(),
            "candidates": cand_json,
        });

        let msg = if let Some(ref cid) = top {
            let h_list = if cid.headings.is_empty() {
                "(no headings)".to_string()
            } else {
                cid.headings.join(", ")
            };
            let route_str = if cid.routed_through.is_empty() {
                "direct".to_string()
            } else {
                format!("via index [{}]", cid.routed_through.join(" -> "))
            };
            format!(
                "Located canonical target `{}` — \"{}\" ({}) [{}]\nHeadings: {}\nModified: {}",
                cid.id,
                cid.title,
                cid.node_type.as_deref().unwrap_or("unknown"),
                route_str,
                h_list,
                cid.modified.as_deref().unwrap_or("unknown"),
            )
        } else {
            format!("No canonical target located for query: \"{query}\"")
        };

        Ok(Self::structured_result(msg, payload))
    }
}

/// IDs of the records that link to `node_id` (wikilinks, `depends_on`, `parent`,
/// typed links), de-duplicated in `links_in` order, excluding the node itself.
fn inbound_linker_ids(graph: &crate::graph_store::GraphStore, node_id: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for link in graph.links_in(node_id) {
        if let Some(from) = link.from {
            if from != node_id && !ids.contains(&from) {
                ids.push(from);
            }
        }
    }
    ids
}

fn linkers_with_titles(
    graph: &crate::graph_store::GraphStore,
    ids: &[String],
) -> Vec<serde_json::Value> {
    ids.iter()
        .map(|id| {
            let title = graph
                .resolve(id)
                .map(|n| n.label.clone())
                .unwrap_or_default();
            serde_json::json!({ "id": id, "title": title })
        })
        .collect()
}

fn still_linked_sentence(ids: &[String], pronoun: &str) -> String {
    format!(
        " {} {} to {pronoun}: {}. Repoint or remove each link now.",
        ids.len(),
        if ids.len() == 1 {
            "record still links"
        } else {
            "records still link"
        },
        ids.join(", ")
    )
}
