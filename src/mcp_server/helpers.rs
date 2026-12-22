use rmcp::model::*;
use rmcp::ErrorData as McpError;
use serde_json::Value as JsonValue;
use std::borrow::Cow;
use std::path::{Path, PathBuf};

use super::PkbSearchServer;

/// Byte cap for tool input/output recorded on OTel spans.
pub(crate) const SPAN_VALUE_MAX_BYTES: usize = 8192;

impl PkbSearchServer {
    /// Reject `new_text` if it introduces a machine-specific path to a PKB
    /// file (see `crate::path_lint`). `existing_text` is the body as it is
    /// now, for whole-body rewrites: paths already present are tolerated so
    /// editing a note that still carries an old path is not blocked, only
    /// adding a new one. The server's own `pkb_root` is checked alongside
    /// the known mount points.
    pub(crate) fn reject_machine_paths(
        &self,
        new_text: &str,
        existing_text: Option<&str>,
    ) -> Result<(), McpError> {
        // Only an absolute root is a machine-specific prefix; a relative
        // root (`.`) would make every relative path look like a hit.
        let root = self.pkb_root.to_string_lossy();
        let extra: Vec<&str> = if self.pkb_root.is_absolute() {
            vec![root.as_ref()]
        } else {
            vec![]
        };
        let found = match existing_text {
            Some(existing) => crate::path_lint::find_new_machine_paths(new_text, existing, &extra),
            None => crate::path_lint::find_machine_paths(new_text, &extra),
        };
        if found.is_empty() {
            return Ok(());
        }
        Err(McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(crate::path_lint::rejection_message(&found)),
            data: Some(serde_json::json!({
                "error_type": "machine_specific_path",
                "paths": found.iter().map(|p| serde_json::json!({
                    "matched": p.matched,
                    "root": p.root,
                    "relative": p.relative,
                })).collect::<Vec<_>>(),
            })),
        })
    }

    pub(crate) fn abs_path(&self, rel: &Path) -> PathBuf {
        if rel.is_absolute() {
            rel.to_path_buf()
        } else {
            self.pkb_root.join(rel)
        }
    }

    /// Construct a diagnostic `McpError` for a ghost node (an ID referenced in the
    /// graph that has no backing file on disk).
    ///
    /// The error message names the referrer count and up to 3 referencing
    /// nodes/edge types, avoiding path disclosure while providing an actionable diagnosis.
    pub(crate) fn ghost_node_error(
        id: &str,
        graph: Option<&crate::graph_store::GraphStore>,
    ) -> McpError {
        let msg = if let Some(g) = graph {
            let incoming = g.get_incoming_edges(id);
            let count = incoming.len();
            if count == 0 {
                format!(
                    "'{id}' is a ghost node: present in graph but has no file on disk. Restore it or repair references to it."
                )
            } else {
                let referrers: Vec<String> = incoming
                    .iter()
                    .take(3)
                    .map(|e| format!("{} ({})", e.source, e.edge_type.as_str()))
                    .collect();
                let ref_summary = referrers.join(", ");
                if count == 1 {
                    format!(
                        "'{id}' is a ghost node: referenced by 1 document ({ref_summary}) but has no file on disk. Restore it or repair the referring field."
                    )
                } else if count <= 3 {
                    format!(
                        "'{id}' is a ghost node: referenced by {count} documents ({ref_summary}) but has no file on disk. Restore it or repair the referring fields."
                    )
                } else {
                    format!(
                        "'{id}' is a ghost node: referenced by {count} documents (e.g. {ref_summary}) but has no file on disk. Restore it or repair the referring fields."
                    )
                }
            }
        } else {
            format!(
                "'{id}' is a ghost node: present in graph but has no file on disk. Restore it or repair references to it."
            )
        };

        McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(msg),
            data: None,
        }
    }

    /// Resolve a `GraphNode`'s path to an absolute path, rejecting ghost nodes
    /// (empty `node.path`) with a descriptive, actionable error.
    ///
    /// This is the central choke point for node path resolution in the MCP server.
    pub(crate) fn abs_path_for_node(
        &self,
        node: &crate::graph::GraphNode,
        graph: Option<&crate::graph_store::GraphStore>,
    ) -> Result<PathBuf, McpError> {
        if node.path.as_os_str().is_empty() {
            return Err(Self::ghost_node_error(&node.id, graph));
        }
        Ok(self.abs_path(&node.path))
    }

    /// Resolve a relative path to absolute, rejecting empty paths with a ghost node error.
    pub(crate) fn abs_path_checked(
        &self,
        rel: &Path,
        node_id: Option<&str>,
        graph: Option<&crate::graph_store::GraphStore>,
    ) -> Result<PathBuf, McpError> {
        if rel.as_os_str().is_empty() {
            let id = node_id.unwrap_or("<unknown>");
            return Err(Self::ghost_node_error(id, graph));
        }
        Ok(self.abs_path(rel))
    }

    pub(crate) fn parse_optional_bool_param(
        args: &JsonValue,
        name: &str,
    ) -> Result<bool, McpError> {
        match args.get(name) {
            None | Some(JsonValue::Null) => Ok(false),
            Some(JsonValue::Bool(b)) => Ok(*b),
            Some(other) => Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "Invalid '{name}' parameter: expected boolean, found {other}"
                )),
                data: None,
            }),
        }
    }

    pub(crate) fn enforce_item_max_bytes(
        item: &mut JsonValue,
        max_bytes: usize,
        node_id: &str,
        exact_counts: &[(&str, usize)],
        original_body: Option<&str>,
    ) {
        let serialized_len = |v: &JsonValue| serde_json::to_string(v).map(|s| s.len()).unwrap_or(0);
        if serialized_len(item) <= max_bytes {
            return;
        }

        const NON_BODY_ARRAYS: &[&str] = &[
            "links_in",
            "children",
            "subtasks",
            "blocks",
            "soft_blocks",
            "contributed_by",
            "links_out",
            "depends_on",
            "closes",
            "contributes_to",
            "goals",
            "parse_warnings",
        ];

        let mut affected_arrays: Vec<&'static str> = Vec::new();
        let stamp_truncation = |item: &mut JsonValue, affected: &[&'static str]| {
            if let Some(map) = item.as_object_mut() {
                map.insert("truncated".to_string(), serde_json::json!(true));
                for &k in affected {
                    if let Some(&(_, count)) = exact_counts.iter().find(|(ek, _)| *ek == k) {
                        map.insert(format!("{k}_count"), serde_json::json!(count));
                    }
                }
                if !affected.is_empty() {
                    map.insert(
                        "truncation_hint".to_string(),
                        serde_json::json!(format!(
                            "Response exceeded max_bytes ({max_bytes}); omitted/truncated [{}]. Use `fields` to select specific fields or paginate with `list_tasks(parent=\"{node_id}\", limit=...)` / `list_documents(parent=\"{node_id}\", limit=...)`.",
                            affected.join(", ")
                        )),
                    );
                }
            }
        };

        for &key in NON_BODY_ARRAYS {
            if serialized_len(item) <= max_bytes {
                break;
            }
            let is_nonempty_arr = item
                .get(key)
                .and_then(|v| v.as_array())
                .is_some_and(|a| !a.is_empty());
            if !is_nonempty_arr {
                continue;
            }
            let Some(full_arr) = item
                .as_object_mut()
                .and_then(|m| m.remove(key))
                .and_then(|v| match v {
                    JsonValue::Array(a) => Some(a),
                    _ => None,
                })
            else {
                continue;
            };
            affected_arrays.push(key);
            stamp_truncation(item, &affected_arrays);

            let len_without = serialized_len(item);
            if len_without < max_bytes {
                let mut lo = 1usize;
                let mut hi = full_arr.len();
                let mut best = 0usize;
                while lo <= hi {
                    let mid = lo + (hi - lo) / 2;
                    if let Some(map) = item.as_object_mut() {
                        map.insert(key.to_string(), JsonValue::Array(full_arr[..mid].to_vec()));
                    }
                    if serialized_len(item) <= max_bytes {
                        best = mid;
                        if mid == full_arr.len() {
                            break;
                        }
                        lo = mid + 1;
                    } else {
                        hi = mid - 1;
                    }
                }
                if let Some(map) = item.as_object_mut() {
                    if best > 0 {
                        map.insert(key.to_string(), JsonValue::Array(full_arr[..best].to_vec()));
                    } else {
                        map.remove(key);
                    }
                }
                break;
            }
        }

        if serialized_len(item) > max_bytes {
            if let Some(raw_body) = original_body {
                if item.get("body").is_some() {
                    let prev_body = item.as_object_mut().and_then(|m| m.remove("body"));
                    let overhead = serialized_len(item) + 10;
                    if overhead < max_bytes {
                        let mut lo = 0usize;
                        let mut hi = raw_body.len();
                        let mut best_body: Option<String> = None;
                        while lo <= hi {
                            let mid = lo + (hi - lo) / 2;
                            let cut = raw_body.floor_char_boundary(mid);
                            let (candidate, _, _) =
                                Self::truncate_body_with_info(raw_body.to_string(), Some(cut));
                            if let Some(map) = item.as_object_mut() {
                                map.insert("body".to_string(), serde_json::json!(&candidate));
                                map.insert("truncated".to_string(), serde_json::json!(true));
                            }
                            if serialized_len(item) <= max_bytes {
                                best_body = Some(candidate);
                                if mid == raw_body.len() {
                                    break;
                                }
                                lo = mid + 1;
                            } else {
                                if mid == 0 {
                                    break;
                                }
                                hi = mid - 1;
                            }
                        }
                        if let Some(body_str) = best_body {
                            if let Some(map) = item.as_object_mut() {
                                map.insert("body".to_string(), serde_json::json!(body_str));
                                map.insert("truncated".to_string(), serde_json::json!(true));
                            }
                        } else {
                            let (zero_body, _, _) =
                                Self::truncate_body_with_info(raw_body.to_string(), Some(0));
                            let zero_len = {
                                if let Some(map) = item.as_object_mut() {
                                    map.insert("body".to_string(), serde_json::json!(&zero_body));
                                    map.insert("truncated".to_string(), serde_json::json!(true));
                                }
                                serialized_len(item)
                            };
                            if let Some(prev) = prev_body {
                                let prev_len = {
                                    if let Some(map) = item.as_object_mut() {
                                        map.insert("body".to_string(), prev.clone());
                                    }
                                    serialized_len(item)
                                };
                                if zero_len <= prev_len {
                                    if let Some(map) = item.as_object_mut() {
                                        map.insert(
                                            "body".to_string(),
                                            serde_json::json!(zero_body),
                                        );
                                    }
                                }
                            }
                        }
                    } else if let Some(prev) = prev_body {
                        if let Some(map) = item.as_object_mut() {
                            map.insert("body".to_string(), prev);
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn truncate_body_with_info(
        body: String,
        max_bytes: Option<usize>,
    ) -> (String, bool, usize) {
        let total = body.len();
        match max_bytes {
            Some(max) if total > max => {
                let boundary = body.floor_char_boundary(max);
                let mut truncated = body[..boundary].to_string();
                truncated.push_str(&format!(
                    "\n\n…[truncated: showing {boundary} of {total} bytes — pass a higher max_bytes or omit max_bytes to read the full body]"
                ));
                (truncated, true, total)
            }
            _ => (body, false, total),
        }
    }

    pub(crate) fn excerpt_body(body: &str, max_chars: usize) -> (String, bool) {
        let trimmed = body.trim();
        let mut chars = trimmed.chars();
        let exc: String = chars.by_ref().take(max_chars).collect();
        if chars.next().is_some() {
            (format!("{exc}..."), true)
        } else {
            (exc, false)
        }
    }

    /// Format a subject string (title, id, or description) briefly for error reporting,
    /// capping at 36 characters and appending " ..." if truncated.
    pub(crate) fn brief_subject(subject: &str) -> String {
        const MAX_SUBJECT_CHARS: usize = 36;
        let trimmed = subject.trim();
        let single_line = trimmed.replace('\n', " ");
        let mut chars = single_line.chars();
        let exc: String = chars.by_ref().take(MAX_SUBJECT_CHARS).collect();
        if chars.next().is_some() {
            format!("{} ...", exc.trim_end())
        } else {
            exc
        }
    }

    pub(crate) fn prune_null_and_empty(val: &mut JsonValue) -> bool {
        match val {
            JsonValue::Null => true,
            JsonValue::String(s) => s.is_empty(),
            JsonValue::Array(arr) => {
                arr.retain_mut(|elem| !Self::prune_null_and_empty(elem));
                arr.is_empty()
            }
            JsonValue::Object(map) => {
                map.retain(|_, v| !Self::prune_null_and_empty(v));
                map.is_empty()
            }
            _ => false,
        }
    }

    /// Prune null, empty strings, and empty objects while preserving explicit `[]` arrays.
    pub(crate) fn prune_null_and_empty_preserving_arrays(val: &mut JsonValue) -> bool {
        match val {
            JsonValue::Null => true,
            JsonValue::String(s) => s.is_empty(),
            JsonValue::Array(arr) => {
                arr.retain_mut(|elem| !Self::prune_null_and_empty_preserving_arrays(elem));
                false
            }
            JsonValue::Object(map) => {
                map.retain(|_, v| !Self::prune_null_and_empty_preserving_arrays(v));
                map.is_empty()
            }
            _ => false,
        }
    }

    pub(crate) fn structured_result(content_text: String, structured: JsonValue) -> CallToolResult {
        let mut res = CallToolResult::success(vec![ContentBlock::text(content_text)]);
        res.structured_content = Some(structured);
        res
    }

    /// Statuses that are a handback rather than a clean success. Releasing to
    /// one of these requires a stated failure reason. Canonical list lives at
    /// `crate::graph::FAILURE_HANDBACK_STATUSES` so `batch_update` (which
    /// cannot see this `impl` block) enforces the identical set — see
    /// the bulk-update path.
    pub(crate) const FAILURE_HANDBACK_STATUSES: &[&str] = crate::graph::FAILURE_HANDBACK_STATUSES;

    /// Validate that completion_evidence is present and non-empty.
    pub(crate) fn require_evidence(evidence: Option<&str>) -> Result<&str, McpError> {
        let ev = evidence.ok_or_else(|| McpError {
            code: ErrorCode::INVALID_PARAMS,
            message: Cow::from(
                "completion_evidence is required. Describe what was done before completing this task. \
                 Example: complete_task(id=\"...\", completion_evidence=\"...\")",
            ),
            data: None,
        })?;
        if !ev.chars().any(|c| !c.is_whitespace()) {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(
                    "completion_evidence is required. Describe what was done before completing this task. \
                     Example: complete_task(id=\"...\", completion_evidence=\"...\")",
                ),
                data: None,
            });
        }
        Ok(ev)
    }

    /// Cap a JSON string recorded as an OTel span attribute (`input.value` /
    /// `output.value`) at `SPAN_VALUE_MAX_BYTES`, wrapping over-cap payloads in
    /// valid JSON `{"_truncated": true, "total_bytes": N, "preview": "..."}` cut
    /// on a UTF-8 char boundary via `floor_char_boundary` (#686).
    pub(crate) fn truncate_span_value_with_flag(value: String) -> (String, bool) {
        let total_bytes = value.len();
        if total_bytes <= SPAN_VALUE_MAX_BYTES {
            return (value, false);
        }
        let wrapper_overhead = serde_json::to_string(&serde_json::json!({
            "_truncated": true,
            "total_bytes": total_bytes,
            "preview": ""
        }))
        .map(|s| s.len())
        .unwrap_or(64);
        let mut cut = SPAN_VALUE_MAX_BYTES.saturating_sub(wrapper_overhead);
        loop {
            let boundary = value.floor_char_boundary(cut.min(total_bytes));
            let wrapped = serde_json::to_string(&serde_json::json!({
                "_truncated": true,
                "total_bytes": total_bytes,
                "preview": &value[..boundary]
            }))
            .unwrap_or_else(|_| {
                format!(r#"{{"_truncated":true,"total_bytes":{total_bytes},"preview":""}}"#)
            });
            if wrapped.len() <= SPAN_VALUE_MAX_BYTES || boundary == 0 {
                return (wrapped, true);
            }
            let excess = wrapped.len() - SPAN_VALUE_MAX_BYTES;
            cut = boundary.saturating_sub(excess.max(1));
        }
    }

    #[cfg(test)]
    pub(crate) fn truncate_span_value(value: String) -> String {
        Self::truncate_span_value_with_flag(value).0
    }

    pub(crate) fn args_to_value(args: Option<JsonObject>) -> JsonValue {
        match args {
            Some(map) => JsonValue::Object(map),
            None => JsonValue::Object(serde_json::Map::new()),
        }
    }

    pub(crate) fn capitalize_first(s: &str) -> String {
        let mut chars = s.chars();
        match chars.next() {
            None => String::new(),
            Some(f) => f.to_uppercase().collect::<String>() + chars.as_str(),
        }
    }

    pub(crate) fn collect_conflict_warnings(
        graph: &crate::graph_store::GraphStore,
        node_id: &str,
    ) -> Vec<String> {
        let mut warnings: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for link in graph.links_in(node_id) {
            let src = link
                .from
                .as_deref()
                .or(link.id.as_deref())
                .unwrap_or("unknown");
            if link.effect == crate::graph::LinkEffect::Harms {
                warnings.insert(format!(
                    "incoming harms ({}) from {}",
                    link.label.as_str(),
                    src
                ));
            }
            if link.label == crate::graph::LinkLabel::Alternative {
                warnings.insert(format!("incoming alternative from {}", src));
            }
        }
        warnings.into_iter().collect()
    }

    pub(crate) fn attach_epistemic_cues(
        obj: &mut JsonValue,
        graph: &crate::graph_store::GraphStore,
        node: Option<&crate::graph::GraphNode>,
    ) {
        let Some(n) = node else {
            return;
        };
        let Some(map) = obj.as_object_mut() else {
            return;
        };
        if let Some(ref as_at) = n.as_at {
            map.insert("as_at".to_string(), serde_json::json!(as_at));
        }
        if let Some(ref maturity) = n.maturity {
            map.insert("maturity".to_string(), serde_json::json!(maturity));
        }
        if let Some(conf) = n.confidence {
            map.insert("confidence".to_string(), serde_json::json!(conf));
        }
        if !n.superseded_by.is_empty() {
            map.insert(
                "superseded_by".to_string(),
                serde_json::json!(n.superseded_by),
            );
        }
        let warnings = Self::collect_conflict_warnings(graph, &n.id);
        if !warnings.is_empty() {
            map.insert("conflict_warnings".to_string(), serde_json::json!(warnings));
        }
    }
}
