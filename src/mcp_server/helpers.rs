use rmcp::model::*;
use rmcp::ErrorData as McpError;
use serde_json::Value as JsonValue;
use std::borrow::Cow;
use std::path::{Path, PathBuf};

use super::PkbSearchServer;

/// Byte cap for tool input/output recorded on OTel spans.
pub(crate) const SPAN_VALUE_MAX_BYTES: usize = 8192;

/// Legacy contact PII frontmatter keys stripped on read (keeping `"role"` intact).
pub(crate) const CONTACT_PII_FRONTMATTER_KEYS: &[&str] = &[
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
];

/// Return true if `key` is a legacy contact PII frontmatter key (case-insensitive).
pub(crate) fn is_contact_pii_frontmatter_key(key: &str) -> bool {
    CONTACT_PII_FRONTMATTER_KEYS
        .iter()
        .any(|pii| key.eq_ignore_ascii_case(pii))
}

/// Remove legacy contact PII keys from a parsed JSON frontmatter object (case-insensitive).
pub(crate) fn strip_contact_pii_frontmatter(fm: &mut serde_json::Map<String, JsonValue>) {
    fm.retain(|k, _| !is_contact_pii_frontmatter_key(k));
}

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

    /// Parse optional `max_bytes` (positive int, clamped to `MAX_READ_MAX_BYTES`).
    pub(crate) fn parse_max_bytes_arg(args: &JsonValue) -> Result<Option<usize>, McpError> {
        match args.get("max_bytes") {
            None | Some(JsonValue::Null) => Ok(None),
            Some(v) => v
                .as_u64()
                .filter(|&n| n >= 1)
                .map(|n| Some((n as usize).min(super::MAX_READ_MAX_BYTES)))
                .ok_or_else(|| McpError {
                    code: ErrorCode::INVALID_PARAMS,
                    message: Cow::from("Parameter 'max_bytes' must be a positive integer."),
                    data: None,
                }),
        }
    }

    /// Parse optional `max_bytes` (positive int, clamped to `MAX_READ_MAX_BYTES`)
    /// and `body_offset` (non-negative int, default 0) for paged node reads.
    /// Returns `(explicit_max_bytes, effective_max_bytes, body_offset)`.
    pub(crate) fn parse_read_paging_args(
        args: &JsonValue,
    ) -> Result<(Option<usize>, usize, usize), McpError> {
        let explicit_max_bytes = Self::parse_max_bytes_arg(args)?;
        let effective_max_bytes = explicit_max_bytes.unwrap_or(super::DEFAULT_READ_MAX_BYTES);
        let body_offset = match args.get("body_offset") {
            None | Some(JsonValue::Null) => 0,
            Some(v) => v.as_u64().ok_or_else(|| McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from("Parameter 'body_offset' must be a non-negative integer."),
                data: None,
            })? as usize,
        };
        Ok((explicit_max_bytes, effective_max_bytes, body_offset))
    }

    /// Reject batch `ids` arrays that exceed a tool's published `maxItems` cap.
    pub(crate) fn check_batch_ids_cap(
        tool_name: &str,
        count: usize,
        max_ids: usize,
    ) -> Result<(), McpError> {
        if count > max_ids {
            return Err(McpError {
                code: ErrorCode::INVALID_PARAMS,
                message: Cow::from(format!(
                    "{tool_name} accepts at most {max_ids} ids per call (got {count}). Split into smaller batches."
                )),
                data: None,
            });
        }
        Ok(())
    }

    /// Return a UTF-8-safe byte page of `body` starting at `body_offset` and
    /// spanning at most `max_bytes` bytes (advancing by one char only if a single
    /// UTF-8 scalar value at `start` exceeds `max_bytes`, guaranteeing forward progress).
    /// Returns `(slice, truncated, total_bytes, next_body_offset)`.
    pub(crate) fn slice_body_page(
        body: &str,
        body_offset: usize,
        max_bytes: usize,
    ) -> (&str, bool, usize, Option<usize>) {
        let total = body.len();
        let start = body.floor_char_boundary(body_offset.min(total));
        let rest = &body[start..];
        if rest.len() <= max_bytes {
            return (rest, false, total, None);
        }
        let mut end_rel = rest.floor_char_boundary(max_bytes);
        if end_rel == 0 {
            end_rel = rest.chars().next().map_or(0, char::len_utf8);
        }
        let next_offset = start + end_rel;
        let has_more = next_offset < total;
        (
            &rest[..end_rel],
            has_more,
            total,
            has_more.then_some(next_offset),
        )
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

    /// Enforce `max_bytes` on non-body serialized fields separately from `body`
    /// (which is already bounded by `slice_body_page`).
    ///
    /// - When `explicit_max_bytes` is `None`, only the combined serialized size
    ///   of present unbounded fan-in / route arrays (`DEFAULT_FAN_IN_SHED_KEYS`)
    ///   is checked against `effective_max_bytes`; oversized keys are shed
    ///   largest-first while preserving compact `frontmatter` and `body`.
    /// - When `explicit_max_bytes` is `Some(max)`, the serialized size of all
    ///   non-`body` fields is checked against `max`; keys are shed largest-first
    ///   within priority tiers: (1) fan-in / route arrays, (2) other link/list
    ///   arrays, (3) `frontmatter`.
    ///
    /// Leaves `body` unmodified so `body_offset` paging concatenates losslessly,
    /// and sets `truncated: true` whenever any key is shed.
    pub(crate) fn enforce_item_max_bytes(
        obj: &mut JsonValue,
        explicit_max_bytes: Option<usize>,
        effective_max_bytes: usize,
    ) {
        const DEFAULT_FAN_IN_SHED_KEYS: &[&str] = &[
            "links_in",
            "children",
            "subtasks",
            "blocks",
            "soft_blocks",
            "contributed_by",
            "routes",
        ];
        const OTHER_LINK_SHED_KEYS: &[&str] = &[
            "links_out",
            "depends_on",
            "closes",
            "goals",
            "contributes_to",
        ];
        const FRONTMATTER_SHED_KEYS: &[&str] = &["frontmatter"];

        let Some(map) = obj.as_object_mut() else {
            return;
        };
        let value_len = |v: &JsonValue| serde_json::to_string(v).map(|s| s.len()).unwrap_or(0);
        let obj_len = |entry_sum: usize, count: usize| -> usize {
            2 + entry_sum + count.saturating_sub(1)
        };
        let entry_len = |k: &str, v_len: usize| k.len() + 3 + v_len;

        let (max, tiers): (usize, &[&[&str]]) = match explicit_max_bytes {
            Some(m) => (
                m,
                &[
                    DEFAULT_FAN_IN_SHED_KEYS,
                    OTHER_LINK_SHED_KEYS,
                    FRONTMATTER_SHED_KEYS,
                ],
            ),
            None => (effective_max_bytes, &[DEFAULT_FAN_IN_SHED_KEYS]),
        };

        let mut entry_sum = 0usize;
        let mut entry_count = 0usize;
        let mut key_lens: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for (k, v) in map.iter() {
            let include = match explicit_max_bytes {
                Some(_) => k != "body",
                None => DEFAULT_FAN_IN_SHED_KEYS.contains(&k.as_str()),
            };
            if include {
                let vl = value_len(v);
                entry_sum += entry_len(k, vl);
                entry_count += 1;
                key_lens.insert(k.clone(), vl);
            }
        }

        if obj_len(entry_sum, entry_count) <= max {
            return;
        }

        let mut shed_any = false;
        for tier in tiers {
            if obj_len(entry_sum, entry_count) <= max {
                break;
            }
            let mut candidates: Vec<(usize, usize, &str)> = tier
                .iter()
                .enumerate()
                .filter_map(|(idx, &k)| key_lens.get(k).map(|&vl| (vl, idx, k)))
                .collect();
            candidates.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            for (vl, _, key) in candidates {
                if obj_len(entry_sum, entry_count) <= max {
                    break;
                }
                if map.remove(key).is_some() {
                    entry_sum = entry_sum.saturating_sub(entry_len(key, vl));
                    entry_count = entry_count.saturating_sub(1);
                    shed_any = true;
                }
            }
        }

        if shed_any {
            map.insert("truncated".to_string(), JsonValue::Bool(true));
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

    /// Snapshot known identifiers from the in-memory graph for non-blocking post-mutation linting.
    /// Includes IDs, task IDs, labels, permalinks/aliases, weak keys, and path forms.
    pub(crate) fn snapshot_known_ids(&self) -> std::collections::HashSet<String> {
        let mut known = std::collections::HashSet::new();
        let graph = self.graph.read();
        for node in graph.nodes() {
            // Skip synthetic ghost nodes (referenced IDs with no backing file on disk),
            // otherwise dangling frontmatter references would look "known" to lint_file.
            if node.path.as_os_str().is_empty() {
                continue;
            }
            known.insert(node.id.clone());
            known.insert(node.id.to_ascii_lowercase());
            if let Some(ref tid) = node.task_id {
                known.insert(tid.clone());
                known.insert(tid.to_ascii_lowercase());
            }
            if !node.label.trim().is_empty() {
                known.insert(node.label.clone());
                known.insert(node.label.to_ascii_lowercase());
            }
            if let Some(ref pl) = node.permalink {
                known.insert(pl.clone());
                known.insert(pl.to_ascii_lowercase());
            }
            for p in &node.permalinks {
                known.insert(p.clone());
                known.insert(p.to_ascii_lowercase());
            }
            for wk in &node.weak_keys {
                known.insert(wk.clone());
                known.insert(wk.to_ascii_lowercase());
            }
            if let Some(stem) = node.path.file_stem().and_then(|s| s.to_str()) {
                known.insert(stem.to_string());
                known.insert(stem.to_ascii_lowercase());
            }
            if let Some(fname) = node.path.file_name().and_then(|s| s.to_str()) {
                known.insert(fname.to_string());
                known.insert(fname.to_ascii_lowercase());
            }
            let rel = node
                .path
                .strip_prefix(&self.pkb_root)
                .unwrap_or(&node.path)
                .to_string_lossy()
                .replace('\\', "/");
            if !rel.is_empty() {
                known.insert(rel.clone());
                known.insert(rel.to_ascii_lowercase());
                if let Some(no_ext) = rel.strip_suffix(".md") {
                    known.insert(no_ext.to_string());
                    known.insert(no_ext.to_ascii_lowercase());
                }
            }
        }
        known
    }

    /// Run `lint_file` non-blockingly over the given `(doc_id, abs_path)` targets after a mutation
    /// (against the post-mutation graph's `known_ids`), returning Warning/Error diagnostics.
    pub(crate) fn collect_post_mutation_lint_warnings(
        &self,
        targets: &[(String, PathBuf)],
    ) -> Vec<JsonValue> {
        if targets.is_empty() {
            return Vec::new();
        }
        let known_ids = self.snapshot_known_ids();
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (doc_id, path) in targets {
            if !path.is_file() || !seen.insert(path.clone()) {
                continue;
            }
            let result = crate::lint::lint_file(path, false, Some(&known_ids), None, None);
            for diag in result.diagnostics {
                if diag.severity < crate::lint::Severity::Warning {
                    continue;
                }
                let mut item = serde_json::json!({
                    "id": doc_id,
                    "rule": diag.rule,
                    "severity": diag.severity.to_string(),
                    "message": diag.message,
                });
                if let Some(line) = diag.line {
                    item["line"] = serde_json::json!(line);
                }
                out.push(item);
            }
        }
        out
    }

    /// Format a compact 1-line human summary for non-empty `lint_warnings`.
    pub(crate) fn format_lint_warnings_sentence(warnings: &[JsonValue]) -> String {
        if warnings.is_empty() {
            return String::new();
        }
        let mut rules: Vec<&str> = Vec::new();
        for w in warnings {
            if let Some(r) = w.get("rule").and_then(|v| v.as_str()) {
                if !rules.contains(&r) {
                    rules.push(r);
                }
            }
        }
        let shown: Vec<&str> = rules.into_iter().take(5).collect();
        let count = warnings.len();
        let noun = if count == 1 {
            "lint warning"
        } else {
            "lint warnings"
        };
        if shown.is_empty() {
            format!(" {count} {noun} detected; inspect lint_warnings.")
        } else {
            format!(
                " {count} {noun} detected ({}); inspect lint_warnings.",
                shown.join(", ")
            )
        }
    }

    /// Attach `lint_warnings` to a structured JSON payload (omitting the key when empty)
    /// and optionally return the formatted summary sentence.
    pub(crate) fn attach_lint_warnings_to_payload(
        payload: &mut JsonValue,
        warnings: &[JsonValue],
    ) -> String {
        if warnings.is_empty() {
            return String::new();
        }
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("lint_warnings".to_string(), serde_json::json!(warnings));
        }
        Self::format_lint_warnings_sentence(warnings)
    }

    /// Resolve surviving node IDs to `(id, abs_path)` pairs using the current in-memory graph.
    pub(crate) fn resolve_lint_targets(&self, ids: &[String]) -> Vec<(String, PathBuf)> {
        let graph = self.graph.read();
        let mut targets = Vec::new();
        for id in ids {
            if let Some(node) = graph.resolve(id) {
                if !node.path.as_os_str().is_empty() {
                    targets.push((node.id.clone(), self.abs_path(&node.path)));
                }
            }
        }
        targets
    }
}
