//! PKB file parsing and scanning.
//!
//! Reads markdown files with YAML frontmatter from the personal knowledge base,
//! extracts metadata and content for embedding.

use gray_matter::engine::YAML;
use gray_matter::Matter;
use ignore::WalkBuilder;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Parsed document from the PKB
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PkbDocument {
    /// File path (relative to pkb_root when persisted, absolute at parse time)
    pub path: PathBuf,
    /// Document title (from frontmatter or filename)
    pub title: String,
    /// Tags from the frontmatter `tags` field only (body text is never scraped)
    pub tags: Vec<String>,
    /// Document type (from frontmatter "type" field)
    pub doc_type: Option<String>,
    /// Document status
    pub status: Option<String>,
    /// Whether this document has been consolidated by the LLM sleep cycle
    pub consolidated: Option<bool>,
    /// When this document was last consolidated (RFC3339)
    pub consolidated_at: Option<String>,
    /// Last modified time (RFC3339)
    pub modified: Option<String>,
    /// Full body content (without frontmatter)
    pub body: String,
    /// Content hash (blake3, hex-encoded) of the BODY ONLY.
    /// Used for skipping re-embedding when only frontmatter changed.
    pub content_hash: String,
    /// Hash of the FULL file (blake3, hex-encoded) for change detection.
    pub file_hash: String,
    /// Frontmatter fields as JSON for metadata queries
    pub frontmatter: Option<serde_json::Value>,
}

impl PkbDocument {
    /// Unique identifier for this document, either from frontmatter "id" or derived via fallback_id
    pub fn id(&self) -> String {
        self.frontmatter
            .as_ref()
            .and_then(|f| f.get("id").and_then(|v| v.as_str()).map(String::from))
            .unwrap_or_else(|| fallback_id(&self.path))
    }

    /// Hash of the body (markdown content only, no YAML frontmatter).
    /// Used to detect whether re-embedding is needed — frontmatter-only
    /// changes (status, priority, etc.) leave this hash unchanged.
    pub fn body_hash(&self) -> String {
        self.content_hash.clone()
    }

    /// Extract frontmatter `alias` and `aliases` (deduplicated case-insensitively).
    pub fn extract_aliases(&self) -> Vec<String> {
        extract_aliases_from_frontmatter(self.frontmatter.as_ref())
    }

    /// Extract optional frontmatter `description` (trimmed, non-empty).
    pub fn extract_description(&self) -> Option<String> {
        self.frontmatter
            .as_ref()
            .and_then(|fm| fm.get("description"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    }

    /// Build a text representation suitable for embedding.
    /// Combines title, tags, and body for semantic richness.
    pub fn embedding_text(&self) -> String {
        let mut parts = Vec::new();

        // Title gets repeated for emphasis
        parts.push(self.title.clone());

        if let Some(ref dt) = self.doc_type {
            parts.push(format!("type: {dt}"));
        }

        if !self.tags.is_empty() {
            parts.push(format!("tags: {}", self.tags.join(", ")));
        }

        if !self.body.is_empty() {
            parts.push(self.body.clone());
        }

        parts.join("\n\n")
    }
}

/// Compute the blake3 content hash of a file
fn compute_content_hash(content: &[u8]) -> String {
    // Normalize CRLF -> LF before hashing so a file's hash is identical on
    // Windows and Linux checkouts. Without this, copying a vector store across
    // OSes flags every doc stale (CRLF bytes change the blake3 digest) and
    // forces a full, hours-long re-embed. Applies to both file_hash (raw bytes)
    // and content_hash (body bytes) since both route through here.
    if content.contains(&b'\r') {
        let normalized: Vec<u8> = content.iter().copied().filter(|&b| b != b'\r').collect();
        return blake3::hash(&normalized).to_hex().to_string();
    }
    blake3::hash(content).to_hex().to_string()
}

/// Extract deduplicated aliases from frontmatter `alias` and `aliases` fields.
///
/// Supports both YAML string scalars (single or comma-separated) and sequences of strings.
pub fn extract_aliases_from_frontmatter(frontmatter: Option<&serde_json::Value>) -> Vec<String> {
    let Some(fm) = frontmatter else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push_alias = |raw: &str| {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
            out.push(trimmed.to_string());
        }
    };

    for key in ["alias", "aliases"] {
        if let Some(val) = fm.get(key) {
            if let Some(arr) = val.as_array() {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        push_alias(s);
                    }
                }
            } else if let Some(s) = val.as_str() {
                for part in s.split(',') {
                    push_alias(part);
                }
            }
        }
    }

    out
}

