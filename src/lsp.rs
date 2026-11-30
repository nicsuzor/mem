//! PKB Language Server Protocol (LSP) implementation.
//!
//! Provides hover preview, definition resolution, and document links
//! for PKB references (`[[id]]`, `[[id|alias]]`, `[label](target)`, etc.) in markdown files.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use lsp_types::*;
use parking_lot::RwLock;
use regex::Regex;
use tracing::{debug, info, warn};

use crate::graph::GraphNode;
use crate::graph_store::GraphStore;

static WIKILINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[\[([^\]\|]+)(?:\|([^\]]+))?\]\]").unwrap());

static MD_LINK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([^\]]+)\]\(([^)]+)\)").unwrap());

static BARE_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9]+(?:[_-][A-Za-z0-9]+)+").unwrap());

static URL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:https?|obsidian|file)://[^\s)>\]]+").unwrap());

/// A reference span located within a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReferenceSpan {
    pub target: String,
    pub alias: Option<String>,
    pub range: Range,
}

fn is_pkb_id_char(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_' || c == '.'
}

fn is_id_shaped_token(token: &str) -> bool {
    token.len() >= 3
        && (token.contains('_') || token.contains('-'))
        && token.chars().any(|c| c.is_ascii_alphanumeric())
}

/// Convert a UTF-8 byte offset within `line` to a UTF-16 code-unit offset for LSP positions.
fn byte_offset_to_utf16(line: &str, byte_offset: usize) -> u32 {
    let safe = line.floor_char_boundary(byte_offset.min(line.len()));
    line[..safe].encode_utf16().count() as u32
}

/// Convert a UTF-16 code-unit offset within `line` to a UTF-8 byte offset on a char boundary.
fn utf16_offset_to_byte(line: &str, utf16_offset: u32) -> usize {
    let mut utf16_count: u32 = 0;
    for (byte_idx, ch) in line.char_indices() {
        let next_count = utf16_count + ch.len_utf16() as u32;
        if utf16_offset < next_count {
            return byte_idx;
        }
        utf16_count = next_count;
    }
    line.len()
}

fn humanize_status(status: &str) -> String {
    status.replace('_', " ")
}

fn escape_markdown_link_text(text: &str) -> String {
    text.replace('\r', " ")
        .replace('\n', " ")
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

fn truncate_display(text: &str, max_bytes: usize) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_string();
    }
    let boundary = trimmed.floor_char_boundary(max_bytes.saturating_sub(1));
    let prefix = trimmed[..boundary].trim_end();
    format!("{}…", prefix)
}

fn encode_command_arg(id: &str) -> String {
    let json_arg = serde_json::to_string(&[id]).unwrap_or_else(|_| format!("[\"{}\"]", id));
    url::form_urlencoded::byte_serialize(json_arg.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

fn is_numbered_list_item(trimmed: &str) -> bool {
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && trimmed[digits..].starts_with(". ")
}

fn is_list_item_line(trimmed: &str) -> bool {
    trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || trimmed.starts_with("+ ")
        || is_numbered_list_item(trimmed)
}

fn format_checklist_line(line: &str) -> String {
    let indent_len = line.len() - line.trim_start().len();
    let indent = &line[..indent_len];
    let rest = &line[indent_len..];

    for marker in ["- ", "* ", "+ "] {
        if let Some(after_marker) = rest.strip_prefix(marker) {
            if let Some(tail) = after_marker
                .strip_prefix("[x] ")
                .or_else(|| after_marker.strip_prefix("[X] "))
            {
                return format!("{}{}☑ {}", indent, marker, tail);
            }
            if let Some(tail) = after_marker.strip_prefix("[ ] ") {
                return format!("{}{}☐ {}", indent, marker, tail);
            }
        }
    }
    line.to_string()
}

fn parse_fence_delimiter(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        if first == '`' && trimmed[count..].contains('`') {
            return None;
        }
        Some((first, count))
    } else {
        None
    }
}

fn is_closing_fence(trimmed: &str, fence_char: char, fence_len: usize) -> bool {
    trimmed.len() >= fence_len && trimmed.chars().all(|c| c == fence_char)
}

fn open_fence_at_end(lines: &[&str]) -> Option<(char, usize)> {
    let mut active: Option<(char, usize)> = None;
    for line in lines {
        let trimmed = line.trim();
        if let Some((fc, flen)) = active {
            if is_closing_fence(trimmed, fc, flen) {
                active = None;
            }
        } else if let Some(fence) = parse_fence_delimiter(trimmed) {
            active = Some(fence);
        }
    }
    active
}

fn frontmatter_end_line(lines: &[&str]) -> Option<usize> {
    if lines.first().map(|l| l.trim()) != Some("---") {
        return None;
    }
    for (idx, line) in lines.iter().enumerate().skip(1) {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            return Some(idx);
        }
    }
    None
}

fn gutter_badge_for_status(status: Option<&str>) -> String {
    match status.map(|s| s.trim().to_lowercase()).as_deref() {
        Some("ready") => "ready",
        Some("done") => "done",
        Some("blocked") => "blocked",
        Some("in_progress") => "in_progress",
        Some("queued") => "queued",
        Some("inbox") => "inbox",
        Some("paused") => "paused",
        Some("cancelled") | Some("failed") | Some("archived") => "cancelled",
        _ => "task",
    }
    .to_string()
}

fn path_to_uri(path: &Path) -> Option<Uri> {
    if let Ok(url) = url::Url::from_file_path(path) {
        if let Ok(uri) = Uri::from_str(url.as_str()) {
            return Some(uri);
        }
    }
    Uri::from_str(&format!("file://{}", path.to_string_lossy())).ok()
}

/// A gutter badge item indicating a task reference on a specific line.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GutterBadgeItem {
    pub line: u32,
    #[serde(alias = "task_id")]
    pub task_id: String,
    pub title: String,
    pub status: Option<String>,
    pub weight: Option<f64>,
    pub badge: String,
}

pub fn type_codicon(node_type: &str) -> &'static str {
    match node_type.to_lowercase().as_str() {
        "task" | "subtask" => "$(checklist)",
        "note" => "$(note)",
        "info" | "knowledge" | "doc" | "reference" | "chapter" => "$(book)",
        "memory" => "$(history)",
        "project" | "epic" => "$(project)",
        "pr" => "$(git-pull-request)",
        "spec" | "template" => "$(file-code)",
        "learn" => "$(lightbulb)",
        "goal" | "target" => "$(target)",
        "index" | "topic" => "$(list-tree)",
        _ => "$(symbol-misc)",
    }
}

pub fn status_codicon(status: &str) -> &'static str {
    match status.to_lowercase().as_str() {
        "ready" => "$(play)",
        "in_progress" => "$(sync~spin)",
        "blocked" => "$(circle-slash)",
        "done" => "$(check)",
        "review" => "$(eye)",
        "paused" => "$(debug-pause)",
        "queued" => "$(clock)",
        "inbox" => "$(inbox)",
        "cancelled" | "failed" | "archived" => "$(close)",
        _ => "$(circle-outline)",
    }
}

/// Helper to check whether a node is a task or actionable work item.
pub fn is_task_node(node: &GraphNode) -> bool {
    if let Some(ref t) = node.node_type {
        let t_lower = t.to_lowercase();
        if crate::graph::TASK_TYPES.contains(&t_lower.as_str())
            || t_lower == "subtask"
            || t_lower == "epic"
            || t_lower == "project"
        {
            return true;
        }
    }
    node.id.starts_with("task-")
        || (node.status.is_some() && node.node_type.as_deref() != Some("note"))
}

enum RefMatchKind {
    Wikilink { has_alias: bool },
    MarkdownLink { label: String },
    BareId,
}

struct LineReference {
    line: u32,
    start_utf16: u32,
    end_utf16: u32,
    kind: RefMatchKind,
    node: GraphNode,
}

pub struct LspServer {
    pub pkb_root: PathBuf,
    pub graph: Arc<RwLock<GraphStore>>,
    pub documents: HashMap<Uri, String>,
}

impl LspServer {
    pub fn new(pkb_root: PathBuf) -> Self {
        if !pkb_root.exists() {
            warn!(
                pkb_root = %pkb_root.display(),
                "PKB root directory does not exist when initializing LspServer"
            );
        }
        let start = Instant::now();
        let store = GraphStore::build_from_directory(&pkb_root);
        let elapsed = start.elapsed();
        let node_count = store.node_count();
        info!(
            node_count = node_count,
            pkb_root = %pkb_root.display(),
            elapsed_ms = elapsed.as_millis() as u64,
            "LspServer initialized graph from directory"
        );
        if node_count == 0 {
            warn!(
                pkb_root = %pkb_root.display(),
                "0 nodes were loaded from pkb_root"
            );
        }
        Self {
            pkb_root,
            graph: Arc::new(RwLock::new(store)),
            documents: HashMap::new(),
        }
    }

    /// Refresh graph from disk if files have changed.
    pub fn ensure_fresh(&self) {
        let current_gen = crate::pkb::scan_generation(&self.pkb_root);
        let cached_gen = self.graph.read().generation();
        if current_gen != cached_gen {
            let start = Instant::now();
            let new_store = GraphStore::build_from_directory(&self.pkb_root);
            let elapsed = start.elapsed();
            let node_count = new_store.node_count();
            info!(
                node_count = node_count,
                pkb_root = %self.pkb_root.display(),
                elapsed_ms = elapsed.as_millis() as u64,
                "Reloaded PKB graph after file changes"
            );
            let mut store = self.graph.write();
            *store = new_store;
        }
    }

    pub fn handle_did_open(&mut self, params: DidOpenTextDocumentParams) {
        debug!(uri = %params.text_document.uri.as_str(), "textDocument/didOpen");
        self.documents
            .insert(params.text_document.uri, params.text_document.text);
    }

    pub fn handle_did_change(&mut self, params: DidChangeTextDocumentParams) {
        debug!(uri = %params.text_document.uri.as_str(), "textDocument/didChange");
        if let Some(change) = params.content_changes.into_iter().last() {
            self.documents.insert(params.text_document.uri, change.text);
        }
    }

