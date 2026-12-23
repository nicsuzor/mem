//! Literal (exact substring / regex) search: `search` with `mode: "literal"`.
//!
//! No embeddings, no fusion, no ranking priors. Every document whose raw file
//! text (frontmatter + body) contains the query is a hit, and `total` is the
//! true number of matching documents. Tier, privacy, superseded, `type`,
//! `genre`, date, `actionable_only`, and `include_done` gates match hybrid search.

use rmcp::model::*;
use rmcp::ErrorData as McpError;
use serde_json::Value as JsonValue;
use std::borrow::Cow;

use super::handlers_search::parse_search_tier_mask;
use super::{PkbSearchServer, MAX_RESULTS};

const SNIPPET_CHARS: usize = 160;
const VALID_DETAILS: &[&str] = &["chunk", "snippet", "summary", "full", "metadata", "ids"];

fn invalid(msg: String) -> McpError {
    McpError {
        code: ErrorCode::INVALID_PARAMS,
        message: Cow::from(msg),
        data: None,
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: Option<usize>) -> (Cow<'_, str>, bool, usize) {
    let total_bytes = s.len();
    let Some(cap) = max_bytes else {
        return (Cow::Borrowed(s), false, total_bytes);
    };
    if total_bytes <= cap {
        return (Cow::Borrowed(s), false, total_bytes);
    }
    let cut = s.floor_char_boundary(cap);
    (Cow::Borrowed(&s[..cut]), true, total_bytes)
}

fn snippet_around(line: &str, start: usize, end: usize) -> String {
    let line_len = line.chars().count();
    if line_len <= SNIPPET_CHARS {
        return line.trim().to_string();
    }
    let start_c = line[..start].chars().count();
    let end_c = line[..end].chars().count();
    let from = start_c.saturating_sub(SNIPPET_CHARS / 3);
    let to = (end_c + SNIPPET_CHARS * 2 / 3).min(line_len);
    let mut s: String = line.chars().skip(from).take(to - from).collect();
    s = s.trim().to_string();
    if from > 0 {
        s.insert(0, '…');
    }
    if to < line_len {
        s.push('…');
    }
    s
}

struct LiteralHit {
    title_hit: bool,
    count: usize,
    id: String,
    title: String,
    doc_type: Option<String>,
    status: Option<String>,
    genre: Option<String>,
    modified: String,
    line_no: usize,
    snippet: String,
    raw_text: String,
}

impl PkbSearchServer {
    pub(crate) fn handle_literal_search(
        &self,
        args: &JsonValue,
    ) -> Result<CallToolResult, McpError> {
        self.ensure_graph_fresh();
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("Missing required parameter: query".into()))?;
        let limit =
            (args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize).min(MAX_RESULTS);
        let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let as_regex = args.get("regex").and_then(|v| v.as_bool()).unwrap_or(false);
        let case_sensitive = args
            .get("case_sensitive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let format = super::validate_format_param(args, &["markdown", "json"], "markdown")?;
        let detail = match args.get("detail").filter(|v| !v.is_null()) {
            None => "snippet",
            Some(v) => {
                let Some(s) = v.as_str() else {
                    return Err(invalid(format!(
                        "Invalid 'detail' parameter: expected string. Allowed values: {}.",
                        VALID_DETAILS.join(", ")
                    )));
                };
                if !VALID_DETAILS.iter().any(|d| d.eq_ignore_ascii_case(s)) {
                    return Err(invalid(format!(
                        "Invalid value '{s}' for parameter 'detail'. Allowed values: {}.",
                        VALID_DETAILS.join(", ")
                    )));
                }
                s
            }
        };
        let ids_only = args
            .get("ids_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || detail.eq_ignore_ascii_case("ids");
        let max_bytes = args
            .get("max_bytes")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        let date_filter = crate::date_filter::DateFilter::from_args(args)?;
        let actionable_only = args
            .get("actionable_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        // Literal search is exhaustive: done work is included unless the caller opts out
        // (or requests actionable_only without opting back in).
        let include_done = args
            .get("include_done")
            .and_then(|v| v.as_bool())
            .or_else(|| args.get("include_closed").and_then(|v| v.as_bool()))
            .unwrap_or(!actionable_only);
        let include_private = args
            .get("include_private")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let include_superseded = args
            .get("include_superseded")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let doc_type = args.get("type").and_then(|v| v.as_str());
        let (effective_doc_type, implied_genre) =
            super::handlers_document::resolve_type_and_genre_filter(doc_type);
        let explicit_genre = args
            .get("genre")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let tiers = parse_search_tier_mask(args, effective_doc_type)?;

        let pattern = if as_regex {
            query.to_string()
        } else {
            regex::escape(query)
        };
        let re = regex::RegexBuilder::new(&pattern)
            .case_insensitive(!case_sensitive)
            .size_limit(1 << 22)
            .build()
            .map_err(|e| invalid(format!("Invalid regex: {e}")))?;

        let graph = self.graph.read();
        let mut hits: Vec<LiteralHit> = Vec::new();
        for n in graph.nodes_map().values() {
            if n.path.as_os_str().is_empty() {
                continue;
            }
            let abs = if n.path.is_absolute() {
                n.path.clone()
            } else {
                self.pkb_root.join(&n.path)
            };
            if !abs.is_file() {
                continue;
            }
            if !tiers.contains(crate::graph::effective_tier(
                n.tier,
                &n.path,
                &self.pkb_root,
            )) {
                continue;
            }
            if !include_private && crate::graph::is_private_doc(&n.tags, &n.path, &self.pkb_root) {
                continue;
            }
            let is_superseded = !n.superseded_by.is_empty()
                || n.status
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("superseded"));
            if !include_superseded && is_superseded {
                continue;
            }
            if actionable_only {
                let nt = n.node_type.as_deref().unwrap_or("untyped");
                let is_actionable = crate::graph::TASK_TYPES.contains(&nt)
                    || matches!(nt, "project" | "epic" | "task" | "learn");
                if !is_actionable {
                    continue;
                }
            }
            if !include_done && crate::graph::is_completed(n.status.as_deref()) {
                continue;
            }
            if !crate::vectordb::matches_type_filter(n.node_type.as_deref(), effective_doc_type) {
                continue;
            }
            if !super::handlers_document::matches_genre_filter(
                n.genre.as_deref(),
                implied_genre,
                explicit_genre,
            ) {
                continue;
            }
            let effective_mod = n
                .modified
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    std::fs::metadata(&abs).ok().and_then(|m| {
                        m.modified().ok().map(|st| {
                            let dt: chrono::DateTime<chrono::Utc> = st.into();
                            dt.to_rfc3339()
                        })
                    })
                })
                .unwrap_or_default();
            if date_filter.is_active()
                && !date_filter.matches(if effective_mod.is_empty() {
                    None
                } else {
                    Some(effective_mod.as_str())
                })
            {
                continue;
            }

            let Ok(text) = std::fs::read_to_string(&abs) else {
                continue;
            };
            if !include_superseded && n.status.as_deref() == Some("cancelled") {
                let raw_superseded = text.strip_prefix("---").is_some_and(|rest| {
                    let fm_end = rest.find("\n---").unwrap_or(0);
                    rest[..fm_end].lines().any(|line| {
                        line.trim()
                            .strip_prefix("status:")
                            .is_some_and(|val| {
                                val.trim()
                                    .trim_matches(|c| c == '"' || c == '\'')
                                    .eq_ignore_ascii_case("superseded")
                            })
                    })
                });
                if raw_superseded {
                    continue;
                }
            }
            let mut count = 0usize;
            let mut first: Option<(usize, String)> = None;
            for (i, line) in text.lines().enumerate() {
                for m in re.find_iter(line) {
                    count += 1;
                    if first.is_none() {
                        first = Some((i + 1, snippet_around(line, m.start(), m.end())));
                    }
                }
            }
            let title_hit = re.is_match(&n.label);
            if count == 0 && !title_hit {
                continue;
            }
            let (line_no, snip) = first.unwrap_or((0, n.label.clone()));
            hits.push(LiteralHit {
                title_hit,
                count,
                id: n.task_id.clone().unwrap_or_else(|| n.id.clone()),
                title: n.label.clone(),
                doc_type: n.node_type.clone(),
                status: n.status.clone(),
                genre: n.genre.clone(),
                modified: effective_mod,
                line_no,
                snippet: snip,
                raw_text: text,
            });
        }
        drop(graph);

        // Title hits first, then most matches, then id for a stable order.
        hits.sort_by(|a, b| {
            b.title_hit
                .cmp(&a.title_hit)
                .then(b.count.cmp(&a.count))
                .then_with(|| a.id.cmp(&b.id))
        });

        let total = hits.len();
        let page: Vec<LiteralHit> = hits.into_iter().skip(offset).take(limit).collect();
        let has_more = offset + page.len() < total;
        let next_offset = if has_more {
            serde_json::json!(offset + page.len())
        } else {
            serde_json::Value::Null
        };

        if ids_only {
            let id_list: Vec<String> = page.iter().map(|h| h.id.clone()).collect();
            let payload = serde_json::json!({
                "query": query,
                "mode": "literal",
                "total": total,
                "showing": id_list.len(),
                "count": id_list.len(),
                "offset": offset,
                "has_more": has_more,
                "next_offset": next_offset,
                "ids": id_list.clone(),
                "results": id_list,
            });
            if format.eq_ignore_ascii_case("json") {
                let json_str = serde_json::to_string(&payload).unwrap_or_default();
                return Ok(Self::structured_result(json_str, payload));
            }
            let mut text = format!(
                "**{total} documents contain `{query}`** (showing {})\n\n",
                id_list.len()
            );
            for id in &id_list {
                text.push_str(&format!("- `{id}`\n"));
            }
            return Ok(Self::structured_result(text, payload));
        }

        let is_metadata = detail.eq_ignore_ascii_case("metadata");
        let is_full = detail.eq_ignore_ascii_case("full");
        let results: Vec<JsonValue> = page
            .iter()
            .map(|h| {
                let mut o = serde_json::json!({
                    "id": h.id,
                    "title": h.title,
                    "matches": h.count,
                    "line": h.line_no,
                });
                if h.title_hit {
                    o["title_match"] = serde_json::json!(true);
                }
                if let Some(ref t) = h.doc_type {
                    o["type"] = serde_json::json!(t);
                }
                if let Some(ref s) = h.status {
                    o["status"] = serde_json::json!(s);
                }
                if let Some(ref g) = h.genre {
                    o["genre"] = serde_json::json!(g);
                }
                if !h.modified.is_empty() {
                    o["modified"] = serde_json::json!(h.modified);
                }
                if is_full {
                    let body = crate::document_crud::extract_body_content(&h.raw_text);
                    let (body_out, trunc, total_bytes) = truncate_utf8_bytes(body, max_bytes);
                    let (snip_out, _, _) = truncate_utf8_bytes(&h.snippet, max_bytes);
                    o["snippet"] = serde_json::json!(snip_out.as_ref());
                    o["extract"] = serde_json::json!(body_out.as_ref());
                    o["body"] = serde_json::json!(body_out.as_ref());
                    if max_bytes.is_some() || trunc {
                        o["truncated"] = serde_json::json!(trunc);
                        o["total_bytes"] = serde_json::json!(total_bytes);
                    }
                } else if !is_metadata {
                    let (snip_out, trunc, total_bytes) =
                        truncate_utf8_bytes(&h.snippet, max_bytes);
                    o["snippet"] = serde_json::json!(snip_out.as_ref());
                    if max_bytes.is_some() || trunc {
                        o["truncated"] = serde_json::json!(trunc);
                        o["total_bytes"] = serde_json::json!(total_bytes);
                    }
                }
                o
            })
            .collect();

        let payload = serde_json::json!({
            "query": query,
            "mode": "literal",
            "total": total,
            "showing": results.len(),
            "count": results.len(),
            "offset": offset,
            "has_more": has_more,
            "next_offset": next_offset,
            "results": results,
        });

        if format.eq_ignore_ascii_case("json") {
            let json_str = serde_json::to_string(&payload).unwrap_or_default();
            return Ok(Self::structured_result(json_str, payload));
        }

        let mut text = format!(
            "**{total} documents contain `{query}`** (showing {})\n\n",
            page.len()
        );
        for (h, obj) in page.iter().zip(payload["results"].as_array().unwrap()) {
            if is_metadata {
                text.push_str(&format!(
                    "- `{}` {} ({}× , L{})\n",
                    h.id, h.title, h.count, h.line_no
                ));
            } else if is_full {
                let body_str = obj["body"].as_str().unwrap_or("");
                let trunc_note = if obj["truncated"].as_bool() == Some(true) {
                    " [truncated]"
                } else {
                    ""
                };
                text.push_str(&format!(
                    "### `{}` {} ({}× , L{}){trunc_note}\n\n{}\n\n",
                    h.id, h.title, h.count, h.line_no, body_str
                ));
            } else {
                let snip_str = obj["snippet"].as_str().unwrap_or(&h.snippet);
                text.push_str(&format!(
                    "- `{}` {} ({}× , L{}): {snip_str}\n",
                    h.id, h.title, h.count, h.line_no
                ));
            }
        }
        Ok(Self::structured_result(text, payload))
    }
}