/// Extract tags from the frontmatter `tags` field.
///
/// Tags come only from frontmatter metadata. Inline `#token`s in the body are
/// deliberately ignored: bodies routinely contain GitHub issue references
/// (`#3477`), numbered items (`#1`) and pasted transcripts, and scraping them
/// filled search results and graph nodes with junk tags.
fn extract_tags(frontmatter: &Option<serde_json::Value>) -> Vec<String> {
    let mut tags = HashSet::new();

    // Frontmatter tags
    if let Some(fm) = frontmatter {
        if let Some(tag_val) = fm.get("tags") {
            if let Some(arr) = tag_val.as_array() {
                for t in arr {
                    if let Some(s) = t.as_str() {
                        tags.insert(s.to_string());
                    }
                }
            } else if let Some(s) = tag_val.as_str() {
                for part in s.split(',') {
                    tags.insert(part.trim().to_string());
                }
            }
        }
    }

    tags.into_iter().collect()
}

/// Preserve non-finite YAML `worth` scalars (`.nan`, `.inf`, `-.inf`) that `gray_matter`
/// silently coerces to `0.0` via `str::parse::<f64>().unwrap_or(0.0)`.
pub fn sanitize_nonfinite_yaml_worth(
    content: &str,
    fm_map: &mut serde_json::Map<String, serde_json::Value>,
) {
    let needs_check = fm_map
        .get("worth")
        .is_some_and(|v| v.as_f64() == Some(0.0) || v.is_null());
    if !needs_check {
        return;
    }
    let Some(rest) = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))
    else {
        return;
    };
    let Some(end) = rest.find("\n---").or_else(|| rest.find("\r\n---")) else {
        return;
    };
    let yaml_block = &rest[..end];
    if let Ok(mapping) = serde_yaml::from_str::<serde_yaml::Mapping>(yaml_block) {
        let key = serde_yaml::Value::String("worth".to_string());
        if let Some(serde_yaml::Value::Number(num)) = mapping.get(&key) {
            if let Some(f) = num.as_f64() {
                if !f.is_finite() {
                    fm_map.insert(
                        "worth".to_string(),
                        serde_json::Value::String(f.to_string()),
                    );
                }
            }
        }
        return;
    }
    for line in yaml_block.lines() {
        let trimmed = line.trim();
        if let Some(after_key) = trimmed.strip_prefix("worth:") {
            let val = after_key.trim();
            if matches!(
                val.to_ascii_lowercase().as_str(),
                ".nan" | "+.nan" | "-.nan" | ".inf" | "+.inf" | "-.inf" | "nan" | "inf" | "-inf"
            ) {
                fm_map.insert(
                    "worth".to_string(),
                    serde_json::Value::String(val.to_string()),
                );
            }
            break;
        }
    }
}