    pub fn handle_did_close(&mut self, params: DidCloseTextDocumentParams) {
        debug!(uri = %params.text_document.uri.as_str(), "textDocument/didClose");
        self.documents.remove(&params.text_document.uri);
    }

    /// Get document content either from memory or read from disk.
    pub fn get_document_content(&self, uri: &Uri) -> Option<String> {
        if let Some(text) = self.documents.get(uri) {
            return Some(text.clone());
        }

        // Try reading from file path if it's a file URI
        let uri_str = uri.as_str();
        if let Ok(url) = url::Url::parse(uri_str) {
            if let Ok(path) = url.to_file_path() {
                if let Ok(content) = fs::read_to_string(path) {
                    return Some(content);
                }
            }
        }
        if let Some(path_str) = uri_str.strip_prefix("file://") {
            if let Ok(content) = fs::read_to_string(path_str) {
                return Some(content);
            }
        }
        warn!(
            uri = %uri_str,
            "Document content could not be found in memory or read from disk"
        );
        None
    }

    /// Extract a bare PKB ID-character token containing `cursor_byte`, trimming trailing dots.
    fn extract_bare_token_at_byte(
        line: &str,
        cursor_byte: usize,
    ) -> Option<(String, usize, usize)> {
        let rest = line.get(cursor_byte..)?;
        let ch = rest.chars().next()?;
        if !is_pkb_id_char(ch) {
            return None;
        }

        let mut byte_start = cursor_byte;
        for (idx, c) in line[..cursor_byte].char_indices().rev() {
            if is_pkb_id_char(c) {
                byte_start = idx;
            } else {
                break;
            }
        }

        let mut byte_end = cursor_byte;
        for (idx, c) in rest.char_indices() {
            if is_pkb_id_char(c) {
                byte_end = cursor_byte + idx + c.len_utf8();
            } else {
                break;
            }
        }

        while byte_end > byte_start && line.as_bytes()[byte_end - 1] == b'.' {
            byte_end -= 1;
        }

        if byte_end <= byte_start || cursor_byte >= byte_end {
            return None;
        }

        Some((line[byte_start..byte_end].to_string(), byte_start, byte_end))
    }

    /// Find an exact canonical `node.id` token at the given cursor position.
    fn find_exact_id_at_position(
        &self,
        text: &str,
        line_idx: u32,
        char_idx: u32,
    ) -> Option<ReferenceSpan> {
        let line = text.lines().nth(line_idx as usize)?;
        let cursor_byte = utf16_offset_to_byte(line, char_idx);
        let (word, byte_start, byte_end) = Self::extract_bare_token_at_byte(line, cursor_byte)?;
        self.graph.read().get_node(&word)?;

        Some(ReferenceSpan {
            target: word,
            alias: None,
            range: Range {
                start: Position {
                    line: line_idx,
                    character: byte_offset_to_utf16(line, byte_start),
                },
                end: Position {
                    line: line_idx,
                    character: byte_offset_to_utf16(line, byte_end),
                },
            },
        })
    }

    /// Find a reference at the given line and UTF-16 character position.
    pub fn find_reference_at_position(
        text: &str,
        line_idx: u32,
        char_idx: u32,
    ) -> Option<ReferenceSpan> {
        let line = text.lines().nth(line_idx as usize)?;
        let cursor_byte = utf16_offset_to_byte(line, char_idx);

        // 1. Search for wikilinks: [[target]] or [[target|alias]]
        for cap in WIKILINK_RE.captures_iter(line) {
            let full_match = cap.get(0)?;
            let byte_start = full_match.start();
            let byte_end = full_match.end();

            if cursor_byte >= byte_start && cursor_byte <= byte_end {
                let target = cap.get(1)?.as_str().trim().to_string();
                let alias = cap.get(2).map(|m| m.as_str().trim().to_string());
                return Some(ReferenceSpan {
                    target,
                    alias,
                    range: Range {
                        start: Position {
                            line: line_idx,
                            character: byte_offset_to_utf16(line, byte_start),
                        },
                        end: Position {
                            line: line_idx,
                            character: byte_offset_to_utf16(line, byte_end),
                        },
                    },
                });
            }
        }

        // 2. Search for standard markdown links: [label](target)
        for cap in MD_LINK_RE.captures_iter(line) {
            let full_match = cap.get(0)?;
            let byte_start = full_match.start();
            let byte_end = full_match.end();

            if cursor_byte >= byte_start && cursor_byte <= byte_end {
                let target_raw = cap.get(2)?.as_str().trim();
                if !target_raw.starts_with("http://") && !target_raw.starts_with("https://") {
                    let label = cap.get(1)?.as_str().trim().to_string();
                    return Some(ReferenceSpan {
                        target: target_raw.to_string(),
                        alias: Some(label),
                        range: Range {
                            start: Position {
                                line: line_idx,
                                character: byte_offset_to_utf16(line, byte_start),
                            },
                            end: Position {
                                line: line_idx,
                                character: byte_offset_to_utf16(line, byte_end),
                            },
                        },
                    });
                }
            }
        }

        // 3. Search for ID-shaped bare token at cursor (len >= 3 with `_` or `-`)
        if let Some((word, byte_start, byte_end)) =
            Self::extract_bare_token_at_byte(line, cursor_byte)
        {
            if is_id_shaped_token(&word) {
                return Some(ReferenceSpan {
                    target: word,
                    alias: None,
                    range: Range {
                        start: Position {
                            line: line_idx,
                            character: byte_offset_to_utf16(line, byte_start),
                        },
                        end: Position {
                            line: line_idx,
                            character: byte_offset_to_utf16(line, byte_end),
                        },
                    },
                });
            }
        }

        None
    }

    /// Resolve a reference string to a canonical GraphNode and absolute file path.
    pub fn resolve_node(&self, target: &str) -> Option<(GraphNode, PathBuf)> {
        let graph = self.graph.read();
        let node = graph.resolve(target)?.clone();
        let abs_path = if node.path.is_absolute() {
            node.path.clone()
        } else {
            self.pkb_root.join(&node.path)
        };
        Some((node, abs_path))
    }

    /// Resolve a bare ID candidate only when it matches an actual canonical node ID.
    fn resolve_bare_id(&self, candidate: &str) -> Option<GraphNode> {
        if candidate.len() < 3 {
            return None;
        }
        let graph = self.graph.read();
        if let Some(node) = graph.get_node(candidate) {
            return Some(node.clone());
        }
        if let Some(node) = graph.resolve(candidate) {
            if node.id.eq_ignore_ascii_case(candidate) {
                return Some(node.clone());
            }
        }
        None
    }

    /// Resolve all `[[id]]` and `[[id|alias]]` in a text snippet to human title links.
    pub fn resolve_wikilinks_to_human_titles(&self, text: &str) -> String {
        WIKILINK_RE
            .replace_all(text, |caps: &regex::Captures| {
                let target = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
                let explicit_alias = caps.get(2).map(|m| m.as_str().trim());
                if let Some((target_node, target_path)) = self.resolve_node(target) {
                    let label = explicit_alias.unwrap_or(&target_node.label);
                    let escaped_label = escape_markdown_link_text(label);
                    let uri = path_to_uri(&target_path)
                        .map(|u| u.to_string())
                        .unwrap_or_else(|| format!("file://{}", target_path.to_string_lossy()));
                    format!("[{}]({})", escaped_label, uri)
                } else if let Some(alias) = explicit_alias {
                    alias.to_string()
                } else {
                    target.to_string()
                }
            })
            .to_string()
    }

    pub fn format_body_micro_headers(body: &str) -> String {
        let lines: Vec<&str> = body.lines().collect();
        let mut out_lines: Vec<String> = Vec::new();
        let mut in_fence: Option<(char, usize)> = None;
        let mut prev_was_list_item = false;
        let mut i = 0;

        while i < lines.len() {
            let line = lines[i];
            let trimmed = line.trim();

            if let Some((fc, flen)) = in_fence {
                out_lines.push(line.to_string());
                if is_closing_fence(trimmed, fc, flen) {
                    in_fence = None;
                }
                prev_was_list_item = false;
                i += 1;
                continue;
            }

            if let Some(fence) = parse_fence_delimiter(trimmed) {
                if prev_was_list_item && !out_lines.last().is_some_and(|l| l.is_empty()) {
                    out_lines.push(String::new());
                }
                in_fence = Some(fence);
                out_lines.push(line.to_string());
                prev_was_list_item = false;
                i += 1;
                continue;
            }

            if trimmed.starts_with('#') {
                let hashes = trimmed.chars().take_while(|&c| c == '#').count();
                if hashes > 0 && hashes <= 6 && trimmed[hashes..].starts_with(' ') {
                    let heading_text = trimmed[hashes..].trim();
                    let micro_header = format!("**{}:**", heading_text);

                    if prev_was_list_item && !out_lines.last().is_some_and(|l| l.is_empty()) {
                        out_lines.push(String::new());
                    }
                    prev_was_list_item = false;

                    // Find next non-empty line
                    let mut next_idx = i + 1;
                    while next_idx < lines.len() && lines[next_idx].trim().is_empty() {
                        next_idx += 1;
                    }

                    if next_idx < lines.len() {
                        let next_trimmed = lines[next_idx].trim();
                        let is_block_item = is_list_item_line(next_trimmed)
                            || next_trimmed.starts_with('-')
                            || next_trimmed.starts_with('*')
                            || next_trimmed.starts_with('+')
                            || next_trimmed.starts_with('>')
                            || next_trimmed.starts_with("```")
                            || next_trimmed.starts_with("~~~")
                            || next_trimmed.starts_with('|');

                        if is_block_item {
                            out_lines.push(micro_header);
                            i = next_idx;
                            continue;
                        } else if !next_trimmed.starts_with('#') {
                            out_lines.push(format!("{} {}", micro_header, next_trimmed));
                            i = next_idx + 1;
                            continue;
                        }
                    }

                    out_lines.push(micro_header);
                    i = next_idx;
                    continue;
                }
            }

            if trimmed.is_empty() {
                if let Some(last) = out_lines.last() {
                    if !last.is_empty() {
                        out_lines.push(String::new());
                    }
                }
                prev_was_list_item = false;
            } else if is_list_item_line(trimmed) {
                out_lines.push(format_checklist_line(line));
                prev_was_list_item = true;
            } else {
                if prev_was_list_item && !out_lines.last().is_some_and(|l| l.is_empty()) {
                    out_lines.push(String::new());
                }
                out_lines.push(line.to_string());
                prev_was_list_item = false;
            }

            i += 1;
        }

        out_lines.join("\n")
    }

