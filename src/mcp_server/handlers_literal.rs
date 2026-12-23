//! Literal (exact substring / regex) search: `search` with `mode: "literal"`.
//!
//! No embeddings, no fusion, no ranking priors. Every document whose raw file
//! text (frontmatter + body) contains the query is a hit, and `total` is the
//! true number of matching documents. Tier, privacy, superseded, `type` and
//! `include_done` gates match hybrid search.

use rmcp::model::*;
use rmcp::ErrorData as McpError;
use serde_json::Value as JsonValue;
use std::borrow::Cow;

use super::handlers_search::parse_search_tier_mask;
use super::{PkbSearchServer, SEARCH_MAX_LIMIT};

const SNIPPET_CHARS: usize = 160;

fn invalid(msg: String) -> McpError {
    McpError {
        code: ErrorCode::INVALID_PARAMS,
        message: Cow::from(msg),
        data: None,
    }
}

/// `type` filter: comma-separated, `!x` excludes, `=x` and `x` both match exactly.
fn type_allowed(filter: Option<&str>, node_type: Option<&str>) -> bool {
    let Some(filter) = filter else { return true };
    let nt = node_type.unwrap_or("").to_ascii_lowercase();
    let (mut any_include, mut included) = (false, false);
    for tok in filter.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if let Some(ex) = tok.strip_prefix('!') {
            if ex.trim().eq_ignore_ascii_case(&nt) {
                return false;
            }
        } else {
            any_include = true;
            let inc = tok.strip_prefix('=').unwrap_or(tok).trim();
            if inc.eq_ignore_ascii_case(&nt) {
                included = true;
            }
        }
    }
    !any_include || included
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
        let limit = (args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize)
            .min(SEARCH_MAX_LIMIT);
        let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let as_regex = args.get("regex").and_then(|v| v.as_bool()).unwrap_or(false);
        let case_sensitive = args
            .get("case_sensitive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        // Literal search is exhaustive: done work is included unless the caller opts out.
        let include_done = args
            .get("include_done")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let include_private = args
            .get("include_private")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let include_superseded = args
            .get("include_superseded")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let doc_type = args.get("type").and_then(|v| v.as_str());
        let tiers = parse_search_tier_mask(args, doc_type)?;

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
        // (title_hit, match_count, id, title, type, status, line_no, snippet)
        let mut hits: Vec<(
            bool,
            usize,
            String,
            String,
            Option<String>,
            Option<String>,
            usize,
            String,
        )> = Vec::new();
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
            if !include_superseded && !n.superseded_by.is_empty() {
                continue;
            }
            if !include_done && crate::graph::is_completed(n.status.as_deref()) {
                continue;
            }
            if !type_allowed(doc_type, n.node_type.as_deref()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&abs) else {
                continue;
            };
            let mut count = 0usize;
            let mut first: Option<(usize, String)> = None;
            for (i, line) in text.lines().enumerate() {
                let mut found = false;
                for m in re.find_iter(line) {
                    found = true;
                    count += 1;
                    if first.is_none() {
                        first = Some((i + 1, snippet_around(line, m.start(), m.end())));
                    }
                }
                let _ = found;
            }
            let title_hit = re.is_match(&n.label);
            if count == 0 && !title_hit {
                continue;
            }
            let (line_no, snip) = first.unwrap_or((0, n.label.clone()));
            hits.push((
                title_hit,
                count,
                n.task_id.clone().unwrap_or_else(|| n.id.clone()),
                n.label.clone(),
                n.node_type.clone(),
                n.status.clone(),
                line_no,
                snip,
            ));
        }
        // Title hits first, then most matches, then id for a stable order.
        hits.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then(b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(&b.2))
        });

        let total = hits.len();
        let page: Vec<_> = hits.into_iter().skip(offset).take(limit).collect();
        let has_more = offset.saturating_add(page.len()) < total;
        let next_offset: Option<usize> = if has_more {
            Some(offset.saturating_add(page.len()))
        } else {
            None
        };
        let results: Vec<JsonValue> = page
            .iter()
            .map(|(title_hit, count, id, title, ty, status, line, snip)| {
                let mut o = serde_json::json!({
                    "id": id,
                    "title": title,
                    "matches": count,
                    "line": line,
                    "snippet": snip,
                });
                if *title_hit {
                    o["title_match"] = serde_json::json!(true);
                }
                if let Some(t) = ty {
                    o["type"] = serde_json::json!(t);
                }
                if let Some(s) = status {
                    o["status"] = serde_json::json!(s);
                }
                o
            })
            .collect();

        let mut text = format!(
            "**{total} documents contain `{query}`** (showing {})\n\n",
            page.len()
        );
        for (_, count, id, title, _, _, line, snip) in &page {
            text.push_str(&format!("- `{id}` {title} ({count}× , L{line}): {snip}\n"));
        }
        if let Some(next) = next_offset {
            text.push_str(&format!(
                "\n_More results available — pass offset={next} to read the next page._\n"
            ));
        }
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
        Ok(Self::structured_result(text, payload))
    }
}