/// Parse a single markdown file into a PkbDocument
pub fn parse_file(path: &Path) -> Option<PkbDocument> {
    // Read file as bytes for hash computation, then convert to string
    let content_bytes = std::fs::read(path).ok()?;
    let file_hash = compute_content_hash(&content_bytes);
    let content = String::from_utf8(content_bytes).ok()?;

    let matter = Matter::<YAML>::new();
    let result = matter.parse(&content);

    let mut fm_data = result
        .data
        .as_ref()
        .and_then(|d| d.deserialize::<serde_json::Value>().ok());

    // 'blocked' is a computed keyword. Strip it from parsed frontmatter.
    if let Some(serde_json::Value::Object(ref mut fm_map)) = fm_data {
        fm_map.remove("blocked");
        sanitize_nonfinite_yaml_worth(&content, fm_map);
    }

    // Title: frontmatter > filename
    let mut title = path.file_stem()?.to_string_lossy().to_string();
    if let Some(ref fm) = fm_data {
        if let Some(t) = fm.get("title").and_then(|v| v.as_str()) {
            title = t.to_string();
        }
    }

    let tags = extract_tags(&fm_data);

    let genre = fm_data.as_ref().and_then(|fm| {
        fm.get("genre")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });

    let doc_type = fm_data.as_ref().and_then(|fm| {
        fm.get("type")
            .and_then(|v| v.as_str())
            .map(|t| crate::graph::normalize_node_type_with_genre(t, genre).to_string())
    });

    let status = fm_data
        .as_ref()
        .and_then(|fm| fm.get("status").and_then(|v| v.as_str()).map(String::from));

    let consolidated = fm_data
        .as_ref()
        .and_then(|fm| fm.get("consolidated").and_then(|v| v.as_bool()));

    let consolidated_at = fm_data.as_ref().and_then(|fm| {
        fm.get("consolidated_at")
            .and_then(|v| v.as_str())
            .map(String::from)
    });

    let modified = fm_data.as_ref().and_then(|fm| {
        fm.get("modified")
            .and_then(|v| v.as_str())
            .map(String::from)
    });

    let body = result.content.trim().to_string();
    let content_hash = compute_content_hash(body.as_bytes());

    Some(PkbDocument {
        path: path.to_path_buf(),
        title,
        tags,
        doc_type,
        status,
        consolidated,
        consolidated_at,
        modified,
        body,
        content_hash,
        file_hash,
        frontmatter: fm_data,
    })
}

/// Parse a file and store a path relative to `pkb_root` (for portable persistence).
pub fn parse_file_relative(path: &Path, pkb_root: &Path) -> Option<PkbDocument> {
    let mut doc = parse_file(path)?;
    doc.path = path.strip_prefix(pkb_root).unwrap_or(path).to_path_buf();
    Some(doc)
}

/// Filenames at the PKB root that are repo/agent documentation rather than
/// knowledge-base documents, and are excluded from discovery, indexing,
/// graph building, linting, and watching. Nested files with the same names
/// in subdirectories are NOT excluded.
pub const EXCLUDED_ROOT_FILES: &[&str] = &["AGENTS.md", "GEMINI.md", "README.md"];

/// Return `true` iff `name` matches one of [`EXCLUDED_ROOT_FILES`].
pub fn is_excluded_root_filename(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|s| EXCLUDED_ROOT_FILES.contains(&s))
}

/// Return `true` iff `rel_path` refers to a file directly at the PKB root
/// matching [`EXCLUDED_ROOT_FILES`] (ignoring leading/repeated `.` `CurDir`
/// components, while rejecting nested paths, parent traversals, or absolute paths).
pub fn is_excluded_root_file(rel_path: &Path) -> bool {
    let mut single_normal: Option<&std::ffi::OsStr> = None;
    for comp in rel_path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(name) => {
                if single_normal.is_some() {
                    return false;
                }
                single_normal = Some(name);
            }
            _ => return false,
        }
    }
    single_normal.is_some_and(is_excluded_root_filename)
}

/// Scan a directory for markdown files, respecting .gitignore and ignore rules.
///
/// Deprecated: prefer [`scan_directory`]. Retained for backward compatibility.
pub fn scan_directory_all(root: &Path) -> Vec<PathBuf> {
    scan_directory(root)
}

/// Scan a directory for markdown files, respecting .gitignore, .ignore, and hidden files/dirs.
pub fn scan_directory(root: &Path) -> Vec<PathBuf> {
    scan_directory_with_extension(root, "md")
}