    /// Format a Markdown preview for a node.
    pub fn format_hover_preview(&self, node: &GraphNode, abs_path: &Path) -> String {
        let mut lines = Vec::new();

        // Title and ID header
        let escaped_title = escape_markdown_link_text(&node.label);
        lines.push(format!("### {}  `{}`\n", escaped_title, node.id));

        // Top quick-action bar: status-appropriate task actions + separate navigation row
        let encoded_arg = encode_command_arg(&node.id);
        let nav_actions = [
            format!(
                "[$(go-to-file) Open](command:mem.openReference?{})",
                encoded_arg
            ),
            format!(
                "[$(type-hierarchy-sub) Subtree](command:mem.showSubtree?{})",
                encoded_arg
            ),
        ];

        if is_task_node(node) {
            let btn_done = format!("[$(check) Done](command:mem.completeTask?{})", encoded_arg);
            let btn_ready = format!("[$(play) Ready](command:mem.readyTask?{})", encoded_arg);
            let btn_queue = format!("[$(inbox) Queue](command:mem.queueTask?{})", encoded_arg);
            let btn_pause = format!(
                "[$(debug-pause) Pause](command:mem.pauseTask?{})",
                encoded_arg
            );
            let btn_cancel = format!("[$(close) Cancel](command:mem.cancelTask?{})", encoded_arg);
            let btn_start = format!(
                "[$(debug-start) Start](command:mem.startTask?{})",
                encoded_arg
            );

            let status_lower = node.status.as_deref().map(|s| s.trim().to_lowercase());
            let task_actions: Vec<String> = match status_lower.as_deref() {
                Some("done") | Some("cancelled") => vec![btn_ready, btn_queue],
                Some("in_progress") => vec![btn_done, btn_pause, btn_ready, btn_cancel],
                Some("paused") => vec![btn_start, btn_ready, btn_done, btn_cancel],
                Some("queued") => vec![btn_done, btn_start, btn_ready, btn_cancel],
                Some("ready") => vec![btn_done, btn_start, btn_queue, btn_pause, btn_cancel],
                _ => vec![btn_done, btn_ready, btn_queue, btn_start, btn_cancel],
            };

            lines.push(format!("{}  ", task_actions.join("  ·  ")));
            lines.push(nav_actions.join("  ·  "));
        } else {
            lines.push(nav_actions.join("  ·  "));
        }

        lines.push(String::new());
        lines.push("---".to_string());
        lines.push(String::new());

        // Metadata bar: type, humanized status, weight/intent, tags
        let mut top_bar_items = Vec::new();
        if let Some(ref t) = node.node_type {
            top_bar_items.push(format!("{} {}", type_codicon(t), t));
        }
        if let Some(ref s) = node.status {
            top_bar_items.push(format!("{} {}", status_codicon(s), humanize_status(s)));
        }

        let has_computed_weight = node
            .flow
            .as_ref()
            .is_some_and(|f| f.gain.unwrap_or(0.0) + f.loss_averted.unwrap_or(0.0) > 0.0)
            || node.worth.is_some_and(|w| w.abs() > 0.0)
            || node.standing_weight.is_some_and(|sw| sw > 0.0);

        if has_computed_weight {
            if let Some(w) = Self::node_weight_display(node) {
                if let Some(i) = node.intent {
                    top_bar_items.push(format!("$(flame) weight {} (intent {})", w, i));
                } else {
                    top_bar_items.push(format!("$(flame) weight {}", w));
                }
            }
        } else if let Some(i) = node.intent {
            top_bar_items.push(format!("$(flame) intent {}", i));
        } else if let Some(w) = Self::node_weight_display(node) {
            top_bar_items.push(format!("$(flame) weight {}", w));
        }

        let tags_str = if !node.tags.is_empty() {
            let mut sorted_tags: Vec<&str> = node
                .tags
                .iter()
                .map(|t| t.trim_start_matches('#'))
                .collect();
            sorted_tags.sort_unstable();
            Some(
                sorted_tags
                    .into_iter()
                    .map(|t| format!("#{}", t))
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        } else {
            None
        };

        if let Some(ref tags) = tags_str {
            if node.tags.len() <= 3 {
                top_bar_items.push(format!("$(tag) {}", tags));
            }
        }

        if !top_bar_items.is_empty() && node.tags.len() > 3 {
            lines.push(format!("{}  ", top_bar_items.join("  ·  ")));
            if let Some(ref tags) = tags_str {
                lines.push(format!("$(tag) {}", tags));
            }
            lines.push(String::new());
        } else if !top_bar_items.is_empty() {
            lines.push(top_bar_items.join("  ·  "));
            lines.push(String::new());
        } else if let Some(ref tags) = tags_str {
            lines.push(format!("$(tag) {}", tags));
            lines.push(String::new());
        }

        if let Some(ref parent_id) = node.parent {
            if let Some((parent_node, _parent_path)) = self.resolve_node(parent_id) {
                let encoded_parent = encode_command_arg(&parent_node.id);
                let escaped_parent = escape_markdown_link_text(&parent_node.label);
                lines.push(format!(
                    "**Parent:** [{}](command:mem.openReference?{})",
                    escaped_parent, encoded_parent
                ));
            } else {
                lines.push(format!("**Parent:** `{}`", parent_id));
            }
            lines.push(String::new());
        }

        // Body excerpt
        if let Some(doc) = crate::pkb::parse_file(abs_path) {
            let body_trimmed = doc.body.trim();
            if !body_trimmed.is_empty() {
                lines.push("---\n".to_string());
                let resolved_body = self.resolve_wikilinks_to_human_titles(body_trimmed);
                let compact_body = Self::format_body_micro_headers(&resolved_body);
                let all_lines: Vec<&str> = compact_body.lines().collect();
                let truncated = all_lines.len() > 12;
                let preview_lines: Vec<&str> = all_lines.into_iter().take(12).collect();
                lines.push(preview_lines.join("\n"));
                if let Some((fc, flen)) = open_fence_at_end(&preview_lines) {
                    lines.push(fc.to_string().repeat(flen));
                }
                if truncated {
                    lines.push("\n_…_".to_string());
                }
                lines.push(String::new());
            }
        }

        lines.join("\n")
    }

    /// Handle textDocument/hover request.
    pub fn handle_hover(&self, params: &HoverParams) -> Option<Hover> {
        self.ensure_fresh();
        let uri = &params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;
        let content = self.get_document_content(uri)?;

        let span = Self::find_reference_at_position(&content, pos.line, pos.character)
            .or_else(|| self.find_exact_id_at_position(&content, pos.line, pos.character));
        let Some(span) = span else {
            debug!(
                uri = %uri.as_str(),
                line = pos.line,
                character = pos.character,
                "hover: no reference span at position"
            );
            return None;
        };

        match self.resolve_node(&span.target) {
            Some((node, abs_path)) => {
                debug!(
                    uri = %uri.as_str(),
                    line = pos.line,
                    character = pos.character,
                    target = %span.target,
                    node_id = %node.id,
                    path = %abs_path.display(),
                    "hover: resolved node"
                );
                let preview = self.format_hover_preview(&node, &abs_path);
                Some(Hover {
                    contents: HoverContents::Markup(MarkupContent {
                        kind: MarkupKind::Markdown,
                        value: preview,
                    }),
                    range: Some(span.range),
                })
            }
            None => {
                let node_count = self.graph.read().node_count();
                debug!(
                    uri = %uri.as_str(),
                    line = pos.line,
                    character = pos.character,
                    target = %span.target,
                    node_count = node_count,
                    "hover: failed to resolve reference"
                );
                None
            }
        }
    }

    /// Handle textDocument/definition request.
    pub fn handle_definition(
        &self,
        params: &GotoDefinitionParams,
    ) -> Option<GotoDefinitionResponse> {
        self.ensure_fresh();
        let uri = &params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;
        let content = self.get_document_content(uri)?;

        let span = Self::find_reference_at_position(&content, pos.line, pos.character)
            .or_else(|| self.find_exact_id_at_position(&content, pos.line, pos.character));
        let Some(span) = span else {
            debug!(
                uri = %uri.as_str(),
                line = pos.line,
                character = pos.character,
                "definition: no reference span at position"
            );
            return None;
        };

        match self.resolve_node(&span.target) {
            Some((node, abs_path)) => {
                debug!(
                    uri = %uri.as_str(),
                    line = pos.line,
                    character = pos.character,
                    target = %span.target,
                    node_id = %node.id,
                    path = %abs_path.display(),
                    "definition: resolved node"
                );
                let target_uri = path_to_uri(&abs_path)?;
                Some(GotoDefinitionResponse::Scalar(Location {
                    uri: target_uri,
                    range: Range::default(),
                }))
            }
            None => {
                let node_count = self.graph.read().node_count();
                debug!(
                    uri = %uri.as_str(),
                    line = pos.line,
                    character = pos.character,
                    target = %span.target,
                    node_count = node_count,
                    "definition: failed to resolve reference"
                );
                None
            }
        }
    }

    /// Handle textDocument/documentLink request.
    pub fn handle_document_link(&self, params: &DocumentLinkParams) -> Vec<DocumentLink> {
        self.ensure_fresh();
        let uri = &params.text_document.uri;
        let content = match self.get_document_content(uri) {
            Some(c) => c,
            None => return Vec::new(),
        };

        let mut links = Vec::new();

        for (line_idx, line) in content.lines().enumerate() {
            let mut occupied_ranges: Vec<(usize, usize)> = Vec::new();

            // 1. Find wikilinks
            for cap in WIKILINK_RE.captures_iter(line) {
                if let (Some(full), Some(target_match)) = (cap.get(0), cap.get(1)) {
                    let byte_start = full.start();
                    let byte_end = full.end();
                    let target = target_match.as_str().trim();
                    if let Some((node, abs_path)) = self.resolve_node(target) {
                        if let Some(target_uri) = path_to_uri(&abs_path) {
                            occupied_ranges.push((byte_start, byte_end));
                            links.push(DocumentLink {
                                range: Range {
                                    start: Position {
                                        line: line_idx as u32,
                                        character: byte_offset_to_utf16(line, byte_start),
                                    },
                                    end: Position {
                                        line: line_idx as u32,
                                        character: byte_offset_to_utf16(line, byte_end),
                                    },
                                },
                                target: Some(target_uri),
                                tooltip: Some(format!("Open {}: {}", node.id, node.label)),
                                data: None,
                            });
                        }
                    }
                }
            }

            // 2. Find standard markdown links [label](target) that resolve to PKB nodes
            for cap in MD_LINK_RE.captures_iter(line) {
                if let (Some(full), Some(target_match)) = (cap.get(0), cap.get(2)) {
                    let byte_start = full.start();
                    let byte_end = full.end();
                    if occupied_ranges
                        .iter()
                        .any(|&(s, e)| byte_start < e && byte_end > s)
                    {
                        continue;
                    }
                    let target = target_match.as_str().trim();
                    if !target.starts_with("http://") && !target.starts_with("https://") {
                        if let Some((node, abs_path)) = self.resolve_node(target) {
                            if let Some(target_uri) = path_to_uri(&abs_path) {
                                occupied_ranges.push((byte_start, byte_end));
                                links.push(DocumentLink {
                                    range: Range {
                                        start: Position {
                                            line: line_idx as u32,
                                            character: byte_offset_to_utf16(line, byte_start),
                                        },
                                        end: Position {
                                            line: line_idx as u32,
                                            character: byte_offset_to_utf16(line, byte_end),
                                        },
                                    },
                                    target: Some(target_uri),
                                    tooltip: Some(format!("Open {}: {}", node.id, node.label)),
                                    data: None,
                                });
                            }
                        }
                    }
                }
            }
        }

        debug!(
            uri = %uri.as_str(),
            resolved_links = links.len(),
            "documentLink: resolved links"
        );
        links
    }

    pub fn node_weight_display(node: &GraphNode) -> Option<String> {
        if let Some(ref flow) = node.flow {
            let val = flow.gain.unwrap_or(0.0) + flow.loss_averted.unwrap_or(0.0);
            if val > 0.0 {
                let formatted = format!("{:.1}", val);
                return Some(formatted.trim_end_matches(".0").to_string());
            }
        }
        if let Some(worth) = node.worth {
            if worth.abs() > 0.0 {
                let formatted = format!("{:.1}", worth);
                return Some(formatted.trim_end_matches(".0").to_string());
            }
        }
        if let Some(sw) = node.standing_weight {
            if sw > 0.0 {
                let formatted = format!("{:.1}", sw);
                return Some(formatted.trim_end_matches(".0").to_string());
            }
        }
        if let Some(intent) = node.intent {
            return Some(intent.to_string());
        }
        None
    }

    pub fn node_weight_f64(node: &GraphNode) -> Option<f64> {
        if let Some(ref flow) = node.flow {
            let val = flow.gain.unwrap_or(0.0) + flow.loss_averted.unwrap_or(0.0);
            if val > 0.0 {
                return Some(val);
            }
        }
        if let Some(worth) = node.worth {
            if worth.abs() > 0.0 {
                return Some(worth);
            }
        }
        if let Some(sw) = node.standing_weight {
            if sw > 0.0 {
                return Some(sw);
            }
        }
        if let Some(intent) = node.intent {
            return Some(intent as f64);
        }
        None
    }

    /// Scan document body (skipping YAML frontmatter and fenced code blocks) for resolved
    /// `[[wikilinks]]`, `[label](target)` links, and bare PKB IDs with UTF-16 ranges.
    fn scan_document_references(&self, content: &str) -> Vec<LineReference> {
        let lines: Vec<&str> = content.lines().collect();
        let fm_end = frontmatter_end_line(&lines);
        let mut refs = Vec::new();
        let mut in_fence: Option<(char, usize)> = None;

        for (line_idx, &line) in lines.iter().enumerate() {
            if let Some(end) = fm_end {
                if line_idx <= end {
                    continue;
                }
            }

            let trimmed = line.trim();
            if let Some((fc, flen)) = in_fence {
                if is_closing_fence(trimmed, fc, flen) {
                    in_fence = None;
                }
                continue;
            }
            if let Some(fence) = parse_fence_delimiter(trimmed) {
                in_fence = Some(fence);
                continue;
            }

            let line_u32 = line_idx as u32;
            let mut occupied: Vec<(usize, usize)> = Vec::new();
            let mut line_refs: Vec<LineReference> = Vec::new();

            // 1. Wikilinks: [[target]] or [[target|alias]]
            for cap in WIKILINK_RE.captures_iter(line) {
                let Some(full) = cap.get(0) else { continue };
                let Some(target_match) = cap.get(1) else {
                    continue;
                };
                let byte_start = full.start();
                let byte_end = full.end();
                occupied.push((byte_start, byte_end));

                let target = target_match.as_str().trim();
                if let Some((node, _abs_path)) = self.resolve_node(target) {
                    line_refs.push(LineReference {
                        line: line_u32,
                        start_utf16: byte_offset_to_utf16(line, byte_start),
                        end_utf16: byte_offset_to_utf16(line, byte_end),
                        kind: RefMatchKind::Wikilink {
                            has_alias: cap.get(2).is_some(),
                        },
                        node,
                    });
                }
            }

            // 2. Standard markdown links: [label](target)
            for cap in MD_LINK_RE.captures_iter(line) {
                let Some(full) = cap.get(0) else { continue };
                let Some(label_match) = cap.get(1) else {
                    continue;
                };
                let Some(target_match) = cap.get(2) else {
                    continue;
                };
                let byte_start = full.start();
                let byte_end = full.end();
                if occupied
                    .iter()
                    .any(|&(s, e)| byte_start < e && byte_end > s)
                {
                    continue;
                }
                occupied.push((byte_start, byte_end));

                let target = target_match.as_str().trim();
                if !target.starts_with("http://") && !target.starts_with("https://") {
                    if let Some((node, _abs_path)) = self.resolve_node(target) {
                        line_refs.push(LineReference {
                            line: line_u32,
                            start_utf16: byte_offset_to_utf16(line, byte_start),
                            end_utf16: byte_offset_to_utf16(line, byte_end),
                            kind: RefMatchKind::MarkdownLink {
                                label: label_match.as_str().trim().to_string(),
                            },
                            node,
                        });
                    }
                }
            }

            // Block bare-ID matches inside raw URLs
            for m in URL_RE.find_iter(line) {
                occupied.push((m.start(), m.end()));
            }

            // 3. Bare PKB IDs (e.g. task_1234abcd, mem_..., task-...)
            for m in BARE_ID_RE.find_iter(line) {
                let byte_start = m.start();
                let byte_end = m.end();
                if occupied
                    .iter()
                    .any(|&(s, e)| byte_start < e && byte_end > s)
                {
                    continue;
                }
                if let Some(node) = self.resolve_bare_id(m.as_str()) {
                    occupied.push((byte_start, byte_end));
                    line_refs.push(LineReference {
                        line: line_u32,
                        start_utf16: byte_offset_to_utf16(line, byte_start),
                        end_utf16: byte_offset_to_utf16(line, byte_end),
                        kind: RefMatchKind::BareId,
                        node,
                    });
                }
            }

            line_refs.sort_by_key(|r| r.start_utf16);
            refs.extend(line_refs);
        }

        refs
    }

    /// Handle textDocument/inlayHint request.
    pub fn handle_inlay_hint(&self, params: &InlayHintParams) -> Vec<InlayHint> {
        self.ensure_fresh();
        let uri = &params.text_document.uri;
        let content = match self.get_document_content(uri) {
            Some(c) => c,
            None => return Vec::new(),
        };

        let mut hints = Vec::new();
        for item in self.scan_document_references(&content) {
            let weight_opt = Self::node_weight_display(&item.node);
            let status_opt = item.node.status.as_deref().map(humanize_status);
            let show_title = match &item.kind {
                RefMatchKind::Wikilink { has_alias } => !has_alias,
                RefMatchKind::MarkdownLink { label } => label.eq_ignore_ascii_case(&item.node.id),
                RefMatchKind::BareId => true,
            };

            let hint_label = if show_title {
                let title = truncate_display(&item.node.label, 36);
                match (status_opt.as_deref(), weight_opt.as_deref()) {
                    (Some(st), Some(w)) => format!(": {} [{} · w:{}]", title, st, w),
                    (Some(st), None) => format!(": {} [{}]", title, st),
                    (None, Some(w)) => format!(": {} [w:{}]", title, w),
                    (None, None) => format!(": {}", title),
                }
            } else {
                match (status_opt.as_deref(), weight_opt.as_deref()) {
                    (Some(st), Some(w)) => format!(": [{} · w:{}]", st, w),
                    (Some(st), None) => format!(": [{}]", st),
                    (None, Some(w)) => format!(": [w:{}]", w),
                    (None, None) => String::new(),
                }
            };

            if hint_label.is_empty() {
                continue;
            }

            hints.push(InlayHint {
                position: Position {
                    line: item.line,
                    character: item.end_utf16,
                },
                label: InlayHintLabel::String(hint_label),
                kind: Some(InlayHintKind::TYPE),
                text_edits: None,
                tooltip: Some(InlayHintTooltip::String(format!(
                    "{}: {}",
                    item.node.id, item.node.label
                ))),
                padding_left: Some(true),
                padding_right: None,
                data: None,
            });
        }

        hints
    }

    /// Legend for semantic tokens.
    pub fn semantic_tokens_legend() -> SemanticTokensLegend {
        SemanticTokensLegend {
            token_types: vec![
                SemanticTokenType::new("pkbTaskReady"),      // 0
                SemanticTokenType::new("pkbTaskDone"),       // 1
                SemanticTokenType::new("pkbTaskBlocked"),    // 2
                SemanticTokenType::new("pkbTaskOther"),      // 3
                SemanticTokenType::new("pkbNodeInfo"),       // 4
                SemanticTokenType::new("pkbNodeIndex"),      // 5
                SemanticTokenType::new("pkbNodeChapter"),    // 6
                SemanticTokenType::new("pkbNodeDefault"),    // 7
                SemanticTokenType::new("pkbTaskInProgress"), // 8
            ],
            token_modifiers: vec![
                SemanticTokenModifier::new("ready"),
                SemanticTokenModifier::new("done"),
                SemanticTokenModifier::new("blocked"),
                SemanticTokenModifier::new("inProgress"),
                SemanticTokenModifier::new("task"),
                SemanticTokenModifier::new("info"),
                SemanticTokenModifier::new("index"),
                SemanticTokenModifier::new("chapter"),
            ],
        }
    }

    /// Handle textDocument/semanticTokens/full request.
    pub fn handle_semantic_tokens_full(
        &self,
        params: &SemanticTokensParams,
    ) -> Option<SemanticTokensResult> {
        self.ensure_fresh();
        let uri = &params.text_document.uri;
        let content = self.get_document_content(uri)?;

        let mut raw_tokens: Vec<(u32, u32, u32, u32, u32)> = Vec::new();
        for item in self.scan_document_references(&content) {
            let length = item.end_utf16.saturating_sub(item.start_utf16);
            if length == 0 {
                continue;
            }

            let ntype = item
                .node
                .node_type
                .as_deref()
                .unwrap_or("task")
                .to_lowercase();
            let status = item.node.status.as_deref().map(|s| s.to_lowercase());

            let (token_type, token_modifiers_bitset) = match ntype.as_str() {
                "task" | "subtask" | "epic" | "project" | "learn" | "goal" | "pr" => {
                    match status.as_deref() {
                        Some("ready") => (0, 1 | 16),
                        Some("done") => (1, 2 | 16),
                        Some("blocked") => (2, 4 | 16),
                        Some("in_progress") => (8, 8 | 16),
                        _ => (3, 16),
                    }
                }
                "info" | "knowledge" | "reference" | "note" | "memory" | "doc" => (4, 32),
                "index" | "topic" => (5, 64),
                "chapter" | "spec" | "template" => (6, 128),
                _ => (7, 0),
            };

            raw_tokens.push((
                item.line,
                item.start_utf16,
                length,
                token_type,
                token_modifiers_bitset,
            ));
        }

        raw_tokens.sort_by_key(|t| (t.0, t.1));

        let mut prev_line = 0;
        let mut prev_start = 0;
        let mut data = Vec::new();

        for (line, start, length, token_type, token_modifiers_bitset) in raw_tokens {
            let delta_line = line - prev_line;
            let delta_start = if delta_line == 0 {
                start - prev_start
            } else {
                start
            };
            prev_line = line;
            prev_start = start;

            data.push(SemanticToken {
                delta_line,
                delta_start,
                length,
                token_type,
                token_modifiers_bitset,
            });
        }

        Some(SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data,
        }))
    }

    /// Handle textDocument/codeLens request.
    pub fn handle_code_lens(&self, params: &CodeLensParams) -> Vec<CodeLens> {
        self.ensure_fresh();
        let uri = &params.text_document.uri;
        let content = match self.get_document_content(uri) {
            Some(c) => c,
            None => return Vec::new(),
        };

        let uri_str = uri.as_str();
        let target_node = {
            let graph = self.graph.read();
            let mut found: Option<GraphNode> = None;
            if let Ok(url) = url::Url::parse(uri_str) {
                if let Ok(path) = url.to_file_path() {
                    found = graph.resolve(&path.to_string_lossy()).cloned();
                }
            }
            if found.is_none() {
                // Try finding by parsing frontmatter id: only between opening and closing `---` delimiters
                let mut in_frontmatter = false;
                for (i, line) in content.lines().enumerate() {
                    let trimmed = line.trim();
                    if i == 0 && trimmed == "---" {
                        in_frontmatter = true;
                        continue;
                    }
                    if in_frontmatter {
                        if trimmed == "---" {
                            break;
                        }
                        if let Some(rest) = trimmed.strip_prefix("id:") {
                            let id_val = rest.trim().trim_matches('"').trim_matches('\'');
                            if !id_val.is_empty() {
                                found = graph.resolve(id_val).cloned();
                                break;
                            }
                        }
                    } else if !trimmed.is_empty() {
                        // Not frontmatter
                        break;
                    }
                }
            }
            if found.is_none() {
                if let Some(path_str) = uri_str.strip_prefix("file://") {
                    found = graph.resolve(path_str).cloned();
                }
            }
            found
        };

        let Some(node) = target_node else {
            return Vec::new();
        };

        let graph = self.graph.read();
        let mut lenses = Vec::new();

        // 1. Parent lens
        let (parent_title, parent_cmd) = if let Some(ref pid) = node.parent {
            if let Some(pnode) = graph.resolve(pid) {
                (
                    format!("Parent: {}", pnode.label),
                    Some(Command {
                        title: format!("Open {}", pnode.label),
                        command: "mem.openReference".to_string(),
                        arguments: Some(vec![serde_json::Value::String(pnode.id.clone())]),
                    }),
                )
            } else {
                (format!("Parent: {}", pid), None)
            }
        } else {
            ("Parent: none".to_string(), None)
        };

        lenses.push(CodeLens {
            range: Range::default(),
            command: Some(Command {
                title: parent_title,
                command: parent_cmd
                    .as_ref()
                    .map(|c| c.command.clone())
                    .unwrap_or_default(),
                arguments: parent_cmd.and_then(|c| c.arguments),
            }),
            data: None,
        });

        // 2. Backlinks lens
        let backlink_text = if node.backlink_count == 1 {
            "1 backlink".to_string()
        } else {
            format!("{} backlinks", node.backlink_count)
        };
        lenses.push(CodeLens {
            range: Range::default(),
            command: Some(Command {
                title: backlink_text,
                command: String::new(),
                arguments: None,
            }),
            data: None,
        });

        // 3. Subtasks counts by status (wired to mem.showSubtree)
        let mut subtask_ids = node.children.clone();
        for st in &node.subtasks {
            if !subtask_ids.contains(st) {
                subtask_ids.push(st.clone());
            }
        }

        let mut status_counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for sid in &subtask_ids {
            if let Some(snode) = graph.resolve(sid) {
                let st = snode.status.as_deref().unwrap_or("unknown");
                *status_counts.entry(st.to_string()).or_insert(0) += 1;
            }
        }

        let subtasks_text = if status_counts.is_empty() {
            "Subtasks: 0".to_string()
        } else {
            let order = ["ready", "in_progress", "blocked", "done"];
            let mut parts = Vec::new();
            for &key in &order {
                if let Some(&cnt) = status_counts.get(key) {
                    parts.push(format!("{} {}", cnt, humanize_status(key)));
                }
            }
            for (k, cnt) in &status_counts {
                if !order.contains(&k.as_str()) {
                    parts.push(format!("{} {}", cnt, humanize_status(k)));
                }
            }
            format!("Subtasks: {}", parts.join(" · "))
        };

        lenses.push(CodeLens {
            range: Range::default(),
            command: Some(Command {
                title: subtasks_text,
                command: "mem.showSubtree".to_string(),
                arguments: Some(vec![serde_json::Value::String(node.id.clone())]),
            }),
            data: None,
        });

        // 4. Dispatch action (active PKB task nodes only)
        let status_lower = node.status.as_deref().map(|s| s.trim().to_lowercase());
        let is_inactive_status = matches!(
            status_lower.as_deref(),
            Some("done") | Some("cancelled") | Some("archived")
        );
        if is_task_node(&node) && !is_inactive_status {
            lenses.push(CodeLens {
                range: Range::default(),
                command: Some(Command {
                    title: "Dispatch".to_string(),
                    command: "mem.dispatch".to_string(),
                    arguments: Some(vec![serde_json::Value::String(node.id.clone())]),
                }),
                data: None,
            });
        }

        lenses
    }

    /// Handle gutter badges calculation for a document.
    pub fn handle_gutter_badges(&self, uri: &Uri) -> Vec<GutterBadgeItem> {
        self.ensure_fresh();
        let content = match self.get_document_content(uri) {
            Some(c) => c,
            None => return Vec::new(),
        };

        let mut badges: Vec<GutterBadgeItem> = Vec::new();
        let mut seen_line: Option<u32> = None;

        for item in self.scan_document_references(&content) {
            if seen_line == Some(item.line) {
                continue;
            }
            if !is_task_node(&item.node) {
                continue;
            }

            let weight = Self::node_weight_f64(&item.node);
            let status = item.node.status.clone();
            let badge = gutter_badge_for_status(status.as_deref());

            badges.push(GutterBadgeItem {
                line: item.line,
                task_id: item.node.id,
                title: item.node.label,
                status,
                weight,
                badge,
            });
            seen_line = Some(item.line);
        }

        badges
    }

    /// Run the LSP server over an arbitrary lsp-server Connection (memory or stdio).
    pub fn run_connection(mut self, connection: lsp_server::Connection) -> anyhow::Result<()> {
        let server_capabilities = serde_json::to_value(&ServerCapabilities {
            text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
            hover_provider: Some(HoverProviderCapability::Simple(true)),
            definition_provider: Some(OneOf::Left(true)),
            document_link_provider: Some(DocumentLinkOptions {
                resolve_provider: Some(false),
                work_done_progress_options: Default::default(),
            }),
            inlay_hint_provider: Some(OneOf::Left(true)),
            semantic_tokens_provider: Some(
                SemanticTokensServerCapabilities::SemanticTokensOptions(SemanticTokensOptions {
                    work_done_progress_options: Default::default(),
                    legend: Self::semantic_tokens_legend(),
                    range: Some(false),
                    full: Some(SemanticTokensFullOptions::Bool(true)),
                }),
            ),
            code_lens_provider: Some(CodeLensOptions {
                resolve_provider: Some(false),
            }),
            ..Default::default()
        })?;

        let initialization_params = connection.initialize(server_capabilities)?;
        #[allow(deprecated)]
        match serde_json::from_value::<InitializeParams>(initialization_params) {
            Ok(params) => {
                info!(
                    client_info = ?params.client_info,
                    root_uri = ?params.root_uri,
                    workspace_folders = ?params.workspace_folders,
                    "LSP client initialized"
                );
            }
            Err(err) => {
                warn!(
                    error = %err,
                    "Failed to deserialize InitializeParams"
                );
            }
        }

        for msg in &connection.receiver {
            match msg {
                lsp_server::Message::Request(req) => {
                    if connection.handle_shutdown(&req)? {
                        return Ok(());
                    }
                    match req.method.as_str() {
                        "textDocument/hover" => {
                            match serde_json::from_value::<HoverParams>(req.params) {
                                Ok(params) => {
                                    let result = self.handle_hover(&params);
                                    let resp = lsp_server::Response::new_ok(req.id, result);
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                                Err(err) => {
                                    warn!(
                                        method = %req.method,
                                        id = ?req.id,
                                        error = %err,
                                        "Invalid hover params"
                                    );
                                    let resp = lsp_server::Response::new_err(
                                        req.id,
                                        lsp_server::ErrorCode::InvalidParams as i32,
                                        format!("Invalid hover params: {}", err),
                                    );
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                            }
                        }
                        "textDocument/definition" => {
                            match serde_json::from_value::<GotoDefinitionParams>(req.params) {
                                Ok(params) => {
                                    let result = self.handle_definition(&params);
                                    let resp = lsp_server::Response::new_ok(req.id, result);
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                                Err(err) => {
                                    warn!(
                                        method = %req.method,
                                        id = ?req.id,
                                        error = %err,
                                        "Invalid definition params"
                                    );
                                    let resp = lsp_server::Response::new_err(
                                        req.id,
                                        lsp_server::ErrorCode::InvalidParams as i32,
                                        format!("Invalid definition params: {}", err),
                                    );
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                            }
                        }
                        "textDocument/documentLink" => {
                            match serde_json::from_value::<DocumentLinkParams>(req.params) {
                                Ok(params) => {
                                    let result = self.handle_document_link(&params);
                                    let resp = lsp_server::Response::new_ok(req.id, result);
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                                Err(err) => {
                                    warn!(
                                        method = %req.method,
                                        id = ?req.id,
                                        error = %err,
                                        "Invalid documentLink params"
                                    );
                                    let resp = lsp_server::Response::new_err(
                                        req.id,
                                        lsp_server::ErrorCode::InvalidParams as i32,
                                        format!("Invalid documentLink params: {}", err),
                                    );
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                            }
                        }
                        "textDocument/inlayHint" => {
                            match serde_json::from_value::<InlayHintParams>(req.params) {
                                Ok(params) => {
                                    let result = self.handle_inlay_hint(&params);
                                    let resp = lsp_server::Response::new_ok(req.id, result);
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                                Err(err) => {
                                    warn!(
                                        method = %req.method,
                                        id = ?req.id,
                                        error = %err,
                                        "Invalid inlayHint params"
                                    );
                                    let resp = lsp_server::Response::new_err(
                                        req.id,
                                        lsp_server::ErrorCode::InvalidParams as i32,
                                        format!("Invalid inlayHint params: {}", err),
                                    );
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                            }
                        }
                        "textDocument/semanticTokens/full" => {
                            match serde_json::from_value::<SemanticTokensParams>(req.params) {
                                Ok(params) => {
                                    let result = self.handle_semantic_tokens_full(&params);
                                    let resp = lsp_server::Response::new_ok(req.id, result);
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                                Err(err) => {
                                    warn!(
                                        method = %req.method,
                                        id = ?req.id,
                                        error = %err,
                                        "Invalid semanticTokens params"
                                    );
                                    let resp = lsp_server::Response::new_err(
                                        req.id,
                                        lsp_server::ErrorCode::InvalidParams as i32,
                                        format!("Invalid semanticTokens params: {}", err),
                                    );
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                            }
                        }
                        "textDocument/codeLens" => {
                            match serde_json::from_value::<CodeLensParams>(req.params) {
                                Ok(params) => {
                                    let result = self.handle_code_lens(&params);
                                    let resp = lsp_server::Response::new_ok(req.id, result);
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                                Err(err) => {
                                    warn!(
                                        method = %req.method,
                                        id = ?req.id,
                                        error = %err,
                                        "Invalid codeLens params"
                                    );
                                    let resp = lsp_server::Response::new_err(
                                        req.id,
                                        lsp_server::ErrorCode::InvalidParams as i32,
                                        format!("Invalid codeLens params: {}", err),
                                    );
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                            }
                        }
                        "mem/status" => {
                            self.ensure_fresh();
                            let node_count = self.graph.read().node_count();
                            let status = serde_json::json!({
                                "pkbRoot": self.pkb_root,
                                "rootExists": self.pkb_root.exists(),
                                "nodeCount": node_count,
                                "openDocuments": self.documents.len(),
                                "version": env!("CARGO_PKG_VERSION"),
                            });
                            let resp = lsp_server::Response::new_ok(req.id, status);
                            let _ = connection.sender.send(lsp_server::Message::Response(resp));
                        }
                        "mem/resolveReference" => {
                            #[derive(serde::Deserialize)]
                            struct ResolveReferenceParams {
                                target: String,
                            }
                            match serde_json::from_value::<ResolveReferenceParams>(req.params) {
                                Ok(params) => {
                                    self.ensure_fresh();
                                    let result = if let Some((node, abs_path)) =
                                        self.resolve_node(&params.target)
                                    {
                                        let target_uri =
                                            path_to_uri(&abs_path).map(|u| u.as_str().to_string());
                                        let preview = self.format_hover_preview(&node, &abs_path);
                                        serde_json::json!({
                                            "id": node.id,
                                            "label": node.label,
                                            "type": node.node_type,
                                            "status": node.status,
                                            "intent": node.intent,
                                            "tags": node.tags,
                                            "parent": node.parent,
                                            "path": abs_path,
                                            "uri": target_uri,
                                            "previewMarkdown": preview,
                                        })
                                    } else {
                                        serde_json::Value::Null
                                    };
                                    let resp = lsp_server::Response::new_ok(req.id, result);
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                                Err(err) => {
                                    warn!(
                                        method = %req.method,
                                        id = ?req.id,
                                        error = %err,
                                        "Invalid resolveReference params"
                                    );
                                    let resp = lsp_server::Response::new_err(
                                        req.id,
                                        lsp_server::ErrorCode::InvalidParams as i32,
                                        format!("Invalid resolveReference params: {}", err),
                                    );
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                            }
                        }
                        "mem/gutterBadges" => {
                            #[derive(serde::Deserialize)]
                            #[serde(rename_all = "camelCase")]
                            struct GutterBadgesParams {
                                text_document: TextDocumentIdentifier,
                            }
                            match serde_json::from_value::<GutterBadgesParams>(req.params) {
                                Ok(params) => {
                                    let result =
                                        self.handle_gutter_badges(&params.text_document.uri);
                                    let resp = lsp_server::Response::new_ok(req.id, result);
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                                Err(err) => {
                                    warn!(
                                        method = %req.method,
                                        id = ?req.id,
                                        error = %err,
                                        "Invalid gutterBadges params"
                                    );
                                    let resp = lsp_server::Response::new_err(
                                        req.id,
                                        lsp_server::ErrorCode::InvalidParams as i32,
                                        format!("Invalid gutterBadges params: {}", err),
                                    );
                                    let _ =
                                        connection.sender.send(lsp_server::Message::Response(resp));
                                }
                            }
                        }
                        _ => {
                            let resp =
                                lsp_server::Response::new_ok(req.id, serde_json::Value::Null);
                            let _ = connection.sender.send(lsp_server::Message::Response(resp));
                        }
                    }
                }
                lsp_server::Message::Notification(not) => match not.method.as_str() {
                    "textDocument/didOpen" => {
                        match serde_json::from_value::<DidOpenTextDocumentParams>(not.params) {
                            Ok(params) => self.handle_did_open(params),
                            Err(err) => warn!(
                                method = %not.method,
                                error = %err,
                                "Malformed textDocument/didOpen notification"
                            ),
                        }
                    }
                    "textDocument/didChange" => {
                        match serde_json::from_value::<DidChangeTextDocumentParams>(not.params) {
                            Ok(params) => self.handle_did_change(params),
                            Err(err) => warn!(
                                method = %not.method,
                                error = %err,
                                "Malformed textDocument/didChange notification"
                            ),
                        }
                    }
                    "textDocument/didClose" => {
                        match serde_json::from_value::<DidCloseTextDocumentParams>(not.params) {
                            Ok(params) => self.handle_did_close(params),
                            Err(err) => warn!(
                                method = %not.method,
                                error = %err,
                                "Malformed textDocument/didClose notification"
                            ),
                        }
                    }
                    _ => {}
                },
                lsp_server::Message::Response(_) => {}
            }
        }

        Ok(())
    }

    /// Run the LSP server over standard I/O.
    pub fn run_stdio(self) -> anyhow::Result<()> {
        let (connection, io_threads) = lsp_server::Connection::stdio();
        self.run_connection(connection)?;
        io_threads.join()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn make_test_node(
        id: &str,
        label: &str,
        node_type: Option<&str>,
        status: Option<&str>,
    ) -> GraphNode {
        GraphNode {
            id: id.to_string(),
            label: label.to_string(),
            node_type: node_type.map(|s| s.to_string()),
            status: status.map(|s| s.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn test_is_task_node() {
        let task_node = make_test_node("task-123", "Task 123", Some("task"), Some("ready"));
        assert!(is_task_node(&task_node));

        let subtask_node = make_test_node("sub-123", "Subtask 123", Some("subtask"), None);
        assert!(is_task_node(&subtask_node));

        let prefixed_node = make_test_node("task-xyz", "Prefixed", None, None);
        assert!(is_task_node(&prefixed_node));

        let note_node = make_test_node("concept-abc", "Concept", Some("note"), None);
        assert!(!is_task_node(&note_node));
    }

    #[test]
    fn test_format_hover_preview_task_actions() {
        let dir = tempdir().unwrap();
        let pkb_root = dir.path().to_path_buf();
        let server = LspServer::new(pkb_root.clone());

        let task_node = make_test_node("task-foo", "Foo Task", Some("task"), Some("ready"));
        let fake_path = pkb_root.join("tasks").join("task-foo.md");
        let preview = server.format_hover_preview(&task_node, &fake_path);

        // Ready task quick-action row: Done, Start (debug-start), Queue, Pause, Cancel (no Ready)
        assert!(preview.contains("[$(check) Done](command:mem.completeTask?%5B%22task-foo%22%5D)"));
        assert!(
            preview.contains("[$(debug-start) Start](command:mem.startTask?%5B%22task-foo%22%5D)")
        );
        assert!(preview.contains("[$(inbox) Queue](command:mem.queueTask?%5B%22task-foo%22%5D)"));
        assert!(
            preview.contains("[$(debug-pause) Pause](command:mem.pauseTask?%5B%22task-foo%22%5D)")
        );
        assert!(preview.contains("[$(close) Cancel](command:mem.cancelTask?%5B%22task-foo%22%5D)"));
        assert!(!preview.contains("[$(play) Ready]"));
        assert!(!preview.contains("[$(sync~spin) Start]"));

        // Separate navigation row: Open and Subtree
        assert!(preview.contains(
            "[$(go-to-file) Open](command:mem.openReference?%5B%22task-foo%22%5D)  ·  [$(type-hierarchy-sub) Subtree](command:mem.showSubtree?%5B%22task-foo%22%5D)"
        ));

        // Placement: clean header precedes action row, which sits above metadata bar
        let header_idx = preview
            .find("### Foo Task  `task-foo`")
            .expect("Header missing");
        let actions_idx = preview.find("[$(check) Done]").expect("Actions missing");
        let nav_idx = preview
            .find("[$(go-to-file) Open]")
            .expect("Nav row missing");
        let meta_idx = preview.find("$(checklist) task").expect("Metadata missing");
        assert!(header_idx < actions_idx, "Header must precede actions");
        assert!(
            actions_idx < nav_idx,
            "Task actions row must precede navigation row"
        );
        assert!(
            nav_idx < meta_idx,
            "Top quick actions must sit above metadata bar"
        );
    }

    #[test]
    fn test_format_hover_preview_non_task_omits_task_actions() {
        let dir = tempdir().unwrap();
        let pkb_root = dir.path().to_path_buf();
        let server = LspServer::new(pkb_root.clone());

        let note_node = make_test_node("concept-bar", "Bar Concept", Some("note"), None);
        let fake_path = pkb_root.join("notes").join("concept-bar.md");
        let preview = server.format_hover_preview(&note_node, &fake_path);

        assert!(preview
            .contains("[$(go-to-file) Open](command:mem.openReference?%5B%22concept-bar%22%5D)"));
        assert!(preview.contains(
            "[$(type-hierarchy-sub) Subtree](command:mem.showSubtree?%5B%22concept-bar%22%5D)"
        ));
        assert!(!preview.contains("command:mem.completeTask?"));
        assert!(!preview.contains("command:mem.readyTask?"));
        assert!(!preview.contains("command:mem.cancelTask?"));
        assert!(!preview.contains("command:mem.queueTask?"));
        assert!(!preview.contains("command:mem.startTask?"));
        assert!(!preview.contains("command:mem.pauseTask?"));

        // Non-task top actions must also sit above metadata
        let header_idx = preview
            .find("### Bar Concept  `concept-bar`")
            .expect("Header missing");
        let actions_idx = preview
            .find("[$(go-to-file) Open]")
            .expect("Actions missing");
        let meta_idx = preview.find("$(note) note").expect("Metadata missing");
        assert!(header_idx < actions_idx, "Header must precede actions");
        assert!(
            actions_idx < meta_idx,
            "Top navigation actions must sit above metadata bar"
        );
    }

    #[test]
    fn test_format_hover_preview_contextual_actions_by_status() {
        let dir = tempdir().unwrap();
        let pkb_root = dir.path().to_path_buf();
        let server = LspServer::new(pkb_root.clone());
        let fake_path = pkb_root.join("tasks").join("t.md");

        let cases: &[(&str, &[&str], &[&str])] = &[
            (
                "done",
                &["Ready", "Queue"],
                &["Done", "Pause", "Start", "Cancel"],
            ),
            (
                "cancelled",
                &["Ready", "Queue"],
                &["Done", "Pause", "Start", "Cancel"],
            ),
            (
                "in_progress",
                &["Done", "Pause", "Ready", "Cancel"],
                &["Start", "Queue"],
            ),
            (
                "paused",
                &["Start", "Ready", "Done", "Cancel"],
                &["Queue", "Pause"],
            ),
            (
                "queued",
                &["Done", "Start", "Ready", "Cancel"],
                &["Queue", "Pause"],
            ),
            (
                "blocked",
                &["Done", "Ready", "Queue", "Start", "Cancel"],
                &["Pause"],
            ),
        ];

        for (status, expected, omitted) in cases {
            let node = make_test_node("task-ctx", "Ctx", Some("task"), Some(status));
            let preview = server.format_hover_preview(&node, &fake_path);
            let first_action_line = preview
                .lines()
                .find(|l| l.contains("command:mem."))
                .expect("Action line missing");
            for label in *expected {
                assert!(
                    first_action_line.contains(&format!(") {}]", label))
                        || first_action_line.contains(&format!(" {}](command:mem.", label)),
                    "Status '{}' should include '{}', got: {}",
                    status,
                    label,
                    first_action_line
                );
            }
            for label in *omitted {
                assert!(
                    !first_action_line.contains(&format!(" {}](command:mem.", label)),
                    "Status '{}' should omit '{}', got: {}",
                    status,
                    label,
                    first_action_line
                );
            }
            assert!(!first_action_line.starts_with("·"));
        }
    }

    #[test]
    fn test_hover_metadata_parent_tags_and_fences() {
        let dir = tempdir().unwrap();
        let pkb_root = dir.path().to_path_buf();
        fs::create_dir_all(pkb_root.join("tasks")).unwrap();

        let parent_path = pkb_root.join("tasks").join("proj-1.md");
        fs::write(
            &parent_path,
            "---\nid: proj-1\ntitle: Parent [Alpha]\ntype: project\nstatus: active\n---\nParent body.\n",
        )
        .unwrap();

        let child_path = pkb_root.join("tasks").join("task-child.md");
        let mut body_lines = vec![
            "---",
            "id: task-child",
            "title: Child [Beta]",
            "type: task",
            "status: in_progress",
            "tags: [one, two, three, four]",
            "parent: proj-1",
            "---",
            "## Code",
            "```python",
            "# Python comment should stay literal",
        ];
        for _ in 0..15 {
            body_lines.push("x = 1");
        }
        body_lines.push("```");
        fs::write(&child_path, body_lines.join("\n")).unwrap();

        let server = LspServer::new(pkb_root);
        let mut child_node = server.resolve_node("task-child").unwrap().0;
        child_node.worth = Some(14.5);

        let preview = server.format_hover_preview(&child_node, &child_path);

        assert!(preview.contains("### Child \\[Beta\\]  `task-child`"));
        assert!(preview.contains("$(sync~spin) in progress"));
        assert!(preview.contains("$(flame) weight 14.5"));
        // >3 tags placed on their own line (not inline on metadata bar)
        assert!(preview.contains("\n$(tag) #four #one #three #two\n"));
        // Parent uses command:mem.openReference with escaped brackets
        assert!(preview.contains(
            "**Parent:** [Parent \\[Alpha\\]](command:mem.openReference?%5B%22proj-1%22%5D)"
        ));
        // # inside code fence is NOT rewritten as **Python comment...:**
        assert!(preview.contains("# Python comment should stay literal"));
        assert!(!preview.contains("**Python comment should stay literal:**"));
        // 12-line truncation closes the unclosed fence before _…_
        assert!(preview.contains("x = 1\n```\n\n_…_"));
    }

    #[test]
    fn test_format_body_micro_headers_checklist_and_list_separation() {
        let body = [
            "## Acceptance",
            "- [x] AC1: Done item",
            "- [X] AC2: Uppercase done",
            "* [ ] AC3: Pending item",
            "## Release",
            "done",
            "## Code",
            "```markdown",
            "- [ ] literal inside fence",
            "```",
            "1. First step",
            "Trailing paragraph.",
        ]
        .join("\n");

        let formatted = LspServer::format_body_micro_headers(&body);
        assert!(formatted.contains("- ☑ AC1: Done item"));
        assert!(formatted.contains("- ☑ AC2: Uppercase done"));
        assert!(formatted.contains("* ☐ AC3: Pending item"));
        assert!(formatted.contains("* ☐ AC3: Pending item\n\n**Release:** done"));
        assert!(formatted.contains("- [ ] literal inside fence"));
        assert!(formatted.contains("1. First step\n\nTrailing paragraph."));
    }

    #[test]
    fn test_resolve_wikilinks_escapes_brackets() {
        let dir = tempdir().unwrap();
        let pkb_root = dir.path().to_path_buf();
        fs::create_dir_all(pkb_root.join("notes")).unwrap();
        fs::write(
            pkb_root.join("notes").join("note-brackets.md"),
            "---\nid: note-brackets\ntitle: Note [With] Brackets\ntype: note\n---\nBody.\n",
        )
        .unwrap();

        let server = LspServer::new(pkb_root);
        let rendered = server.resolve_wikilinks_to_human_titles("See [[note-brackets]]");
        assert!(rendered.contains("[Note \\[With\\] Brackets]("));
    }

    #[test]
    fn test_utf16_offsets_and_bare_id_precision() {
        let dir = tempdir().unwrap();
        let pkb_root = dir.path().to_path_buf();
        fs::create_dir_all(pkb_root.join("tasks")).unwrap();
        fs::write(
            pkb_root.join("tasks").join("task_1234abcd.md"),
            "---\nid: task_1234abcd\ntitle: Context\ntype: task\nstatus: ready\n---\nBody.\n",
        )
        .unwrap();
        fs::write(
            pkb_root.join("tasks").join("readme.md"),
            "---\nid: readme\ntitle: Readme Node\ntype: note\n---\nBody.\n",
        )
        .unwrap();

        let server = LspServer::new(pkb_root.clone());
        let line = "🎉 [[task_1234abcd]] Context task_1234abcd readme";
        // "🎉 " = 2 UTF-16 code units + 1 space = 3
        let span_wiki = LspServer::find_reference_at_position(line, 0, 5).unwrap();
        assert_eq!(span_wiki.target, "task_1234abcd");
        assert_eq!(span_wiki.range.start.character, 3);
        assert_eq!(span_wiki.range.end.character, 20);

        // Prose word "Context" (no '_' or '-', not canonical node.id) must not match
        let ctx_utf16 = byte_offset_to_utf16(line, line.find("Context").unwrap());
        assert!(LspServer::find_reference_at_position(line, 0, ctx_utf16).is_none());

        // Bare ID "task_1234abcd" must match with exact UTF-16 range
        let bare_utf16 = byte_offset_to_utf16(line, line.rfind("task_1234abcd").unwrap());
        let span_bare = LspServer::find_reference_at_position(line, 0, bare_utf16).unwrap();
        assert_eq!(span_bare.target, "task_1234abcd");
        assert_eq!(span_bare.range.start.character, bare_utf16);
        assert_eq!(span_bare.range.end.character, bare_utf16 + 13);

        // Exact canonical node.id without '_' or '-' ("readme") resolves in handle_hover
        let doc_uri = path_to_uri(&pkb_root.join("doc.md")).unwrap();
        let mut server = server;
        server.documents.insert(doc_uri.clone(), line.to_string());

        let doc_links = server.handle_document_link(&DocumentLinkParams {
            text_document: TextDocumentIdentifier {
                uri: doc_uri.clone(),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        });
        assert_eq!(doc_links.len(), 1);
        assert_eq!(doc_links[0].range.start.character, 3);
        assert_eq!(doc_links[0].range.end.character, 20);

        let readme_utf16 = byte_offset_to_utf16(line, line.find("readme").unwrap());
        let hover = server
            .handle_hover(&HoverParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: doc_uri },
                    position: Position {
                        line: 0,
                        character: readme_utf16,
                    },
                },
                work_done_progress_params: Default::default(),
            })
            .expect("Exact canonical node.id hover should resolve");
        let HoverContents::Markup(markup) = hover.contents else {
            panic!("Expected markup hover");
        };
        assert!(markup.value.contains("Readme Node"));
    }

    #[test]
    fn test_inlay_semantic_tokens_gutter_frontmatter_fences_and_bare_ids() {
        let dir = tempdir().unwrap();
        let pkb_root = dir.path().to_path_buf();
        fs::create_dir_all(pkb_root.join("tasks")).unwrap();
        fs::write(
            pkb_root.join("tasks").join("task_1234abcd.md"),
            "---\nid: task_1234abcd\ntitle: Very Long Inlay Title That Exceeds Thirty Six Characters Easily\ntype: task\nstatus: in_progress\nintent: 2\n---\nBody.\n",
        )
        .unwrap();
        fs::write(
            pkb_root.join("tasks").join("note-info.md"),
            "---\nid: note-info\ntitle: Info Note\ntype: memory\n---\nBody.\n",
        )
        .unwrap();
        fs::write(
            pkb_root.join("tasks").join("task-cancelled.md"),
            "---\nid: task-cancelled\ntitle: Cancelled Task\ntype: learn\nstatus: archived\n---\nBody.\n",
        )
        .unwrap();

        let mut server = LspServer::new(pkb_root.clone());
        let doc_uri = path_to_uri(&pkb_root.join("notes.md")).unwrap();
        let doc_text = [
            "---",
            "parent: [[task_1234abcd]]",
            "ref: task_1234abcd",
            "---",
            "```markdown",
            "[[task_1234abcd]] and task_1234abcd",
            "```",
            "🎉 task_1234abcd and [note-info](note-info) and [[task-cancelled]]",
            "See [Custom](task_1234abcd)",
        ]
        .join("\n");
        server.documents.insert(doc_uri.clone(), doc_text);

        // Legend has 9 token types with pkbTaskInProgress at index 8
        let legend = LspServer::semantic_tokens_legend();
        assert_eq!(legend.token_types.len(), 9);
        assert_eq!(legend.token_types[8].as_str(), "pkbTaskInProgress");

        // Inlay hints skip frontmatter (lines 0..=3) and code fence (lines 4..=6)
        let hints = server.handle_inlay_hint(&InlayHintParams {
            work_done_progress_params: Default::default(),
            text_document: TextDocumentIdentifier {
                uri: doc_uri.clone(),
            },
            range: Range::default(),
        });
        assert_eq!(hints.len(), 4);
        assert!(hints.iter().take(3).all(|h| h.position.line == 7));
        let InlayHintLabel::String(ref first_label) = hints[0].label else {
            panic!("Expected string inlay hint");
        };
        assert!(first_label.contains("…"));
        assert!(first_label.contains("[in progress · w:2]"));
        assert_eq!(hints[0].position.character, 16); // "🎉 " (3) + "task_1234abcd" (13)

        let InlayHintLabel::String(ref aliased_md_label) = hints[3].label else {
            panic!("Expected string inlay hint for aliased markdown link");
        };
        assert_eq!(aliased_md_label, ": [in progress · w:2]");

        // Semantic tokens cover bare ID (type 8), memory note (type 4), learn archived (type 3), md link (type 8)
        let Some(SemanticTokensResult::Tokens(sem)) =
            server.handle_semantic_tokens_full(&SemanticTokensParams {
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
                text_document: TextDocumentIdentifier {
                    uri: doc_uri.clone(),
                },
            })
        else {
            panic!("Expected semantic tokens");
        };
        assert_eq!(sem.data.len(), 4);
        assert_eq!(sem.data[0].delta_line, 7);
        assert_eq!(sem.data[0].delta_start, 3);
        assert_eq!(sem.data[0].length, 13);
        assert_eq!(sem.data[0].token_type, 8);
        assert_eq!(sem.data[1].token_type, 4);
        assert_eq!(sem.data[2].token_type, 3);
        assert_eq!(sem.data[3].delta_line, 1);
        assert_eq!(sem.data[3].token_type, 8);

        // Gutter badges skip frontmatter/fences, pick first task on line 7 and line 8
        let badges = server.handle_gutter_badges(&doc_uri);
        assert_eq!(badges.len(), 2);
        assert_eq!(badges[0].line, 7);
        assert_eq!(badges[0].task_id, "task_1234abcd");
        assert_eq!(badges[0].badge, "in_progress");
        assert_eq!(badges[1].line, 8);
        assert_eq!(badges[1].task_id, "task_1234abcd");

        // Archived learn node on its own line uses is_task_node + "cancelled" badge
        let doc_uri2 = path_to_uri(&pkb_root.join("notes2.md")).unwrap();
        server
            .documents
            .insert(doc_uri2.clone(), "See [c](task-cancelled)".to_string());
        let badges2 = server.handle_gutter_badges(&doc_uri2);
        assert_eq!(badges2.len(), 1);
        assert_eq!(badges2[0].badge, "cancelled");
    }

    #[test]
    fn test_code_lens_non_pkb_returns_empty_and_pkb_wires_subtree() {
        let dir = tempdir().unwrap();
        let pkb_root = dir.path().to_path_buf();
        fs::create_dir_all(pkb_root.join("tasks")).unwrap();
        fs::write(
            pkb_root.join("tasks").join("parent-1.md"),
            "---\nid: parent-1\ntitle: Parent Task\ntype: epic\nstatus: ready\n---\nParent.\n",
        )
        .unwrap();
        fs::write(
            pkb_root.join("tasks").join("child-1.md"),
            "---\nid: child-1\ntitle: Child One\ntype: task\nstatus: in_progress\nparent: parent-1\n---\nChild.\n",
        )
        .unwrap();
        fs::write(
            pkb_root.join("tasks").join("done-1.md"),
            "---\nid: done-1\ntitle: Done Task\ntype: task\nstatus: done\n---\nFinished.\n",
        )
        .unwrap();

        let mut server = LspServer::new(pkb_root.clone());

        // Non-PKB markdown file returns empty CodeLens array
        let non_pkb_uri = path_to_uri(&pkb_root.join("scratch.md")).unwrap();
        server.documents.insert(
            non_pkb_uri.clone(),
            "# Plain Scratch File\nHello\n".to_string(),
        );
        let empty_lenses = server.handle_code_lens(&CodeLensParams {
            text_document: TextDocumentIdentifier { uri: non_pkb_uri },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        });
        assert!(empty_lenses.is_empty());

        // Active PKB task emits Dispatch lens, humanizes in_progress, and wires Subtasks to mem.showSubtree
        let parent_uri = path_to_uri(&pkb_root.join("tasks").join("parent-1.md")).unwrap();
        let lenses = server.handle_code_lens(&CodeLensParams {
            text_document: TextDocumentIdentifier { uri: parent_uri },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        });
        assert_eq!(lenses.len(), 4);
        assert!(lenses.iter().any(|l| {
            l.command.as_ref().is_some_and(|c| {
                c.title == "Dispatch"
                    && c.command == "mem.dispatch"
                    && c.arguments.as_deref()
                        == Some(&[serde_json::Value::String("parent-1".to_string())][..])
            })
        }));
        let subtasks_cmd = lenses[2].command.as_ref().unwrap();
        assert_eq!(subtasks_cmd.title, "Subtasks: 1 in progress");
        assert_eq!(subtasks_cmd.command, "mem.showSubtree");
        assert_eq!(
            subtasks_cmd.arguments.as_deref(),
            Some(&[serde_json::Value::String("parent-1".to_string())][..])
        );

        // Done PKB task omits Dispatch lens
        let done_uri = path_to_uri(&pkb_root.join("tasks").join("done-1.md")).unwrap();
        let done_lenses = server.handle_code_lens(&CodeLensParams {
            text_document: TextDocumentIdentifier { uri: done_uri },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        });
        assert_eq!(done_lenses.len(), 3);
        assert!(!done_lenses
            .iter()
            .any(|l| l.command.as_ref().is_some_and(|c| c.title == "Dispatch")));
    }
}