/// Scan a directory for files with extension `ext`, under the same ignore
/// rules as [`scan_directory`].
pub fn scan_directory_with_extension(root: &Path, ext: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    let walker = WalkBuilder::new(root)
        .hidden(true) // skip hidden dirs like .git, .obsidian, .worktrees
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .ignore(true)
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            // Skip common non-content directories
            !matches!(
                name.as_ref(),
                ".git"
                    | ".obsidian"
                    | ".venv"
                    | "node_modules"
                    | ".claude"
                    | ".aops"
                    | "__pycache__"
                    | ".agent"
            )
        })
        .build();

    for entry in walker.flatten() {
        let path = entry.path();
        if path.is_file()
            && path.extension().is_some_and(|e| e == ext)
            && !(entry.depth() == 1 && is_excluded_root_filename(entry.file_name()))
        {
            paths.push(path.to_path_buf());
        }
    }

    paths
}

/// Generation stamp representing the on-disk state of markdown files in the PKB.
///
/// Used for validate-on-read cache invalidation.
/// Detects additions, deletions, renames, and modifications without requiring
/// a background watcher or full graph rebuild.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GenerationStamp {
    /// Total count of markdown files discovered on disk.
    pub file_count: usize,
    /// Maximum filesystem modification timestamp across all markdown files.
    pub max_mtime: std::time::SystemTime,
}

impl Default for GenerationStamp {
    fn default() -> Self {
        Self {
            file_count: 0,
            max_mtime: std::time::SystemTime::UNIX_EPOCH,
        }
    }
}

impl GenerationStamp {
    pub fn empty() -> Self {
        Self::default()
    }
}

/// Fast stat-only scan of a directory to compute its GenerationStamp (file count + max mtime).
///
/// Bypasses string allocations and full path collections, checking dirent and mtime directly.
/// Respects hidden and common ignored directories (.git, .obsidian, .venv, node_modules,
/// .claude, .aops, __pycache__, .agent, .worktrees, target).
pub fn scan_generation(root: &Path) -> GenerationStamp {
    let mut file_count = 0;
    let mut max_mtime = std::time::SystemTime::UNIX_EPOCH;

    fn walk(
        dir: &Path,
        is_root: bool,
        file_count: &mut usize,
        max_mtime: &mut std::time::SystemTime,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let file_name = entry.file_name();
            let bytes = file_name.as_encoded_bytes();

            if bytes.starts_with(b".") {
                continue;
            }

            if file_type.is_dir() {
                if matches!(
                    bytes,
                    b"node_modules"
                        | b".venv"
                        | b"__pycache__"
                        | b"target"
                        | b".git"
                        | b".worktrees"
                        | b".obsidian"
                        | b".claude"
                        | b".agent"
                        | b".aops"
                ) {
                    continue;
                }
                walk(&entry.path(), false, file_count, max_mtime);
            } else if (file_type.is_file() || file_type.is_symlink()) && bytes.ends_with(b".md") {
                if is_root && is_excluded_root_filename(&file_name) {
                    continue;
                }
                *file_count += 1;
                if let Ok(meta) = entry.metadata() {
                    if let Ok(mtime) = meta.modified() {
                        if mtime > *max_mtime {
                            *max_mtime = mtime;
                        }
                    }
                }
            }
        }
    }

    walk(root, true, &mut file_count, &mut max_mtime);
    GenerationStamp {
        file_count,
        max_mtime,
    }
}

/// Derive a fallback ID from a file path (filename stem, no extension).
///
/// Used only when reading documents that lack an explicit `id` in frontmatter.
/// This is stable across re-indexes (same file = same ID) but changes if the
/// file is renamed. Prefer explicit `id` fields — the linter flags missing IDs.
pub fn fallback_id(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_come_only_from_frontmatter() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.md");
        std::fs::write(
            &path,
            "---\nid: n1\ntags: [laptop, disk]\n---\n\nFixes #3477, see PR #107.\n\n#1 step\n#inline-tag here\n",
        )
        .unwrap();
        let doc = parse_file(&path).unwrap();
        let mut tags = doc.tags.clone();
        tags.sort();
        assert_eq!(tags, vec!["disk", "laptop"]);
    }

    #[test]
    fn content_hash_is_line_ending_independent() {
        // Same logical content, Windows (CRLF) vs Linux (LF) bytes, must hash
        // identically so a vector store stays portable across OS checkouts.
        let lf = b"---\nid: x\n---\nhello\nworld\n";
        let crlf = b"---\r\nid: x\r\n---\r\nhello\r\nworld\r\n";
        assert_eq!(
            compute_content_hash(lf),
            compute_content_hash(crlf),
            "CRLF and LF content must produce the same hash"
        );
    }

    #[test]
    fn content_hash_still_distinguishes_real_changes() {
        assert_ne!(
            compute_content_hash(b"hello\nworld\n"),
            compute_content_hash(b"hello\nthere\n"),
        );
    }

    #[test]
    fn scan_directory_respects_gitignore_and_hidden_dirs() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        // Create .git directory so WalkBuilder recognizes git repo boundary
        std::fs::create_dir_all(root.join(".git")).unwrap();

        // Create a root gitignore excluding `.worktrees/` and `ignored.md`
        std::fs::write(root.join(".gitignore"), ".worktrees/\nignored.md\n").unwrap();

        // Create standard files
        std::fs::write(root.join("doc1.md"), "---\nid: doc1\n---\n").unwrap();

        // Create ignored file at root
        std::fs::write(root.join("ignored.md"), "---\nid: ignored\n---\n").unwrap();

        // Create shadow worktree directory (gitignored & hidden)
        let shadow_dir = root.join(".worktrees").join("effect");
        std::fs::create_dir_all(&shadow_dir).unwrap();
        std::fs::write(shadow_dir.join("tpl_daily.md"), "---\nid: tpl_daily\n---\n").unwrap();

        let scanned = scan_directory(root);
        let filenames: Vec<String> = scanned
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();

        assert!(filenames.contains(&"doc1.md".to_string()));
        assert!(!filenames.contains(&"ignored.md".to_string()));
        assert!(!filenames.contains(&"tpl_daily.md".to_string()));

        let scanned_all = scan_directory_all(root);
        let filenames_all: Vec<String> = scanned_all
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(filenames, filenames_all);
    }

    #[test]
    fn test_parse_file_reads_frontmatter_modified_not_disk_mtime() {
        let temp = tempfile::tempdir().unwrap();
        let file_with_fm = temp.path().join("with_fm.md");
        std::fs::write(
            &file_with_fm,
            "---\nid: doc-with-fm\ntitle: Has Modified\nmodified: 2026-01-15T00:00:00Z\n---\n\nBody.\n",
        )
        .unwrap();

        let doc1 = parse_file(&file_with_fm).expect("parse file with frontmatter modified");
        assert_eq!(
            doc1.modified.as_deref(),
            Some("2026-01-15T00:00:00Z"),
            "doc.modified must come from frontmatter modified field, not filesystem mtime"
        );

        let file_without_fm = temp.path().join("without_fm.md");
        std::fs::write(
            &file_without_fm,
            "---\nid: doc-without-fm\ntitle: No Modified\n---\n\nBody.\n",
        )
        .unwrap();

        let doc2 = parse_file(&file_without_fm).expect("parse file without frontmatter modified");
        assert_eq!(
            doc2.modified, None,
            "doc with no frontmatter modified must have doc.modified == None"
        );
    }

    #[test]
    fn test_malformed_closing_delimiter_behavior() {
        let temp = tempfile::tempdir().unwrap();
        let file_path = temp.path().join("corrupted_doc.md");
        let content = "---\nid: x\ntitle: Real Title\ntype: task\nstatus: ready\n---# Title\nSome body text\n";
        std::fs::write(&file_path, content).unwrap();

        let matter = gray_matter::Matter::<gray_matter::engine::YAML>::new();
        let parsed = matter.parse(content);
        assert!(
            parsed.data.is_none(),
            "gray_matter returns None for frontmatter data when closing delimiter is glued to body"
        );
        assert_eq!(
            parsed.content.trim(),
            "id: x\ntitle: Real Title\ntype: task\nstatus: ready\n---# Title\nSome body text"
        );

        let doc = parse_file(&file_path).expect("parse_file returns Some");
        assert_eq!(doc.title, "corrupted_doc", "title falls back to file stem");
        assert_eq!(doc.doc_type, None);
        assert_eq!(doc.status, None);
        assert_eq!(doc.frontmatter, None);
        assert!(doc.body.starts_with("id: x\n"));
    }

    #[test]
    fn test_scan_generation_detects_mutations_and_swaps() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        let stamp0 = scan_generation(root);
        assert_eq!(stamp0.file_count, 0);

        // Add 2 files
        let f1 = root.join("doc1.md");
        let f2 = root.join("doc2.md");
        std::fs::write(&f1, "---\nid: doc1\n---\n").unwrap();
        std::fs::write(&f2, "---\nid: doc2\n---\n").unwrap();

        let stamp1 = scan_generation(root);
        assert_eq!(stamp1.file_count, 2);
        assert!(stamp1.max_mtime > std::time::SystemTime::UNIX_EPOCH);

        // In-place edit updates max_mtime
        std::thread::sleep(std::time::Duration::from_millis(15));
        std::fs::write(&f1, "---\nid: doc1\nstatus: done\n---\n").unwrap();
        let stamp2 = scan_generation(root);
        assert_eq!(stamp2.file_count, 2);
        assert!(stamp2.max_mtime > stamp1.max_mtime);

        // Same-count swap: delete doc2, add doc3
        std::thread::sleep(std::time::Duration::from_millis(15));
        std::fs::remove_file(&f2).unwrap();
        let f3 = root.join("doc3.md");
        std::fs::write(&f3, "---\nid: doc3\n---\n").unwrap();
        let stamp3 = scan_generation(root);
        assert_eq!(stamp3.file_count, 2);
        assert!(stamp3.max_mtime > stamp2.max_mtime);
    }

    #[test]
    fn test_extract_aliases_supports_string_and_sequence_deduplicated() {
        let fm_seq = serde_json::json!({
            "alias": "lfs",
            "aliases": ["Large File Storage", "LFS", "git-lfs", ""]
        });
        assert_eq!(
            extract_aliases_from_frontmatter(Some(&fm_seq)),
            vec!["lfs", "Large File Storage", "git-lfs"]
        );

        let fm_str = serde_json::json!({
            "aliases": "2026J, 2026N, 2026j"
        });
        assert_eq!(
            extract_aliases_from_frontmatter(Some(&fm_str)),
            vec!["2026J", "2026N"]
        );

        assert!(extract_aliases_from_frontmatter(None).is_empty());
    }

    #[test]
    fn scan_directory_excludes_root_repo_docs_only() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        let root_agents = "# Root Agents\nRepo guidance.\n";
        let root_gemini = "# Root Gemini\nRepo guidance.\n";
        let root_readme = "# Root Readme\nRepo overview.\n";
        std::fs::write(root.join("AGENTS.md"), root_agents).unwrap();
        std::fs::write(root.join("GEMINI.md"), root_gemini).unwrap();
        std::fs::write(root.join("README.md"), root_readme).unwrap();
        std::fs::write(root.join("root-note.md"), "---\nid: root-note\n---\nBody\n").unwrap();

        let sub = root.join("subdir");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("nested.md"), "---\nid: nested-note\n---\nBody\n").unwrap();
        std::fs::write(sub.join("README.md"), "---\nid: sub-readme\n---\nSub\n").unwrap();
        std::fs::write(sub.join("AGENTS.md"), "---\nid: sub-agents\n---\nSub\n").unwrap();
        std::fs::write(sub.join("GEMINI.md"), "---\nid: sub-gemini\n---\nSub\n").unwrap();

        let rels = |paths: Vec<PathBuf>| -> HashSet<PathBuf> {
            paths
                .into_iter()
                .map(|p| p.strip_prefix(root).unwrap_or(&p).to_path_buf())
                .collect()
        };

        let scanned = rels(scan_directory(root));
        let scanned_all = rels(scan_directory_all(root));
        assert_eq!(scanned, scanned_all);

        for excluded in ["AGENTS.md", "GEMINI.md", "README.md"] {
            assert!(
                !scanned.contains(Path::new(excluded)),
                "scan_directory must exclude root {excluded}: {scanned:?}"
            );
        }
        for kept in [
            "root-note.md",
            "subdir/nested.md",
            "subdir/README.md",
            "subdir/AGENTS.md",
            "subdir/GEMINI.md",
        ] {
            assert!(
                scanned.contains(Path::new(kept)),
                "scan_directory must include {kept}: {scanned:?}"
            );
        }

        // Files on disk must remain completely untouched
        assert_eq!(
            std::fs::read_to_string(root.join("AGENTS.md")).unwrap(),
            root_agents
        );
        assert_eq!(
            std::fs::read_to_string(root.join("GEMINI.md")).unwrap(),
            root_gemini
        );
        assert_eq!(
            std::fs::read_to_string(root.join("README.md")).unwrap(),
            root_readme
        );
    }

    #[test]
    fn scan_generation_ignores_root_repo_docs_only() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();

        let sub = root.join("subdir");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join("note.md"), "---\nid: n1\n---\nBody\n").unwrap();
        std::fs::write(sub.join("README.md"), "---\nid: sub-readme\n---\nSub\n").unwrap();

        let stamp_before = scan_generation(root);
        assert_eq!(stamp_before.file_count, 2);

        // Adding or modifying root AGENTS.md, GEMINI.md, README.md must not change stamp
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(root.join("AGENTS.md"), "# Agents\n").unwrap();
        std::fs::write(root.join("GEMINI.md"), "# Gemini\n").unwrap();
        std::fs::write(root.join("README.md"), "# Readme\n").unwrap();

        let stamp_after_add = scan_generation(root);
        assert_eq!(
            stamp_after_add, stamp_before,
            "adding root AGENTS.md/GEMINI.md/README.md must not change GenerationStamp"
        );

        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(root.join("README.md"), "# Updated Readme\n").unwrap();
        let stamp_after_edit = scan_generation(root);
        assert_eq!(
            stamp_after_edit, stamp_before,
            "editing root README.md must not change GenerationStamp"
        );

        // Normal .md note or nested subdir/README.md still updates GenerationStamp
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(sub.join("README.md"), "---\nid: sub-readme\n---\nChanged\n").unwrap();
        let stamp_after_nested = scan_generation(root);
        assert_eq!(stamp_after_nested.file_count, 2);
        assert!(stamp_after_nested.max_mtime > stamp_before.max_mtime);

        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(root.join("note2.md"), "---\nid: n2\n---\nNew\n").unwrap();
        let stamp_after_new = scan_generation(root);
        assert_eq!(stamp_after_new.file_count, 3);
        assert!(stamp_after_new.max_mtime > stamp_after_nested.max_mtime);
    }

    #[test]
    fn is_excluded_root_file_handles_relative_and_edge_paths() {
        assert!(is_excluded_root_file(Path::new("README.md")));
        assert!(is_excluded_root_file(Path::new("AGENTS.md")));
        assert!(is_excluded_root_file(Path::new("GEMINI.md")));
        assert!(is_excluded_root_file(Path::new("./README.md")));
        assert!(is_excluded_root_file(Path::new("././AGENTS.md")));

        assert!(!is_excluded_root_file(Path::new("subdir/README.md")));
        assert!(!is_excluded_root_file(Path::new("subdir/AGENTS.md")));
        assert!(!is_excluded_root_file(Path::new("notes.md")));
        assert!(!is_excluded_root_file(Path::new("readme.md")));
        assert!(!is_excluded_root_file(Path::new("/abs/README.md")));
        assert!(!is_excluded_root_file(Path::new("../README.md")));
        assert!(!is_excluded_root_file(Path::new("")));
        assert!(!is_excluded_root_file(Path::new(".")));
    }
}
