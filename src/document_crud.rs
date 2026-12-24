//! Document CRUD — create, update, and delete markdown files with YAML frontmatter.
//!
//! Supports task, memory, and general document types. Each type has its own
//! frontmatter conventions and subdirectory routing but shares the same
//! underlying file operations.

use anyhow::{Context, Result};
use parking_lot::ReentrantMutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

static PATH_LOCKS: parking_lot::Mutex<Option<HashMap<PathBuf, Arc<ReentrantMutex<()>>>>> =
    parking_lot::Mutex::new(None);

/// Execute a closure while holding an exclusive re-entrant lock on the target file path.
/// Serialises concurrent mutating operations on the same document so that orthogonal
/// writes (such as a body write and a field write) do not clobber each other.
pub(crate) fn with_path_lock<T, F: FnOnce() -> T>(path: &Path, f: F) -> T {
    let canonical = if let Ok(c) = path.canonicalize() {
        c
    } else if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };

    let mutex = {
        let mut guard = PATH_LOCKS.lock();
        let map = guard.get_or_insert_with(HashMap::new);
        map.entry(canonical)
            .or_insert_with(|| Arc::new(ReentrantMutex::new(())))
            .clone()
    };
    let _guard = mutex.lock();
    f()
}

/// Canonical ID for the well-known ad-hoc sessions root node.
/// The file is `projects/adhoc-sessions.md`; its frontmatter `id:` carries this
/// value so graph child-lookup (which traverses by canonical id) resolves correctly.
pub const ADHOC_SESSIONS_ROOT_ID: &str = "adhoc-826c89bd";

/// Document type determines subdirectory, ID prefix, and default frontmatter.
#[derive(Debug, Clone, Copy)]
pub enum DocType {
    Task,
    Memory,
}

impl DocType {
    pub fn subdir(&self) -> &str {
        match self {
            DocType::Task => "tasks",
            DocType::Memory => "memories",
        }
    }

    pub fn id_prefix(&self) -> &str {
        match self {
            DocType::Task => "task",
            DocType::Memory => "mem",
        }
    }

    pub fn type_str(&self) -> &str {
        match self {
            DocType::Task => "task",
            DocType::Memory => "memory",
        }
    }
}

/// General-purpose fields for creating any document type.
#[derive(Debug, Clone, Default)]
pub struct DocumentFields {
    pub title: String,
    pub doc_type: String,
    pub id: Option<String>,
    pub tags: Vec<String>,
    pub body: Option<String>,
    pub status: Option<String>,
    pub intent: Option<i32>,
    pub parent: Option<String>,
    pub depends_on: Vec<String>,
    pub soft_depends_on: Vec<String>,
    pub assignee: Option<String>,
    pub complexity: Option<String>,
    pub effort: Option<String>,
    pub consequence: Option<String>,
    pub source: Option<String>,
    pub due: Option<String>,
    pub confidence: Option<f64>,
    pub supersedes: Option<String>,
    pub severity: Option<i32>,
    pub goal_type: Option<String>,
    pub stakeholder: Option<String>,
    pub waiting_since: Option<String>,
    pub contributes_to: Vec<serde_json::Value>,
    pub links: Vec<serde_json::Value>,
    pub worth: Option<serde_json::Value>,
    pub deadline_class: Option<String>,
    /// Project slug, canonicalised against polecat.yaml and written to
    /// frontmatter. For workflows (`type: workflow`, or legacy `type: template` /
    /// `type: work, genre: template`) it also sets the default directory
    /// (`<project>/workflows`).
    pub project: Option<String>,
    /// Override subdirectory placement (e.g. "notes", "projects")
    pub dir: Option<String>,
    /// Explicit filename (optional; derived from slug/title if omitted)
    pub filename: Option<String>,
    /// Short filename slug (required on MCP create actions; max 30 chars)
    pub slug: Option<String>,
    /// Optional genre for `work` (e.g. "manuscript", "grant", "review", "case", "spec") or `log`
    pub genre: Option<String>,
    /// Structured person/organisation fields for `type: contact`
    pub name: Option<String>,
    pub kind: Option<String>,
    pub email: Option<String>,
    pub org: Option<String>,
    pub role: Option<String>,
    pub phone: Option<String>,
    pub url: Option<String>,
    pub handle: Option<String>,
    pub orcid: Option<String>,
}

/// Fields for creating a new task.
#[derive(Debug, Clone, Default)]
pub struct TaskFields {
    pub title: String,
    pub id: Option<String>,
    pub parent: Option<String>,
    pub intent: Option<i32>,
    pub tags: Vec<String>,
    pub depends_on: Vec<String>,
    pub soft_depends_on: Vec<String>,
    pub assignee: Option<String>,
    pub complexity: Option<String>,
    pub effort: Option<String>,
    pub consequence: Option<String>,
    pub severity: Option<i32>,
    pub goal_type: Option<String>,
    pub body: Option<String>,
    pub stakeholder: Option<String>,
    pub waiting_since: Option<String>,
    pub due: Option<String>,
    pub project: Option<String>,
    pub role: Option<String>,
    pub task_type: Option<String>,
    pub status: Option<String>,
    pub session_id: Option<String>,
    pub issue_url: Option<String>,
    pub release_summary: Option<String>,
    pub contributes_to: Vec<serde_json::Value>,
    pub links: Vec<serde_json::Value>,
    pub worth: Option<serde_json::Value>,
    pub deadline_class: Option<String>,
    pub classification: Option<String>,
    /// Override subdirectory placement
    pub dir: Option<String>,
    /// Explicit filename (optional; derived from slug/title if omitted)
    pub filename: Option<String>,
    /// Short filename slug (required on MCP create actions; max 30 chars)
    pub slug: Option<String>,
}

/// Fields for creating a new memory.
#[derive(Debug, Clone, Default)]
pub struct MemoryFields {
    pub title: String,
    pub id: Option<String>,
    pub tags: Vec<String>,
    pub body: Option<String>,
    /// Memory subtype: "memory", "note", "insight", "observation"
    pub memory_type: Option<String>,
    /// Source context (e.g. session ID)
    pub source: Option<String>,
    pub confidence: Option<f64>,
    pub supersedes: Option<String>,
    pub project: Option<String>,
    pub dir: Option<String>,
    /// Explicit filename (optional; derived from slug/title if omitted)
    pub filename: Option<String>,
    /// Short filename slug (required on MCP create actions; max 30 chars)
    pub slug: Option<String>,
}

/// Create a new document file with YAML frontmatter.
///
/// General-purpose document creation with enforced metadata:
/// - `id` — auto: `{type_prefix}-{md5[..8]}`
/// - `title`, `type` — from input
/// - `created`, `modified` — auto UTC ISO-8601
/// - `status` — defaults to `inbox` for task types when omitted
/// - `date` — auto `YYYY-MM-DD` for `daily` notes
///
/// Subdirectory routing (overridden by `dir` field):
/// - `task|bug|epic|feature` → `tasks/`
/// - `goal` → `goals/`
/// - Everything else → `notes/`
/// ID prefix for a document type: a fixed short form for common types,
/// otherwise the first four bytes floored to a char boundary.
fn type_prefix(doc_type: &str) -> &str {
    match doc_type {
        "task" | "epic" => "task",
        "target" | "goal" | "capability" => "targ",
        "memory" => "mem",
        "note" => "note",
        "knowledge" => "kb",
        "index" => "idx",
        "work" => "work",
        "workflow" => "wf",
        "contact" => "cont",
        "log" => "log",
        "insight" => "ins",
        "observation" => "obs",
        other => &other[..other.floor_char_boundary(4)],
    }
}

fn is_workflow_template(doc_type: &str, genre: Option<&str>) -> bool {
    doc_type.eq_ignore_ascii_case(WORKFLOW_TYPE)
        || doc_type.eq_ignore_ascii_case(TEMPLATE_TYPE)
        || (doc_type.eq_ignore_ascii_case("work")
            && genre
                .map(|g| g.trim().eq_ignore_ascii_case(TEMPLATE_TYPE))
                .unwrap_or(false))
}

/// Preview the canonical `(id, target_abs_path)` for a `DocumentFields` create request without touching disk.
pub fn preview_document_path(root: &Path, fields: &DocumentFields) -> Result<(String, PathBuf)> {
    let is_template = is_workflow_template(&fields.doc_type, fields.genre.as_deref());
    let project = match fields
        .project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(crate::polecat_config::resolve_project(root, raw)?),
        None => None,
    };
    let tp = type_prefix(&fields.doc_type);
    let is_daily = fields.doc_type == "daily"
        || fields
            .genre
            .as_deref()
            .is_some_and(|g| g.trim().eq_ignore_ascii_case("daily"))
        || fields.id.as_deref().map(is_daily_id).unwrap_or(false);
    let id = match &fields.id {
        Some(explicit_id) => sanitize_explicit_id(explicit_id),
        None => generate_id(tp),
    };
    let filename = match &fields.filename {
        Some(explicit_filename) => validate_explicit_filename(explicit_filename)?,
        None => {
            if is_template {
                template_filename(&id)?
            } else {
                let slug_source = fields.slug.as_deref().unwrap_or(&fields.title);
                generate_filename(&id, slug_source)?
            }
        }
    };
    let subdir = match &fields.dir {
        Some(d) => expand_env_vars(d),
        None if is_template => template_subdir(project.as_deref())?,
        None if is_daily => "daily".to_string(),
        None => default_subdir_for_type(&fields.doc_type).to_string(),
    };
    Ok((id, root.join(subdir).join(filename)))
}

/// Preview the canonical `(id, target_abs_path)` for a `TaskFields` create request without touching disk.
pub fn preview_task_path(root: &Path, fields: &TaskFields) -> Result<(String, PathBuf)> {
    let project = match fields
        .project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(crate::polecat_config::resolve_project(root, raw)?),
        None => None,
    };
    let id = match &fields.id {
        Some(explicit_id) => sanitize_explicit_id(explicit_id),
        None => {
            let prefix = project.as_deref().unwrap_or("task");
            generate_id(prefix)
        }
    };
    let filename = match &fields.filename {
        Some(explicit_filename) => validate_explicit_filename(explicit_filename)?,
        None => {
            let slug_source = fields.slug.as_deref().unwrap_or(&fields.title);
            generate_filename(&id, slug_source)?
        }
    };
    let subdir = fields
        .dir
        .as_ref()
        .map(|d| expand_env_vars(d))
        .unwrap_or_else(|| {
            if let Some(ref p) = project {
                p.clone()
            } else {
                match fields.task_type.as_deref().unwrap_or("task") {
                    "goal" => "goals".to_string(),
                    _ => "tasks".to_string(),
                }
            }
        });
    Ok((id, root.join(subdir).join(filename)))
}

/// Preview the canonical `(id, target_abs_path)` for a `MemoryFields` create request without touching disk.
pub fn preview_memory_path(root: &Path, fields: &MemoryFields) -> Result<(String, PathBuf)> {
    let id = match &fields.id {
        Some(explicit_id) => sanitize_explicit_id(explicit_id),
        None => generate_id("mem"),
    };
    let filename = match &fields.filename {
        Some(explicit_filename) => validate_explicit_filename(explicit_filename)?,
        None => {
            let slug_source = fields.slug.as_deref().unwrap_or(&fields.title);
            generate_filename(&id, slug_source)?
        }
    };
    let subdir = fields
        .dir
        .as_ref()
        .map(|d| expand_env_vars(d))
        .unwrap_or_else(|| {
            if let Some(ref p) = fields.project {
                p.clone()
            } else {
                "memories".to_string()
            }
        });
    Ok((id, root.join(subdir).join(filename)))
}

pub fn create_document(root: &Path, fields: DocumentFields) -> Result<PathBuf> {
    if let Some(ref dir) = fields.dir {
        if !is_safe_relative_path(dir) {
            anyhow::bail!("Invalid dir path: must be relative and cannot contain '..'");
        }
    }
    if let Some(c) = fields.confidence {
        if !(0.0..=1.0).contains(&c) {
            anyhow::bail!("confidence must be between 0.0 and 1.0, got {}", c);
        }
    }

    let max_len = max_frontmatter_scalar_len();
    if let Some(ref s) = fields.assignee {
        validate_str_scalar("assignee", s, max_len)?;
    }
    if let Some(ref s) = fields.complexity {
        validate_str_scalar("complexity", s, max_len)?;
    }
    if let Some(ref s) = fields.source {
        validate_str_scalar("source", s, max_len)?;
    }
    if let Some(ref s) = fields.supersedes {
        validate_str_scalar("supersedes", s, max_len)?;
    }
    if let Some(ref s) = fields.stakeholder {
        validate_str_scalar("stakeholder", s, max_len)?;
    }
    if let Some(ref s) = fields.waiting_since {
        validate_str_scalar("waiting_since", s, max_len)?;
    }
    if let Some(ref s) = fields.due {
        validate_str_scalar("due", s, max_len)?;
    }
    for tag in &fields.tags {
        validate_str_scalar("tags", tag, max_len)?;
    }
    for dep in &fields.depends_on {
        validate_str_scalar("depends_on", dep, max_len)?;
    }
    for dep in &fields.soft_depends_on {
        validate_str_scalar("soft_depends_on", dep, max_len)?;
    }
    if let Some(ref s) = fields.effort {
        validate_str_scalar("effort", s, max_len)?;
    }
    if let Some(ref s) = fields.consequence {
        validate_str_scalar("consequence", s, max_len)?;
    }
    for (k, v) in [
        ("genre", fields.genre.as_deref()),
        ("name", fields.name.as_deref()),
        ("kind", fields.kind.as_deref()),
        ("email", fields.email.as_deref()),
        ("org", fields.org.as_deref()),
        ("role", fields.role.as_deref()),
        ("phone", fields.phone.as_deref()),
        ("url", fields.url.as_deref()),
        ("handle", fields.handle.as_deref()),
        ("orcid", fields.orcid.as_deref()),
    ] {
        if let Some(s) = v {
            validate_str_scalar(k, s, max_len)?;
        }
    }

    // Validation
    if !crate::graph::is_valid_node_type(&fields.doc_type) {
        let valid_types = crate::graph::VALID_NODE_TYPES.join(", ");
        anyhow::bail!(
            "Invalid node type: {}. Must be one of: {}",
            fields.doc_type,
            valid_types
        );
    }
    if let Some(ref status) = fields.status {
        if status.trim() == "settling" {
            return Err(anyhow::Error::new(ValidationError(
                "'settling' is a server-managed lifecycle status and cannot be set manually."
                    .to_string(),
            )));
        }
        let is_task = crate::graph::TASK_TYPES.contains(&fields.doc_type.as_str());
        if is_task && !crate::graph::is_valid_status(status) {
            anyhow::bail!("Invalid status for task type: {}", status);
        }
    }
    if let Some(sev) = fields.severity {
        if crate::graph::normalize_node_type(&fields.doc_type) != "target" {
            return Err(anyhow::Error::new(ValidationError(
                "Field 'severity' is only valid on type: target documents (tasks contribute via edge weight to targets)."
                    .to_string(),
            )));
        }
        if !(0..=4).contains(&sev) {
            return Err(anyhow::Error::new(ValidationError(format!(
                "Invalid severity: {sev}. Must be an integer between 0 and 4 (SEV0–SEV4)."
            ))));
        }
    }
    if let Some(intent) = fields.intent {
        if !crate::graph::is_valid_intent(intent) {
            anyhow::bail!("Invalid intent: {}. Must be between 0 and 4.", intent);
        }
    }
    if let Some(ref effort) = fields.effort {
        if !crate::graph::is_valid_effort(effort) {
            anyhow::bail!(
                "Invalid effort: {}. Expected duration like '1d', '2h', '1w' (minimum '1h'). For size labels like 'S', 'M', 'L', use 'complexity' instead.",
                effort
            );
        }
    }
    if !fields.links.is_empty() {
        let links_val = serde_json::Value::Array(fields.links.clone());
        crate::graph::validate_links_value(&links_val).map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    if let Some(ref w) = fields.worth {
        crate::graph::validate_worth_value(w).map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    if let Some(ref dc) = fields.deadline_class {
        let dc_val = serde_json::Value::String(dc.clone());
        crate::graph::validate_deadline_class_value(&dc_val).map_err(|e| anyhow::anyhow!("{e}"))?;
    }

    // Validate + canonicalize the project slug against polecat.yaml, as
    // create_task does. Workflow templates also use `project` for directory placement.
    let is_template = is_workflow_template(&fields.doc_type, fields.genre.as_deref());
    let project = match fields
        .project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(
            crate::polecat_config::resolve_project(root, raw)
                .map_err(|e| anyhow::Error::new(ValidationError(format!("{e:#}"))))?,
        ),
        None => None,
    };

    let type_prefix = type_prefix(&fields.doc_type);

    let is_daily = fields.doc_type == "daily"
        || fields
            .genre
            .as_deref()
            .is_some_and(|g| g.trim().eq_ignore_ascii_case("daily"))
        || fields.id.as_deref().map(is_daily_id).unwrap_or(false);

    let id = match fields.id {
        // Explicit ID: sanitize to prevent path traversal, preserving
        // the caller's separator convention (see sanitize_explicit_id).
        Some(explicit_id) => sanitize_explicit_id(&explicit_id),
        None => generate_id(type_prefix),
    };
    let filename = match fields.filename {
        Some(explicit_filename) => validate_explicit_filename(&explicit_filename)?,
        None => {
            // Workflows are named by id alone (see template_filename).
            if is_template {
                template_filename(&id)?
            } else {
                let slug_source = fields.slug.as_deref().unwrap_or(&fields.title);
                generate_filename(&id, slug_source)?
            }
        }
    };

    // Determine subdirectory
    let subdir = match fields.dir {
        Some(d) => expand_env_vars(&d),
        None if is_template => template_subdir(project.as_deref())?,
        None if is_daily => "daily".to_string(),
        None => default_subdir_for_type(&fields.doc_type).to_string(),
    };

    let dir = root.join(&subdir);
    if !dir.is_dir() {
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("Failed to create directory: {}", dir.display()))?;
    }
    let path = dir.join(&filename);

    if path.exists() {
        anyhow::bail!("File already exists: {}", path.display());
    }

    let now = chrono::Utc::now().to_rfc3339();

    // Build YAML frontmatter
    let mut fm = String::from("---\n");
    fm.push_str(&format!("id: {}\n", id));
    fm.push_str(&format!(
        "title: \"{}\"\n",
        yaml_escape_double_quoted(&fields.title)
    ));
    fm.push_str(&format!("type: {}\n", fields.doc_type));
    if let Some(ref p) = project {
        fm.push_str(&format!("project: {}\n", p));
    }
    fm.push_str(&format!("created: {}\n", now));
    fm.push_str(&format!("modified: {}\n", now));

    if is_daily {
        let daily_date = extract_daily_date_from_id(&id)
            .unwrap_or_else(|| chrono::Local::now().format("%Y-%m-%d").to_string());
        fm.push_str(&format!("date: {}\n", daily_date));
    }

    if let Some(s) = &fields.status {
        fm.push_str(&format!("status: {}\n", s));
    } else if crate::graph::TASK_TYPES.contains(&fields.doc_type.as_str()) {
        fm.push_str("status: inbox\n");
    }

    if let Some(p) = fields.intent {
        fm.push_str(&format!("intent: {}\n", p));
    }

    if let Some(ref parent) = fields.parent {
        fm.push_str(&format!("parent: {}\n", parent));
    }

    if !fields.tags.is_empty() {
        fm.push_str("tags:\n");
        for tag in &fields.tags {
            fm.push_str(&format!("  - {}\n", tag));
        }
    }

    if !fields.depends_on.is_empty() {
        fm.push_str("depends_on:\n");
        for dep in &fields.depends_on {
            fm.push_str(&format!("  - {}\n", dep));
        }
    }

    if !fields.soft_depends_on.is_empty() {
        fm.push_str("soft_depends_on:\n");
        for dep in &fields.soft_depends_on {
            fm.push_str(&format!("  - {}\n", dep));
        }
    }

    if let Some(ref assignee) = fields.assignee {
        fm.push_str(&format!("assignee: {}\n", assignee));
    }

    if let Some(ref complexity) = fields.complexity {
        fm.push_str(&format!("complexity: {}\n", complexity));
    }

    if let Some(ref effort) = fields.effort {
        fm.push_str(&format!("effort: {}\n", effort));
    }

    if let Some(ref consequence) = fields.consequence {
        fm.push_str(&format!(
            "consequence: \"{}\"\n",
            yaml_escape_double_quoted(consequence)
        ));
    }

    if let Some(ref source) = fields.source {
        fm.push_str(&format!(
            "source: \"{}\"\n",
            yaml_escape_double_quoted(source)
        ));
    }

    if let Some(c) = fields.confidence {
        fm.push_str(&format!("confidence: {}\n", c));
    }

    if let Some(ref s) = fields.supersedes {
        fm.push_str(&format!(
            "supersedes: \"{}\"\n",
            yaml_escape_double_quoted(s)
        ));
    }

    if let Some(sev) = fields.severity {
        append_severity_field(&mut fm, sev);
    }

    if let Some(ref gt) = fields.goal_type {
        append_goal_type_field(&mut fm, gt);
    }

    if let Some(ref due) = fields.due {
        fm.push_str(&format!("due: {}\n", due));
    }

    if let Some(ref stakeholder) = fields.stakeholder {
        fm.push_str(&format!(
            "stakeholder: \"{}\"\n",
            yaml_escape_double_quoted(stakeholder)
        ));
    }

    if let Some(ref waiting_since) = fields.waiting_since {
        fm.push_str(&format!("waiting_since: {}\n", waiting_since));
    }

    if !fields.contributes_to.is_empty() {
        let resolved = materialise_edge_inheritance(root, fields.contributes_to);
        if let Ok(yaml) = serde_yaml::to_string(&resolved) {
            fm.push_str("contributes_to:\n");
            for line in yaml.trim_start_matches("---\n").lines() {
                if !line.is_empty() {
                    fm.push_str(&format!("  {}\n", line));
                }
            }
        }
    }

    if !fields.links.is_empty() {
        let mut cleaned_links = fields.links;
        strip_dead_set_by_from_links(&mut cleaned_links);
        if let Ok(yaml) = serde_yaml::to_string(&cleaned_links) {
            fm.push_str("links:\n");
            for line in yaml.trim_start_matches("---\n").lines() {
                if !line.is_empty() {
                    fm.push_str(&format!("  {}\n", line));
                }
            }
        }
    }

    if let Some(ref w) = fields.worth {
        if let Ok(yaml) = serde_yaml::to_string(w) {
            let s = yaml.trim_start_matches("---\n").trim();
            fm.push_str(&format!("worth: {}\n", s));
        }
    }

    if let Some(ref dc) = fields.deadline_class {
        fm.push_str(&format!("deadline_class: {}\n", dc));
    }

    if let Some(ref genre) = fields.genre {
        if !genre.trim().is_empty() {
            fm.push_str(&format!(
                "genre: \"{}\"\n",
                yaml_escape_double_quoted(genre.trim())
            ));
        }
    }
    for (k, v) in [
        ("name", fields.name.as_deref()),
        ("kind", fields.kind.as_deref()),
        ("email", fields.email.as_deref()),
        ("org", fields.org.as_deref()),
        ("role", fields.role.as_deref()),
        ("phone", fields.phone.as_deref()),
        ("url", fields.url.as_deref()),
        ("handle", fields.handle.as_deref()),
        ("orcid", fields.orcid.as_deref()),
    ] {
        if let Some(s) = v.map(str::trim).filter(|s| !s.is_empty()) {
            fm.push_str(&format!("{}: \"{}\"\n", k, yaml_escape_double_quoted(s)));
        }
    }

    fm.push_str("---\n\n");

    let body = fields
        .body
        .unwrap_or_else(|| format!("# {}\n", fields.title));
    validate_primitive_body_size(&fields.doc_type, &body)?;
    fm.push_str(&body);
    fm.push('\n');

    validate_frontmatter_before_write(&fm)?;
    atomic_write_file(&path, &fm, "create_document")
        .with_context(|| format!("Failed to write file: {}", path.display()))?;

    let commit_msg = format!("create({}): {} - {}", fields.doc_type, id, fields.title);
    let _ = git_commit_file(&path, &commit_msg);

    Ok(path)
}

/// Fields for creating a new sub-task.
#[derive(Debug, Clone, Default)]
pub struct SubtaskFields {
    pub parent_id: String,
    pub title: String,
    pub body: Option<String>,
}

/// Create a new sub-task file with YAML frontmatter.
///
/// Sub-tasks use dot-notation IDs: `{parent_id}.{n}` where n is the next
/// available integer (1-based). The file is written to the same tasks/
/// directory as the parent.
///
/// Returns the path to the created file.
pub fn create_subtask(root: &Path, fields: SubtaskFields) -> Result<PathBuf> {
    if fields.parent_id.is_empty() {
        anyhow::bail!("parent_id cannot be empty");
    }

    let tasks_dir = root.join("tasks");
    let dir = if tasks_dir.is_dir() {
        tasks_dir
    } else {
        root.to_path_buf()
    };

    // Find next available subtask number by scanning existing files
    let prefix = format!("{}.", fields.parent_id);
    let next_n = std::fs::read_dir(&dir)
        .with_context(|| format!("Failed to read directory: {}", dir.display()))?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let stem = name.strip_suffix(".md")?;
            let suffix = stem.strip_prefix(&prefix)?;
            suffix.parse::<u32>().ok()
        })
        .max()
        .unwrap_or(0)
        + 1;

    let id = format!("{}.{}", fields.parent_id, next_n);
    let filename = format!("{}.md", id);
    let path = dir.join(&filename);

    if path.exists() {
        anyhow::bail!("Sub-task file already exists: {}", path.display());
    }

    let now = chrono::Utc::now().to_rfc3339();

    let mut fm = String::from("---\n");
    fm.push_str(&format!("id: {}\n", id));
    fm.push_str(&format!(
        "title: \"{}\"\n",
        yaml_escape_double_quoted(&fields.title)
    ));
    fm.push_str("type: subtask\n");
    fm.push_str(&format!("created: {}\n", now));
    fm.push_str(&format!("modified: {}\n", now));
    // New captures default to `inbox` (canonical), matching create_task; the
    // computed ready-gate graduates it once it has AC and resolved deps.
    fm.push_str("status: inbox\n");
    fm.push_str(&format!("parent: {}\n", fields.parent_id));
    fm.push_str("---\n\n");

    let body = fields
        .body
        .unwrap_or_else(|| format!("# {}\n", fields.title));
    fm.push_str(&body);
    fm.push('\n');

    validate_frontmatter_before_write(&fm)?;
    atomic_write_file(&path, &fm, "create_subtask")
        .with_context(|| format!("Failed to write sub-task file: {}", path.display()))?;

    let commit_msg = format!("create(task): {} - {}", id, fields.title);
    let _ = git_commit_file(&path, &commit_msg);

    Ok(path)
}

/// Create a new task file with YAML frontmatter.
///
/// Returns the path to the created file. The filename is derived from the
/// task ID and title (slugified).
/// Ensure the well-known root node for ad-hoc sessions exists.
/// Creates `projects/adhoc-sessions.md` with canonical id `adhoc-826c89bd`
/// and explicit permalink `adhoc-sessions` so both resolution forms work.
pub fn ensure_adhoc_sessions_root(root: &Path) -> Result<()> {
    let adhoc_path = root.join("projects").join("adhoc-sessions.md");
    if adhoc_path.exists() {
        return Ok(());
    }

    let projects_dir = root.join("projects");
    if !projects_dir.is_dir() {
        std::fs::create_dir_all(&projects_dir).with_context(|| {
            format!("Failed to create projects dir: {}", projects_dir.display())
        })?;
    }

    // Write directly so the filename stays `adhoc-sessions.md` (human-readable)
    // while the frontmatter id is the canonical ADHOC_SESSIONS_ROOT_ID. The explicit
    // permalink registers "adhoc-sessions" at Tier 0 in the id_map.
    let now = chrono::Utc::now().to_rfc3339();
    let id = ADHOC_SESSIONS_ROOT_ID;
    let content = format!(
        "---\nid: {id}\ntitle: \"Ad-hoc Sessions\"\ntype: task\nproject: adhoc-sessions\ncreated: {now}\nmodified: {now}\npermalink: adhoc-sessions\nstatus: in_progress\n---\n\n# Ad-hoc Sessions\n\nRoot node for tasks created during ad-hoc agent sessions.\n"
    );
    atomic_write_file(&adhoc_path, &content, "ensure_adhoc_sessions_root")?;
    let _ = git_commit_file(
        &adhoc_path,
        "create(project): adhoc-sessions - Ad-hoc sessions root",
    );
    Ok(())
}

pub fn create_task(root: &Path, fields: TaskFields) -> Result<PathBuf> {
    if let Some(ref dir) = fields.dir {
        if !is_safe_relative_path(dir) {
            anyhow::bail!("Invalid dir path: must be relative and cannot contain '..'");
        }
    }
    if let Some(ref project) = fields.project {
        if !is_safe_relative_path(project) {
            anyhow::bail!("Invalid project path: must be relative and cannot contain '..'");
        }
    }
    if let Some(ref t) = fields.task_type {
        if !matches!(t.as_str(), "task" | "target") {
            return Err(anyhow::Error::new(ValidationError(format!(
                "Invalid task type: {t}. Must be one of: task, target"
            ))));
        }
    }
    // parent is optional for tasks and targets — tasks may be
    // root-level containers or parented work items; targets live beside the work
    // tree (never parented).
    let root_able = matches!(
        fields.task_type.as_deref().unwrap_or("task"),
        "target" | "task"
    );
    if !root_able && fields.parent.as_deref().map(str::is_empty).unwrap_or(true) {
        anyhow::bail!(
            "parent is required: tasks must be linked to a parent node \
             (an existing task). Targets are strategic priorities, not \
             structural parents — link to them via `contributes_to` instead."
        );
    }

    // Validation
    let max_len = max_frontmatter_scalar_len();
    if let Some(ref s) = fields.assignee {
        validate_str_scalar("assignee", s, max_len)?;
    }
    if let Some(ref s) = fields.complexity {
        validate_str_scalar("complexity", s, max_len)?;
    }
    if let Some(ref s) = fields.effort {
        validate_str_scalar("effort", s, max_len)?;
    }
    if let Some(ref s) = fields.consequence {
        validate_str_scalar("consequence", s, max_len)?;
    }
    if let Some(ref s) = fields.stakeholder {
        validate_str_scalar("stakeholder", s, max_len)?;
    }
    if let Some(ref s) = fields.waiting_since {
        validate_str_scalar("waiting_since", s, max_len)?;
    }
    if let Some(ref s) = fields.due {
        validate_str_scalar("due", s, max_len)?;
    }
    if let Some(ref s) = fields.project {
        validate_str_scalar("project", s, max_len)?;
    }
    if let Some(ref s) = fields.role {
        validate_str_scalar("role", s, max_len)?;
    }
    if let Some(ref s) = fields.session_id {
        validate_str_scalar("session_id", s, max_len)?;
    }
    if let Some(ref s) = fields.issue_url {
        validate_str_scalar("issue_url", s, max_len)?;
    }
    if let Some(ref s) = fields.release_summary {
        validate_str_scalar("release_summary", s, max_len)?;
    }
    for tag in &fields.tags {
        validate_str_scalar("tags", tag, max_len)?;
    }
    for dep in &fields.depends_on {
        validate_str_scalar("depends_on", dep, max_len)?;
    }
    for dep in &fields.soft_depends_on {
        validate_str_scalar("soft_depends_on", dep, max_len)?;
    }

    if let Some(sev) = fields.severity {
        let effective_type = fields
            .task_type
            .as_deref()
            .map(crate::graph::normalize_node_type)
            .unwrap_or("task");
        if effective_type != "target" {
            return Err(anyhow::Error::new(ValidationError(
                "Field 'severity' is only valid on type: target documents (tasks contribute via edge weight to targets)."
                    .to_string(),
            )));
        }
        if !(0..=4).contains(&sev) {
            return Err(anyhow::Error::new(ValidationError(format!(
                "Invalid severity: {sev}. Must be an integer between 0 and 4 (SEV0–SEV4)."
            ))));
        }
    }
    if let Some(ref status) = fields.status {
        if !crate::graph::is_valid_status(status) {
            return Err(anyhow::Error::new(ValidationError(format!(
                "Invalid status: {status}"
            ))));
        }
        if status == "settling" {
            return Err(anyhow::Error::new(ValidationError(
                "'settling' is a server-managed lifecycle status and cannot be set manually."
                    .to_string(),
            )));
        }
    }
    if let Some(intent) = fields.intent {
        if !crate::graph::is_valid_intent(intent) {
            anyhow::bail!("Invalid intent: {}. Must be between 0 and 4.", intent);
        }
    }
    if let Some(ref effort) = fields.effort {
        if !crate::graph::is_valid_effort(effort) {
            anyhow::bail!(
                "Invalid effort: {}. Expected duration like '1d', '2h', '1w' (minimum '1h'). For size labels like 'S', 'M', 'L', use 'complexity' instead.",
                effort
            );
        }
    }
    if !fields.links.is_empty() {
        let links_val = serde_json::Value::Array(fields.links.clone());
        crate::graph::validate_links_value(&links_val).map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    if let Some(ref w) = fields.worth {
        crate::graph::validate_worth_value(w).map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    if let Some(ref dc) = fields.deadline_class {
        let dc_val = serde_json::Value::String(dc.clone());
        crate::graph::validate_deadline_class_value(&dc_val).map_err(|e| anyhow::anyhow!("{e}"))?;
    }

    // Validate + canonicalize the project slug against polecat.yaml before it
    // is used anywhere (ID prefix, frontmatter). Builtin slugs (`task`,
    // `adhoc-sessions`) pass without a registry; anything else must resolve.
    let project = match fields
        .project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(crate::polecat_config::resolve_project(root, raw)?),
        None => None,
    };

    let id = match fields.id {
        // Explicit ID: sanitize to prevent path traversal, preserving
        // the caller's separator convention (see sanitize_explicit_id).
        Some(explicit_id) => sanitize_explicit_id(&explicit_id),
        None => {
            // Prefix source: use the canonical `project` slug when set so
            // IDs/filenames are namespaced like `aops-<hash>` /
            // `aops-<hash>-<slug>.md`.
            // Fallback when project is missing: literal `"task"` to preserve
            // legacy behaviour for projectless / ad-hoc tasks (yields
            // `task-<hash>` / `task-<hash>-<slug>.md`). The `task_type` field
            // is intentionally NOT used here — it is captured in the
            // frontmatter `type:` field, not the ID prefix.
            let prefix = project.as_deref().unwrap_or("task");
            generate_id(prefix)
        }
    };
    let filename = match fields.filename {
        Some(explicit_filename) => validate_explicit_filename(&explicit_filename)?,
        None => {
            let slug_source = fields.slug.as_deref().unwrap_or(&fields.title);
            generate_filename(&id, slug_source)?
        }
    };

    // Determine subdirectory
    let subdir = fields
        .dir
        .as_ref()
        .map(|d| expand_env_vars(d))
        .unwrap_or_else(|| {
            if let Some(ref p) = project {
                p.clone()
            } else {
                match fields.task_type.as_deref().unwrap_or("task") {
                    "goal" => "goals".to_string(),
                    _ => "tasks".to_string(),
                }
            }
        });

    let dir = root.join(&subdir);
    if !dir.is_dir() {
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("Failed to create directory: {}", dir.display()))?;
    }
    let path = dir.join(&filename);

    if path.exists() {
        anyhow::bail!("Task file already exists: {}", path.display());
    }

    let now = chrono::Utc::now().to_rfc3339();

    // Build YAML frontmatter
    let mut fm = String::from("---\n");
    fm.push_str(&format!("id: {}\n", id));
    fm.push_str(&format!(
        "title: \"{}\"\n",
        yaml_escape_double_quoted(&fields.title)
    ));
    fm.push_str(&format!(
        "type: {}\n",
        fields.task_type.as_deref().unwrap_or("task")
    ));
    fm.push_str(&format!("created: {}\n", now));
    fm.push_str(&format!("modified: {}\n", now));

    fm.push_str(&format!(
        "status: {}\n",
        fields.status.as_deref().unwrap_or("inbox")
    ));

    // #1905: do NOT force a default intent. Only stamp `intent:` when the
    // caller explicitly supplied one. New/swept tasks without a caller-supplied
    // intent are created with NO intent field (left unset/None), so they can
    // be prioritised deliberately rather than inheriting an unwanted P2.
    if let Some(p) = fields.intent {
        fm.push_str(&format!("intent: {}\n", p));
    }

    if let Some(ref parent) = fields.parent {
        fm.push_str(&format!("parent: {}\n", parent));
    }

    if let Some(ref project) = project {
        fm.push_str(&format!("project: {}\n", project));
    }

    if let Some(role) = fields
        .role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        fm.push_str(&format!("role: \"{}\"\n", yaml_escape_double_quoted(role)));
    }

    if !fields.tags.is_empty() {
        fm.push_str("tags:\n");
        for tag in &fields.tags {
            fm.push_str(&format!("  - {}\n", tag));
        }
    }

    if !fields.depends_on.is_empty() {
        fm.push_str("depends_on:\n");
        for dep in &fields.depends_on {
            fm.push_str(&format!("  - {}\n", dep));
        }
    }

    if !fields.soft_depends_on.is_empty() {
        fm.push_str("soft_depends_on:\n");
        for dep in &fields.soft_depends_on {
            fm.push_str(&format!("  - {}\n", dep));
        }
    }

    if let Some(ref assignee) = fields.assignee {
        fm.push_str(&format!("assignee: {}\n", assignee));
    }

    if let Some(ref complexity) = fields.complexity {
        fm.push_str(&format!("complexity: {}\n", complexity));
    }

    if let Some(ref effort) = fields.effort {
        fm.push_str(&format!("effort: {}\n", effort));
    }

    if let Some(ref consequence) = fields.consequence {
        fm.push_str(&format!(
            "consequence: \"{}\"\n",
            yaml_escape_double_quoted(consequence)
        ));
    }

    if let Some(sev) = fields.severity {
        append_severity_field(&mut fm, sev);
    }

    if let Some(ref gt) = fields.goal_type {
        append_goal_type_field(&mut fm, gt);
    }

    if let Some(ref classification) = fields.classification {
        fm.push_str(&format!(
            "classification: \"{}\"\n",
            yaml_escape_double_quoted(classification)
        ));
    }

    if let Some(ref stakeholder) = fields.stakeholder {
        fm.push_str(&format!(
            "stakeholder: \"{}\"\n",
            yaml_escape_double_quoted(stakeholder)
        ));
    }

    if let Some(ref waiting_since) = fields.waiting_since {
        fm.push_str(&format!("waiting_since: {}\n", waiting_since));
    }

    if let Some(ref due) = fields.due {
        fm.push_str(&format!("due: {}\n", due));
    }

    if let Some(ref session_id) = fields.session_id {
        fm.push_str(&format!("session_id: {}\n", session_id));
    }

    if let Some(ref issue_url) = fields.issue_url {
        fm.push_str(&format!("issue_url: {}\n", issue_url));
    }

    if let Some(ref release_summary) = fields.release_summary {
        fm.push_str(&format!(
            "release_summary: \"{}\"\n",
            yaml_escape_double_quoted(release_summary)
        ));
    }

    if !fields.contributes_to.is_empty() {
        let resolved = materialise_edge_inheritance(root, fields.contributes_to);
        if let Ok(yaml) = serde_yaml::to_string(&resolved) {
            fm.push_str("contributes_to:\n");
            for line in yaml.trim_start_matches("---\n").lines() {
                if !line.is_empty() {
                    fm.push_str(&format!("  {}\n", line));
                }
            }
        }
    }

    if !fields.links.is_empty() {
        let mut cleaned_links = fields.links;
        strip_dead_set_by_from_links(&mut cleaned_links);
        if let Ok(yaml) = serde_yaml::to_string(&cleaned_links) {
            fm.push_str("links:\n");
            for line in yaml.trim_start_matches("---\n").lines() {
                if !line.is_empty() {
                    fm.push_str(&format!("  {}\n", line));
                }
            }
        }
    }

    if let Some(ref w) = fields.worth {
        if let Ok(yaml) = serde_yaml::to_string(w) {
            let s = yaml.trim_start_matches("---\n").trim();
            fm.push_str(&format!("worth: {}\n", s));
        }
    }

    if let Some(ref dc) = fields.deadline_class {
        fm.push_str(&format!("deadline_class: {}\n", dc));
    }

    fm.push_str("---\n\n");

    let body = fields
        .body
        .unwrap_or_else(|| format!("# {}\n", fields.title));
    fm.push_str(&body);
    fm.push('\n');

    validate_frontmatter_before_write(&fm)?;
    atomic_write_file(&path, &fm, "create_task")
        .with_context(|| format!("Failed to write task file: {}", path.display()))?;

    let commit_msg = format!("create(task): {} - {}", id, fields.title);
    let _ = git_commit_file(&path, &commit_msg);

    Ok(path)
}

/// Fields for instantiating a template task via `claim_task`.
#[derive(Debug, Clone, Default)]
pub struct TemplateInstanceFields {
    /// Title of the template — used to derive the instance title (appends date) and slug.
    pub template_title: String,
    /// Markdown body from the template (without frontmatter).
    pub template_body: String,
    /// Tags inherited from the template.
    pub tags: Vec<String>,
    /// Intent inherited from the template.
    pub intent: Option<i32>,
    /// Project inherited from the template frontmatter.
    pub project: Option<String>,
    /// Parent inherited from the template frontmatter.
    pub parent: Option<String>,
    /// Consequence inherited from the template frontmatter.
    pub consequence: Option<String>,
    /// Contributes_to inherited from the template frontmatter.
    pub contributes_to: Vec<serde_json::Value>,
    /// Depends_on inherited from the template frontmatter.
    pub depends_on: Vec<String>,
    /// Soft_depends_on inherited from the template frontmatter.
    pub soft_depends_on: Vec<String>,
    /// Goal_type inherited from the template frontmatter.
    pub goal_type: Option<String>,
    /// Severity inherited from the template frontmatter.
    pub severity: Option<i32>,
    /// Stakeholder inherited from the template frontmatter.
    pub stakeholder: Option<String>,
    /// The template task ID (written as `template_id:` for back-reference).
    pub template_id: String,
    /// Assignee inherited from the template (optional).
    pub assignee: Option<String>,
}

/// Create a datestamped task instance from a template.
///
/// Instance naming: `<template-slug>-<YYYYMMDD>-<HHMMSS>-<host>.md`
///
/// The instance inherits the template body and metadata but gets its own
/// `id`, `status: inbox`, `created`, `modified`, and a `template_id` back-reference.
/// The template file is not modified.
pub fn claim_template_instance(root: &Path, fields: TemplateInstanceFields) -> Result<PathBuf> {
    let max_len = max_frontmatter_scalar_len();
    validate_str_scalar("template_title", &fields.template_title, max_len)?;
    validate_str_scalar("template_id", &fields.template_id, max_len)?;
    if let Some(ref s) = fields.assignee {
        validate_str_scalar("assignee", s, max_len)?;
    }
    if let Some(ref s) = fields.consequence {
        validate_str_scalar("consequence", s, max_len)?;
    }
    if let Some(ref s) = fields.stakeholder {
        validate_str_scalar("stakeholder", s, max_len)?;
    }
    if let Some(ref s) = fields.project {
        validate_str_scalar("project", s, max_len)?;
    }
    if let Some(ref s) = fields.parent {
        validate_str_scalar("parent", s, max_len)?;
    }
    for tag in &fields.tags {
        validate_str_scalar("tags", tag, max_len)?;
    }
    for dep in &fields.depends_on {
        validate_str_scalar("depends_on", dep, max_len)?;
    }
    for dep in &fields.soft_depends_on {
        validate_str_scalar("soft_depends_on", dep, max_len)?;
    }

    // Validate + canonicalize the inherited project slug against polecat.yaml,
    // same as every other path that writes an explicit `project:` value. A
    // template whose slug was deregistered/renamed must fail here rather than
    // stamping the stale value onto every future instance; the
    // fm-unregistered-project lint rule surfaces such templates ahead of time.
    let project = match fields
        .project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(crate::polecat_config::resolve_project(root, raw)?),
        None => None,
    };

    let now = chrono::Utc::now();
    // The slug/title date names a *local calendar day* — a
    // stored instant is UTC, but the datestamp a human reads on a filename
    // must reflect their local clock, or a run in the first ~10 hours of a
    // Brisbane (UTC+10) day is misdated to the previous day. Convert to
    // local time before formatting; `now`/`created_at` below stay UTC.
    let local_now = chrono::Local::now();
    let date_str = local_now.format("%Y%m%d").to_string();
    let time_str = local_now.format("%H%M%S").to_string();

    // Derive hostname: try env vars then /etc/hostname, fall back to "local".
    let raw_host = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("HOST"))
        .or_else(|_| std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()))
        .unwrap_or_else(|_| "local".to_string());
    let host = sanitize_prefix(&raw_host);
    // Use floor_char_boundary to safely truncate multi-byte host strings.
    let host_truncated = &host[..host.floor_char_boundary(12)];

    let template_slug_full = slugify(&fields.template_title);
    // Reserve room for "-YYYYMMDD-HHMMSS-<host12>" suffix (~29 chars) so the
    // full instance_id stays comfortably under 100 characters.
    let template_slug = truncate_slug(&template_slug_full, 60);
    let instance_id = format!(
        "{}-{}-{}-{}",
        template_slug, date_str, time_str, host_truncated
    );
    let filename = format!("{}.md", instance_id);

    let tasks_dir = root.join("tasks");
    let dir = if tasks_dir.is_dir() {
        tasks_dir
    } else {
        root.to_path_buf()
    };
    let path = dir.join(&filename);

    if path.exists() {
        anyhow::bail!("Instance file already exists: {}", path.display());
    }

    let created_at = now.to_rfc3339();
    let instance_title = format!(
        "{} — {}",
        fields.template_title,
        local_now.format("%Y-%m-%d")
    );

    let mut fm = String::from("---\n");
    fm.push_str(&format!("id: {}\n", instance_id));
    fm.push_str(&format!(
        "title: \"{}\"\n",
        yaml_escape_double_quoted(&instance_title)
    ));
    fm.push_str("type: task\n");
    fm.push_str("status: in_progress\n");
    // #1905: do NOT force a default intent. Mirror create_task — only stamp
    // `intent:` when a value is explicitly supplied (copied from the template).
    // Template instances with no curated intent are created with NO intent
    // field so they remain distinct from an explicit P2/P3 at read time.
    if let Some(p) = fields.intent {
        fm.push_str(&format!("intent: {}\n", p));
    }

    if let Some(ref parent) = fields.parent {
        fm.push_str(&format!("parent: {}\n", parent));
    }

    if let Some(ref project) = project {
        fm.push_str(&format!("project: {}\n", project));
    }

    if let Some(ref consequence) = fields.consequence {
        fm.push_str(&format!(
            "consequence: \"{}\"\n",
            yaml_escape_double_quoted(consequence)
        ));
    }

    if !fields.contributes_to.is_empty() {
        let resolved = materialise_edge_inheritance(root, fields.contributes_to);
        if let Ok(yaml) = serde_yaml::to_string(&resolved) {
            fm.push_str("contributes_to:\n");
            for line in yaml.trim_start_matches("---\n").lines() {
                if !line.is_empty() {
                    fm.push_str(&format!("  {}\n", line));
                }
            }
        }
    }

    if !fields.depends_on.is_empty() {
        fm.push_str("depends_on:\n");
        for dep in &fields.depends_on {
            fm.push_str(&format!("  - {}\n", dep));
        }
    }

    if !fields.soft_depends_on.is_empty() {
        fm.push_str("soft_depends_on:\n");
        for dep in &fields.soft_depends_on {
            fm.push_str(&format!("  - {}\n", dep));
        }
    }

    if let Some(ref goal_type) = fields.goal_type {
        fm.push_str(&format!("goal_type: {}\n", goal_type));
    }

    if let Some(severity) = fields.severity {
        fm.push_str(&format!("severity: {}\n", severity));
    }

    if let Some(ref stakeholder) = fields.stakeholder {
        fm.push_str(&format!(
            "stakeholder: \"{}\"\n",
            yaml_escape_double_quoted(stakeholder)
        ));
    }

    fm.push_str(&format!(
        "template_id: \"{}\"\n",
        yaml_escape_double_quoted(&fields.template_id)
    ));
    fm.push_str(&format!("created: {}\n", created_at));
    fm.push_str(&format!("modified: {}\n", created_at));

    if !fields.tags.is_empty() {
        fm.push_str("tags:\n");
        for tag in &fields.tags {
            fm.push_str(&format!("  - {}\n", tag));
        }
    }

    if let Some(ref assignee) = fields.assignee {
        fm.push_str(&format!(
            "assignee: \"{}\"\n",
            yaml_escape_double_quoted(assignee)
        ));
    }

    fm.push_str("---\n\n");
    fm.push_str(&fields.template_body);
    if !fields.template_body.ends_with('\n') {
        fm.push('\n');
    }

    validate_frontmatter_before_write(&fm)?;
    atomic_write_file(&path, &fm, "instantiate_template")
        .with_context(|| format!("Failed to write instance file: {}", path.display()))?;

    let commit_msg = format!(
        "instantiate(template): {} - {}",
        instance_id, fields.template_title
    );
    let _ = git_commit_file(&path, &commit_msg);

    Ok(path)
}

/// Create a new memory file with YAML frontmatter.
///
/// Returns the path to the created file. Creates the `memories/` subdirectory
/// if it doesn't exist.
pub fn create_memory(root: &Path, fields: MemoryFields) -> Result<PathBuf> {
    if let Some(ref dir) = fields.dir {
        if !is_safe_relative_path(dir) {
            anyhow::bail!("Invalid dir path: must be relative and cannot contain '..'");
        }
    }
    if let Some(ref project) = fields.project {
        if !is_safe_relative_path(project) {
            anyhow::bail!("Invalid project path: must be relative and cannot contain '..'");
        }
    }
    if let Some(c) = fields.confidence {
        if !(0.0..=1.0).contains(&c) {
            anyhow::bail!("confidence must be between 0.0 and 1.0, got {}", c);
        }
    }

    let max_len = max_frontmatter_scalar_len();
    if let Some(ref s) = fields.memory_type {
        validate_str_scalar("memory_type", s, max_len)?;
    }
    if let Some(ref s) = fields.source {
        validate_str_scalar("source", s, max_len)?;
    }
    if let Some(ref s) = fields.supersedes {
        validate_str_scalar("supersedes", s, max_len)?;
    }
    if let Some(ref s) = fields.project {
        validate_str_scalar("project", s, max_len)?;
    }
    for tag in &fields.tags {
        validate_str_scalar("tags", tag, max_len)?;
    }

    // Validation
    let mem_type = fields.memory_type.as_deref().unwrap_or("knowledge");
    let canonical_mem_type = crate::graph::try_normalize_node_type(mem_type).ok_or_else(|| {
        anyhow::anyhow!(
            "Invalid memory type '{}'; valid primitives: {}",
            mem_type,
            crate::graph::VALID_NODE_TYPES.join(", ")
        )
    })?;

    let id = match fields.id {
        Some(explicit_id) => sanitize_explicit_id(&explicit_id),
        None => generate_id("mem"),
    };
    let filename = match fields.filename {
        Some(explicit_filename) => validate_explicit_filename(&explicit_filename)?,
        None => {
            let slug_source = fields.slug.as_deref().unwrap_or(&fields.title);
            generate_filename(&id, slug_source)?
        }
    };

    // Determine subdirectory
    let subdir = fields
        .dir
        .as_ref()
        .map(|d| expand_env_vars(d))
        .unwrap_or_else(|| {
            if let Some(ref p) = fields.project {
                p.clone()
            } else {
                "memories".to_string()
            }
        });

    // Create subdirectory if needed
    let dir = root.join(&subdir);
    if !dir.is_dir() {
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("Failed to create directory: {}", dir.display()))?;
    }
    let path = dir.join(&filename);

    if path.exists() {
        anyhow::bail!("Memory file already exists: {}", path.display());
    }

    let now = chrono::Utc::now().to_rfc3339();

    // Build YAML frontmatter
    let mut fm = String::from("---\n");
    fm.push_str(&format!("id: {}\n", id));
    fm.push_str(&format!(
        "title: \"{}\"\n",
        yaml_escape_double_quoted(&fields.title)
    ));
    fm.push_str(&format!("type: {}\n", canonical_mem_type));
    if let Some(ref p) = fields.project {
        fm.push_str(&format!("project: {}\n", p));
    }
    fm.push_str(&format!("created: {}\n", now));
    fm.push_str(&format!("modified: {}\n", now));

    if !fields.tags.is_empty() {
        fm.push_str("tags:\n");
        for tag in &fields.tags {
            fm.push_str(&format!("  - {}\n", tag));
        }
    }

    if let Some(ref source) = fields.source {
        fm.push_str(&format!(
            "source: \"{}\"\n",
            yaml_escape_double_quoted(source)
        ));
    }

    if let Some(c) = fields.confidence {
        fm.push_str(&format!("confidence: {}\n", c));
    }

    if let Some(ref s) = fields.supersedes {
        fm.push_str(&format!(
            "supersedes: \"{}\"\n",
            yaml_escape_double_quoted(s)
        ));
    }

    fm.push_str("---\n\n");

    let body = fields
        .body
        .unwrap_or_else(|| format!("# {}\n", fields.title));
    validate_primitive_body_size(canonical_mem_type, &body)?;
    fm.push_str(&body);
    fm.push('\n');

    validate_frontmatter_before_write(&fm)?;
    atomic_write_file(&path, &fm, "create_memory")
        .with_context(|| format!("Failed to write memory file: {}", path.display()))?;

    let commit_msg = format!("create(memory): {} - {}", id, fields.title);
    let _ = git_commit_file(&path, &commit_msg);

    Ok(path)
}

// =========================================================================
// `inherits_from:` edge resolution (one-time copy at creation)
// =========================================================================

/// Locate a markdown file in the PKB by node ID.
///
/// Scans the PKB directory for a file whose frontmatter `id` matches `node_id`,
/// or whose filename stem (with `.md` stripped) equals `node_id`. Returns the
/// first match. Used to resolve `inherits_from:` references on edge YAML.
fn find_node_file(pkb_root: &Path, node_id: &str) -> Option<PathBuf> {
    // Fast path: try common locations by stem before scanning the whole tree.
    for sub in &["tasks", "projects", "goals", "notes", "memories", ""] {
        let candidate = if sub.is_empty() {
            pkb_root.join(format!("{}.md", node_id))
        } else {
            pkb_root.join(sub).join(format!("{}.md", node_id))
        };
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    // Slow path: scan the PKB and match by frontmatter id or filename stem.
    for path in crate::pkb::scan_directory(pkb_root) {
        // Match by stem prefix (e.g. "item-abc123-some-title.md" -> "item-abc123" or "item_abc123_some_title.md")
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            if stem == node_id
                || stem.starts_with(&format!("{}-", node_id))
                || stem.starts_with(&format!("{}_", node_id))
            {
                return Some(path);
            }
        }
        // Match by frontmatter id
        if let Some(doc) = crate::pkb::parse_file(&path) {
            if let Some(fm) = doc.frontmatter.as_ref() {
                if fm.get("id").and_then(|v| v.as_str()) == Some(node_id) {
                    return Some(path);
                }
            }
        }
    }

    None
}

/// Read a prototype node's `edge_template` map (if any).
///
/// Returns `None` if the prototype file cannot be located or has no
/// `edge_template` mapping. Type is not enforced (any node can declare
/// an `edge_template`) so that prototypes can be promoted/demoted without
/// rewriting referencing edges.
fn read_edge_template(
    pkb_root: &Path,
    prototype_id: &str,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let path = find_node_file(pkb_root, prototype_id)?;
    let doc = crate::pkb::parse_file(&path)?;
    let fm = doc.frontmatter?;
    let tmpl = fm.get("edge_template")?.as_object()?.clone();
    Some(tmpl)
}

/// Edge fields that may be inherited from a prototype's `edge_template`.
///
/// Per spec §2.5: `weight`/`stated_weight`, `consequence`, `goal_type`,
/// `severity`, `justification`/`why`. Resolution order: instance > template.
const EDGE_TEMPLATE_FIELDS: &[&str] = &[
    "weight",
    "stated_weight",
    "consequence",
    "goal_type",
    "severity",
    "justification",
    "why",
];

/// Materialise `inherits_from:` references on `contributes_to` edges.
///
/// For each edge with `inherits_from: <prototype-id>`, fetches the prototype's
/// `edge_template` map and copies any field listed in [`EDGE_TEMPLATE_FIELDS`]
/// onto the edge — but only if the edge does NOT already declare that field
/// (instance > template). The `inherits_from:` key is preserved on the edge as
/// a provenance breadcrumb (it is NOT a live reference).
///
/// Resolution is one-time at write time. Subsequent edits to the prototype's
/// `edge_template` will NOT retroactively rewrite edges that have already
/// been materialised.
///
/// Edges without `inherits_from:` and edges whose prototype cannot be located
/// pass through unchanged. Resolution failures are silent (the edge is left
/// as-is) — validation is the caller's job.
pub fn materialise_edge_inheritance(
    pkb_root: &Path,
    edges: Vec<serde_json::Value>,
) -> Vec<serde_json::Value> {
    edges
        .into_iter()
        .map(|edge| materialise_one_edge(pkb_root, edge))
        .collect()
}

fn materialise_one_edge(pkb_root: &Path, edge: serde_json::Value) -> serde_json::Value {
    let mut obj = match edge {
        serde_json::Value::Object(m) => m,
        other => return other,
    };

    let prototype_id = match obj.get("inherits_from").and_then(|v| v.as_str()) {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => return serde_json::Value::Object(obj),
    };

    let template = match read_edge_template(pkb_root, &prototype_id) {
        Some(t) => t,
        None => return serde_json::Value::Object(obj),
    };

    // Treat `weight` and `stated_weight` as the same field for the
    // override check (and likewise `justification`/`why`).
    let weight_set = obj.contains_key("weight") || obj.contains_key("stated_weight");
    let justification_set = obj.contains_key("justification") || obj.contains_key("why");

    for (key, value) in template.iter() {
        if !EDGE_TEMPLATE_FIELDS.contains(&key.as_str()) {
            continue;
        }
        let already_set = match key.as_str() {
            "weight" | "stated_weight" => weight_set,
            "justification" | "why" => justification_set,
            other => obj.contains_key(other),
        };
        if already_set {
            continue;
        }
        obj.insert(key.clone(), value.clone());
    }

    serde_json::Value::Object(obj)
}

/// Default maximum character length for scalar string values in frontmatter.
/// Frontmatter is reserved for concise metadata (e.g. status, tags, dates, IDs);
/// long prose and multi-paragraph content belongs in the markdown document body.
pub const DEFAULT_MAX_FRONTMATTER_SCALAR_LEN: usize = 500;

thread_local! {
    static THREAD_MAX_FRONTMATTER_SCALAR_LEN: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Return the active maximum character length for scalar string values in frontmatter.
/// Reads from a thread-local scoped override if active (via [`with_max_frontmatter_scalar_len`]),
/// then from the `MEM_MAX_FRONTMATTER_SCALAR_LEN` environment variable if set,
/// falling back to [`DEFAULT_MAX_FRONTMATTER_SCALAR_LEN`].
pub fn max_frontmatter_scalar_len() -> usize {
    THREAD_MAX_FRONTMATTER_SCALAR_LEN.with(|c| {
        if let Some(val) = c.get() {
            return val;
        }
        std::env::var("MEM_MAX_FRONTMATTER_SCALAR_LEN")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(DEFAULT_MAX_FRONTMATTER_SCALAR_LEN)
    })
}

/// Run a closure with a thread-scoped override for the maximum frontmatter scalar length.
/// This allows tests and specific operations to configure custom thresholds without
/// mutating process-global environment variables across concurrent threads.
pub fn with_max_frontmatter_scalar_len<F, R>(max_len: usize, f: F) -> R
where
    F: FnOnce() -> R,
{
    struct ResetGuard(Option<usize>);
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            THREAD_MAX_FRONTMATTER_SCALAR_LEN.with(|c| c.set(self.0));
        }
    }

    let prev = THREAD_MAX_FRONTMATTER_SCALAR_LEN.with(|c| {
        let prev = c.get();
        c.set(Some(max_len));
        prev
    });
    let _guard = ResetGuard(prev);
    f()
}

/// Validate that a single scalar string field does not exceed `max_len`.
/// Returns an error explicitly directing longer prose to the markdown body.
pub fn validate_str_scalar(field_name: &str, s: &str, max_len: usize) -> Result<()> {
    let char_count = s.chars().count();
    if char_count > max_len {
        return Err(ValidationError(format!(
            "Frontmatter field '{}' value is too long ({} characters, maximum is {}). \
             Frontmatter is reserved for concise metadata; write longer prose to the document body.",
            field_name, char_count, max_len
        ))
        .into());
    }
    Ok(())
}

/// Recursively validate that all scalar strings in a JSON value do not exceed `max_len`.
/// Returns a descriptive error directing longer prose to the markdown body if exceeded.
pub fn validate_scalar_lengths(key: &str, val: &serde_json::Value, max_len: usize) -> Result<()> {
    match val {
        serde_json::Value::String(s) => validate_str_scalar(key, s, max_len)?,
        serde_json::Value::Array(arr) => {
            for item in arr {
                validate_scalar_lengths(key, item, max_len)?;
            }
        }
        serde_json::Value::Object(map) => {
            for (sub_k, item) in map {
                validate_scalar_lengths(&format!("{}.{}", key, sub_k), item, max_len)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Keys that belong in the markdown body, not YAML frontmatter.
/// If any of these appear in `updates`, they update the body section instead of frontmatter.
pub(crate) const FRONTMATTER_EXCLUDED_KEYS: &[&str] = &["body", "content"];

/// Classification of raw YAML frontmatter in a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RawFrontmatter {
    /// No leading frontmatter delimiter at all (safe to treat as plain markdown).
    None,
    /// Well-formed frontmatter block enclosed between opening and closing `---` delimiters.
    Present(String),
    /// File opens with `---` on line 1, but has no valid closing `---` delimiter line
    /// (e.g. malformed terminator `---# Title`, or EOF without closing delimiter).
    Unterminated,
}

/// Extract the raw YAML text of a document's frontmatter block — the lines
/// between the opening `---` (which must be the very first line, modulo a BOM)
/// and the next line that is exactly `---`.
///
/// Distinguishes between:
/// - `RawFrontmatter::None` when the file has no leading `---` delimiter (safe).
/// - `RawFrontmatter::Present(raw)` when enclosed by a valid closing `---` line.
/// - `RawFrontmatter::Unterminated` when the file opens with `---` but has no valid closing `---` line.
///
/// Used by `update_document` and other writers to tell the difference between
/// "genuinely no frontmatter" and "frontmatter that failed to parse / has malformed terminator"
/// so the latter fails loud instead of being silently clobbered (Bug 1).
fn extract_raw_frontmatter(content: &str) -> RawFrontmatter {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut lines = content.lines();
    match lines.next() {
        Some(first) if first.trim_end() == "---" => {}
        _ => return RawFrontmatter::None,
    }
    let mut block = String::new();
    for line in lines {
        if line.trim_end() == "---" {
            return RawFrontmatter::Present(block);
        }
        block.push_str(line);
        block.push('\n');
    }
    // Opening delimiter existed, but no closing delimiter found.
    RawFrontmatter::Unterminated
}

/// Scan raw frontmatter for the first duplicated top-level mapping key.
///
/// Top-level keys begin at column 0 (no indentation); indented lines are list
/// items or nested-map values and are ignored, as are comments and list dashes.
/// A duplicate column-0 key is the fingerprint of git's default line merge of
/// two conflicting task files — it interleaves both sides' frontmatter into
/// doubled keys with no conflict markers. Returns the offending key, or `None`.
fn first_duplicate_top_level_key(raw: &str) -> Option<String> {
    let mut seen = std::collections::HashSet::new();
    for line in raw.lines() {
        let first = match line.as_bytes().first() {
            Some(b) => *b,
            None => continue,
        };
        // Only column-0, non-comment, non-list-item lines can be top-level keys.
        if first.is_ascii_whitespace() || first == b'#' || first == b'-' {
            continue;
        }
        let trimmed = line.trim_end();
        let sep = trimmed.find(": ").or_else(|| {
            if trimmed.ends_with(':') {
                Some(trimmed.len() - 1)
            } else {
                None
            }
        });
        if let Some(idx) = sep {
            let key = trimmed[..idx].trim();
            // Skip prose-ish "keys" containing spaces (e.g. a stray sentence).
            if key.is_empty() || key.contains(char::is_whitespace) {
                continue;
            }
            if !seen.insert(key.to_string()) {
                return Some(key.to_string());
            }
        }
    }
    None
}

/// Update frontmatter fields in an existing document file.
///
fn frontmatter_status_is_settling(fm: &serde_json::Map<String, serde_json::Value>) -> bool {
    fm.get("status")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.trim() == "settling")
}

fn file_content_status_is_settling(content: &str) -> bool {
    let RawFrontmatter::Present(raw) = extract_raw_frontmatter(content) else {
        return false;
    };
    if raw.trim().is_empty() {
        return false;
    }
    match serde_yaml::from_str::<serde_json::Value>(&raw) {
        Ok(serde_json::Value::Object(map)) => frontmatter_status_is_settling(&map),
        Ok(_) => false,
        Err(_) => raw.lines().any(|line| {
            let trimmed = line.trim();
            trimmed == "status: settling"
                || trimmed == "status: \"settling\""
                || trimmed == "status: 'settling'"
        }),
    }
}

fn settling_lock_error(path: &Path) -> anyhow::Error {
    anyhow::Error::new(ValidationError(format!(
        "Task at {} is currently settling (release verification in flight) and is locked against mutations until settlement resolves.",
        path.display()
    )))
}

pub(crate) fn read_status_from_file(path: &Path) -> Result<Option<String>> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read: {}", path.display()))?;
    if let RawFrontmatter::Present(raw) = extract_raw_frontmatter(&content) {
        if !raw.trim().is_empty() {
            if let Ok(serde_json::Value::Object(map)) =
                serde_yaml::from_str::<serde_json::Value>(&raw)
            {
                return Ok(map
                    .get("status")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()));
            }
        }
    }
    Ok(None)
}

#[derive(Debug)]
pub(crate) struct WritableFrontmatterPreflight {
    pub(crate) status: Option<String>,
    pub(crate) verdict_id: Option<String>,
}

fn parse_writable_frontmatter(
    path: &Path,
    content: &str,
) -> Result<(serde_json::Map<String, serde_json::Value>, String)> {
    use gray_matter::engine::YAML;
    use gray_matter::Matter;

    let matter = Matter::<YAML>::new();
    let result = matter.parse(content);

    let mut fm: serde_json::Map<String, serde_json::Value> = result
        .data
        .as_ref()
        .and_then(|d| d.deserialize::<serde_json::Value>().ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    // Bug 1: refuse to clobber unparseable or unterminated frontmatter.
    //
    // gray_matter silently yields `data: None` when the frontmatter block is
    // invalid YAML — most commonly duplicate keys produced by a line-based
    // merge of two task files (e.g. `status: ready` + `status: cancelled`), OR
    // when the frontmatter terminator is malformed (e.g. `---# Title`).
    // The old code then fell back to an EMPTY map and rewrote the file with
    // only the fields the caller was changing, destroying id/title/type/
    // depends_on/parent/tags. Detect "has an unterminated frontmatter block" or
    // "has a non-empty frontmatter block but it didn't parse" and fail loud instead
    // of writing a destructive subset.
    if fm.is_empty() {
        match extract_raw_frontmatter(content) {
            RawFrontmatter::Unterminated => {
                anyhow::bail!(
                    "Refusing to update {}: frontmatter opens with '---' but has no valid closing \
                     '---' delimiter (e.g. malformed or glued terminator). Restore the frontmatter \
                     from server truth (or fix it by hand) before updating — writing now would destroy \
                     id/title/type and other fields.",
                    path.display()
                );
            }
            RawFrontmatter::Present(raw) => {
                if !raw.trim().is_empty() {
                    // Duplicate top-level keys are the canonical recurrence: git's
                    // default line merge of two task files interleaves both sides'
                    // frontmatter into doubled keys (e.g. `status: ready` +
                    // `status: cancelled`). serde_yaml would silently take the last
                    // value — potentially the WRONG side of the conflict — so we
                    // refuse outright and let a human restore from server truth.
                    if let Some(dup) = first_duplicate_top_level_key(&raw) {
                        anyhow::bail!(
                            "Refusing to update {}: frontmatter has a duplicate top-level key '{}', \
                             which usually means a bad line-based merge of two task files. Restore the \
                             frontmatter from server truth (or fix it by hand) before updating — writing \
                             now would silently resolve the conflict and could drop fields.",
                            path.display(),
                            dup
                        );
                    }
                    match serde_yaml::from_str::<serde_json::Value>(&raw) {
                        // gray_matter choked but serde_yaml can parse it — recover
                        // the full map so the round-trip preserves every key. This
                        // heals legacy single-value issues (e.g. a folded embedded
                        // newline) without losing id/title/type.
                        Ok(serde_json::Value::Object(map)) if !map.is_empty() => {
                            fm = map;
                        }
                        // Genuinely empty / comment-only frontmatter — nothing to
                        // lose, proceed with the (empty) map.
                        Ok(serde_json::Value::Null) | Ok(serde_json::Value::Object(_)) => {}
                        // Frontmatter is a scalar/array, not a mapping — refuse.
                        Ok(_) => {
                            anyhow::bail!(
                                "Refusing to update {}: existing frontmatter is not a key/value mapping. \
                                 Fix the frontmatter by hand before updating.",
                                path.display()
                            );
                        }
                        // Real parse failure (bad indentation, unclosed flow, …).
                        Err(e) => {
                            anyhow::bail!(
                                "Refusing to update {}: existing frontmatter could not be parsed ({}). \
                                 Restore the frontmatter from server truth (or fix it by hand) before \
                                 updating — writing now would destroy id/title/type and other fields.",
                                path.display(),
                                e
                            );
                        }
                    }
                }
            }
            RawFrontmatter::None => {}
        }
    }

    Ok((fm, result.content))
}

pub(crate) fn preflight_check_writable_non_settling(
    path: &Path,
) -> Result<WritableFrontmatterPreflight> {
    with_path_lock(path, || {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read: {}", path.display()))?;
        let (fm, _) = parse_writable_frontmatter(path, &content)?;
        if frontmatter_status_is_settling(&fm) {
            return Err(settling_lock_error(path));
        }
        let status = fm
            .get("status")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let verdict_id = fm
            .get("verdict_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        Ok(WritableFrontmatterPreflight { status, verdict_id })
    })
}

fn retire_active_verdict(fm: &mut serde_json::Map<String, serde_json::Value>) {
    let Some(old_vid) = fm
        .get("verdict_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
    else {
        return;
    };

    let mut history: Vec<String> = match fm.get("verdict_history") {
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Vec::new()
            } else {
                vec![trimmed.to_string()]
            }
        }
        _ => Vec::new(),
    };

    if !history.iter().any(|h| h == &old_vid) {
        history.push(old_vid);
    }

    fm.insert("verdict_history".to_string(), serde_json::json!(history));
    fm.remove("verdict_id");
}

pub(crate) fn ensure_not_settling_on_disk(path: &Path) -> Result<()> {
    with_path_lock(path, || {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read: {}", path.display()))?;
        if file_content_status_is_settling(&content) {
            return Err(settling_lock_error(path));
        }
        Ok(())
    })
}

/// Reads the file, patches the YAML frontmatter, and rewrites it.
/// Auto-sets `modified` timestamp on every update.
/// Works for tasks, memories, and all document types.
///
/// Special handling: if `updates` contains a `body` or `content` key, the value
/// is written to the markdown body section (after `---`) rather than frontmatter.
pub fn update_document(path: &Path, updates: HashMap<String, serde_json::Value>) -> Result<()> {
    with_path_lock(path, || {
        update_document_inner(path, updates, None, false, false)
    })
}

/// Internal helper for `release_task` / `complete_task` / `update_task` to atomically
/// update frontmatter and stamp an immutable `verdict_id` (only when unset or matching),
/// while rejecting mutations on tasks currently in `settling`.
pub(crate) fn update_document_with_verdict(
    path: &Path,
    updates: HashMap<String, serde_json::Value>,
    verdict_id: Option<&str>,
) -> Result<()> {
    with_path_lock(path, || {
        update_document_inner(path, updates, verdict_id, false, false)
    })
}

/// Internal helper strictly for `handle_release_task` Phase 2 to transition a non-settling
/// task into `status: "settling"`. Rejects tasks already in `settling` under `with_path_lock`.
pub(crate) fn update_document_with_verdict_allow_internal(
    path: &Path,
    updates: HashMap<String, serde_json::Value>,
    verdict_id: Option<&str>,
) -> Result<()> {
    with_path_lock(path, || {
        update_document_inner(path, updates, verdict_id, true, false)
    })
}

/// Internal helper strictly for detached settlement (`execute_background_settlement` and
/// remand recovery) to settle (`settling -> done`) or remand (`settling -> in_progress`).
pub(crate) fn update_document_from_settling(
    path: &Path,
    updates: HashMap<String, serde_json::Value>,
    verdict_id: Option<&str>,
) -> Result<()> {
    with_path_lock(path, || {
        update_document_inner(path, updates, verdict_id, false, true)
    })
}

fn update_document_inner(
    path: &Path,
    updates: HashMap<String, serde_json::Value>,
    verdict_id: Option<&str>,
    allow_new_settling: bool,
    allow_from_settling: bool,
) -> Result<()> {
    let stamp_verdict = verdict_id.map(str::trim).filter(|s| !s.is_empty());
    if updates.is_empty() && stamp_verdict.is_none() {
        return Ok(());
    }

    if let Some(links_val) = updates.get("links") {
        crate::graph::validate_links_value(links_val)
            .map_err(|e| anyhow::Error::new(ValidationError(e)))?;
    }
    if let Some(worth_val) = updates.get("worth") {
        crate::graph::validate_worth_value(worth_val)
            .map_err(|e| anyhow::Error::new(ValidationError(e)))?;
    }
    if let Some(dc_val) = updates.get("deadline_class") {
        crate::graph::validate_deadline_class_value(dc_val)
            .map_err(|e| anyhow::Error::new(ValidationError(e)))?;
    }

    let content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read: {}", path.display()))?;

    let (mut fm, existing_body) = parse_writable_frontmatter(path, &content)?;
    let old_status = fm
        .get("status")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    // `blocked` is no longer a valid writable status. It is computed via `depends_on`.
    if !allow_from_settling && frontmatter_status_is_settling(&fm) {
        return Err(settling_lock_error(path));
    }
    if allow_from_settling && !frontmatter_status_is_settling(&fm) {
        return Err(anyhow::Error::new(ValidationError(format!(
            "Task at {} is not in 'settling' status (found '{}') and cannot be settled via update_document_from_settling.",
            path.display(),
            fm.get("status").and_then(|v| v.as_str()).unwrap_or("<unset>")
        ))));
    }

    // Preserve old `id` in `alias` when a node's `id` is renamed via update
    // (unless the caller explicitly sets `alias`/`aliases`).
    let renamed_old_id = updates
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|new_id| {
            fm.get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|old_id| !old_id.is_empty() && *old_id != new_id)
                .map(String::from)
        });

    let effective_type = updates
        .get("type")
        .and_then(|v| v.as_str())
        .or_else(|| fm.get("type").and_then(|v| v.as_str()))
        .map(crate::graph::normalize_node_type);

    // Apply updates, routing body/content keys to the markdown body instead of frontmatter
    let mut new_body_text: Option<String> = None;
    for (key, value) in &updates {
        if FRONTMATTER_EXCLUDED_KEYS.contains(&key.as_str()) {
            // Prefer "body" over "content" if both are provided
            if key == "body" || new_body_text.is_none() {
                new_body_text = value.as_str().map(|s| s.to_string());
            }
            continue;
        }

        // Validate scalar lengths for all frontmatter fields except title (titles have no length limit)
        if key != "title" {
            validate_scalar_lengths(key, value, max_frontmatter_scalar_len())?;
        }

        // Validation for updated fields
        validate_update_field_with_options(key, value, allow_new_settling)
            .map_err(|e| anyhow::Error::new(ValidationError(e)))?;

        if key == "severity" && !value.is_null() && effective_type != Some("target") {
            return Err(anyhow::Error::new(ValidationError(
                "Field 'severity' is only valid on type: target documents (tasks contribute via edge weight to targets)."
                    .to_string(),
            )));
        }

        if key == "status" {
            if let Some(s) = value.as_str() {
                // Check for backwards transition
                if let Some(old_status) = fm.get("status").and_then(|v| v.as_str()) {
                    let old_rank = crate::graph::status_rank(old_status);
                    let new_rank = crate::graph::status_rank(s);
                    if new_rank >= 0 && old_rank >= 0 && new_rank < old_rank {
                        // Backwards transition — we allow it but log a warning.
                        tracing::warn!(
                            "Backwards status transition detected: {} -> {}",
                            old_status,
                            s
                        );
                    }
                }
            }
        }

        if value.is_null() {
            fm.remove(key);
        } else if key == "contributes_to" {
            // Materialise `inherits_from:` edge inheritance at write time (one-time copy).
            // Infer pkb_root from the file path: <pkb_root>/<subdir>/<file.md>.
            let pkb_root = path
                .parent()
                .and_then(|p| p.parent())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            let edges = match value {
                serde_json::Value::Array(arr) => arr.clone(),
                serde_json::Value::Null => Vec::new(),
                other => vec![other.clone()],
            };
            let resolved = materialise_edge_inheritance(&pkb_root, edges);
            if resolved.is_empty() {
                fm.remove(key);
            } else {
                fm.insert(key.clone(), serde_json::Value::Array(resolved));
            }
        } else if key == "links" {
            match value {
                serde_json::Value::Array(arr) if arr.is_empty() => {
                    fm.remove(key);
                }
                serde_json::Value::Array(arr) => {
                    let mut cleaned = arr.clone();
                    strip_dead_set_by_from_links(&mut cleaned);
                    fm.insert(key.clone(), serde_json::Value::Array(cleaned));
                }
                _ => {
                    fm.insert(key.clone(), value.clone());
                }
            }
        } else {
            fm.insert(key.clone(), value.clone());
        }
    }

    // Retire any prior active verdict_id into verdict_history when reopening from
    // `done` or transitioning a legacy already-reopened task (neither `done` nor
    // `settling`) via a status update. Never retire on `done -> done` or
    // `settling -> *` so active/injected verdicts remain immutable there.
    if updates.contains_key("status") {
        let old_is_done = old_status
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("done"));
        let old_is_settling = old_status
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("settling"));
        let new_is_done = fm
            .get("status")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .is_some_and(|s| s.eq_ignore_ascii_case("done"));
        if !old_is_settling && (!old_is_done || !new_is_done) {
            let existing_matches_stamp = stamp_verdict.is_some()
                && fm.get("verdict_id").and_then(|v| v.as_str()).map(str::trim) == stamp_verdict;
            if !existing_matches_stamp {
                retire_active_verdict(&mut fm);
            }
        }
    }

    // Auto-update modified timestamp
    if let Some(vid) = stamp_verdict {
        let existing_vid = fm
            .get("verdict_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match existing_vid {
            None => {
                fm.insert(
                    "verdict_id".to_string(),
                    serde_json::Value::String(vid.to_string()),
                );
            }
            Some(existing) if existing == vid => {}
            Some(existing) => {
                return Err(anyhow::Error::new(ValidationError(format!(
                    "Cannot overwrite existing immutable verdict_id '{existing}' with '{vid}'"
                ))));
            }
        }
    }
    if let Some(old_id) = renamed_old_id {
        if !updates.contains_key("alias") && !updates.contains_key("aliases") {
            let mut aliases = Vec::new();
            for key in ["alias", "aliases"] {
                if let Some(arr) = fm.get(key).and_then(|v| v.as_array()) {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            aliases.push(s.to_string());
                        }
                    }
                } else if let Some(s) = fm.get(key).and_then(|v| v.as_str()) {
                    aliases.push(s.to_string());
                }
            }
            if !aliases.iter().any(|a| a == &old_id) {
                let mut stored = match fm.get("alias") {
                    Some(serde_json::Value::Array(arr)) => arr
                        .iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect::<Vec<_>>(),
                    Some(serde_json::Value::String(s)) => vec![s.clone()],
                    _ => Vec::new(),
                };
                stored.push(old_id);
                fm.insert("alias".to_string(), serde_json::json!(stored));
            }
        }
    }
    fm.insert(
        "modified".to_string(),
        serde_json::Value::String(chrono::Utc::now().to_rfc3339()),
    );
    fm.remove("last_modified");

    // Rebuild the file
    let yaml = serde_yaml::to_string(&fm).context("Failed to serialize frontmatter")?;
    let body = new_body_text
        .as_deref()
        .map(extract_body_content)
        .unwrap_or_else(|| existing_body.trim());

    if new_body_text.is_some() || updates.contains_key("type") {
        if let Some(doc_type) = fm.get("type").and_then(|v| v.as_str()) {
            validate_primitive_body_size(doc_type, body)?;
        }
    }

    let new_content = format!("---\n{}---\n\n{}\n", yaml, body);
    atomic_write_file(path, &new_content, "update_document")?;

    let doc_id = fm
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document")
                .to_string()
        });
    let commit_msg = format_update_commit_msg(&doc_id, &updates);
    let _ = git_commit_file(path, &commit_msg);

    Ok(())
}

/// Result of a `rewrite_body` operation — body char counts before and after.
#[derive(Debug)]
pub struct RewriteBodyResult {
    pub body_chars_before: usize,
    pub body_chars_after: usize,
    /// The `modified` timestamp written by this call. Callers that want CAS
    /// protection on a follow-up write should pass this back as
    /// `expected_modified`.
    pub modified: String,
    pub diff: String,
}

/// A write was rejected because the on-disk `modified` timestamp no longer
/// matches the snapshot the caller read — i.e. someone else wrote this node
/// since the caller's own read. This is a stale-snapshot rejection, not a
/// generic I/O failure: the caller must inspect the newer revision first and
/// halt if it contradicts its premise, or merge before retrying.
#[derive(Debug)]
pub struct StaleWrite {
    pub expected_modified: String,
    pub actual_modified: String,
}

impl std::fmt::Display for StaleWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "stale write rejected: expected modified={}, found modified={} — \
             the document changed since your read; read the newer revision and \
             halt if it supersedes or contradicts your premise, otherwise merge before retrying",
            self.expected_modified, self.actual_modified
        )
    }
}

impl std::error::Error for StaleWrite {}

/// Error returned when an observation selector does not match any line in the document.
/// Fails loud to prevent silent success.
#[derive(Debug)]
pub struct SelectorNotFound(pub String);

impl std::fmt::Display for SelectorNotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "observation selector not found: {:?} — selector matched no lines in the document",
            self.0
        )
    }
}

impl std::error::Error for SelectorNotFound {}

/// Enforce canonical body byte ceilings on `index` (<= 8,000 B) and `knowledge` (<= 8,000 B).
pub fn validate_primitive_body_size(doc_type: &str, body: &str) -> Result<()> {
    let canonical = crate::graph::normalize_node_type(doc_type);
    let body_bytes = body.trim().len();
    if canonical == "index" && body_bytes > crate::graph::INDEX_MAX_BYTES {
        return Err(anyhow::Error::new(ValidationError(format!(
            "index node body exceeds {} bytes (got {} bytes); keep index routers concise",
            crate::graph::INDEX_MAX_BYTES,
            body_bytes
        ))));
    }
    if canonical == "knowledge" && body_bytes > crate::graph::KNOWLEDGE_MAX_BYTES {
        return Err(anyhow::Error::new(ValidationError(format!(
            "knowledge node body exceeds {} bytes (got {} bytes); split or condense evergreen notes",
            crate::graph::KNOWLEDGE_MAX_BYTES,
            body_bytes
        ))));
    }
    Ok(())
}

/// Error returned when caller-supplied frontmatter or update input fails validation
/// (e.g. scalar length exceeded, invalid field shape or value).
#[derive(Debug)]
pub struct ValidationError(pub String);

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ValidationError {}

/// Helper to write bytes atomically via temp file in the same directory, sync to storage, and rename.
pub(crate) fn atomic_write_bytes(path: &Path, content: &[u8], op_name: &str) -> Result<()> {
    use std::io::Write;
    let dir = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Could not get parent directory for {}", path.display()))?;
    if path.exists() {
        if let Ok(meta) = path.metadata() {
            if meta.permissions().readonly() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("Permission denied: {} is read-only", path.display()),
                ))
                .with_context(|| format!("Failed to write to read-only file {}", path.display()));
            }
        }
    }
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let target_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unnamed");
    let tmp_path = dir.join(format!(
        ".{}_{}_{}_{}.tmp",
        op_name,
        std::process::id(),
        TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        target_name
    ));
    {
        let mut file = std::fs::File::create(&tmp_path)
            .with_context(|| format!("Failed to create temp file {}", tmp_path.display()))?;
        file.write_all(content)
            .with_context(|| format!("Failed to write temp file {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("Failed to sync temp file {}", tmp_path.display()))?;
    }
    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e).with_context(|| format!("Failed to rename temp file to {}", path.display()));
    }
    if let Ok(dir_file) = std::fs::File::open(dir) {
        let _ = dir_file.sync_all();
    }
    Ok(())
}

/// Helper to write a file atomically via temp file in the same directory, sync to storage, and rename.
pub(crate) fn atomic_write_file(path: &Path, content: &str, op_name: &str) -> Result<()> {
    atomic_write_bytes(path, content.as_bytes(), op_name)
}

/// Helper to find the git repository root by walking up parent directories.
pub fn find_repo_root(path: &Path) -> Option<PathBuf> {
    let mut current = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()?.to_path_buf()
    };
    loop {
        if current.join(".git").exists() {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

fn ensure_git_identity(cmd: &mut crate::cmd::BoundedCommand) {
    let author_name = std::env::var("GIT_AUTHOR_NAME")
        .or_else(|_| std::env::var("GIT_USER"))
        .unwrap_or_else(|_| "pkb".to_string());
    let author_email =
        std::env::var("GIT_AUTHOR_EMAIL").unwrap_or_else(|_| "pkb@academicops.local".to_string());
    let committer_name = std::env::var("GIT_COMMITTER_NAME")
        .or_else(|_| std::env::var("GIT_USER"))
        .unwrap_or_else(|_| "pkb".to_string());
    let committer_email = std::env::var("GIT_COMMITTER_EMAIL")
        .unwrap_or_else(|_| "pkb@academicops.local".to_string());

    cmd.env("GIT_AUTHOR_NAME", author_name);
    cmd.env("GIT_AUTHOR_EMAIL", author_email);
    cmd.env("GIT_COMMITTER_NAME", committer_name);
    cmd.env("GIT_COMMITTER_EMAIL", committer_email);
}

/// Stage and commit specific paths in a git repository with an atomic message.
///
/// If `repo_root` is not a git repository (or .git does not exist), this is a no-op returning `Ok(())`.
pub fn git_commit_paths(repo_root: &Path, paths: &[&Path], message: &str) -> Result<()> {
    if !repo_root.join(".git").exists() {
        return Ok(());
    }

    let mut add_cmd = crate::cmd::BoundedCommand::new("git");
    add_cmd.current_dir(repo_root);
    add_cmd.arg("add");
    add_cmd.arg("-A");
    add_cmd.arg("--");
    for p in paths {
        add_cmd.arg(p);
    }
    ensure_git_identity(&mut add_cmd);

    let add_out = match add_cmd.output() {
        Ok(out) => out,
        Err(e) => {
            tracing::warn!("git add failed to execute: {}", e);
            return Ok(());
        }
    };
    if !add_out.status.success() {
        tracing::warn!(
            "git add failed (status {:?}): {}",
            add_out.status,
            String::from_utf8_lossy(&add_out.stderr)
        );
        return Ok(());
    }

    let mut diff_cmd = crate::cmd::BoundedCommand::new("git");
    diff_cmd.current_dir(repo_root);
    diff_cmd.args(["diff", "--cached", "--quiet"]);
    let diff_out = match diff_cmd.output() {
        Ok(out) => out,
        Err(e) => {
            tracing::warn!("git diff --cached failed to execute: {}", e);
            return Ok(());
        }
    };
    if diff_out.status.success() {
        // Exit code 0 means no changes staged
        return Ok(());
    }

    let mut commit_cmd = crate::cmd::BoundedCommand::new("git");
    commit_cmd.current_dir(repo_root);
    commit_cmd.args(["commit", "-m", message]);
    ensure_git_identity(&mut commit_cmd);

    let commit_out = match commit_cmd.output() {
        Ok(out) => out,
        Err(e) => {
            tracing::warn!("git commit failed to execute: {}", e);
            return Ok(());
        }
    };
    if !commit_out.status.success() {
        tracing::warn!(
            "git commit failed (status {:?}): {}",
            commit_out.status,
            String::from_utf8_lossy(&commit_out.stderr)
        );
    } else {
        tracing::debug!("git commit succeeded: {}", message);
    }

    Ok(())
}

/// Helper to commit a single file change to git if inside a repository.
pub fn git_commit_file(path: &Path, message: &str) -> Result<()> {
    if let Some(repo_root) = find_repo_root(path) {
        git_commit_paths(&repo_root, &[path], message)?;
    }
    Ok(())
}

pub(crate) fn format_update_commit_msg(
    id: &str,
    updates: &HashMap<String, serde_json::Value>,
) -> String {
    let mut parts = Vec::new();
    if let Some(val) = updates.get("status") {
        if let Some(s) = val.as_str() {
            parts.push(format!("status: {}", s));
        }
    }
    if let Some(val) = updates.get("parent") {
        if let Some(p) = val.as_str() {
            parts.push(format!("parent: {}", p));
        }
    }
    if let Some(val) = updates.get("title") {
        if let Some(t) = val.as_str() {
            parts.push(format!("title: {}", t));
        }
    }
    if parts.is_empty() {
        let mut keys: Vec<&str> = updates.keys().map(|k| k.as_str()).collect();
        keys.sort();
        parts.push(keys.join(", "));
    }
    format!("update({}): {}", id, parts.join(", "))
}

/// Result of an `add_observations` operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddObservationsResult {
    pub added_count: usize,
    pub body_chars_before: usize,
    pub body_chars_after: usize,
    pub modified: String,
}

/// Result of a `delete_observations` operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteObservationsResult {
    pub deleted_count: usize,
    pub body_chars_before: usize,
    pub body_chars_after: usize,
    pub modified: String,
}

/// Insert one or more single-line observations (bulleted; optionally timestamped)
/// into a document body under an optional section heading.
///
/// Untouched body content is byte-identical after the operation (no reformatting).
/// Writes atomically under the `expected_modified` CAS contract.
/// Classification of raw YAML frontmatter and body split.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SplitFrontmatter<'a> {
    /// No leading frontmatter delimiter at all (safe to treat as plain markdown body).
    NoFrontmatter(&'a str),
    /// Well-formed frontmatter block and body slice.
    Present(String, &'a str),
    /// File opens with `---` on line 1, but has no valid closing `---` delimiter line.
    Unterminated,
}

/// Split a document into its raw YAML frontmatter text and raw body slice.
///
/// Distinguishes between:
/// - `SplitFrontmatter::NoFrontmatter(raw_body)` if there is no leading `---` line.
/// - `SplitFrontmatter::Present(raw_fm, raw_body)` if the document has a well-formed frontmatter block.
///   The `raw_body` slice starts immediately after the closing `---` line delimiter.
/// - `SplitFrontmatter::Unterminated` if the document begins with `---` but has no valid closing `---` line.
fn split_raw_frontmatter_and_body(content: &str) -> SplitFrontmatter<'_> {
    let clean = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut offset = 0;
    let mut lines = clean.split_inclusive('\n');
    match lines.next() {
        Some(first) if first.trim_end() == "---" => {
            offset += first.len();
        }
        _ => return SplitFrontmatter::NoFrontmatter(content),
    }

    let mut fm_block = String::new();
    let mut found_closing = false;
    for line in lines {
        offset += line.len();
        if line.trim_end() == "---" {
            found_closing = true;
            break;
        }
        fm_block.push_str(line);
    }

    if found_closing {
        let prefix_len = content.len() - clean.len();
        SplitFrontmatter::Present(fm_block, &content[prefix_len + offset..])
    } else {
        SplitFrontmatter::Unterminated
    }
}

/// Extract the true prose body from input that may contain leading YAML frontmatter
/// (e.g. from an agent echoing full document content or verbatim `get_document` output).
///
/// If the input starts with a frontmatter block `---...---` (optionally preceded by a markdown
/// heading such as `## Title\n\n` from `get_document`), the frontmatter block (and title wrapper)
/// is stripped so that rewriting a document whose frontmatter is preserved does not duplicate
/// the YAML block into the body.
///
/// If no frontmatter block is present, the input is returned unchanged, preserving byte-identity.
fn looks_like_yaml_frontmatter(raw_fm: &str) -> bool {
    if serde_yaml::from_str::<serde_json::Value>(raw_fm)
        .map(|v| v.is_object())
        .unwrap_or(false)
    {
        return true;
    }
    let mut saw_key_value = false;
    for raw_line in raw_fm.lines() {
        let trimmed_end = raw_line.trim_end();
        let trimmed = trimmed_end.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // Indented continuation / sequence item
        if raw_line.starts_with(' ')
            || raw_line.starts_with('\t')
            || trimmed == "-"
            || trimmed.starts_with("- ")
        {
            continue;
        }
        // Top-level YAML key: `ident:` where ident matches [A-Za-z_][A-Za-z0-9_-]*
        if let Some((key, rest)) = trimmed.split_once(':') {
            let valid_key = !key.is_empty()
                && key
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            let valid_sep = rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t');
            if valid_key && valid_sep {
                saw_key_value = true;
                continue;
            }
        }
        return false;
    }
    saw_key_value
}

pub fn extract_body_content(input: &str) -> &str {
    let clean = input.strip_prefix('\u{feff}').unwrap_or(input);
    let trimmed_start = clean.trim_start_matches([' ', '\t', '\r', '\n']);

    // Case 1: Starts directly with frontmatter delimiter `---`
    if let SplitFrontmatter::Present(raw_fm, body) = split_raw_frontmatter_and_body(trimmed_start) {
        if looks_like_yaml_frontmatter(&raw_fm) {
            return body.trim_start_matches(['\r', '\n']);
        }
    }

    // Case 2: Starts with a markdown heading followed by `---` frontmatter block (e.g. get_document output `## <Title>\n\n---\n...\n---`)
    if trimmed_start.starts_with('#') {
        let mut lines = trimmed_start.split_inclusive('\n');
        if let Some(first_line) = lines.next() {
            let first_trimmed = first_line.trim();
            if first_trimmed.starts_with('#') {
                let rest = &trimmed_start[first_line.len()..];
                let rest_trimmed = rest.trim_start_matches([' ', '\t', '\r', '\n']);
                if let SplitFrontmatter::Present(raw_fm, body) =
                    split_raw_frontmatter_and_body(rest_trimmed)
                {
                    if looks_like_yaml_frontmatter(&raw_fm) {
                        return body.trim_start_matches(['\r', '\n']);
                    }
                }
            }
        }
    }

    input
}

/// Insert one or more single-line observations (bulleted; optionally timestamped)
/// into a document body under an optional section heading.
///
/// Untouched body content is byte-identical after the operation (no reformatting).
/// Writes atomically under the `expected_modified` CAS contract.
pub fn add_observations(
    path: &Path,
    lines: &[String],
    section: Option<&str>,
    timestamped: bool,
    expected_modified: Option<&str>,
) -> Result<AddObservationsResult> {
    with_path_lock(path, || {
        add_observations_inner(path, lines, section, timestamped, expected_modified)
    })
}

fn add_observations_inner(
    path: &Path,
    lines: &[String],
    section: Option<&str>,
    timestamped: bool,
    expected_modified: Option<&str>,
) -> Result<AddObservationsResult> {
    use gray_matter::engine::YAML;
    use gray_matter::Matter;

    if lines.is_empty() {
        anyhow::bail!(
            "No lines provided: 'lines' array must contain at least one observation line"
        );
    }

    let now_utc = chrono::Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
    let mut formatted_obs_lines = Vec::with_capacity(lines.len());
    for raw in lines {
        if raw.contains('\n') || raw.contains('\r') {
            anyhow::bail!("Observation line must not contain newlines: {:?}", raw);
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            anyhow::bail!("Observation line cannot be empty");
        }
        let formatted = if timestamped {
            let stripped = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .unwrap_or(trimmed)
                .trim();
            format!("- **{}** — {}", now_utc, stripped)
        } else if trimmed.starts_with("- ") {
            trimmed.to_string()
        } else if let Some(stripped) = trimmed.strip_prefix("* ") {
            format!("- {}", stripped.trim())
        } else {
            format!("- {}", trimmed)
        };
        formatted_obs_lines.push(formatted);
    }

    let file_content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read: {}", path.display()))?;

    let (raw_fm, body) = match split_raw_frontmatter_and_body(&file_content) {
        SplitFrontmatter::Unterminated => {
            anyhow::bail!(
                "Refusing to update {}: frontmatter opens with '---' but has no valid closing \
                 '---' delimiter (e.g. malformed or glued terminator). Restore the frontmatter \
                 from server truth (or fix it by hand) before updating.",
                path.display()
            );
        }
        SplitFrontmatter::Present(fm, b) => (Some(fm), b),
        SplitFrontmatter::NoFrontmatter(b) => (None, b),
    };

    let matter = Matter::<YAML>::new();
    let parsed = matter.parse(&file_content);

    let mut fm: serde_json::Map<String, serde_json::Value> = parsed
        .data
        .as_ref()
        .and_then(|d| d.deserialize::<serde_json::Value>().ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    if fm.is_empty() {
        if let Some(ref raw) = raw_fm {
            if !raw.trim().is_empty() {
                if let Some(dup) = first_duplicate_top_level_key(raw) {
                    anyhow::bail!(
                        "Refusing to update {}: frontmatter has a duplicate top-level key '{}'",
                        path.display(),
                        dup
                    );
                }
                match serde_yaml::from_str::<serde_json::Value>(raw) {
                    Ok(serde_json::Value::Object(map)) if !map.is_empty() => {
                        fm = map;
                    }
                    Ok(serde_json::Value::Null) | Ok(serde_json::Value::Object(_)) => {}
                    Ok(_) => {
                        anyhow::bail!(
                            "Refusing to update {}: existing frontmatter is not a key/value mapping",
                            path.display()
                        );
                    }
                    Err(e) => {
                        anyhow::bail!(
                            "Refusing to update {}: existing frontmatter could not be parsed ({})",
                            path.display(),
                            e
                        );
                    }
                }
            }
        }
    }

    if frontmatter_status_is_settling(&fm) {
        return Err(settling_lock_error(path));
    }

    if let Some(expected) = expected_modified {
        let actual = fm.get("modified").and_then(|v| v.as_str()).unwrap_or("");
        let actual_lm = fm.get("last_modified").and_then(|v| v.as_str());
        if actual != expected && actual_lm != Some(expected) {
            return Err(StaleWrite {
                expected_modified: expected.to_string(),
                actual_modified: actual.to_string(),
            }
            .into());
        }
    }

    let has_frontmatter = raw_fm.is_some();
    let new_modified = chrono::Utc::now().to_rfc3339();
    if has_frontmatter {
        fm.insert(
            "modified".to_string(),
            serde_json::Value::String(new_modified.clone()),
        );
        fm.remove("last_modified");
    }

    let body_chars_before = body.len();
    let obs_block = formatted_obs_lines.join("\n");

    let new_body = if let Some(sec_name) = section {
        let sec = sec_name.trim_start_matches('#').trim();
        // Look for ## {sec} heading line in body
        let mut heading_match: Option<(usize, usize)> = None; // (heading_line_start, heading_line_end)
        let mut offset = 0;
        for raw_line in body.split_inclusive('\n') {
            let start = offset;
            let end = offset + raw_line.len();
            offset = end;
            let trimmed = raw_line.trim_end_matches(['\r', '\n']);
            if let Some(heading_text) = trimmed.strip_prefix("## ") {
                if heading_text.trim().eq_ignore_ascii_case(sec) {
                    heading_match = Some((start, end));
                    break;
                }
            }
        }

        if let Some((_h_start, h_end)) = heading_match {
            // Find next ## heading after h_end
            let mut next_heading_offset: Option<usize> = None;
            let mut rest_offset = h_end;
            for raw_line in body[h_end..].split_inclusive('\n') {
                let start = rest_offset;
                let end = rest_offset + raw_line.len();
                rest_offset = end;
                let trimmed = raw_line.trim_end_matches(['\r', '\n']);
                if trimmed.starts_with("## ") {
                    next_heading_offset = Some(start);
                    break;
                }
            }

            if let Some(next_h_start) = next_heading_offset {
                let sec_slice = &body[h_end..next_h_start];
                if let Some(last_char_idx) = sec_slice.rfind(|c: char| !c.is_whitespace()) {
                    let insert_pos = h_end + last_char_idx + 1;
                    format!(
                        "{}\n{}{}",
                        &body[..insert_pos],
                        obs_block,
                        &body[insert_pos..]
                    )
                } else {
                    // Empty section
                    let prefix = if sec_slice.starts_with('\n') {
                        ""
                    } else {
                        "\n"
                    };
                    format!(
                        "{}{}{}\n{}",
                        &body[..h_end],
                        prefix,
                        obs_block,
                        &body[h_end..]
                    )
                }
            } else {
                // Last section in body
                let sec_slice = &body[h_end..];
                if let Some(last_char_idx) = sec_slice.rfind(|c: char| !c.is_whitespace()) {
                    let insert_pos = h_end + last_char_idx + 1;
                    format!(
                        "{}\n{}{}",
                        &body[..insert_pos],
                        obs_block,
                        &body[insert_pos..]
                    )
                } else if body.trim().is_empty() {
                    format!("## {}\n\n{}\n", sec, obs_block)
                } else {
                    format!("{}\n{}\n", body.trim_end(), obs_block)
                }
            }
        } else {
            // Section not found — append section at end of body
            let trimmed = body.trim_end();
            if trimmed.is_empty() {
                format!("## {}\n\n{}\n", sec, obs_block)
            } else {
                format!("{}\n\n## {}\n\n{}\n", trimmed, sec, obs_block)
            }
        }
    } else {
        // No section specified — append at end of body
        if let Some(last_char_idx) = body.rfind(|c: char| !c.is_whitespace()) {
            let insert_pos = last_char_idx + 1;
            format!(
                "{}\n{}{}",
                &body[..insert_pos],
                obs_block,
                &body[insert_pos..]
            )
        } else {
            format!("\n{}\n", obs_block)
        }
    };

    let body_chars_after = new_body.len();

    let new_file_content = if has_frontmatter {
        let yaml = serde_yaml::to_string(&fm).context("Failed to serialize frontmatter")?;
        format!("---\n{}---\n{}", yaml, new_body)
    } else {
        new_body
    };

    atomic_write_file(path, &new_file_content, "add_observations")?;

    let doc_id = fm
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document")
                .to_string()
        });
    let commit_msg = format!(
        "observations({}): add {} observation(s)",
        doc_id,
        formatted_obs_lines.len()
    );
    let _ = git_commit_file(path, &commit_msg);

    Ok(AddObservationsResult {
        added_count: formatted_obs_lines.len(),
        body_chars_before,
        body_chars_after,
        modified: new_modified,
    })
}

/// Delete one or more single-line observations from a document body by exact content match.
///
/// Removes lines matching the selector (either exact line or bullet-stripped line content).
/// A selector matching no lines returns a [`SelectorNotFound`] error and writes nothing to disk.
/// Untouched body content is byte-identical after the operation (no reformatting).
/// Writes atomically under the `expected_modified` CAS contract.
pub fn delete_observations(
    path: &Path,
    selectors: &[String],
    expected_modified: Option<&str>,
) -> Result<DeleteObservationsResult> {
    with_path_lock(path, || {
        delete_observations_inner(path, selectors, expected_modified)
    })
}

fn delete_observations_inner(
    path: &Path,
    selectors: &[String],
    expected_modified: Option<&str>,
) -> Result<DeleteObservationsResult> {
    use gray_matter::engine::YAML;
    use gray_matter::Matter;

    if selectors.is_empty() {
        anyhow::bail!("No selectors provided: 'selectors' array must contain at least one observation selector");
    }

    for s in selectors {
        if s.trim().is_empty() {
            anyhow::bail!("Observation selector cannot be empty");
        }
    }

    let file_content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read: {}", path.display()))?;

    let (raw_fm, body) = match split_raw_frontmatter_and_body(&file_content) {
        SplitFrontmatter::Unterminated => {
            anyhow::bail!(
                "Refusing to update {}: frontmatter opens with '---' but has no valid closing \
                 '---' delimiter (e.g. malformed or glued terminator). Restore the frontmatter \
                 from server truth (or fix it by hand) before updating.",
                path.display()
            );
        }
        SplitFrontmatter::Present(fm, b) => (Some(fm), b),
        SplitFrontmatter::NoFrontmatter(b) => (None, b),
    };

    let matter = Matter::<YAML>::new();
    let parsed = matter.parse(&file_content);

    let mut fm: serde_json::Map<String, serde_json::Value> = parsed
        .data
        .as_ref()
        .and_then(|d| d.deserialize::<serde_json::Value>().ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    if fm.is_empty() {
        if let Some(ref raw) = raw_fm {
            if !raw.trim().is_empty() {
                if let Some(dup) = first_duplicate_top_level_key(raw) {
                    anyhow::bail!(
                        "Refusing to update {}: frontmatter has a duplicate top-level key '{}'",
                        path.display(),
                        dup
                    );
                }
                match serde_yaml::from_str::<serde_json::Value>(raw) {
                    Ok(serde_json::Value::Object(map)) if !map.is_empty() => {
                        fm = map;
                    }
                    Ok(serde_json::Value::Null) | Ok(serde_json::Value::Object(_)) => {}
                    Ok(_) => {
                        anyhow::bail!(
                            "Refusing to update {}: existing frontmatter is not a key/value mapping",
                            path.display()
                        );
                    }
                    Err(e) => {
                        anyhow::bail!(
                            "Refusing to update {}: existing frontmatter could not be parsed ({})",
                            path.display(),
                            e
                        );
                    }
                }
            }
        }
    }

    if frontmatter_status_is_settling(&fm) {
        return Err(settling_lock_error(path));
    }

    if let Some(expected) = expected_modified {
        let actual = fm.get("modified").and_then(|v| v.as_str()).unwrap_or("");
        let actual_lm = fm.get("last_modified").and_then(|v| v.as_str());
        if actual != expected && actual_lm != Some(expected) {
            return Err(StaleWrite {
                expected_modified: expected.to_string(),
                actual_modified: actual.to_string(),
            }
            .into());
        }
    }

    let has_frontmatter = raw_fm.is_some();
    let new_modified = chrono::Utc::now().to_rfc3339();
    if has_frontmatter {
        fm.insert(
            "modified".to_string(),
            serde_json::Value::String(new_modified.clone()),
        );
        fm.remove("last_modified");
    }

    let body_chars_before = body.len();

    struct LineSpan<'a> {
        line_text: &'a str,
        start: usize,
        end: usize,
    }

    let mut line_spans = Vec::new();
    let mut offset = 0;
    for raw_line in body.split_inclusive('\n') {
        let start = offset;
        let end = offset + raw_line.len();
        offset = end;
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);
        line_spans.push(LineSpan {
            line_text: trimmed,
            start,
            end,
        });
    }

    fn matches_selector(line: &str, selector: &str) -> bool {
        let line_trimmed = line.trim();
        let sel_trimmed = selector.trim();
        if line_trimmed == sel_trimmed {
            return true;
        }
        if let Some(stripped_line) = line_trimmed
            .strip_prefix("- ")
            .or_else(|| line_trimmed.strip_prefix("* "))
        {
            if stripped_line.trim() == sel_trimmed {
                return true;
            }
        }
        if let Some(stripped_sel) = sel_trimmed
            .strip_prefix("- ")
            .or_else(|| sel_trimmed.strip_prefix("* "))
        {
            if line_trimmed == stripped_sel.trim() {
                return true;
            }
            if let Some(stripped_line) = line_trimmed
                .strip_prefix("- ")
                .or_else(|| line_trimmed.strip_prefix("* "))
            {
                if stripped_line.trim() == stripped_sel.trim() {
                    return true;
                }
            }
        }
        false
    }

    let mut match_counts = vec![0usize; selectors.len()];
    let mut lines_to_delete = std::collections::HashSet::new();

    for (line_idx, span) in line_spans.iter().enumerate() {
        for (sel_idx, sel) in selectors.iter().enumerate() {
            if matches_selector(span.line_text, sel) {
                match_counts[sel_idx] += 1;
                lines_to_delete.insert(line_idx);
            }
        }
    }

    // Fail loud if any selector matched 0 lines (no silent success)
    for (sel_idx, sel) in selectors.iter().enumerate() {
        if match_counts[sel_idx] == 0 {
            return Err(SelectorNotFound(sel.clone()).into());
        }
    }

    let mut new_body = String::with_capacity(body.len());
    let mut deleted_count = 0;
    for (line_idx, span) in line_spans.iter().enumerate() {
        if lines_to_delete.contains(&line_idx) {
            deleted_count += 1;
        } else {
            new_body.push_str(&body[span.start..span.end]);
        }
    }

    let body_chars_after = new_body.len();

    let new_file_content = if has_frontmatter {
        let yaml = serde_yaml::to_string(&fm).context("Failed to serialize frontmatter")?;
        format!("---\n{}---\n{}", yaml, new_body)
    } else {
        new_body
    };

    atomic_write_file(path, &new_file_content, "delete_observations")?;

    let doc_id = fm
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document")
                .to_string()
        });
    let commit_msg = format!(
        "observations({}): delete {} observation(s)",
        doc_id, deleted_count
    );
    let _ = git_commit_file(path, &commit_msg);

    Ok(DeleteObservationsResult {
        deleted_count,
        body_chars_before,
        body_chars_after,
        modified: new_modified,
    })
}

/// Atomically rewrite the prose body of an existing document.
///
/// `preserve_frontmatter=true` (default): reads YAML frontmatter, replaces the
/// body section, and bumps the `modified` timestamp. The frontmatter itself is
/// never touched beyond the timestamp.
///
/// `preserve_frontmatter=false`: the entire file is replaced with `new_body`
/// verbatim — useful for scratch documents or when the caller controls the full
/// content.
///
/// `expected_modified`: optional compare-and-swap precondition. When `Some`,
/// the write is rejected with a [`StaleWrite`] error (and never touches disk)
/// unless the document's current `modified` frontmatter value matches exactly.
/// This is how a caller that read the document earlier protects its own write
/// against a lost update — the write path is otherwise last-write-wins.
/// `None` preserves today's unconditional-overwrite behaviour, so existing
/// single-writer callers are unaffected.
///
/// Result of an `edit_body` operation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EditBodyResult {
    pub body_chars_before: usize,
    pub body_chars_after: usize,
    pub modified: String,
    pub hunks_applied: usize,
    pub diff: String,
}

/// Apply unified-diff hunks to the body of an existing document (Aider-compatible).
///
/// Preserves YAML frontmatter and updates the `modified`
/// timestamp. Supports optional CAS precondition via `expected_modified` and
/// non-destructive validation via `dry_run`.
pub fn edit_body(
    path: &Path,
    diff: &str,
    preserve_frontmatter: bool,
    expected_modified: Option<&str>,
    dry_run: bool,
) -> Result<EditBodyResult> {
    with_path_lock(path, || {
        edit_body_with_transform(
            path,
            preserve_frontmatter,
            expected_modified,
            dry_run,
            |content| {
                let res = crate::udiff::apply_diff(content, diff).map_err(anyhow::Error::from)?;
                Ok((res.new_content, res.hunks_applied))
            },
        )
    })
}

/// Apply exact `old_str`/`new_str` and/or `section` heading replacement to a document body.
pub fn edit_body_exact(
    path: &Path,
    old_str: Option<&str>,
    new_str: &str,
    section: Option<&str>,
    preserve_frontmatter: bool,
    expected_modified: Option<&str>,
    dry_run: bool,
) -> Result<EditBodyResult> {
    with_path_lock(path, || {
        edit_body_with_transform(
            path,
            preserve_frontmatter,
            expected_modified,
            dry_run,
            |content| {
                let updated = apply_exact_or_section_edit(content, old_str, new_str, section)?;
                Ok((updated, 1))
            },
        )
    })
}

pub(crate) fn find_section_content_span(body: &str, section: &str) -> Result<(usize, usize)> {
    let target_norm = section.trim().trim_start_matches('#').trim();
    if target_norm.is_empty() {
        return Err(anyhow::Error::new(ValidationError(
            "section name cannot be empty".to_string(),
        )));
    }

    let mut offset = 0usize;
    let mut heading_level: Option<usize> = None;
    let mut content_start: Option<usize> = None;
    let mut in_fence = false;

    for line in body.split_inclusive('\n') {
        let line_len = line.len();
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
        }
        if !in_fence && trimmed.starts_with('#') {
            let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
            let after_hashes = &trimmed[hashes..];
            if hashes > 0 && (after_hashes.starts_with(' ') || after_hashes.starts_with('\t')) {
                let heading_text = after_hashes.trim();
                if let Some(level) = heading_level {
                    if hashes <= level {
                        return Ok((content_start.unwrap(), offset));
                    }
                } else if heading_text.eq_ignore_ascii_case(target_norm) {
                    heading_level = Some(hashes);
                    content_start = Some(offset + line_len);
                }
            }
        }
        offset += line_len;
    }

    match content_start {
        Some(start) => Ok((start, body.len())),
        None => Err(anyhow::Error::new(ValidationError(format!(
            "section '{}' not found in document body",
            section
        )))),
    }
}

/// Extract trimmed content for a fence-aware ATX heading section, if present.
pub fn extract_section_content(body: &str, section: &str) -> Option<String> {
    let (start, end) = find_section_content_span(body, section).ok()?;
    Some(body[start..end].trim().to_string())
}

fn apply_exact_or_section_edit(
    body: &str,
    old_str: Option<&str>,
    new_str: &str,
    section: Option<&str>,
) -> Result<String> {
    let (scope_start, scope_end) = match section {
        Some(sec) => find_section_content_span(body, sec)?,
        None => (0, body.len()),
    };
    let slice = &body[scope_start..scope_end];

    match old_str {
        Some(needle) => {
            if needle.is_empty() {
                return Err(anyhow::Error::new(ValidationError(
                    "'old_str' cannot be empty".to_string(),
                )));
            }
            let matches: Vec<(usize, &str)> = slice.match_indices(needle).collect();
            if matches.is_empty() {
                return Err(anyhow::Error::new(ValidationError(format!(
                    "'old_str' not found{}",
                    section
                        .map(|s| format!(" in section '{}'", s))
                        .unwrap_or_default()
                ))));
            }
            if matches.len() > 1 {
                return Err(anyhow::Error::new(ValidationError(format!(
                    "'old_str' matched {} times{} (must match uniquely; add more context or specify 'section')",
                    matches.len(),
                    section
                        .map(|s| format!(" in section '{}'", s))
                        .unwrap_or_default()
                ))));
            }
            let rel_idx = matches[0].0;
            let abs_idx = scope_start + rel_idx;
            let mut out = String::with_capacity(body.len() + new_str.len());
            out.push_str(&body[..abs_idx]);
            out.push_str(new_str);
            out.push_str(&body[abs_idx + needle.len()..]);
            Ok(out)
        }
        None => {
            // Section-wide replacement: replace content under matching heading
            let trimmed_new = new_str.trim_matches('\n');
            let mut out = String::with_capacity(body.len() + trimmed_new.len() + 4);
            out.push_str(&body[..scope_start]);
            if !trimmed_new.is_empty() {
                out.push('\n');
                out.push_str(trimmed_new);
                out.push('\n');
                if scope_end < body.len() {
                    out.push('\n');
                }
            }
            out.push_str(&body[scope_end..]);
            Ok(out)
        }
    }
}

fn extract_frontmatter_key_state(
    content: &str,
    key: &str,
) -> std::result::Result<Option<serde_json::Value>, ()> {
    match extract_raw_frontmatter(content) {
        RawFrontmatter::None => Ok(None),
        RawFrontmatter::Unterminated => Err(()),
        RawFrontmatter::Present(raw) => {
            if raw.trim().is_empty() {
                return Ok(None);
            }
            if first_duplicate_top_level_key(&raw).is_some() {
                return Err(());
            }
            match serde_yaml::from_str::<serde_json::Value>(&raw) {
                Ok(serde_json::Value::Object(map)) => {
                    Ok(map.get(key).filter(|v| !v.is_null()).cloned())
                }
                Ok(serde_json::Value::Null) => Ok(None),
                Ok(_) | Err(_) => Err(()),
            }
        }
    }
}

fn raw_frontmatter_has_key(content: &str, key: &str) -> bool {
    let RawFrontmatter::Present(raw) = extract_raw_frontmatter(content) else {
        return false;
    };
    let prefix = format!("{key}:");
    raw.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed == prefix || trimmed.starts_with(&prefix)
    })
}

fn ensure_immutable_frontmatter_key_unchanged(
    old_content: &str,
    new_content: &str,
    key: &str,
    authority: &str,
) -> Result<()> {
    let old_state = extract_frontmatter_key_state(old_content, key);
    let new_state = extract_frontmatter_key_state(new_content, key);
    match (old_state, new_state) {
        (Ok(Some(old_val)), Ok(Some(new_val))) if old_val == new_val => Ok(()),
        (Ok(Some(_)), _) => Err(anyhow::Error::new(ValidationError(format!(
            "'{key}' is immutable and {authority}; it cannot be modified or cleared manually."
        )))),
        (Ok(None), Ok(None)) => Ok(()),
        (Ok(None), Ok(Some(_))) => Err(anyhow::Error::new(ValidationError(format!(
            "'{key}' is immutable and {authority}; it cannot be added or set manually."
        )))),
        (Ok(None), Err(())) if raw_frontmatter_has_key(new_content, key) => {
            Err(anyhow::Error::new(ValidationError(format!(
                "'{key}' is immutable and {authority}; it cannot be added or set manually."
            ))))
        }
        (Ok(None), Err(())) => Ok(()),
        (Err(()), Ok(Some(_))) => Err(anyhow::Error::new(ValidationError(format!(
            "'{key}' is immutable and {authority}; it cannot be added or set manually."
        )))),
        (Err(()), _) if raw_frontmatter_has_key(old_content, key) => {
            Err(anyhow::Error::new(ValidationError(format!(
                "'{key}' is immutable and {authority}; it cannot be modified or cleared manually."
            ))))
        }
        (Err(()), _) => Ok(()),
    }
}

fn ensure_verdict_fields_unchanged(old_content: &str, new_content: &str) -> Result<()> {
    ensure_immutable_frontmatter_key_unchanged(
        old_content,
        new_content,
        "verdict_id",
        "set only by the release_task verifier",
    )?;
    ensure_immutable_frontmatter_key_unchanged(
        old_content,
        new_content,
        "verdict_history",
        "managed only by the server",
    )?;
    Ok(())
}

fn edit_body_with_transform<F>(
    path: &Path,
    preserve_frontmatter: bool,
    expected_modified: Option<&str>,
    dry_run: bool,
    transform: F,
) -> Result<EditBodyResult>
where
    F: FnOnce(&str) -> Result<(String, usize)>,
{
    use gray_matter::engine::YAML;
    use gray_matter::Matter;

    let file_content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read: {}", path.display()))?;

    if file_content_status_is_settling(&file_content) {
        return Err(settling_lock_error(path));
    }

    if !preserve_frontmatter {
        let body_chars_before = file_content.len();
        let (new_content, hunks_applied) = transform(&file_content)?;
        ensure_verdict_fields_unchanged(&file_content, &new_content)?;
        if file_content_status_is_settling(&new_content) {
            return Err(anyhow::Error::new(ValidationError(
                "'settling' is a server-managed lifecycle status and cannot be set manually."
                    .to_string(),
            )));
        }
        let body_chars_after = new_content.len();

        let doc_id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("document");
        let diff_output =
            crate::udiff::generate_unified_diff(&file_content, &new_content, Some(doc_id));

        if !dry_run {
            atomic_write_file(path, &new_content, "edit_body")?;
            let commit_msg = format!("edit({}): body", doc_id);
            let _ = git_commit_file(path, &commit_msg);
        }

        return Ok(EditBodyResult {
            body_chars_before,
            body_chars_after,
            modified: String::new(),
            hunks_applied,
            diff: diff_output,
        });
    }

    let matter = Matter::<YAML>::new();
    let parsed = matter.parse(&file_content);

    let body_chars_before = parsed.content.len();

    let mut fm: serde_json::Map<String, serde_json::Value> = parsed
        .data
        .as_ref()
        .and_then(|d| d.deserialize::<serde_json::Value>().ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    if fm.is_empty() {
        match extract_raw_frontmatter(&file_content) {
            RawFrontmatter::Unterminated => {
                anyhow::bail!(
                    "Refusing to edit {}: frontmatter opens with '---' but has no valid closing '---' delimiter. \
                     Restore the frontmatter from server truth (or fix it by hand) before editing.",
                    path.display()
                );
            }
            RawFrontmatter::Present(raw) if !raw.trim().is_empty() => {
                if let Some(dup) = first_duplicate_top_level_key(&raw) {
                    anyhow::bail!(
                        "Refusing to edit {}: frontmatter has a duplicate top-level key '{}'",
                        path.display(),
                        dup
                    );
                }
                match serde_yaml::from_str::<serde_json::Value>(&raw) {
                    Ok(serde_json::Value::Object(map)) if !map.is_empty() => {
                        fm = map;
                    }
                    Ok(serde_json::Value::Null) | Ok(serde_json::Value::Object(_)) => {}
                    _ => {
                        anyhow::bail!(
                            "Refusing to edit {}: existing frontmatter could not be parsed. \
                             Restore the frontmatter from server truth (or fix it by hand) before editing.",
                            path.display()
                        );
                    }
                }
            }
            _ => {}
        }
    }

    if let Some(expected) = expected_modified {
        let actual = fm.get("modified").and_then(|v| v.as_str()).unwrap_or("");
        let actual_lm = fm.get("last_modified").and_then(|v| v.as_str());
        if actual != expected && actual_lm != Some(expected) {
            return Err(StaleWrite {
                expected_modified: expected.to_string(),
                actual_modified: actual.to_string(),
            }
            .into());
        }
    }

    let (edited_body, hunks_applied) = transform(&parsed.content)?;

    let trimmed_body = edited_body.trim_end_matches('\n');
    let body_chars_after = trimmed_body.len();
    if !dry_run {
        if let Some(doc_type) = fm.get("type").and_then(|v| v.as_str()) {
            validate_primitive_body_size(doc_type, trimmed_body)?;
        }
    }

    let doc_id = fm
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document")
                .to_string()
        });

    let old_body = parsed
        .content
        .trim_start_matches(['\r', '\n'])
        .trim_end_matches('\n');
    let old_body_str = if old_body.is_empty() {
        String::new()
    } else {
        format!("{}\n", old_body)
    };
    let new_body = edited_body
        .trim_start_matches(['\r', '\n'])
        .trim_end_matches('\n');
    let new_body_str = if new_body.is_empty() {
        String::new()
    } else {
        format!("{}\n", new_body)
    };
    let diff_output =
        crate::udiff::generate_unified_diff(&old_body_str, &new_body_str, Some(&doc_id));

    if dry_run {
        let current_modified = fm
            .get("modified")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        return Ok(EditBodyResult {
            body_chars_before,
            body_chars_after,
            modified: current_modified,
            hunks_applied,
            diff: diff_output,
        });
    }

    let new_modified = chrono::Utc::now().to_rfc3339();
    fm.insert(
        "modified".to_string(),
        serde_json::Value::String(new_modified.clone()),
    );
    fm.remove("last_modified");

    let yaml = serde_yaml::to_string(&fm).context("Failed to serialize frontmatter")?;
    let new_content = if trimmed_body.is_empty() {
        format!("---\n{}---\n", yaml)
    } else {
        format!("---\n{}---\n\n{}\n", yaml, trimmed_body)
    };

    atomic_write_file(path, &new_content, "edit_body")?;

    let commit_msg = format!("edit({}): body", doc_id);
    let _ = git_commit_file(path, &commit_msg);

    Ok(EditBodyResult {
        body_chars_before,
        body_chars_after,
        modified: new_modified,
        hunks_applied,
        diff: diff_output,
    })
}

/// Rewrite the entire body of an existing document.
///
/// Preserves YAML frontmatter by default. If `preserve_frontmatter` is true,
/// updates `modified` in frontmatter.
///
/// `expected_modified`: optional compare-and-swap precondition. When `Some`,
/// the write is rejected with [`StaleWrite`] (and nothing is written to disk)
/// if the document's current `modified` value does not match `expected_modified`.
/// This is how a caller that read the document earlier protects its own write
/// against a lost update — the write path is otherwise last-write-wins.
/// `None` preserves today's unconditional-overwrite behaviour, so existing
/// single-writer callers are unaffected.
///
/// Returns body character counts (before and after) for observability.
pub fn rewrite_body(
    path: &Path,
    new_body: &str,
    preserve_frontmatter: bool,
    expected_modified: Option<&str>,
) -> Result<RewriteBodyResult> {
    with_path_lock(path, || {
        rewrite_body_inner(path, new_body, preserve_frontmatter, expected_modified)
    })
}

fn rewrite_body_inner(
    path: &Path,
    new_body: &str,
    preserve_frontmatter: bool,
    expected_modified: Option<&str>,
) -> Result<RewriteBodyResult> {
    use gray_matter::engine::YAML;
    use gray_matter::Matter;

    let file_content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read: {}", path.display()))?;

    if file_content_status_is_settling(&file_content) {
        return Err(settling_lock_error(path));
    }

    let body_to_write = if preserve_frontmatter {
        extract_body_content(new_body)
    } else {
        new_body
    };
    let trimmed_body = body_to_write.trim_end_matches('\n');

    if trimmed_body.trim().is_empty() {
        anyhow::bail!(
            "Refusing to rewrite body of {} with empty content. \
             To delete a document, use delete instead.",
            path.display()
        );
    }

    let (new_content, body_chars_before, body_chars_after, modified, diff, doc_id) =
        if !preserve_frontmatter {
            // No frontmatter to key a precondition off in this mode — CAS is
            // meaningless here, same as today's behaviour.
            let body_chars_before = file_content.len();
            let new_content = format!("{}\n", trimmed_body);
            ensure_verdict_fields_unchanged(&file_content, &new_content)?;
            if file_content_status_is_settling(&new_content) {
                return Err(anyhow::Error::new(ValidationError(
                    "'settling' is a server-managed lifecycle status and cannot be set manually."
                        .to_string(),
                )));
            }
            let body_chars_after = new_content.len();
            let doc_id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document")
                .to_string();
            let diff =
                crate::udiff::generate_unified_diff(&file_content, &new_content, Some(&doc_id));
            (
                new_content,
                body_chars_before,
                body_chars_after,
                String::new(),
                diff,
                doc_id,
            )
        } else {
            let matter = Matter::<YAML>::new();
            let parsed = matter.parse(&file_content);

            let body_chars_before = parsed.content.len();

            let mut fm: serde_json::Map<String, serde_json::Value> = parsed
                .data
                .as_ref()
                .and_then(|d| d.deserialize::<serde_json::Value>().ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();

            if fm.is_empty() {
                match extract_raw_frontmatter(&file_content) {
                    RawFrontmatter::Unterminated => {
                        anyhow::bail!(
                        "Refusing to rewrite body of {}: frontmatter opens with '---' but has no valid closing '---' delimiter. \
                         Restore the frontmatter from server truth (or fix it by hand) before rewriting.",
                        path.display()
                    );
                    }
                    RawFrontmatter::Present(raw) if !raw.trim().is_empty() => {
                        if let Some(dup) = first_duplicate_top_level_key(&raw) {
                            anyhow::bail!(
                            "Refusing to rewrite body of {}: frontmatter has a duplicate top-level key '{}'",
                            path.display(),
                            dup
                        );
                        }
                        match serde_yaml::from_str::<serde_json::Value>(&raw) {
                            Ok(serde_json::Value::Object(map)) if !map.is_empty() => {
                                fm = map;
                            }
                            Ok(serde_json::Value::Null) | Ok(serde_json::Value::Object(_)) => {}
                            _ => {
                                anyhow::bail!(
                                "Refusing to rewrite body of {}: existing frontmatter could not be parsed. \
                                 Restore the frontmatter from server truth (or fix it by hand) before rewriting.",
                                path.display()
                            );
                            }
                        }
                    }
                    _ => {}
                }
            }

            if let Some(expected) = expected_modified {
                let actual = fm.get("modified").and_then(|v| v.as_str()).unwrap_or("");
                let actual_lm = fm.get("last_modified").and_then(|v| v.as_str());
                if actual != expected && actual_lm != Some(expected) {
                    return Err(StaleWrite {
                        expected_modified: expected.to_string(),
                        actual_modified: actual.to_string(),
                    }
                    .into());
                }
            }

            let new_modified = chrono::Utc::now().to_rfc3339();
            if let Some(doc_type) = fm.get("type").and_then(|v| v.as_str()) {
                validate_primitive_body_size(doc_type, trimmed_body)?;
            }
            fm.insert(
                "modified".to_string(),
                serde_json::Value::String(new_modified.clone()),
            );
            fm.remove("last_modified");

            let doc_id = fm
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("document")
                        .to_string()
                });

            let old_body = parsed
                .content
                .trim_start_matches(['\r', '\n'])
                .trim_end_matches('\n');
            let old_body_str = if old_body.is_empty() {
                String::new()
            } else {
                format!("{}\n", old_body)
            };
            let new_body = trimmed_body
                .trim_start_matches(['\r', '\n'])
                .trim_end_matches('\n');
            let new_body_str = if new_body.is_empty() {
                String::new()
            } else {
                format!("{}\n", new_body)
            };
            let diff =
                crate::udiff::generate_unified_diff(&old_body_str, &new_body_str, Some(&doc_id));

            let yaml = serde_yaml::to_string(&fm).context("Failed to serialize frontmatter")?;
            let body_chars_after = trimmed_body.len();
            let new_content = format!("---\n{}---\n\n{}\n", yaml, trimmed_body);
            // Mechanical single-frontmatter post-condition check before touching disk
            match split_raw_frontmatter_and_body(&new_content) {
                SplitFrontmatter::Present(_, remaining_body) => {
                    let trimmed_rem = remaining_body.trim_start_matches([' ', '\t', '\r', '\n']);
                    if extract_body_content(trimmed_rem).len() != trimmed_rem.len() {
                        anyhow::bail!(
                        "Refusing to rewrite body of {}: duplicate frontmatter block detected after body extraction",
                        path.display()
                    );
                    }
                }
                _ => {
                    anyhow::bail!(
                    "Refusing to rewrite body of {}: serialized document missing single frontmatter block",
                    path.display()
                );
                }
            }
            (
                new_content,
                body_chars_before,
                body_chars_after,
                new_modified,
                diff,
                doc_id,
            )
        };

    atomic_write_file(path, &new_content, "rewrite_body")?;

    let commit_msg = format!("rewrite({}): body", doc_id);
    let _ = git_commit_file(path, &commit_msg);

    Ok(RewriteBodyResult {
        body_chars_before,
        body_chars_after,
        modified,
        diff,
    })
}

/// Result of [`upsert_section`].
#[derive(Debug, Clone)]
pub struct UpsertSectionResult {
    pub modified: String,
    pub created: bool,
    pub heading: String,
    pub body_bytes: usize,
}

/// Replace an existing markdown section matching `heading` (case-insensitive ATX title)
/// or insert a new section at the end of the body when absent.
///
/// Honors `expected_modified` CAS and enforces primitive body size ceilings (`index` <= 8,000 B,
/// `knowledge` <= 8,000 B) before touching disk.
pub fn upsert_section(
    path: &Path,
    heading: &str,
    content: &str,
    expected_modified: Option<&str>,
) -> Result<UpsertSectionResult> {
    with_path_lock(path, || {
        upsert_section_inner(path, heading, content, expected_modified)
    })
}

fn format_new_heading_line(heading: &str, clean_title: &str) -> String {
    let trimmed = heading.trim_start();
    if trimmed.starts_with('#') {
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        let after = &trimmed[hashes..];
        if (1..=6).contains(&hashes) && (after.starts_with(' ') || after.starts_with('\t')) {
            return format!("{} {}", &trimmed[..hashes], clean_title);
        }
    }
    format!("## {}", clean_title)
}

fn upsert_section_inner(
    path: &Path,
    heading: &str,
    content: &str,
    expected_modified: Option<&str>,
) -> Result<UpsertSectionResult> {
    use gray_matter::engine::YAML;
    use gray_matter::Matter;

    let clean_heading = heading.trim().trim_start_matches('#').trim();
    if clean_heading.is_empty() {
        return Err(anyhow::Error::new(ValidationError(
            "heading cannot be empty".to_string(),
        )));
    }

    let file_content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read: {}", path.display()))?;

    let matter = Matter::<YAML>::new();
    let parsed = matter.parse(&file_content);

    let mut fm: serde_json::Map<String, serde_json::Value> = parsed
        .data
        .as_ref()
        .and_then(|d| d.deserialize::<serde_json::Value>().ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    if fm.is_empty() {
        match extract_raw_frontmatter(&file_content) {
            RawFrontmatter::Unterminated => {
                anyhow::bail!(
                    "Refusing to upsert section in {}: frontmatter opens with '---' but has no valid closing '---' delimiter.",
                    path.display()
                );
            }
            RawFrontmatter::Present(raw) if !raw.trim().is_empty() => {
                if let Some(dup) = first_duplicate_top_level_key(&raw) {
                    anyhow::bail!(
                        "Refusing to upsert section in {}: frontmatter has a duplicate top-level key '{}'",
                        path.display(),
                        dup
                    );
                }
                match serde_yaml::from_str::<serde_json::Value>(&raw) {
                    Ok(serde_json::Value::Object(map)) if !map.is_empty() => {
                        fm = map;
                    }
                    Ok(serde_json::Value::Null) | Ok(serde_json::Value::Object(_)) => {}
                    _ => {
                        anyhow::bail!(
                            "Refusing to upsert section in {}: existing frontmatter could not be parsed.",
                            path.display()
                        );
                    }
                }
            }
            _ => {}
        }
    }

    if frontmatter_status_is_settling(&fm) {
        return Err(settling_lock_error(path));
    }

    if let Some(expected) = expected_modified {
        let actual = fm.get("modified").and_then(|v| v.as_str()).unwrap_or("");
        let actual_lm = fm.get("last_modified").and_then(|v| v.as_str());
        if actual != expected && actual_lm != Some(expected) {
            return Err(StaleWrite {
                expected_modified: expected.to_string(),
                actual_modified: actual.to_string(),
            }
            .into());
        }
    }

    let (new_body, created) = if find_section_content_span(&parsed.content, clean_heading).is_ok() {
        let edited =
            apply_exact_or_section_edit(&parsed.content, None, content, Some(clean_heading))?;
        (edited, false)
    } else {
        let heading_line = format_new_heading_line(heading, clean_heading);
        let base = parsed.content.trim_end();
        let trimmed_sec = content.trim_matches('\n');
        let built = if base.is_empty() {
            if trimmed_sec.is_empty() {
                heading_line
            } else {
                format!("{heading_line}\n\n{trimmed_sec}")
            }
        } else if trimmed_sec.is_empty() {
            format!("{base}\n\n{heading_line}")
        } else {
            format!("{base}\n\n{heading_line}\n\n{trimmed_sec}")
        };
        (built, true)
    };

    let trimmed_body = new_body.trim();
    if let Some(doc_type) = fm.get("type").and_then(|v| v.as_str()) {
        validate_primitive_body_size(doc_type, trimmed_body)?;
    }

    let new_modified = chrono::Utc::now().to_rfc3339();
    fm.insert(
        "modified".to_string(),
        serde_json::Value::String(new_modified.clone()),
    );
    fm.remove("last_modified");

    let yaml = serde_yaml::to_string(&fm).context("Failed to serialize frontmatter")?;
    let new_content = if trimmed_body.is_empty() {
        format!("---\n{}---\n", yaml)
    } else {
        format!("---\n{}---\n\n{}\n", yaml, trimmed_body)
    };

    atomic_write_file(path, &new_content, "upsert_section")?;

    let doc_id = fm
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document")
                .to_string()
        });
    let commit_msg = format!("upsert({}): {}", doc_id, clean_heading);
    let _ = git_commit_file(path, &commit_msg);

    Ok(UpsertSectionResult {
        modified: new_modified,
        created,
        heading: clean_heading.to_string(),
        body_bytes: trimmed_body.len(),
    })
}

/// Internal append helper used by task completion (`complete_task` / `release_task`)
/// to attach structured `## Completion Evidence` blocks on `task` nodes without bypassing
/// the `log`-only restriction on the public `append` surface.
pub(crate) fn append_raw_block_unchecked(
    path: &Path,
    content: &str,
    commit_label: &str,
) -> Result<String> {
    with_path_lock(path, || {
        append_to_document_inner(path, content, None, None, true, Some(commit_label))
    })
}

/// Append timestamped content to an existing `type: log` document.
///
/// Restricted exclusively to `log` documents (including normalized legacy `daily`,
/// `meeting`, `session-log`, `transcript`, `verbatim-log`). Non-`log` documents
/// are rejected cleanly with [`ValidationError`].
///
/// `expected_modified`: optional compare-and-swap precondition — when `Some`, rejects
/// with [`StaleWrite`] unless it matches the document's current `modified` value.
///
/// Returns the new `modified` timestamp on success.
pub fn append_to_document(
    path: &Path,
    content: &str,
    section: Option<&str>,
    expected_modified: Option<&str>,
) -> Result<String> {
    with_path_lock(path, || {
        append_to_document_inner(path, content, section, expected_modified, false, None)
    })
}

fn append_to_document_inner(
    path: &Path,
    content: &str,
    section: Option<&str>,
    expected_modified: Option<&str>,
    allow_non_log_internal: bool,
    commit_label_override: Option<&str>,
) -> Result<String> {
    use gray_matter::engine::YAML;
    use gray_matter::Matter;

    let file_content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read: {}", path.display()))?;

    let matter = Matter::<YAML>::new();
    let result = matter.parse(&file_content);

    // Update modified timestamp in frontmatter
    let mut fm: serde_json::Map<String, serde_json::Value> = result
        .data
        .as_ref()
        .and_then(|d| d.deserialize::<serde_json::Value>().ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    if fm.is_empty() {
        match extract_raw_frontmatter(&file_content) {
            RawFrontmatter::Unterminated => {
                anyhow::bail!(
                    "Refusing to append to {}: frontmatter opens with '---' but has no valid closing '---' delimiter. \
                     Restore the frontmatter from server truth (or fix it by hand) before appending.",
                    path.display()
                );
            }
            RawFrontmatter::Present(raw) if !raw.trim().is_empty() => {
                if let Some(dup) = first_duplicate_top_level_key(&raw) {
                    anyhow::bail!(
                        "Refusing to append to {}: frontmatter has a duplicate top-level key '{}'",
                        path.display(),
                        dup
                    );
                }
                match serde_yaml::from_str::<serde_json::Value>(&raw) {
                    Ok(serde_json::Value::Object(map)) if !map.is_empty() => {
                        fm = map;
                    }
                    Ok(serde_json::Value::Null) | Ok(serde_json::Value::Object(_)) => {}
                    _ => {
                        anyhow::bail!(
                            "Refusing to append to {}: existing frontmatter could not be parsed. \
                             Restore the frontmatter from server truth (or fix it by hand) before appending.",
                            path.display()
                        );
                    }
                }
            }
            _ => {}
        }
    }

    if !allow_non_log_internal && frontmatter_status_is_settling(&fm) {
        return Err(settling_lock_error(path));
    }

    if !allow_non_log_internal {
        let raw_type = fm.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let canonical_type = if raw_type.trim().is_empty() {
            ""
        } else {
            crate::graph::normalize_node_type(raw_type)
        };
        if canonical_type != "log" {
            return Err(anyhow::Error::new(ValidationError(format!(
                "append is restricted exclusively to 'log' documents (got type '{}'); use upsert_section or edit_body instead",
                if raw_type.trim().is_empty() { "untyped" } else { raw_type }
            ))));
        }
    }

    if let Some(expected) = expected_modified {
        let actual = fm.get("modified").and_then(|v| v.as_str()).unwrap_or("");
        let actual_lm = fm.get("last_modified").and_then(|v| v.as_str());
        if actual != expected && actual_lm != Some(expected) {
            return Err(StaleWrite {
                expected_modified: expected.to_string(),
                actual_modified: actual.to_string(),
            }
            .into());
        }
    }

    let new_modified = chrono::Utc::now().to_rfc3339();
    fm.insert(
        "modified".to_string(),
        serde_json::Value::String(new_modified.clone()),
    );
    fm.remove("last_modified");

    let yaml = serde_yaml::to_string(&fm).context("Failed to serialize frontmatter")?;

    let now = chrono::Utc::now().format("%Y-%m-%d %H:%M UTC");
    let trimmed_content = content.trim();
    let formatted_block = if trimmed_content.is_empty() {
        format!("**{}**", now)
    } else {
        format!("**{}**\n\n{}", now, trimmed_content)
    };

    let body = result.content.clone();

    let new_body = if let Some(heading) = section {
        // Find ## {heading} and insert before the next heading
        let pattern = format!("## {}", heading);
        if let Some(section_pos) = body.find(&pattern) {
            let after_heading = section_pos + pattern.len();
            // Find next ## heading after this section
            let rest = &body[after_heading..];
            if let Some(next_heading) = rest.find("\n## ") {
                let insert_pos = after_heading + next_heading;
                let before_part = body[..insert_pos].trim_end();
                let after_part = body[insert_pos..].trim_start_matches('\n');
                format!("{}\n\n{}\n\n{}", before_part, formatted_block, after_part)
            } else {
                // No next heading — append to end
                let trimmed = body.trim_end();
                if trimmed.is_empty() {
                    formatted_block
                } else {
                    format!("{}\n\n{}", trimmed, formatted_block)
                }
            }
        } else {
            // Section not found — create it and append
            let trimmed = body.trim_end();
            if trimmed.is_empty() {
                format!("## {}\n\n{}", heading, formatted_block)
            } else {
                format!("{}\n\n## {}\n\n{}", trimmed, heading, formatted_block)
            }
        }
    } else {
        // No section — append to end of body
        let trimmed = body.trim_end();
        if trimmed.is_empty() {
            formatted_block
        } else {
            format!("{}\n\n{}", trimmed, formatted_block)
        }
    };

    let new_content = format!("---\n{}---\n\n{}\n", yaml, new_body.trim());
    atomic_write_file(path, &new_content, "append_to_document")?;

    let doc_id = fm
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document")
                .to_string()
        });
    let commit_msg = format!(
        "append({}): {}",
        doc_id,
        commit_label_override.or(section).unwrap_or("body")
    );
    let _ = git_commit_file(path, &commit_msg);

    Ok(new_modified)
}

/// Delete a document file from disk.
///
/// Returns the absolute path that was deleted (for VectorStore cleanup).
pub fn delete_document(path: &Path) -> Result<PathBuf> {
    use gray_matter::engine::YAML;
    use gray_matter::Matter;

    let abs_path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };

    with_path_lock(&abs_path, || {
        if !abs_path.exists() {
            anyhow::bail!("File not found: {}", abs_path.display());
        }

        let content_opt = std::fs::read_to_string(&abs_path).ok();
        if let Some(ref content) = content_opt {
            if file_content_status_is_settling(content) {
                return Err(settling_lock_error(&abs_path));
            }
        }

        let matter = Matter::<YAML>::new();
        let doc_id = content_opt
            .and_then(|content| {
                let parsed = matter.parse(&content);
                parsed
                    .data
                    .and_then(|d| d.deserialize::<serde_json::Value>().ok())
                    .and_then(|v| {
                        v.get("id")
                            .and_then(|id| id.as_str())
                            .map(|s| s.to_string())
                    })
            })
            .unwrap_or_else(|| {
                abs_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("document")
                    .to_string()
            });

        std::fs::remove_file(&abs_path)
            .with_context(|| format!("Failed to delete: {}", abs_path.display()))?;

        let commit_msg = format!("delete({}): {}", doc_id, abs_path.display());
        let _ = git_commit_file(&abs_path, &commit_msg);

        Ok(abs_path.clone())
    })
}

/// Default subdirectory for a document of `doc_type`, used by `create` and
/// `convert_document` when no `dir` is given.
pub fn default_subdir_for_type(doc_type: &str) -> &'static str {
    match doc_type {
        "task" | "epic" | "learn" => "tasks",
        "target" | "goal" | "capability" => "targets",
        "memory" => "memories",
        "contact" | "person" | "org" | "organization" | "organisation" => "contacts",
        "log" | "session-log" | "transcript" | "verbatim-log" | "meeting" => "logs",
        "daily" => "daily",
        "work" | "review" | "case" | "spec" | "audit-report" => "works",
        "workflow" | "template" => "workflows",
        _ => "notes",
    }
}

/// Canonical document type for workflows.
pub const WORKFLOW_TYPE: &str = "workflow";

/// Legacy document type alias for workflows.
pub const TEMPLATE_TYPE: &str = "template";

/// Default directory for a workflow (`type: workflow`): `<project>/workflows`
/// when project-scoped, else `workflows` (PKB tier).
pub fn template_subdir(project: Option<&str>) -> Result<String> {
    match project.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) => {
            if !is_safe_relative_path(p) {
                anyhow::bail!("Invalid project for workflow placement: {}", p);
            }
            Ok(format!("{}/workflows", p))
        }
        None => Ok("workflows".to_string()),
    }
}

/// Filename for a workflow (`type: workflow`): the ID in snake_case, with no
/// title slug — `wf-email-sweep` -> `wf_email_sweep.md`.
pub fn template_filename(id: &str) -> Result<String> {
    let stem = title_to_snake_case(id);
    let stem = if stem.is_empty() {
        sanitize_explicit_id(id)
    } else {
        stem
    };
    let filename = format!("{}.md", stem);
    let len = filename.chars().count();
    if len > MAX_FILENAME_LEN {
        anyhow::bail!(
            "Filename '{}' is too long ({} characters). Limit is {} characters.",
            filename,
            len,
            MAX_FILENAME_LEN
        );
    }
    Ok(filename)
}

/// Outcome of [`convert_document`]. Paths are absolute.
#[derive(Debug, Clone)]
pub struct ConvertResult {
    pub id: String,
    pub title: String,
    pub old_type: Option<String>,
    pub new_type: String,
    pub status: Option<String>,
    pub old_path: PathBuf,
    pub new_path: PathBuf,
    pub retyped: bool,
    pub moved: bool,
}

/// Convert an existing document in place: replace its frontmatter `type`,
/// optionally update `title`, then move and rename the same file to
/// `<dir>/<id>_<title_or_slug>.md` (`<dir>/<snake_case id>.md` for `type: workflow`).
/// The ID is kept — it is written into frontmatter before the rename, so a
/// document whose ID was only its filename stem keeps that ID afterwards.
///
/// - `dir` defaults to [`default_subdir_for_type`] for `new_type`; for
///   `workflow` (or legacy `template` / `work` with `genre: template`) it is
///   [`template_subdir`] of the document's `project`.
/// - Converting to a task type (`TASK_TYPES`) requires a valid task status:
///   `status` if given, else the existing status, else `inbox`. An existing
///   status that is not a valid task status is rejected unless `status`
///   replaces it.
///
/// All checks run before any write. The retype and the rename are separate
/// git commits, so the rename is recorded as a pure rename. Re-running with
/// the same arguments is a no-op, and finishes a conversion whose move failed.
pub fn convert_document(
    root: &Path,
    abs_path: &Path,
    id: &str,
    title: &str,
    new_type: Option<&str>,
    new_title: Option<&str>,
    slug: Option<&str>,
    dir: Option<&str>,
    status: Option<&str>,
) -> Result<ConvertResult> {
    with_path_lock(abs_path, || {
        convert_document_inner(
            root, abs_path, id, title, new_type, new_title, slug, dir, status,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn convert_document_inner(
    root: &Path,
    abs_path: &Path,
    id: &str,
    title: &str,
    new_type: Option<&str>,
    new_title: Option<&str>,
    slug: Option<&str>,
    dir: Option<&str>,
    status: Option<&str>,
) -> Result<ConvertResult> {
    use gray_matter::engine::YAML;
    use gray_matter::Matter;

    let content = std::fs::read_to_string(abs_path)
        .with_context(|| format!("Failed to read: {}", abs_path.display()))?;
    let fm: serde_json::Map<String, serde_json::Value> = Matter::<YAML>::new()
        .parse(&content)
        .data
        .and_then(|d| d.deserialize::<serde_json::Value>().ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let fm_str = |k: &str| fm.get(k).and_then(|v| v.as_str()).map(String::from);
    let old_type = fm_str("type");
    let old_status = fm_str("status");
    if old_status
        .as_deref()
        .is_some_and(|s| s.trim() == "settling")
    {
        return Err(settling_lock_error(abs_path));
    }
    let old_title = fm_str("title").unwrap_or_else(|| title.to_string());

    let effective_type = match new_type {
        Some(t) => {
            if !crate::graph::is_valid_node_type(t) {
                let valid_types = crate::graph::VALID_NODE_TYPES.join(", ");
                anyhow::bail!("Invalid node type: {}. Must be one of: {}", t, valid_types);
            }
            t.to_string()
        }
        None => old_type.as_deref().unwrap_or("knowledge").to_string(),
    };

    let effective_title = new_title.unwrap_or(&old_title).to_string();

    if let Some(d) = dir {
        if d.trim().is_empty() || !is_safe_relative_path(d) {
            anyhow::bail!("Invalid dir path: must be relative and cannot contain '..'");
        }
    }
    if let Some(s) = status {
        if !crate::graph::is_valid_status(s) {
            anyhow::bail!("Invalid status: {}", s);
        }
        if s == "settling" {
            return Err(anyhow::Error::new(ValidationError(
                "'settling' is a server-managed lifecycle status and cannot be set manually."
                    .to_string(),
            )));
        }
    }

    let new_status = if crate::graph::TASK_TYPES.contains(&effective_type.as_str()) {
        match (status, old_status.as_deref()) {
            (Some(s), _) => Some(s.to_string()),
            (None, Some(s)) if crate::graph::is_valid_status(s) => Some(s.to_string()),
            (None, Some(s)) => anyhow::bail!(
                "Existing status '{}' is not a valid task status; pass `status` to replace it",
                s
            ),
            (None, None) => Some("inbox".to_string()),
        }
    } else {
        status.map(String::from).or(old_status.clone())
    };

    let is_template = is_workflow_template(&effective_type, fm_str("genre").as_deref());
    let subdir = match dir {
        Some(d) => d.to_string(),
        None if is_template => template_subdir(fm_str("project").as_deref())?,
        None => default_subdir_for_type(&effective_type).to_string(),
    };
    let target_dir = root.join(&subdir);
    let filename = if is_template {
        template_filename(&sanitize_explicit_id(id))?
    } else {
        let slug_source = slug.unwrap_or(&effective_title);
        generate_filename(&sanitize_explicit_id(id), slug_source)?
    };
    let new_path = target_dir.join(filename);
    let moved = new_path != abs_path;
    if moved && new_path.exists() {
        anyhow::bail!("Target file already exists: {}", new_path.display());
    }

    let mut updates = HashMap::new();
    if old_type.as_deref() != Some(&effective_type) {
        updates.insert("type".to_string(), serde_json::json!(effective_type));
    }
    if fm_str("id").as_deref() != Some(id) {
        updates.insert("id".to_string(), serde_json::json!(id));
    }
    if fm_str("title").as_deref() != Some(&effective_title) {
        updates.insert("title".to_string(), serde_json::json!(effective_title));
    }
    if new_status != old_status {
        updates.insert("status".to_string(), serde_json::json!(new_status));
    }
    if moved {
        let new_stem = new_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let mut existing_all = Vec::new();
        for key in ["alias", "aliases"] {
            if let Some(arr) = fm.get(key).and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        existing_all.push(s.to_string());
                    }
                }
            } else if let Some(s) = fm.get(key).and_then(|v| v.as_str()) {
                existing_all.push(s.to_string());
            }
        }
        let mut aliases = match fm.get("alias") {
            Some(serde_json::Value::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect::<Vec<_>>(),
            Some(serde_json::Value::String(s)) => vec![s.clone()],
            _ => Vec::new(),
        };
        let mut added = false;
        if let Some(old_stem) = abs_path.file_stem().and_then(|s| s.to_str()) {
            if old_stem != id && old_stem != new_stem && !existing_all.iter().any(|a| a == old_stem)
            {
                aliases.push(old_stem.to_string());
                existing_all.push(old_stem.to_string());
                added = true;
            }
        }
        if let Some(old_id) = fm_str("id") {
            if old_id != id && !existing_all.iter().any(|a| a == &old_id) {
                aliases.push(old_id);
                added = true;
            }
        }
        if added {
            updates.insert("alias".to_string(), serde_json::json!(aliases));
        }
    }
    let retyped = updates.contains_key("type");

    // Step 1: update frontmatter in place (update_document commits the file).
    if !updates.is_empty() {
        update_document(abs_path, updates)?;
    }

    // Step 2: move + rename, committed together so git records a rename.
    if moved {
        std::fs::create_dir_all(&target_dir)
            .with_context(|| format!("Failed to create directory: {}", target_dir.display()))?;
        std::fs::rename(abs_path, &new_path).with_context(|| {
            format!(
                "Frontmatter updated but move failed: {} -> {}",
                abs_path.display(),
                new_path.display()
            )
        })?;
        if let Some(repo_root) = find_repo_root(&new_path) {
            let msg = format!(
                "convert({}): {} -> {}",
                id,
                abs_path.strip_prefix(root).unwrap_or(abs_path).display(),
                new_path.strip_prefix(root).unwrap_or(&new_path).display()
            );
            let _ = git_commit_paths(&repo_root, &[abs_path, new_path.as_path()], &msg);
        }
    }

    Ok(ConvertResult {
        id: id.to_string(),
        title: effective_title,
        old_type,
        new_type: effective_type,
        status: new_status,
        old_path: abs_path.to_path_buf(),
        new_path,
        retyped,
        moved,
    })
}

fn append_severity_field(fm: &mut String, sev: i32) {
    fm.push_str(&format!("severity: {}\n", sev));
}

pub(crate) fn strip_dead_set_by_from_links(links: &mut [serde_json::Value]) {
    for entry in links.iter_mut() {
        if let Some(obj) = entry.as_object_mut() {
            obj.remove("set_by");
        }
    }
}

/// Escape a string for YAML double-quoted scalar form.
///
/// Replaces the four characters that break a single-line `"..."` scalar:
/// `\` (must escape first), `"`, `\n`, and `\r`. Tabs are passed through —
/// YAML allows them in double-quoted scalars.
///
/// Background: the previous one-liner `s.replace('"', "\\\"")` only escaped
/// embedded quotes. Strings containing newlines were emitted verbatim, e.g.
/// `consequence: "line1\nline2"` (with a literal newline). serde_yaml folds
/// such cases to a space silently, while gray_matter (used by the MCP
/// `get_task` reader) rejects the whole frontmatter and returns `Null` —
/// which surfaced as `frontmatter: null`, `parent: null`, default priority,
/// and a stub body for any task whose `consequence` / `release_summary` /
/// title / stakeholder field happened to contain a newline. Re-confirmation
/// encountered in production.
pub(crate) fn yaml_escape_double_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x20 || c == '\x7f' => {
                use std::fmt::Write;
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c if c.is_control() || c == '\u{2028}' || c == '\u{2029}' => {
                use std::fmt::Write;
                let code = c as u32;
                if code <= 0xffff {
                    let _ = write!(out, "\\u{:04x}", code);
                } else {
                    let _ = write!(out, "\\U{:08x}", code);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// Validate that a generated markdown document's YAML frontmatter parses cleanly
/// as a mapping with `id` and `title` before writing to disk.
pub(crate) fn validate_frontmatter_before_write(content: &str) -> Result<()> {
    let matter = gray_matter::Matter::<gray_matter::engine::YAML>::new();
    let parsed = matter.parse(content);
    let data = parsed
        .data
        .ok_or_else(|| anyhow::anyhow!("Generated frontmatter is missing or unparseable YAML"))?;
    let val = data
        .deserialize::<serde_json::Value>()
        .context("Generated frontmatter failed YAML deserialization")?;
    let obj = val.as_object().ok_or_else(|| {
        anyhow::anyhow!("Generated frontmatter did not deserialize to a YAML mapping")
    })?;
    if !obj.contains_key("id") || !obj.contains_key("title") {
        anyhow::bail!("Generated frontmatter is missing required 'id' or 'title' key");
    }
    Ok(())
}

fn append_goal_type_field(fm: &mut String, gt: &str) {
    fm.push_str(&format!("goal_type: {}\n", gt));
}

/// Generate a new random document ID: `{prefix}-{8 random hex chars}`.
pub(crate) fn generate_id(prefix: &str) -> String {
    crate::graph::create_id(&sanitize_prefix(prefix))
}

/// Sanitize a prefix string to prevent path traversal and invalid IDs.
/// Strips path separators, `..`, and non-alphanumeric/hyphen characters.
pub fn sanitize_prefix(prefix: &str) -> String {
    let sanitized: String = prefix
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .to_lowercase();
    // Collapse consecutive hyphens and underscores, then join with underscore
    let collapsed: String = sanitized
        .split(['-', '_'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    if collapsed.is_empty() {
        "doc".to_string()
    } else {
        collapsed
    }
}

/// Sanitize a caller-supplied, already-complete explicit ID: strip path
/// separators and invalid characters, but preserve the caller's original
/// hyphen/underscore separators as-is. Unlike `sanitize_prefix` (which
/// normalizes a bare prefix fragment onto the underscore convention before
/// `create_id` appends a hash), an explicit ID is used verbatim for the
/// filename and must round-trip through `GraphStore::resolve` unchanged —
/// rewriting its separators breaks lookups for any caller that already knows
/// the ID it passed in (e.g. session epics, batch subtask IDs).
pub fn sanitize_explicit_id(id: &str) -> String {
    let sanitized: String = id
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .to_lowercase();
    if sanitized.is_empty() {
        "doc".to_string()
    } else {
        sanitized
    }
}

/// Result of a bulk reparent operation on a single file.
#[derive(Debug)]
pub enum ReparentResult {
    /// File was updated (or would be updated in dry-run mode).
    Updated(PathBuf),
    /// File was skipped because its permalink matches the parent_id.
    SkippedSelf(PathBuf),
    /// File was skipped because it already has the correct parent.
    SkippedAlreadyParented(PathBuf),
}

/// Bulk reparent: set `parent` field in YAML frontmatter for all .md files
/// matching a directory path or glob pattern.
///
/// - `pattern`: directory path or glob pattern (e.g. "archive/" or "tasks/*.md")
/// - `parent_id`: the parent ID to set
/// - `dry_run`: if true, don't write changes, just report what would change
///
/// Returns a list of results for each file processed.
pub fn bulk_reparent(
    root: &Path,
    pattern: &str,
    parent_id: &str,
    dry_run: bool,
) -> Result<Vec<ReparentResult>> {
    use gray_matter::engine::YAML;
    use gray_matter::Matter;

    // Resolve the pattern to a list of .md files
    let resolved = resolve_path_or_glob(root, pattern);
    if resolved.is_empty() {
        anyhow::bail!("No .md files found matching pattern: {}", pattern);
    }

    let matter = Matter::<YAML>::new();
    let mut results = Vec::new();

    for path in &resolved {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read: {}", path.display()))?;

        let parsed = matter.parse(&content);

        let fm: serde_json::Map<String, serde_json::Value> = parsed
            .data
            .as_ref()
            .and_then(|d| d.deserialize::<serde_json::Value>().ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();

        // Skip if this file IS the parent (by permalink or id match)
        let file_id = fm.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let file_permalink = fm.get("permalink").and_then(|v| v.as_str()).unwrap_or("");
        if file_id == parent_id || file_permalink == parent_id {
            results.push(ReparentResult::SkippedSelf(path.clone()));
            continue;
        }

        // Skip if already has the correct parent
        if let Some(existing_parent) = fm.get("parent").and_then(|v| v.as_str()) {
            if existing_parent == parent_id {
                results.push(ReparentResult::SkippedAlreadyParented(path.clone()));
                continue;
            }
        }

        if !dry_run {
            let mut updates = HashMap::new();
            updates.insert(
                "parent".to_string(),
                serde_json::Value::String(parent_id.to_string()),
            );
            update_document(path, updates)
                .with_context(|| format!("Failed to update: {}", path.display()))?;
        }

        results.push(ReparentResult::Updated(path.clone()));
    }

    Ok(results)
}

/// Resolve a pattern to a list of .md files.
///
/// If `pattern` is a directory (absolute or relative to root), returns all .md
/// files in that directory (non-recursive). If it contains glob characters
/// (`*`, `?`, `[`), uses glob matching relative to root. Otherwise treats it
/// as a directory path.
fn resolve_path_or_glob(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let path = if Path::new(pattern).is_absolute() {
        PathBuf::from(pattern)
    } else {
        root.join(pattern)
    };
    let canon_root = std::fs::canonicalize(root).ok();
    let is_excluded = |p: &Path| {
        let rel = p.strip_prefix(root).ok().or_else(|| {
            canon_root
                .as_ref()
                .and_then(|cr| p.strip_prefix(cr).ok())
        });
        rel.is_some_and(crate::pkb::is_excluded_root_file)
    };

    // If it's a directory, list .md files in it (non-recursive)
    if path.is_dir() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&path)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "md"))
            .filter(|p| !is_excluded(p))
            .collect();
        files.sort();
        return files;
    }

    // Try glob pattern
    if pattern.contains('*') || pattern.contains('?') || pattern.contains('[') {
        let glob_pattern = if Path::new(pattern).is_absolute() {
            pattern.to_string()
        } else {
            format!("{}/{}", root.display(), pattern)
        };
        if let Ok(paths) = glob::glob(&glob_pattern) {
            let mut files: Vec<PathBuf> = paths
                .filter_map(|p| p.ok())
                .filter(|p| p.extension().is_some_and(|ext| ext == "md"))
                .filter(|p| !is_excluded(p))
                .collect();
            files.sort();
            return files;
        }
    }

    Vec::new()
}

/// Expand environment variables in a string.
///
/// Handles `${VAR}` and `$VAR` patterns. Unresolved variables are left as-is.
/// Also expands `~` at the start to the user's home directory.
pub fn expand_env_vars(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    // Handle ~ at start
    if chars.peek() == Some(&'~') {
        chars.next();
        if chars.peek().is_none() || chars.peek() == Some(&'/') {
            if let Some(home) = dirs::home_dir() {
                result.push_str(&home.to_string_lossy());
            } else {
                result.push('~');
            }
        } else {
            result.push('~');
        }
    }

    while let Some(c) = chars.next() {
        if c == '$' {
            if chars.peek() == Some(&'{') {
                chars.next(); // consume '{'
                let var_name: String = chars.by_ref().take_while(|&ch| ch != '}').collect();
                if !var_name.is_empty() {
                    match std::env::var(&var_name) {
                        Ok(val) => result.push_str(&val),
                        Err(_) => {
                            result.push_str("${");
                            result.push_str(&var_name);
                            result.push('}');
                        }
                    }
                }
            } else {
                let mut var_name = String::new();
                while let Some(&ch) = chars.peek() {
                    if ch.is_alphanumeric() || ch == '_' {
                        var_name.push(ch);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if !var_name.is_empty() {
                    match std::env::var(&var_name) {
                        Ok(val) => result.push_str(&val),
                        Err(_) => {
                            result.push('$');
                            result.push_str(&var_name);
                        }
                    }
                } else {
                    result.push('$');
                }
            }
        } else {
            result.push(c);
        }
    }

    result
}

/// Convert a title to a URL-safe slug.
fn slugify(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Maximum allowed character length for a PKB filename (including the `.md` extension).
/// Keeps filenames short and descriptive, preventing run-on titles from ballooning filenames.
pub const MAX_FILENAME_LEN: usize = 80;

/// Maximum allowed character length for an agent-supplied slug.
pub const MAX_SLUG_LEN: usize = 30;

/// Deprecated alias for backwards compatibility.
pub const MAX_FILENAME_SLUG_LEN: usize = 80;

/// Validate a path is relative and safe from traversal.
pub fn is_safe_relative_path(path: &str) -> bool {
    if path.starts_with('/') {
        return false;
    }
    for component in std::path::Path::new(path).components() {
        if matches!(
            component,
            std::path::Component::ParentDir | std::path::Component::RootDir
        ) {
            return false;
        }
    }
    true
}

/// Convert a title to a snake_case slug.
pub fn title_to_snake_case(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .split('_')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

/// Truncate a snake slug to a max length in characters, ensuring no trailing underscore.
pub fn truncate_snake_slug(slug: &str, max_chars: usize) -> &str {
    if slug.chars().count() <= max_chars {
        return slug.trim_end_matches('_');
    }
    let truncated = match slug.char_indices().nth(max_chars) {
        Some((idx, _)) => &slug[..idx],
        None => slug,
    };
    truncated.trim_end_matches('_')
}

/// Validate an explicitly supplied filename.
/// Returns an error if it contains path separators or exceeds [`MAX_FILENAME_LEN`] characters.
pub fn validate_explicit_filename(filename: &str) -> Result<String> {
    if filename.contains('/') || filename.contains('\\') {
        anyhow::bail!("Filename cannot contain path separators: '{}'", filename);
    }
    let filename = if filename.ends_with(".md") {
        filename.to_string()
    } else {
        format!("{}.md", filename)
    };
    let len = filename.chars().count();
    if len > MAX_FILENAME_LEN {
        anyhow::bail!(
            "Filename '{}' is too long ({} characters). Limit is {} characters.",
            filename,
            len,
            MAX_FILENAME_LEN
        );
    }
    Ok(filename)
}

/// Check if an ID matches the daily note naming convention: `YYYYMMDD-daily` (e.g. `20261009-daily`).
pub fn is_daily_id(id: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"^\d{8}-daily$").unwrap());
    re.is_match(id)
}

/// Extract a `YYYY-MM-DD` date string from a daily note ID (`YYYY-MM-DD`, `daily-YYYY-MM-DD`, or `YYYYMMDD-daily`).
fn extract_daily_date_from_id(id: &str) -> Option<String> {
    static RE_DASH: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static RE_COMPACT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re_dash = RE_DASH.get_or_init(|| regex::Regex::new(r"(\d{4}-\d{2}-\d{2})").unwrap());
    if let Some(cap) = re_dash.captures(id) {
        return Some(cap[1].to_string());
    }
    let re_compact =
        RE_COMPACT.get_or_init(|| regex::Regex::new(r"^(\d{4})(\d{2})(\d{2})-daily$").unwrap());
    re_compact
        .captures(id)
        .map(|cap| format!("{}-{}-{}", &cap[1], &cap[2], &cap[3]))
}

/// Helper to generate a unified prefix-based filename.
///
/// When the client supplies no filename, a filename derived from an over-long
/// title is cut to [`MAX_FILENAME_LEN`] with no error.
/// An error is returned only if the prefix alone (plus `.md`) exceeds [`MAX_FILENAME_LEN`].
pub fn generate_filename(prefix: &str, title: &str) -> Result<String> {
    let prefix_len = prefix.chars().count();
    let dot_md_len = 3; // ".md"

    if is_daily_id(prefix) {
        let filename = format!("{}.md", prefix);
        let len = filename.chars().count();
        if len > MAX_FILENAME_LEN {
            anyhow::bail!(
                "Filename '{}' is too long ({} characters). Limit is {} characters.",
                filename,
                len,
                MAX_FILENAME_LEN
            );
        }
        return Ok(filename);
    }

    if prefix_len + dot_md_len > MAX_FILENAME_LEN {
        let filename = format!("{}.md", prefix);
        let len = filename.chars().count();
        anyhow::bail!(
            "Filename '{}' is too long ({} characters). Limit is {} characters.",
            filename,
            len,
            MAX_FILENAME_LEN
        );
    }

    let slug = title_to_snake_case(title);
    if slug.is_empty() {
        return Ok(format!("{}.md", prefix));
    }

    let overhead = prefix_len + 1 + dot_md_len; // prefix + "_" + ".md"
    if overhead >= MAX_FILENAME_LEN {
        return Ok(format!("{}.md", prefix));
    }

    let max_slug_chars = MAX_FILENAME_LEN - overhead;
    let truncated_slug = truncate_snake_slug(&slug, max_slug_chars);
    if truncated_slug.is_empty() {
        Ok(format!("{}.md", prefix))
    } else {
        Ok(format!("{}_{}.md", prefix, truncated_slug))
    }
}

/// Truncate a slug to `max_len` characters, trimming trailing hyphens.
///
/// Uses `floor_char_boundary` for correctness, though post-`slugify` slugs are
/// always ASCII so byte and char lengths coincide.
fn truncate_slug(slug: &str, max_len: usize) -> &str {
    if slug.len() <= max_len {
        return slug;
    }
    let cut = slug.floor_char_boundary(max_len);
    slug[..cut].trim_end_matches('-')
}

#[cfg(test)]
mod tests {

    /// Write a minimal polecat.yaml registering the slugs tests use, so
    /// project values pass registry validation.
    fn write_test_polecat_yaml(root: &std::path::Path, slugs: &[&str]) {
        let mut content = String::from("projects:\n");
        for s in slugs {
            content.push_str(&format!("  {}: {{}}\n", s));
        }
        std::fs::write(root.join("polecat.yaml"), content).unwrap();
    }
    use super::*;
    use std::fs;

    fn write_md(dir: &Path, name: &str, frontmatter: &str) {
        let path = dir.join(name);
        fs::write(&path, format!("---\n{}---\n\n# Body\n", frontmatter)).unwrap();
    }

    #[test]
    fn test_type_prefix_multibyte_type_does_not_panic() {
        // #686: byte 4 of "café" is inside 'é' (bytes 3..5).
        assert_eq!(type_prefix("café"), "caf");
        assert_eq!(type_prefix("project"), "proj");
        assert_eq!(type_prefix("task"), "task");
    }

    #[test]
    fn test_edit_body_basic_success() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("doc.md");
        let initial = "---\nid: test-doc\nmodified: '2026-01-01T00:00:00Z'\ntitle: Test\n---\n\nInitial body text.\nSecond line.\n";
        fs::write(&path, initial).unwrap();

        let diff = "```diff\n@@ ... @@\n-Second line.\n+Updated second line.\n```";
        let res = edit_body(&path, diff, true, Some("2026-01-01T00:00:00Z"), false).unwrap();
        assert_eq!(res.hunks_applied, 1);
        assert_ne!(res.modified, "2026-01-01T00:00:00Z");
        assert!(res.diff.contains("--- a/test-doc"));
        assert!(res.diff.contains("+++ b/test-doc"));
        assert!(res.diff.contains("-Second line."));
        assert!(res.diff.contains("+Updated second line."));

        let disk_content = fs::read_to_string(&path).unwrap();
        assert!(disk_content.contains("Updated second line."));
        assert!(!disk_content.contains("Second line."));
        assert!(disk_content.contains("title: Test"));
        assert!(disk_content.contains("id: test-doc"));
    }

    #[test]
    fn test_edit_body_dry_run_leaves_disk_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("doc.md");
        let initial = "---\nid: test-doc\nmodified: '2026-01-01T00:00:00Z'\ntitle: Test\n---\n\nInitial body text.\n";
        fs::write(&path, initial).unwrap();

        let diff = "```diff\n@@ ... @@\n-Initial body text.\n+Mutated body text.\n```";
        let res = edit_body(&path, diff, true, Some("2026-01-01T00:00:00Z"), true).unwrap();
        assert_eq!(res.hunks_applied, 1);
        assert_eq!(res.modified, "2026-01-01T00:00:00Z");
        assert!(res.diff.contains("--- a/test-doc"));
        assert!(res.diff.contains("+++ b/test-doc"));
        assert!(res.diff.contains("-Initial body text."));
        assert!(res.diff.contains("+Mutated body text."));

        let disk_content = fs::read_to_string(&path).unwrap();
        assert_eq!(disk_content, initial);
    }

    #[test]
    fn test_edit_body_cas_stale_write_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("doc.md");
        let initial = "---\nid: test-doc\nmodified: '2026-01-01T00:00:00Z'\ntitle: Test\n---\n\nInitial body text.\n";
        fs::write(&path, initial).unwrap();

        let diff = "```diff\n@@ ... @@\n-Initial body text.\n+Mutated body text.\n```";
        let err = edit_body(&path, diff, true, Some("2026-01-02T00:00:00Z"), false).unwrap_err();
        assert!(err.to_string().contains("StaleWrite") || err.is::<StaleWrite>());

        let disk_content = fs::read_to_string(&path).unwrap();
        assert_eq!(disk_content, initial);
    }

    #[test]
    fn test_edit_body_no_match_fails_and_leaves_disk_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("doc.md");
        let initial = "---\nid: test-doc\nmodified: '2026-01-01T00:00:00Z'\ntitle: Test\n---\n\nInitial body text.\n";
        fs::write(&path, initial).unwrap();

        let diff = "```diff\n@@ ... @@\n-Nonexistent line\n+Mutated body text.\n```";
        let err = edit_body(&path, diff, true, None, false).unwrap_err();
        assert!(err.to_string().contains("UnifiedDiffNoMatch"));

        let disk_content = fs::read_to_string(&path).unwrap();
        assert_eq!(disk_content, initial);
    }

    #[test]
    fn test_edit_body_not_unique_fails_and_leaves_disk_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("doc.md");
        let initial = "---\nid: test-doc\nmodified: '2026-01-01T00:00:00Z'\ntitle: Test\n---\n\nrepeat line\nrepeat line\nrepeat line\n";
        fs::write(&path, initial).unwrap();

        let diff = "```diff\n@@ ... @@\n-repeat line\n+changed line\n```";
        let err = edit_body(&path, diff, true, None, false).unwrap_err();
        assert!(err.to_string().contains("UnifiedDiffNotUnique"));

        let disk_content = fs::read_to_string(&path).unwrap();
        assert_eq!(disk_content, initial);
    }

    #[test]
    fn test_edit_body_no_hunks_found_fails_and_leaves_disk_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("doc.md");
        let initial = "---\nid: test-doc\nmodified: '2026-01-01T00:00:00Z'\ntitle: Test\n---\n\nInitial body text.\n";
        fs::write(&path, initial).unwrap();

        let diff = "This is not a diff at all";
        let err = edit_body(&path, diff, true, None, false).unwrap_err();
        assert!(err.to_string().contains("No valid diff hunks found"));

        let disk_content = fs::read_to_string(&path).unwrap();
        assert_eq!(disk_content, initial);
    }

    #[test]
    fn test_edit_body_multi_hunk_partial_failure_leaves_disk_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("doc.md");
        let initial = "---\nid: test-doc\nmodified: '2026-01-01T00:00:00Z'\ntitle: Test\n---\n\nLine 1\nLine 2\nLine 3\n";
        fs::write(&path, initial).unwrap();

        // First hunk matches Line 1, but second hunk does not match Nonexistent
        let diff =
            "```diff\n@@ ... @@\n-Line 1\n+Updated 1\n@@ ... @@\n-Nonexistent\n+Updated 2\n```";
        let err = edit_body(&path, diff, true, None, false).unwrap_err();
        assert!(err.to_string().contains("UnifiedDiffNoMatch"));
        assert!(err.to_string().contains("hunk 2 of 2"));

        let disk_content = fs::read_to_string(&path).unwrap();
        assert_eq!(disk_content, initial);
    }

    #[test]
    fn test_bulk_reparent_dry_run() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let subdir = root.join("archive");
        fs::create_dir_all(&subdir).unwrap();

        write_md(&subdir, "a.md", "id: a-123\ntitle: A\n");
        write_md(&subdir, "b.md", "id: b-456\ntitle: B\n");

        let before = crate::batch_ops::tree_snapshot(root);

        let results = bulk_reparent(root, "archive", "parent-001", true).unwrap();
        assert_eq!(results.len(), 2);
        assert!(matches!(results[0], ReparentResult::Updated(_)));
        assert!(matches!(results[1], ReparentResult::Updated(_)));

        // A dry run must leave every byte alone, not merely the one field in the
        // one file the test happened to look at.
        assert_eq!(
            crate::batch_ops::tree_snapshot(root),
            before,
            "bulk_reparent dry run modified files on disk"
        );

        // Vacuity guard: the same call, executed, has to write.
        bulk_reparent(root, "archive", "parent-001", false).unwrap();
        assert_ne!(
            crate::batch_ops::tree_snapshot(root),
            before,
            "bulk_reparent wrote nothing with dry_run=false — the assertion above \
             proved nothing about the gate"
        );
    }

    #[test]
    fn test_bulk_reparent_apply() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let subdir = root.join("tasks");
        fs::create_dir_all(&subdir).unwrap();

        write_md(&subdir, "t1.md", "id: t1\ntitle: Task1\n");
        write_md(
            &subdir,
            "t2.md",
            "id: t2\ntitle: Task2\nparent: old-parent\n",
        );

        let results = bulk_reparent(root, "tasks", "new-parent", false).unwrap();
        assert_eq!(results.len(), 2);
        assert!(matches!(results[0], ReparentResult::Updated(_)));
        assert!(matches!(results[1], ReparentResult::Updated(_)));

        // Applied: files should have parent field
        let content = fs::read_to_string(subdir.join("t1.md")).unwrap();
        assert!(content.contains("parent: new-parent"));
        let content2 = fs::read_to_string(subdir.join("t2.md")).unwrap();
        assert!(content2.contains("parent: new-parent"));
        assert!(!content2.contains("old-parent"));
    }

    #[test]
    fn test_bulk_reparent_skips_self() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let subdir = root.join("docs");
        fs::create_dir_all(&subdir).unwrap();

        write_md(
            &subdir,
            "parent.md",
            "id: epic-001\npermalink: epic-001\ntitle: Epic\n",
        );
        write_md(&subdir, "child.md", "id: child-001\ntitle: Child\n");

        let results = bulk_reparent(root, "docs", "epic-001", true).unwrap();
        assert_eq!(results.len(), 2);

        let self_skip = results
            .iter()
            .any(|r| matches!(r, ReparentResult::SkippedSelf(_)));
        let updated = results
            .iter()
            .any(|r| matches!(r, ReparentResult::Updated(_)));
        assert!(self_skip, "Should skip the parent file itself");
        assert!(updated, "Should update the child file");
    }

    #[test]
    fn test_bulk_reparent_skips_already_parented() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let subdir = root.join("notes");
        fs::create_dir_all(&subdir).unwrap();

        write_md(
            &subdir,
            "already.md",
            "id: n1\ntitle: Note\nparent: target-parent\n",
        );
        write_md(&subdir, "new.md", "id: n2\ntitle: New Note\n");

        let results = bulk_reparent(root, "notes", "target-parent", true).unwrap();
        assert_eq!(results.len(), 2);

        let already = results
            .iter()
            .any(|r| matches!(r, ReparentResult::SkippedAlreadyParented(_)));
        let updated = results
            .iter()
            .any(|r| matches!(r, ReparentResult::Updated(_)));
        assert!(already, "Should skip already-parented file");
        assert!(updated, "Should update the unparented file");
    }

    #[test]
    fn test_bulk_reparent_no_match() {
        let tmp = tempfile::tempdir().unwrap();
        let result = bulk_reparent(tmp.path(), "nonexistent", "parent-id", true);
        assert!(result.is_err());
    }

    #[test]
    fn expand_env_vars_braced_syntax() {
        std::env::set_var("_TEST_EXPAND_A", "/test/path");
        assert_eq!(expand_env_vars("${_TEST_EXPAND_A}/sub"), "/test/path/sub");
        std::env::remove_var("_TEST_EXPAND_A");
    }

    #[test]
    fn expand_env_vars_unbraced_syntax() {
        std::env::set_var("_TEST_EXPAND_B", "/other");
        assert_eq!(expand_env_vars("$_TEST_EXPAND_B/sub"), "/other/sub");
        std::env::remove_var("_TEST_EXPAND_B");
    }

    #[test]
    fn expand_env_vars_unresolved_kept() {
        assert_eq!(
            expand_env_vars("${_NONEXISTENT_VAR_XYZ}/path"),
            "${_NONEXISTENT_VAR_XYZ}/path"
        );
        assert_eq!(
            expand_env_vars("$_NONEXISTENT_VAR_XYZ/path"),
            "$_NONEXISTENT_VAR_XYZ/path"
        );
    }

    #[test]
    fn expand_env_vars_no_vars() {
        assert_eq!(expand_env_vars("plain/path"), "plain/path");
        assert_eq!(expand_env_vars(""), "");
    }

    #[test]
    fn expand_env_vars_tilde() {
        let expanded = expand_env_vars("~/documents");
        assert!(!expanded.starts_with('~'), "tilde should be expanded");
        assert!(expanded.ends_with("/documents"));
    }

    #[test]
    fn expand_env_vars_dollar_sign_alone() {
        assert_eq!(expand_env_vars("price is $"), "price is $");
    }

    #[test]
    fn expand_env_vars_multiple() {
        std::env::set_var("_TEST_EXPAND_C", "aaa");
        std::env::set_var("_TEST_EXPAND_D", "bbb");
        assert_eq!(
            expand_env_vars("${_TEST_EXPAND_C}/${_TEST_EXPAND_D}"),
            "aaa/bbb"
        );
        std::env::remove_var("_TEST_EXPAND_C");
        std::env::remove_var("_TEST_EXPAND_D");
    }

    #[test]
    fn slugify_basic() {
        assert_eq!(slugify("Hello World"), "hello-world");
        assert_eq!(slugify("foo--bar"), "foo-bar");
        assert_eq!(slugify("  spaces  "), "spaces");
    }

    #[test]
    fn truncate_slug_short_passthrough() {
        let s = "hello-world";
        assert_eq!(truncate_slug(s, 80), s);
    }

    #[test]
    fn truncate_slug_long_is_capped() {
        let long = "a".repeat(100);
        let result = truncate_slug(&long, 80);
        assert!(result.len() <= 80, "truncated slug must be <= 80 chars");
    }

    #[test]
    fn truncate_slug_trims_trailing_hyphen() {
        // "aaa-bbb" truncated at 5 chars hits the hyphen — should be trimmed.
        let s = "aaa-bbb";
        let result = truncate_slug(s, 4); // "aaa-" → trim → "aaa"
        assert_eq!(result, "aaa");
    }

    #[test]
    fn create_task_over_limit_filename_rejected_and_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let tasks_dir = root.join("tasks");
        fs::create_dir_all(&tasks_dir).unwrap();

        // Explicit filename supplied by client exceeding MAX_FILENAME_LEN (80)
        let overlong_filename = format!("{}.md", "a".repeat(85));
        let fields = TaskFields {
            title: "Short title".to_string(),
            filename: Some(overlong_filename),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            ..Default::default()
        };
        let err = create_task(root, fields)
            .expect_err("creating a task with an explicit over-limit filename must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("80") && msg.contains("characters"),
            "error message must state the limit and length, got: {msg}"
        );
        let count = fs::read_dir(&tasks_dir).unwrap().count();
        assert_eq!(
            count, 0,
            "no files must be written on over-limit filename failure"
        );
    }

    #[test]
    fn create_task_short_filename_succeeds() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let tasks_dir = root.join("tasks");
        fs::create_dir_all(&tasks_dir).unwrap();

        let fields = TaskFields {
            title: "Short descriptive title".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            ..Default::default()
        };
        let path =
            create_task(root, fields).expect("creating a task with short filename must succeed");
        assert!(path.exists());
        let filename = path.file_name().unwrap().to_string_lossy();
        assert!(
            filename.chars().count() <= 80,
            "filename must be <= 80 chars, got {}: {filename}",
            filename.chars().count()
        );
    }

    #[test]
    fn convert_document_over_limit_filename_rejected_and_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let notes_dir = root.join("notes");
        fs::create_dir_all(&notes_dir).unwrap();
        let overlong_id = "a".repeat(85);
        let old_path = notes_dir.join(format!("{overlong_id}.md"));
        fs::write(
            &old_path,
            format!("---\nid: {overlong_id}\ntitle: Short note\ntype: note\n---\nBody\n"),
        )
        .unwrap();
        let original_content = fs::read_to_string(&old_path).unwrap();

        let err = convert_document(
            root,
            &old_path,
            &overlong_id,
            "Short note",
            Some("task"),
            None,
            None,
            None,
            Some("inbox"),
        )
        .expect_err("converting with an over-limit filename must be rejected");
        let msg = err.to_string();
        assert!(
            msg.contains("80") && msg.contains("characters"),
            "error message must state the limit and length, got: {msg}"
        );
        assert!(
            old_path.exists(),
            "original source file must remain untouched"
        );
        assert_eq!(
            fs::read_to_string(&old_path).unwrap(),
            original_content,
            "original content must not change"
        );
        let tasks_dir = root.join("tasks");
        if tasks_dir.exists() {
            assert_eq!(
                fs::read_dir(&tasks_dir).unwrap().count(),
                0,
                "no target file must be written"
            );
        }
    }

    #[test]
    fn convert_document_overlong_title_succeeds_and_bounds_filename() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let notes_dir = root.join("notes");
        fs::create_dir_all(&notes_dir).unwrap();
        let old_path = notes_dir.join("note-001.md");
        fs::write(
            &old_path,
            "---\nid: note-001\ntitle: Short note\ntype: note\n---\nBody\n",
        )
        .unwrap();

        let long_title = "This is an extremely long title for a document that exceeds the tight filename length limit";
        let res = convert_document(
            root,
            &old_path,
            "note-001",
            long_title,
            Some("task"),
            None,
            None,
            None,
            Some("inbox"),
        )
        .expect("converting with an over-long title must succeed and truncate filename");
        assert!(res.new_path.exists());
        let filename = res.new_path.file_name().unwrap().to_str().unwrap();
        assert!(
            filename.chars().count() <= MAX_FILENAME_LEN,
            "derived filename '{}' must be <= MAX_FILENAME_LEN ({})",
            filename,
            MAX_FILENAME_LEN
        );
    }

    #[test]
    fn create_task_does_not_write_last_modified() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "No last_modified check".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();
        assert!(
            content.lines().any(|l| l.starts_with("modified:")),
            "modified field must be present: {content}"
        );
        assert!(
            content.lines().any(|l| l.starts_with("created:")),
            "created field must be present: {content}"
        );
        assert!(
            !content.lines().any(|l| l.starts_with("last_modified:")),
            "last_modified field must NOT be written: {content}"
        );
    }

    #[test]
    fn update_document_strips_legacy_last_modified() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("legacy.md");
        fs::write(
            &file_path,
            "---\nid: legacy-001\ntitle: Legacy Doc\ntype: note\ncreated: 2026-01-01T00:00:00Z\nmodified: 2026-01-01T00:00:00Z\nlast_modified: 2026-01-01T10:00:00+10:00\n---\n\nLegacy body.\n",
        )
        .unwrap();

        let mut updates = std::collections::HashMap::new();
        updates.insert(
            "title".to_string(),
            serde_json::Value::String("Updated Legacy Doc".to_string()),
        );
        update_document(&file_path, updates).unwrap();

        let content = fs::read_to_string(&file_path).unwrap();
        assert!(
            !content.lines().any(|l| l.starts_with("last_modified:")),
            "update_document must strip legacy last_modified: {content}"
        );
        assert!(
            content.lines().any(|l| l.starts_with("modified:")),
            "modified must be preserved and updated: {content}"
        );
    }

    #[test]
    fn cas_accepts_legacy_last_modified_pin_and_avoids_stale_rejection() {
        // Issue #648 reproduction:
        // A document has differing modified (UTC) and last_modified (local) timestamps.
        // Pinning to `last_modified` must succeed rather than being rejected as stale.
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("task_issue_648.md");
        let utc_mod = "2026-10-01T04:00:00.123456Z";
        let local_last_mod = "2026-10-01T14:00:00.123458+10:00";

        fs::write(
            &file_path,
            format!(
                "---\nid: task_648\ntitle: Test Issue 648\ntype: task\ncreated: {utc_mod}\nmodified: {utc_mod}\nlast_modified: {local_last_mod}\n---\n\nInitial body.\n"
            ),
        )
        .unwrap();

        // 1. rewrite_body with expected_modified matching `last_modified`
        rewrite_body(
            &file_path,
            "New body via last_modified pin.",
            true,
            Some(local_last_mod),
        )
        .expect(
            "CAS pinning to last_modified must be accepted, not rejected as stale (issue #648)",
        );

        let content_after = fs::read_to_string(&file_path).unwrap();
        assert!(
            !content_after
                .lines()
                .any(|l| l.starts_with("last_modified:")),
            "rewrite_body must strip legacy last_modified: {content_after}"
        );
        assert!(content_after.contains("New body via last_modified pin."));

        // 2. append_to_document on a log document with legacy last_modified pin
        let file_path2 = tmp.path().join("log_issue_648_append.md");
        fs::write(
            &file_path2,
            format!(
                "---\nid: log_648_append\ntitle: Test Issue 648 Append\ntype: log\ncreated: {utc_mod}\nmodified: {utc_mod}\nlast_modified: {local_last_mod}\n---\n\nInitial body.\n"
            ),
        )
        .unwrap();

        append_to_document(&file_path2, "Appended text.", None, Some(local_last_mod)).expect(
            "append_to_document CAS pinning to last_modified must be accepted (issue #648)",
        );

        let content_after2 = fs::read_to_string(&file_path2).unwrap();
        assert!(
            !content_after2
                .lines()
                .any(|l| l.starts_with("last_modified:")),
            "append_to_document must strip legacy last_modified: {content_after2}"
        );
        assert!(content_after2.contains("Appended text."));
    }

    #[test]
    fn generate_id_deterministic() {
        let id1 = generate_id("task");
        let id2 = generate_id("task");
        // IDs include random component, just check prefix
        assert!(id1.starts_with("task_"));
        assert!(id2.starts_with("task_"));
    }

    #[test]
    fn create_task_writes_project_type_status() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let tasks_dir = root.join("tasks");
        fs::create_dir_all(&tasks_dir).unwrap();

        let fields = TaskFields {
            title: "Test task with metadata".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            task_type: Some("task".to_string()),
            status: Some("in_progress".to_string()),
            ..Default::default()
        };

        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        assert!(
            content.contains("type: task"),
            "type field should be written: {content}"
        );
        assert!(
            content.contains("status: in_progress"),
            "status field should be written: {content}"
        );
        assert!(
            content.contains("project: aops"),
            "project field should be written: {content}"
        );
        // ID should use the PROJECT as prefix (not task_type) — see
        // create_task: regression. Filename inherits the
        // project-prefixed ID.
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("aops_"),
            "filename should use project prefix: {:?}",
            path.file_name()
        );
    }

    #[test]
    fn create_task_allows_root_level_task_without_parent() {
        // After collapsing epic into task, tasks are allowed to be root-level (parent omitted).
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let task = TaskFields {
            title: "Plain root task".to_string(),
            project: Some("aops".to_string()),
            ..Default::default()
        };
        create_task(root, task).expect("root-level task must not require a parent");
    }

    #[test]
    fn create_task_uses_project_as_id_prefix() {
        // Regression: create_task(project="aops", title="Foo")
        // must produce ID `aops-<hash>` and filename `aops-<hash>-foo.md`.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "Foo".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            ..Default::default()
        };

        let path = create_task(root, fields).unwrap();
        let filename = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(
            filename.starts_with("aops_") && filename.ends_with("_foo.md"),
            "filename must be aops_<hash>_foo.md, got {filename}"
        );

        let content = fs::read_to_string(&path).unwrap();
        // Frontmatter id must match the project-prefixed ID (which is also
        // the filename stem minus the slug).
        let expected_id_prefix = "id: aops_";
        assert!(
            content.contains(expected_id_prefix),
            "frontmatter id must start with `aops-`: {content}"
        );
    }

    #[test]
    fn create_task_does_not_force_intent() {
        // #1905: create_task must NOT auto-stamp a default intent. A task
        // created without an explicit intent must have NO `intent:` field.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "No intent task".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            ..Default::default()
        };

        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        assert!(
            !content.contains("intent:"),
            "create_task must NOT stamp any intent when none is supplied (no forced P2): {content}"
        );
    }

    #[test]
    fn create_task_honours_explicit_intent() {
        // #1905: a caller-supplied intent must still be written verbatim.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "Explicit intent task".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            intent: Some(0),
            ..Default::default()
        };

        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        assert!(
            content.contains("intent: 0"),
            "caller-supplied intent must be honoured: {content}"
        );
    }

    #[test]
    fn create_task_defaults_type_and_status() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let tasks_dir = root.join("tasks");
        fs::create_dir_all(&tasks_dir).unwrap();

        let fields = TaskFields {
            title: "Default metadata task".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            ..Default::default()
        };

        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        assert!(
            content.contains("type: task"),
            "default type should be 'task': {content}"
        );
        assert!(
            content.contains("status: inbox"),
            "default status should be 'inbox': {content}"
        );
        assert!(
            content.contains("project: aops"),
            "project should be written: {content}"
        );
        // #1905: no default intent is stamped when none is supplied
        assert!(
            !content.contains("intent:"),
            "create_task must not stamp any default intent: {content}"
        );
    }

    #[test]
    fn create_task_explicit_intent_is_honoured() {
        // An explicit intent=0 passed to create_task must be persisted as-is.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "Critical task".to_string(),
            parent: Some("parent-001".to_string()),
            intent: Some(0),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        assert!(
            content.contains("intent: 0"),
            "explicit intent=0 must be honoured: {content}"
        );
    }

    #[test]
    fn claim_template_instance_does_not_force_intent() {
        // #1905: claim_template_instance must NOT stamp any default intent when
        // the template supplies none. Mirrors create_task absence semantics so an
        // uncurated instance stays distinct from an explicit intent band.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TemplateInstanceFields {
            template_title: "Template Task".to_string(),
            template_body: "Body".to_string(),
            template_id: "task-template-123".to_string(),
            ..Default::default()
        };
        let path = claim_template_instance(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        assert!(
            !content.contains("intent:"),
            "claim_template_instance must not stamp any intent when none is supplied: {content}"
        );
    }

    #[test]
    fn claim_template_instance_slug_and_title_use_local_calendar_day() {
        // The instance slug/title must name the LOCAL calendar
        // day, not the UTC one — a stored `created`/`modified` instant stays
        // UTC (unaffected), but the human-facing datestamp embedded in the
        // filename/title must match the operator's own clock, or every run
        // in the first ~10 hours of a UTC+10 (e.g. Brisbane) day is silently
        // misdated to the previous day.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TemplateInstanceFields {
            template_title: "Daily Note".to_string(),
            template_body: "Body".to_string(),
            template_id: "tpl_daily".to_string(),
            ..Default::default()
        };
        let path = claim_template_instance(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        let expected_local_date = chrono::Local::now().format("%Y%m%d").to_string();
        let expected_local_title_date = chrono::Local::now().format("%Y-%m-%d").to_string();
        assert!(
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .contains(&expected_local_date),
            "slug must embed the local calendar day {expected_local_date}, got path: {path:?}"
        );
        assert!(
            content.contains(&expected_local_title_date),
            "title must embed the local calendar day {expected_local_title_date}, got:\n{content}"
        );

        // created/modified stay UTC instants — unaffected by this fix.
        let created_line = content
            .lines()
            .find(|l| l.starts_with("created:"))
            .expect("created field must be present");
        assert!(
            created_line.ends_with('Z') || created_line.contains("+00:00"),
            "created must remain a UTC instant, got: {created_line}"
        );
    }

    #[test]
    fn claim_template_instance_honours_explicit_intent() {
        // An intent copied from the template must be written verbatim.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TemplateInstanceFields {
            template_title: "Template Task".to_string(),
            template_body: "Body".to_string(),
            template_id: "task-template-123".to_string(),
            intent: Some(1),
            ..Default::default()
        };
        let path = claim_template_instance(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        assert!(
            content.contains("intent: 1"),
            "template-supplied intent must be honoured: {content}"
        );
    }

    #[test]
    fn create_task_allows_missing_project() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let tasks_dir = root.join("tasks");
        fs::create_dir_all(&tasks_dir).unwrap();

        let fields = TaskFields {
            title: "No project task".to_string(),
            parent: Some("parent-001".to_string()),
            ..Default::default()
        };

        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();
        assert!(!content.contains("project:"));
    }

    #[test]
    fn create_task_writes_body_verbatim() {
        // Regression: create_task was reportedly silently dropping the body, leaving
        // only `# <title>` on disk. Confirm a multi-line body — including headings,
        // lists, and blank lines — is preserved verbatim.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let tasks_dir = root.join("tasks");
        fs::create_dir_all(&tasks_dir).unwrap();

        let body =
            "## Problem\n\nWhen X happens, Y goes wrong.\n\n## AC\n\n- [ ] item 1\n- [ ] item 2\n";
        let fields = TaskFields {
            title: "Body roundtrip task".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            body: Some(body.to_string()),
            ..Default::default()
        };

        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        // The body must appear verbatim *after* the closing frontmatter delimiter.
        let after_fm = content.split("---\n\n").nth(1).unwrap_or("");
        assert!(
            after_fm.contains(body),
            "body should be written verbatim after frontmatter; got after_fm:\n{after_fm}"
        );
        // Belt-and-braces: the synthesised fallback `# <title>` must NOT appear when a
        // body was supplied (otherwise we'd be appending a stray heading).
        assert!(
            !after_fm.starts_with("# Body roundtrip task\n"),
            "fallback `# <title>` heading should NOT appear when body is supplied: {after_fm}"
        );
    }

    /// A long, multi-section, code-fenced body — the regime the acceptance test
    /// requires: a short-body smoke test is not acceptable evidence for the
    /// silent-body-loss defect, since a 77-char body was independently observed
    /// to land correctly while longer bodies were reportedly discarded.
    fn long_fenced_multisection_body() -> String {
        let mut body = String::from("# Repro body\n\n");
        for i in 1..=7 {
            body.push_str(&format!("## Section {i}\n\n"));
            body.push_str(
                format!("Some prose content for section {i}. ")
                    .repeat(20)
                    .trim(),
            );
            body.push_str("\n\n```rust\n");
            body.push_str(&format!(
                "fn section_{i}() {{\n    println!(\"section {i}\");\n}}\n"
            ));
            body.push_str("```\n\n");
            body.push_str(&format!("- [[wikilink_{i}]]\n\n"));
        }
        body
    }

    #[test]
    fn create_document_writes_long_fenced_body_verbatim() {
        // Regression, manifestation A: `create` (backed by
        // create_document) was reported to return `ok` with correct frontmatter
        // but silently discard a long, multi-section, code-fenced body, leaving
        // an empty node. No test previously exercised create_document's body
        // handling at all. Confirm the body round-trips byte-for-byte.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["mem"]);
        fs::create_dir_all(root.join("notes")).unwrap();

        let body = long_fenced_multisection_body();
        let fields = DocumentFields {
            title: "Long fenced body repro".to_string(),
            doc_type: "work".to_string(),
            body: Some(body.clone()),
            ..Default::default()
        };

        let path = create_document(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        let after_fm = content
            .split_once("---\n\n")
            .map(|(_, rest)| rest)
            .expect("file must have closing frontmatter delimiter");

        assert_eq!(
            after_fm,
            format!("{body}\n"),
            "body must round-trip byte-for-byte after frontmatter"
        );
    }

    #[test]
    fn create_task_writes_long_fenced_body_verbatim_no_consequence_absorption() {
        // Regression, manifestation B: a long, fenced
        // create_task body was reported to be absorbed into `consequence`,
        // with a literal `<parameter name="body">` tag visible in the stored
        // value, while the real body defaulted to just the title.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let body = long_fenced_multisection_body();
        let fields = TaskFields {
            title: "Long fenced create_task body repro".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            body: Some(body.clone()),
            ..Default::default()
        };

        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        assert!(
            !content.contains("<parameter name=\"body\">"),
            "no literal tool-call parameter tag should ever be persisted: {content}"
        );
        assert!(
            !content.contains("consequence:"),
            "consequence must stay absent when not supplied — body must not be absorbed into it: {content}"
        );

        let after_fm = content
            .split_once("---\n\n")
            .map(|(_, rest)| rest)
            .expect("file must have closing frontmatter delimiter");
        assert_eq!(
            after_fm,
            format!("{body}\n"),
            "body must round-trip byte-for-byte after frontmatter, not default to just the title"
        );
    }

    #[test]
    fn create_task_handles_multiline_consequence() {
        // Regression: re-confirmation 2026-05-05 — create_task observed to drop
        // `parent`, `priority`, `frontmatter` and produce `null` round-trip when
        // the user supplied a multi-line `consequence` string. Newlines inside
        // double-quoted YAML scalars are illegal — `format!("consequence: \"{}\"")`
        // wrote an unparseable frontmatter block, so gray_matter returned no data
        // and downstream tools rendered the task as having no metadata.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();
        let multiline = "Single biggest token sink in the framework.\nEach cron \
                         firing reuses the prior context window.\nBlows up over time.";
        let fields = TaskFields {
            title: "fixed-interval mode accretes context".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            intent: Some(1),
            consequence: Some(multiline.to_string()),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        // Primary check: gray_matter is what `mcp_server::handle_get_task`
        // uses to parse the round-tripped frontmatter. Before the fix, raw
        // newlines in `consequence: "..."` made gray_matter return
        // `data: Some(Null)` for the *whole* frontmatter — surfaced to
        // callers as `frontmatter: null` / `parent: null` / default
        // intent / stub body.
        let matter = gray_matter::Matter::<gray_matter::engine::YAML>::new();
        let parsed = matter.parse(&content);
        let fm_json = parsed
            .data
            .as_ref()
            .and_then(|d| d.deserialize::<serde_json::Value>().ok())
            .unwrap_or(serde_json::Value::Object(serde_json::Map::new()));
        assert!(
            fm_json.is_object(),
            "frontmatter must parse as an object, not null/scalar — got {fm_json:?}"
        );
        let obj = fm_json.as_object().unwrap();
        assert_eq!(
            obj.get("intent").and_then(|v| v.as_i64()),
            Some(1),
            "intent must round-trip via gray_matter: {fm_json:?}"
        );
        assert_eq!(
            obj.get("parent").and_then(|v| v.as_str()),
            Some("parent-001"),
            "parent must round-trip via gray_matter: {fm_json:?}"
        );
        let consequence_back = obj
            .get("consequence")
            .and_then(|v| v.as_str())
            .expect("consequence must round-trip via gray_matter");
        assert_eq!(
            consequence_back, multiline,
            "multi-line consequence must round-trip verbatim"
        );
    }

    #[test]
    fn create_task_always_writes_id_title_type() {
        // Regression: re-confirmation 2026-04-30 — the on-disk frontmatter was
        // observed to be missing `id:`, `title:`, and `type:` fields. The canonical
        // create_task path MUST always write all three (the server generates the
        // ID, knows the title, and defaults type=task).
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        let tasks_dir = root.join("tasks");
        fs::create_dir_all(&tasks_dir).unwrap();

        // Minimal fields — no explicit id, no explicit type
        let fields = TaskFields {
            title: "Bare-minimum task".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            ..Default::default()
        };

        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        // Frontmatter section is between the first two `---` delimiters
        let frontmatter = content
            .strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---\n"))
            .map(|(fm, _)| fm)
            .expect("file must have YAML frontmatter delimiters");

        // All three fields must be present, with non-empty values.
        let has_field = |key: &str| -> bool {
            frontmatter
                .lines()
                .any(|line| line.starts_with(&format!("{key}: ")) && line.len() > key.len() + 2)
        };
        assert!(
            has_field("id"),
            "id: must always be written; frontmatter:\n{frontmatter}"
        );
        assert!(
            has_field("title"),
            "title: must always be written; frontmatter:\n{frontmatter}"
        );
        assert!(
            has_field("type"),
            "type: must always be written; frontmatter:\n{frontmatter}"
        );
        assert!(
            has_field("status"),
            "status: must always be written; frontmatter:\n{frontmatter}"
        );
    }

    // =====================================================================
    // rewrite_body tests
    // =====================================================================

    /// Deliberate collision test for the `rewrite_body` temp-path race.
    ///
    /// Concurrent `rewrite_body` calls on DIFFERENT files in the SAME directory
    /// must not clobber one another. With a pid-only temp name, every thread of
    /// the one MCP server process derives an identical temp path, so a document
    /// can end up holding another document's complete content, frontmatter
    /// included. `~/brain/tasks/` holds >2,300 files in a single directory, so
    /// every batch item shares this namespace.
    ///
    /// This test is expected to FAIL against a pid-only temp name.
    #[test]
    fn rewrite_body_concurrent_same_dir_does_not_swap_content() {
        use std::sync::{Arc, Barrier};

        const THREADS: usize = 8;
        const ROUNDS: usize = 25;

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tasks");
        fs::create_dir_all(&dir).unwrap();

        for round in 0..ROUNDS {
            // One distinct file per thread, all in a single directory.
            let paths: Vec<_> = (0..THREADS)
                .map(|i| {
                    let p = dir.join(format!("node_{i}.md"));
                    fs::write(&p, format!("---\nid: node_{i}\n---\n\nseed\n")).unwrap();
                    p
                })
                .collect();

            let barrier = Arc::new(Barrier::new(THREADS));
            let mut handles = Vec::new();
            for (i, path) in paths.iter().enumerate().take(THREADS) {
                let p = path.clone();
                let b = Arc::clone(&barrier);
                handles.push(std::thread::spawn(move || {
                    let body = format!("## body of node {i} round {round}\n");
                    b.wait(); // maximise overlap on the temp-path write
                    rewrite_body(&p, &body, true, None).unwrap();
                }));
            }
            for h in handles {
                h.join().unwrap();
            }

            for (i, path) in paths.iter().enumerate().take(THREADS) {
                let got = fs::read_to_string(path).unwrap();
                assert!(
                    got.contains(&format!("body of node {i} round {round}")),
                    "round {round}: node_{i}.md does not hold its own body — \
                     concurrent rewrite_body swapped document content.\nActual:\n{got}"
                );
                assert!(
                    got.contains(&format!("id: node_{i}")),
                    "round {round}: node_{i}.md carries another node's frontmatter \
                     identity.\nActual:\n{got}"
                );
            }

            let leftovers: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| n.starts_with(".rewrite_body_"))
                .collect();
            assert!(
                leftovers.is_empty(),
                "round {round}: temp files left behind: {leftovers:?}"
            );
        }
    }

    #[test]
    fn rewrite_body_roundtrip_equality() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "Rewrite body test".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("mem".to_string()),
            body: Some("## Original\n\nOld content here.\n".to_string()),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();

        let new_body = "## Rewritten\n\nNew content here.\n";
        let res = rewrite_body(&path, new_body, true, None).unwrap();
        assert!(res.diff.contains("--- a/mem_"));
        assert!(res.diff.contains("+++ b/mem_"));
        assert!(res.diff.contains("-## Original"));
        assert!(res.diff.contains("+## Rewritten"));
        assert!(res.diff.contains("-Old content here."));
        assert!(res.diff.contains("+New content here."));

        let content = fs::read_to_string(&path).unwrap();
        let after_fm = content.split("---\n\n").nth(1).unwrap_or("");
        assert!(
            after_fm.trim_end_matches('\n') == new_body.trim_end_matches('\n'),
            "body should match new_body verbatim after rewrite; got:\n{after_fm}"
        );
    }

    #[test]
    fn rewrite_body_preserve_false_includes_diff() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("scratch.md");
        fs::write(&path, "old whole file\n").unwrap();

        let res = rewrite_body(&path, "new whole file\n", false, None).unwrap();
        assert!(res.diff.contains("--- a/scratch"));
        assert!(res.diff.contains("+++ b/scratch"));
        assert!(res.diff.contains("-old whole file"));
        assert!(res.diff.contains("+new whole file"));
    }

    #[test]
    fn rewrite_body_preserves_frontmatter() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "Frontmatter preservation test".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("mem".to_string()),
            intent: Some(1),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();

        rewrite_body(&path, "## New body\n", true, None).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        let matter = gray_matter::Matter::<gray_matter::engine::YAML>::new();
        let parsed = matter.parse(&content);
        let fm = parsed
            .data
            .as_ref()
            .and_then(|d| d.deserialize::<serde_json::Value>().ok())
            .expect("frontmatter must parse");

        assert!(
            fm.is_object(),
            "frontmatter should be an object after rewrite"
        );
        let obj = fm.as_object().unwrap();
        assert_eq!(
            obj.get("intent").and_then(|v| v.as_i64()),
            Some(1),
            "intent must be preserved: {fm:?}"
        );
        assert_eq!(
            obj.get("project").and_then(|v| v.as_str()),
            Some("mem"),
            "project must be preserved: {fm:?}"
        );
        assert_eq!(
            obj.get("title").and_then(|v| v.as_str()),
            Some("Frontmatter preservation test"),
            "title must be preserved: {fm:?}"
        );
    }

    #[test]
    fn rewrite_body_idempotent_on_same_content() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let body = "## Stable\n\nContent that doesn't change.\n";
        let fields = TaskFields {
            title: "Idempotency test".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("mem".to_string()),
            body: Some(body.to_string()),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();

        // Rewrite twice with the same body — should not error and body should be identical.
        let r1 = rewrite_body(&path, body, true, None).unwrap();
        let content_after_first = fs::read_to_string(&path).unwrap();

        let r2 = rewrite_body(&path, body, true, None).unwrap();
        let content_after_second = fs::read_to_string(&path).unwrap();

        // Body size is stable across rewrites.
        assert_eq!(
            r1.body_chars_after, r2.body_chars_after,
            "body size stable across rewrites"
        );

        // Body content is identical after both rewrites.
        let body_after_first = content_after_first.split("---\n\n").nth(1).unwrap_or("");
        let body_after_second = content_after_second.split("---\n\n").nth(1).unwrap_or("");
        assert_eq!(
            body_after_first.trim_end_matches('\n'),
            body_after_second.trim_end_matches('\n'),
            "body must be identical after repeated rewrites with same content"
        );
    }

    #[test]
    fn rewrite_body_rejects_nonexistent_path() {
        let path = std::path::Path::new("/tmp/does_not_exist_mem40a736d0_xyz.md");
        let result = rewrite_body(path, "# body", true, None);
        assert!(result.is_err(), "must error when file does not exist");
    }

    #[test]
    fn rewrite_body_preserve_false_replaces_whole_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("scratch.md");
        fs::write(&path, "---\nid: scratch\n---\n\n# Old\n").unwrap();

        let new_body = "# Completely new content\n";
        rewrite_body(&path, new_body, false, None).unwrap();

        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(
            content.trim_end_matches('\n'),
            new_body.trim_end_matches('\n')
        );
        assert!(
            !content.contains("---"),
            "frontmatter should be gone when preserve_frontmatter=false"
        );
    }

    #[test]
    fn rewrite_body_rejects_empty_or_whitespace_body() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("doc.md");
        fs::write(
            &path,
            "---\nid: doc\ntitle: Doc\n---\n\nExisting body content.\n",
        )
        .unwrap();

        // Empty string
        let err = rewrite_body(&path, "", true, None).expect_err("empty body must be rejected");
        assert!(err.to_string().contains("Refusing to rewrite body"));

        // Whitespace only
        let err = rewrite_body(&path, "   \n\t\n  ", true, None)
            .expect_err("whitespace body must be rejected");
        assert!(err.to_string().contains("Refusing to rewrite body"));

        // When preserve_frontmatter=false, empty body must also be rejected
        let err = rewrite_body(&path, "", false, None)
            .expect_err("empty body with preserve_frontmatter=false must be rejected");
        assert!(err.to_string().contains("Refusing to rewrite body"));

        // Verify disk content untouched
        let on_disk = fs::read_to_string(&path).unwrap();
        assert!(on_disk.contains("Existing body content."));
    }

    #[test]
    fn rewrite_and_edit_body_preserve_false_reject_verdict_id_mutation() {
        let tmp = tempfile::tempdir().unwrap();
        let stamped_path = tmp.path().join("stamped.md");
        let stamped_orig = "---\nid: stamped\ntitle: Stamped\ntype: task\nverdict_id: v-immutable-1\n---\n\nBody.\n";
        fs::write(&stamped_path, stamped_orig).unwrap();

        let strip_err = rewrite_body(
            &stamped_path,
            "---\nid: stamped\ntitle: Stamped\ntype: task\n---\n\nBody.\n",
            false,
            None,
        )
        .unwrap_err();
        assert!(strip_err.downcast_ref::<ValidationError>().is_some());

        let alter_err = rewrite_body(
            &stamped_path,
            "---\nid: stamped\ntitle: Stamped\ntype: task\nverdict_id: v-tampered\n---\n\nBody.\n",
            false,
            None,
        )
        .unwrap_err();
        assert!(alter_err.downcast_ref::<ValidationError>().is_some());

        let edit_err = edit_body_exact(
            &stamped_path,
            Some("v-immutable-1"),
            "v-tampered",
            None,
            false,
            None,
            false,
        )
        .unwrap_err();
        assert!(edit_err.downcast_ref::<ValidationError>().is_some());

        // Keeping verdict_id unchanged is permitted
        rewrite_body(
            &stamped_path,
            "---\nid: stamped\ntitle: Stamped\ntype: task\nverdict_id: v-immutable-1\n---\n\nUpdated body.\n",
            false,
            None,
        )
        .unwrap();
        assert!(fs::read_to_string(&stamped_path)
            .unwrap()
            .contains("verdict_id: v-immutable-1"));

        let unstamped_path = tmp.path().join("unstamped.md");
        fs::write(
            &unstamped_path,
            "---\nid: unstamped\ntitle: Unstamped\ntype: task\n---\n\nBody.\n",
        )
        .unwrap();
        let add_err = rewrite_body(
            &unstamped_path,
            "---\nid: unstamped\ntitle: Unstamped\ntype: task\nverdict_id: v-forged\n---\n\nBody.\n",
            false,
            None,
        )
        .unwrap_err();
        assert!(add_err.downcast_ref::<ValidationError>().is_some());
    }

    #[test]
    fn settling_tasks_reject_external_mutations_and_manual_settling_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["alpha"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        // 1. External create_task / create_document reject status="settling"
        let create_task_err = create_task(
            root,
            TaskFields {
                title: "Manual Settling Task".to_string(),
                project: Some("alpha".to_string()),
                status: Some("settling".to_string()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(create_task_err.downcast_ref::<ValidationError>().is_some());

        let create_doc_err = create_document(
            root,
            DocumentFields {
                title: "Manual Settling Doc".to_string(),
                doc_type: "task".to_string(),
                project: Some("alpha".to_string()),
                status: Some("settling".to_string()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(create_doc_err.downcast_ref::<ValidationError>().is_some());

        let create_nontask_ws_err = create_document(
            root,
            DocumentFields {
                title: "Manual Settling Knowledge".to_string(),
                doc_type: "knowledge".to_string(),
                project: Some("alpha".to_string()),
                status: Some(" settling ".to_string()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(create_nontask_ws_err
            .downcast_ref::<ValidationError>()
            .is_some());

        let task_path = create_task(
            root,
            TaskFields {
                title: "Active Task".to_string(),
                id: Some("alpha-active-1".to_string()),
                project: Some("alpha".to_string()),
                status: Some("in_progress".to_string()),
                body: Some("## Body\nOriginal body.\n".to_string()),
                ..Default::default()
            },
        )
        .unwrap();

        // 2. External update_document and preserve_frontmatter=false writes reject manual status="settling"
        let mut manual_settling = HashMap::new();
        manual_settling.insert(
            "status".to_string(),
            serde_json::Value::String("settling".to_string()),
        );
        let upd_err = update_document(&task_path, manual_settling.clone()).unwrap_err();
        assert!(upd_err.downcast_ref::<ValidationError>().is_some());

        let orig = fs::read_to_string(&task_path).unwrap();
        let forged = orig.replace("status: in_progress", "status: settling");
        let rw_forged = rewrite_body(&task_path, &forged, false, None).unwrap_err();
        assert!(rw_forged.downcast_ref::<ValidationError>().is_some());
        let ed_forged = edit_body_exact(
            &task_path,
            Some("status: in_progress"),
            "status: settling",
            None,
            false,
            None,
            false,
        )
        .unwrap_err();
        assert!(ed_forged.downcast_ref::<ValidationError>().is_some());

        // 3. Internal transition into settling succeeds once, then locks out external writes & duplicate settling
        update_document_with_verdict_allow_internal(&task_path, manual_settling.clone(), None)
            .unwrap();
        let dup_settling =
            update_document_with_verdict_allow_internal(&task_path, manual_settling, None)
                .unwrap_err();
        assert!(dup_settling.downcast_ref::<ValidationError>().is_some());

        let mut title_patch = HashMap::new();
        title_patch.insert(
            "title".to_string(),
            serde_json::Value::String("Mutated Title".to_string()),
        );
        assert!(update_document(&task_path, title_patch)
            .unwrap_err()
            .downcast_ref::<ValidationError>()
            .is_some());
        assert!(rewrite_body(&task_path, "New body.\n", true, None)
            .unwrap_err()
            .downcast_ref::<ValidationError>()
            .is_some());
        let settling_raw = fs::read_to_string(&task_path).unwrap();
        assert!(rewrite_body(
            &task_path,
            &settling_raw.replace("Original body.", "Tampered body."),
            false,
            None,
        )
        .unwrap_err()
        .downcast_ref::<ValidationError>()
        .is_some());
        assert!(edit_body_exact(
            &task_path,
            Some("Original body."),
            "Tampered body.",
            None,
            false,
            None,
            false,
        )
        .unwrap_err()
        .downcast_ref::<ValidationError>()
        .is_some());
        assert!(upsert_section(&task_path, "Body", "Tampered.", None)
            .unwrap_err()
            .downcast_ref::<ValidationError>()
            .is_some());
        assert!(delete_document(&task_path)
            .unwrap_err()
            .downcast_ref::<ValidationError>()
            .is_some());
        assert!(convert_document(
            root,
            &task_path,
            "alpha-active-1",
            "Active Task",
            Some("knowledge"),
            None,
            None,
            None,
            None,
        )
        .unwrap_err()
        .downcast_ref::<ValidationError>()
        .is_some());

        // 4. Internal settlement from settling succeeds
        let mut settle_done = HashMap::new();
        settle_done.insert(
            "status".to_string(),
            serde_json::Value::String("done".to_string()),
        );
        update_document_from_settling(&task_path, settle_done, Some("v-settled-1")).unwrap();
        let final_disk = fs::read_to_string(&task_path).unwrap();
        assert!(final_disk.contains("status: done"));
        assert!(final_disk.contains("verdict_id: v-settled-1"));
    }

    #[test]
    fn reopening_done_task_retires_verdict_id_to_verdict_history() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("reopen.md");
        fs::write(
            &path,
            "---\nid: reopen-1\ntitle: Reopen Test\ntype: task\nstatus: done\nverdict_id: v1\n---\n\nBody.\n",
        )
        .unwrap();

        // Non-status edit on done task keeps active verdict_id intact
        let mut tag_upd = HashMap::new();
        tag_upd.insert("project".to_string(), serde_json::json!("alpha"));
        update_document(&path, tag_upd).unwrap();
        let after_tag = crate::pkb::parse_file(&path).unwrap().frontmatter.unwrap();
        assert_eq!(after_tag["verdict_id"].as_str(), Some("v1"));
        assert!(after_tag.get("verdict_history").is_none());

        // Reopen done -> ready retires v1 into verdict_history and clears verdict_id
        let mut reopen = HashMap::new();
        reopen.insert("status".to_string(), serde_json::json!("ready"));
        update_document(&path, reopen).unwrap();
        let after_reopen = crate::pkb::parse_file(&path).unwrap().frontmatter.unwrap();
        assert!(after_reopen.get("verdict_id").is_none());
        assert_eq!(after_reopen["verdict_history"], serde_json::json!(["v1"]));

        // Second completion stamps v2; history still holds v1
        let mut close_2 = HashMap::new();
        close_2.insert("status".to_string(), serde_json::json!("done"));
        update_document_with_verdict(&path, close_2, Some("v2")).unwrap();
        let after_close_2 = crate::pkb::parse_file(&path).unwrap().frontmatter.unwrap();
        assert_eq!(after_close_2["verdict_id"].as_str(), Some("v2"));
        assert_eq!(after_close_2["verdict_history"], serde_json::json!(["v1"]));

        // Second reopen appends v2 oldest-first, then re-reopening deduplicates
        let mut reopen_2 = HashMap::new();
        reopen_2.insert("status".to_string(), serde_json::json!("in_progress"));
        update_document(&path, reopen_2.clone()).unwrap();
        let after_reopen_2 = crate::pkb::parse_file(&path).unwrap().frontmatter.unwrap();
        assert!(after_reopen_2.get("verdict_id").is_none());
        assert_eq!(
            after_reopen_2["verdict_history"],
            serde_json::json!(["v1", "v2"])
        );

        let mut close_3 = HashMap::new();
        close_3.insert("status".to_string(), serde_json::json!("done"));
        update_document_with_verdict(&path, close_3, Some("v1")).unwrap();
        update_document(&path, reopen_2).unwrap();
        let after_dedup = crate::pkb::parse_file(&path).unwrap().frontmatter.unwrap();
        assert!(after_dedup.get("verdict_id").is_none());
        assert_eq!(
            after_dedup["verdict_history"],
            serde_json::json!(["v1", "v2"])
        );
    }

    #[test]
    fn legacy_reopened_task_with_verdict_id_retires_to_history_on_status_change() {
        let tmp = tempfile::tempdir().unwrap();

        // 1. Legacy partial task with active verdict_id transitioning to settling
        let legacy_path = tmp.path().join("legacy.md");
        fs::write(
            &legacy_path,
            "---\nid: legacy-1\ntitle: Legacy Reopened\ntype: task\nstatus: partial\nverdict_id: v-old\n---\n\nBody.\n",
        )
        .unwrap();
        let mut to_settling = HashMap::new();
        to_settling.insert("status".to_string(), serde_json::json!("settling"));
        update_document_with_verdict_allow_internal(&legacy_path, to_settling, None).unwrap();
        let after_settling = crate::pkb::parse_file(&legacy_path)
            .unwrap()
            .frontmatter
            .unwrap();
        assert_eq!(after_settling["status"].as_str(), Some("settling"));
        assert!(after_settling.get("verdict_id").is_none());
        assert_eq!(
            after_settling["verdict_history"],
            serde_json::json!(["v-old"])
        );

        // 2. Legacy partial task with active verdict_id closing straight to done with new verdict_id
        let legacy_sync_path = tmp.path().join("legacy-sync.md");
        fs::write(
            &legacy_sync_path,
            "---\nid: legacy-2\ntitle: Legacy Sync\ntype: task\nstatus: partial\nverdict_id: v-old\n---\n\nBody.\n",
        )
        .unwrap();
        let mut to_done = HashMap::new();
        to_done.insert("status".to_string(), serde_json::json!("done"));
        update_document_with_verdict(&legacy_sync_path, to_done.clone(), Some("v-new")).unwrap();
        let after_sync = crate::pkb::parse_file(&legacy_sync_path)
            .unwrap()
            .frontmatter
            .unwrap();
        assert_eq!(after_sync["verdict_id"].as_str(), Some("v-new"));
        assert_eq!(after_sync["verdict_history"], serde_json::json!(["v-old"]));

        // 3. done -> done with conflicting verdict_id MUST still fail
        let done_conflict =
            update_document_with_verdict(&legacy_sync_path, to_done, Some("v-bad")).unwrap_err();
        assert!(done_conflict.downcast_ref::<ValidationError>().is_some());
        assert!(done_conflict
            .to_string()
            .contains("Cannot overwrite existing immutable verdict_id 'v-new' with 'v-bad'"));

        // 4. settling -> done with injected conflicting verdict_id MUST still fail
        let settling_path = tmp.path().join("settling-conflict.md");
        fs::write(
            &settling_path,
            "---\nid: settle-1\ntitle: Settling Conflict\ntype: task\nstatus: settling\nverdict_id: v-injected\n---\n\nBody.\n",
        )
        .unwrap();
        let mut settle_done = HashMap::new();
        settle_done.insert("status".to_string(), serde_json::json!("done"));
        let settle_err =
            update_document_from_settling(&settling_path, settle_done, Some("v-fresh"))
                .unwrap_err();
        assert!(settle_err.downcast_ref::<ValidationError>().is_some());
        assert!(settle_err.to_string().contains(
            "Cannot overwrite existing immutable verdict_id 'v-injected' with 'v-fresh'"
        ));
    }

    #[test]
    fn verdict_history_is_immutable_across_manual_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("history.md");
        fs::write(
            &path,
            "---\nid: hist-1\ntitle: History\ntype: task\nstatus: done\nverdict_id: v2\nverdict_history:\n- v1\n---\n\nBody.\n",
        )
        .unwrap();

        let mut upd = HashMap::new();
        upd.insert("verdict_history".to_string(), serde_json::json!(["forged"]));
        let upd_err = update_document(&path, upd).unwrap_err();
        assert!(upd_err.downcast_ref::<ValidationError>().is_some());
        assert!(upd_err.to_string().contains("verdict_history"));

        let strip_err = rewrite_body(
            &path,
            "---\nid: hist-1\ntitle: History\ntype: task\nstatus: done\nverdict_id: v2\n---\n\nBody.\n",
            false,
            None,
        )
        .unwrap_err();
        assert!(strip_err.downcast_ref::<ValidationError>().is_some());
        assert!(strip_err.to_string().contains("verdict_history"));

        let alter_err = rewrite_body(
            &path,
            "---\nid: hist-1\ntitle: History\ntype: task\nstatus: done\nverdict_id: v2\nverdict_history:\n- forged\n---\n\nBody.\n",
            false,
            None,
        )
        .unwrap_err();
        assert!(alter_err.downcast_ref::<ValidationError>().is_some());

        let edit_err =
            edit_body_exact(&path, Some("- v1"), "- forged", None, false, None, false).unwrap_err();
        assert!(edit_err.downcast_ref::<ValidationError>().is_some());

        // Preserving verdict_history unchanged is permitted
        rewrite_body(
            &path,
            "---\nid: hist-1\ntitle: History\ntype: task\nstatus: done\nverdict_id: v2\nverdict_history:\n- v1\n---\n\nUpdated body.\n",
            false,
            None,
        )
        .unwrap();

        // Adding verdict_history manually when absent is rejected
        let empty_path = tmp.path().join("no-history.md");
        fs::write(
            &empty_path,
            "---\nid: hist-2\ntitle: No History\ntype: task\nstatus: ready\n---\n\nBody.\n",
        )
        .unwrap();
        let add_err = rewrite_body(
            &empty_path,
            "---\nid: hist-2\ntitle: No History\ntype: task\nstatus: ready\nverdict_history:\n- forged\n---\n\nBody.\n",
            false,
            None,
        )
        .unwrap_err();
        assert!(add_err.downcast_ref::<ValidationError>().is_some());
    }

    #[test]
    fn preflight_check_writable_non_settling_rejects_settling_and_malformed() {
        let tmp = tempfile::tempdir().unwrap();

        let missing = tmp.path().join("missing.md");
        assert!(preflight_check_writable_non_settling(&missing).is_err());

        let settling = tmp.path().join("settling.md");
        fs::write(
            &settling,
            "---\nid: s1\ntitle: Settling\ntype: task\nstatus: settling\n---\n\nBody.\n",
        )
        .unwrap();
        let settling_err = preflight_check_writable_non_settling(&settling).unwrap_err();
        assert!(settling_err.downcast_ref::<ValidationError>().is_some());
        assert!(settling_err.to_string().contains("settling"));

        let unterminated = tmp.path().join("unterminated.md");
        fs::write(
            &unterminated,
            "---\nid: u1\ntitle: Unterminated\nstatus: ready\nBody.\n",
        )
        .unwrap();
        assert!(preflight_check_writable_non_settling(&unterminated).is_err());

        let dup_key = tmp.path().join("dup.md");
        fs::write(
            &dup_key,
            "---\nid: d1\ntitle: Dup\nstatus: ready\nstatus: done\n---\n\nBody.\n",
        )
        .unwrap();
        assert!(preflight_check_writable_non_settling(&dup_key).is_err());

        let bad_yaml = tmp.path().join("bad-yaml.md");
        fs::write(
            &bad_yaml,
            "---\nid: b1\ntitle: [unclosed\nstatus: ready\n---\n\nBody.\n",
        )
        .unwrap();
        assert!(preflight_check_writable_non_settling(&bad_yaml).is_err());

        let valid = tmp.path().join("valid.md");
        fs::write(
            &valid,
            "---\nid: v1\ntitle: Valid\ntype: task\nstatus: partial\nverdict_id: ver-1\n---\n\nBody.\n",
        )
        .unwrap();
        let pf = preflight_check_writable_non_settling(&valid).unwrap();
        assert_eq!(pf.status.as_deref(), Some("partial"));
        assert_eq!(pf.verdict_id.as_deref(), Some("ver-1"));
    }

    // =====================================================================
    // Frontmatter duplication regression tests
    // =====================================================================

    #[test]
    fn test_extract_body_content_all_shapes() {
        // 1. Raw markdown file with frontmatter
        let raw = "---\nid: test-1\ntitle: Test\n---\n\n## Real Body\n\nContent here.\n";
        assert_eq!(extract_body_content(raw), "## Real Body\n\nContent here.\n");

        // 2. get_document output format (## Title\n\n---\n...\n---)
        let get_doc = "## Test Document\n\n---\nid: test-1\ntitle: Test Document\ntype: observation\n---\n\nWRITER-B-MARKER\nline2";
        assert_eq!(extract_body_content(get_doc), "WRITER-B-MARKER\nline2");

        // 3. Normal prose starting with markdown heading
        let prose_heading = "## Real Section\n\nThis is normal markdown.\n";
        assert_eq!(extract_body_content(prose_heading), prose_heading);

        // 4. Plain body
        let plain = "Simple body text without headings or frontmatter.";
        assert_eq!(extract_body_content(plain), plain);

        // 5. Body with horizontal rule in middle
        let with_hr = "Section 1\n\n---\n\nSection 2";
        assert_eq!(extract_body_content(with_hr), with_hr);
    }

    #[test]
    fn rewrite_body_with_get_document_wrapper_does_not_duplicate_frontmatter() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "AC4 Scratch Fixture".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("mem".to_string()),
            body: Some("Old body content".to_string()),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();

        // Simulate an agent reading via get_document and submitting update_body
        let get_doc_payload = "\
## AC4 Scratch Fixture\n\n\
---\n\
id: task-001\n\
title: AC4 Scratch Fixture\n\
type: task\n\
project: mem\n\
parent: parent-001\n\
modified: 2026-08-31T01:37:26.529977728+00:00\n\
last_modified: 2026-08-31T01:37:26.529980323+00:00\n\
---\n\n\
WRITER-B-FRESH-MARKER\n\
read_timestamp_utc: 2026-08-31T01:38:00.370857830Z\n";

        rewrite_body(&path, get_doc_payload, true, None).unwrap();

        let content = fs::read_to_string(&path).unwrap();

        // 1. Assert exactly two '---' delimiters exist on disk (one frontmatter block)
        let delimiter_count = content.lines().filter(|l| l.trim() == "---").count();
        assert_eq!(
            delimiter_count, 2,
            "on-disk file must contain exactly one frontmatter block (2 delimiter lines), but found {delimiter_count}.\nContent:\n{content}"
        );

        // 2. Assert no second YAML frontmatter block or duplicate id/title exists in body
        assert!(
            !content.contains("## AC4 Scratch Fixture\n\n---"),
            "body must not contain duplicated get_document header/frontmatter block.\nContent:\n{content}"
        );

        // 3. Assert the intended body is preserved cleanly
        assert!(
            content.contains(
                "WRITER-B-FRESH-MARKER\nread_timestamp_utc: 2026-08-31T01:38:00.370857830Z"
            ),
            "intended body content must be preserved.\nContent:\n{content}"
        );

        // 4. Assert frontmatter has updated modified timestamp
        let matter = gray_matter::Matter::<gray_matter::engine::YAML>::new();
        let parsed = matter.parse(&content);
        let fm = parsed
            .data
            .unwrap()
            .deserialize::<serde_json::Value>()
            .unwrap();
        assert_eq!(
            fm.get("title").and_then(|v| v.as_str()),
            Some("AC4 Scratch Fixture")
        );
        assert_ne!(
            fm.get("modified").and_then(|v| v.as_str()),
            Some("2026-08-31T01:37:26.529977728+00:00")
        );
    }

    #[test]
    fn rewrite_body_with_raw_frontmatter_in_new_body_does_not_duplicate_frontmatter() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "Task 1".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("mem".to_string()),
            body: Some("Old body".to_string()),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();

        let raw_payload = "\
---\n\
id: task-001\n\
title: Task 1\n\
modified: 2026-08-31T01:00:00Z\n\
---\n\n\
Clean new body without duplicates\n";

        rewrite_body(&path, raw_payload, true, None).unwrap();

        let content = fs::read_to_string(&path).unwrap();

        let delimiter_count = content.lines().filter(|l| l.trim() == "---").count();
        assert_eq!(
            delimiter_count, 2,
            "on-disk file must contain exactly one frontmatter block (2 delimiter lines), but found {delimiter_count}.\nContent:\n{content}"
        );
        assert!(content.contains("Clean new body without duplicates"));
    }

    // =====================================================================
    // Compare-and-swap / stale-write tests
    //
    // Reproduces the 2026-08-15 and 2026-08-19 incidents: a writer holding an
    // earlier read of a node overwrites everything a second writer wrote in
    // between, and BOTH callers were told `ok: true`. The fix is a
    // compare-and-swap precondition keyed on the `modified` frontmatter
    // value, not a mutex — the incidents were minutes apart, far outside any
    // lock window.
    // =====================================================================

    /// Read the `modified` frontmatter value straight off disk, the way a
    /// caller's own earlier `get_document`/`get_task` read would have seen it.
    fn read_modified(path: &std::path::Path) -> String {
        use gray_matter::engine::YAML;
        use gray_matter::Matter;
        let content = fs::read_to_string(path).unwrap();
        let matter = Matter::<YAML>::new();
        let parsed = matter.parse(&content);
        parsed
            .data
            .as_ref()
            .and_then(|d| d.deserialize::<serde_json::Value>().ok())
            .and_then(|v| {
                v.get("modified")
                    .and_then(|m| m.as_str())
                    .map(str::to_string)
            })
            .expect("document must carry a modified timestamp")
    }

    /// The 2026-08-15 incident, reproduced: two writers read the same node,
    /// writer A writes first, writer B — still holding its now-stale
    /// `modified` snapshot — tries to write second. Without a CAS precondition
    /// this silently discards writer A's content and both calls report
    /// success. With the fix, writer B's stale write must be REJECTED with a
    /// `StaleWrite` error, and writer A's content must survive on disk.
    ///
    /// This is the actual defect behaviour under test — not a `TypeError` or
    /// a vacuous assertion: before the fix, this test fails because
    /// `rewrite_body` accepts every write unconditionally and writer B's call
    /// returns `Ok`, silently destroying writer A's section.
    #[test]
    fn rewrite_body_stale_write_rejected_preserves_first_writers_content() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "CAS race test".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("mem".to_string()),
            body: Some("## Original\n\nSeed content.\n".to_string()),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();

        // Both writers "read" the node at the same starting snapshot.
        let snapshot = read_modified(&path);

        // Writer A writes first (its own earlier read matched the snapshot).
        rewrite_body(
            &path,
            "## Permission Model and the Isolation Boundary\n\nWriter A's section.\n",
            true,
            Some(&snapshot),
        )
        .unwrap();

        // Writer B is still holding the pre-writer-A snapshot — a stale read,
        // exactly as in the 2026-08-15 incident (~2 minutes apart, no lock
        // window involved). Its write must be rejected, not silently applied.
        let result = rewrite_body(
            &path,
            "## Print timeout: emitted on only one of three prompt branches\n\nWriter B's section.\n",
            true,
            Some(&snapshot),
        );

        assert!(
            result.is_err(),
            "writer B's stale write must be rejected, not silently applied"
        );
        let err = result.unwrap_err();
        assert!(
            err.downcast_ref::<StaleWrite>().is_some(),
            "rejection must be a StaleWrite, distinguishable from any other failure; got: {err:?}"
        );

        // The failure carries enough information to re-read and merge.
        let stale = err.downcast_ref::<StaleWrite>().unwrap();
        assert_eq!(stale.expected_modified, snapshot);
        assert_ne!(stale.actual_modified, snapshot);

        // Writer A's content must not have been destroyed.
        let on_disk = fs::read_to_string(&path).unwrap();
        assert!(
            on_disk.contains("Permission Model and the Isolation Boundary"),
            "writer A's section must survive writer B's rejected stale write.\nActual:\n{on_disk}"
        );
        assert!(
            !on_disk.contains("Print timeout"),
            "writer B's content must NOT have been applied — the write was rejected.\nActual:\n{on_disk}"
        );
    }

    /// Non-regression: when the caller's snapshot DOES
    /// match current state, the CAS-guarded write must succeed exactly like
    /// today's unconditional write.
    #[test]
    fn rewrite_body_expected_modified_matching_snapshot_succeeds() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "CAS happy path".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("mem".to_string()),
            body: Some("## Original\n".to_string()),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();
        let snapshot = read_modified(&path);

        let result = rewrite_body(&path, "## Updated\n", true, Some(&snapshot)).unwrap();
        assert_ne!(
            result.modified, snapshot,
            "a successful write must bump modified to a new value"
        );

        let on_disk = fs::read_to_string(&path).unwrap();
        assert!(on_disk.contains("## Updated"));
    }

    /// Non-regression: existing single-writer callers that
    /// never pass `expected_modified` must be completely unaffected — the
    /// precondition is opt-in.
    #[test]
    fn rewrite_body_without_expected_modified_remains_unconditional() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let fields = TaskFields {
            title: "No CAS requested".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("mem".to_string()),
            body: Some("## Original\n".to_string()),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();

        // Two sequential writes with no expected_modified — both must succeed,
        // exactly like every caller today.
        rewrite_body(&path, "## First rewrite\n", true, None).unwrap();
        rewrite_body(&path, "## Second rewrite\n", true, None).unwrap();

        let on_disk = fs::read_to_string(&path).unwrap();
        assert!(on_disk.contains("## Second rewrite"));
    }

    /// The `update_task` append channel (the second incident): an addendum verified stored by
    /// read-back was silently gone after a later, non-overlapping write.
    /// `append_to_document` backs both the generic `append` tool and task
    /// addenda, so the same CAS guard must protect it.
    #[test]
    fn append_to_document_stale_write_rejected_preserves_first_writers_content() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("logs")).unwrap();

        let fields = DocumentFields {
            title: "Append CAS race test".to_string(),
            doc_type: "log".to_string(),
            body: Some("## Log\n".to_string()),
            ..Default::default()
        };
        let path = create_document(root, fields).unwrap();
        let snapshot = read_modified(&path);

        // Writer A's addendum lands first.
        append_to_document(&path, "Writer A's addendum.", None, Some(&snapshot)).unwrap();

        // Writer B is still holding the pre-writer-A snapshot.
        let result = append_to_document(&path, "Writer B's addendum.", None, Some(&snapshot));

        assert!(
            result.is_err(),
            "writer B's stale append must be rejected, not silently applied"
        );
        assert!(result.unwrap_err().downcast_ref::<StaleWrite>().is_some());

        let on_disk = fs::read_to_string(&path).unwrap();
        assert!(
            on_disk.contains("Writer A's addendum."),
            "writer A's addendum must survive writer B's rejected stale write.\nActual:\n{on_disk}"
        );
        assert!(
            !on_disk.contains("Writer B's addendum."),
            "writer B's content must NOT have been applied.\nActual:\n{on_disk}"
        );
    }

    /// Acceptance criterion: "Concurrent append + update to the
    /// same node preserves both mutations, or fails loudly." One writer
    /// appends (bumping `modified`); a second writer, holding a pre-append
    /// snapshot, then tries a full-body `update_body`. The append's mutation
    /// must survive and the stale `update_body` must fail loudly — it must
    /// NOT silently clobber the appended content.
    #[test]
    fn concurrent_append_and_update_body_same_node_fails_loudly_and_preserves_append() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("logs")).unwrap();

        let fields = DocumentFields {
            title: "Append+update race test".to_string(),
            doc_type: "log".to_string(),
            body: Some("## Original\n\nBase content.\n".to_string()),
            ..Default::default()
        };
        let path = create_document(root, fields).unwrap();

        // Both writers read the same starting snapshot.
        let snapshot = read_modified(&path);

        // Writer 1 appends — this is the mutation that must survive.
        append_to_document(&path, "Appended note.", None, None).unwrap();

        // Writer 2, still holding the pre-append snapshot, attempts a full
        // body rewrite. Must fail loudly rather than silently drop the append.
        let result = rewrite_body(&path, "## Replaced entirely\n", true, Some(&snapshot));
        assert!(
            result.is_err(),
            "update_body against a stale snapshot must fail loudly, not silently discard the concurrent append"
        );
        assert!(result.unwrap_err().downcast_ref::<StaleWrite>().is_some());

        let on_disk = fs::read_to_string(&path).unwrap();
        assert!(
            on_disk.contains("Appended note."),
            "the append's mutation must be preserved.\nActual:\n{on_disk}"
        );
        assert!(
            !on_disk.contains("Replaced entirely"),
            "the stale update_body must not have been applied.\nActual:\n{on_disk}"
        );
    }

    // =====================================================================
    // `inherits_from:` edge resolution tests
    // =====================================================================

    /// Set up a PKB tmpdir with a single prototype node.
    fn setup_pkb_with_prototype(template_yaml: &str) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        write_test_polecat_yaml(&root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();
        fs::create_dir_all(root.join("notes")).unwrap();

        let proto_path = root.join("notes").join("demo-proto-1.md");
        let content = format!(
            "---\nid: demo-proto-1\ntitle: \"Voting prototype\"\ntype: prototype\n{}---\n\n# Body\n",
            template_yaml
        );
        fs::write(&proto_path, content).unwrap();
        (tmp, root)
    }

    #[test]
    fn inherits_from_materialises_template_fields_at_creation() {
        let (_tmp, root) = setup_pkb_with_prototype(
            "edge_template:\n  weight: Certain\n  goal_type: committed\n  severity: 3\n  consequence: \"demo obligation\"\n",
        );

        let edge = serde_json::json!({
            "to": "demo-proto-1",
            "inherits_from": "demo-proto-1",
            "justification": "contractual contractual obligation"
        });

        let fields = TaskFields {
            title: "Prototype instance".into(),
            parent: Some("demo-proto-1".into()),
            project: Some("aops".into()),
            contributes_to: vec![edge],
            ..Default::default()
        };

        let path = create_task(&root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        // Template fields materialised onto the edge YAML.
        assert!(
            content.contains("weight: Certain"),
            "weight from template: {content}"
        );
        assert!(
            content.contains("goal_type: committed"),
            "goal_type from template: {content}"
        );
        assert!(
            content.contains("severity: 3"),
            "severity from template: {content}"
        );
        assert!(
            content.contains("consequence: demo obligation")
                || content.contains("consequence: 'demo obligation'")
                || content.contains("consequence: \"demo obligation\""),
            "consequence from template: {content}"
        );
        // Provenance preserved.
        assert!(
            content.contains("inherits_from: demo-proto-1"),
            "inherits_from preserved as provenance: {content}"
        );
        // Instance-set field preserved.
        assert!(
            content.contains("contractual contractual obligation"),
            "instance justification preserved: {content}"
        );
    }

    #[test]
    fn inherits_from_instance_field_wins_over_template() {
        let (_tmp, root) = setup_pkb_with_prototype(
            "edge_template:\n  weight: Certain\n  goal_type: committed\n  severity: 3\n",
        );

        let edge = serde_json::json!({
            "to": "demo-proto-1",
            "inherits_from": "demo-proto-1",
            "weight": "Expected",
            "justification": "instance override"
        });

        let fields = TaskFields {
            title: "Override instance".into(),
            parent: Some("demo-proto-1".into()),
            project: Some("aops".into()),
            contributes_to: vec![edge],
            ..Default::default()
        };

        let path = create_task(&root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();

        // Instance weight wins.
        assert!(
            content.contains("weight: Expected"),
            "instance weight wins: {content}"
        );
        assert!(
            !content.contains("weight: Certain"),
            "template weight NOT applied: {content}"
        );
        // Other template fields fill gaps.
        assert!(
            content.contains("goal_type: committed"),
            "template goal_type fills gap: {content}"
        );
        assert!(
            content.contains("severity: 3"),
            "template severity fills gap: {content}"
        );
    }

    #[test]
    fn editing_prototype_does_not_rewrite_existing_edges() {
        let (_tmp, root) = setup_pkb_with_prototype(
            "edge_template:\n  weight: Certain\n  goal_type: committed\n  severity: 3\n",
        );

        // 1. Create edge — materialised with weight: Certain.
        let edge = serde_json::json!({
            "to": "demo-proto-1",
            "inherits_from": "demo-proto-1",
            "justification": "first beliefs"
        });
        let fields = TaskFields {
            title: "Round-trip task".into(),
            parent: Some("demo-proto-1".into()),
            project: Some("aops".into()),
            contributes_to: vec![edge],
            ..Default::default()
        };
        let edge_path = create_task(&root, fields).unwrap();
        let original = fs::read_to_string(&edge_path).unwrap();
        assert!(original.contains("weight: Certain"));
        assert!(original.contains("severity: 3"));

        // 2. Edit prototype — rewrite edge_template with new values.
        let proto_path = root.join("notes").join("demo-proto-1.md");
        fs::write(
            &proto_path,
            "---\nid: demo-proto-1\ntitle: \"Voting prototype\"\ntype: prototype\nedge_template:\n  weight: Improbable\n  goal_type: aspirational\n  severity: 0\n---\n\n# Body\n",
        )
        .unwrap();

        // 3. Existing edge file MUST NOT be rewritten.
        let after = fs::read_to_string(&edge_path).unwrap();
        assert_eq!(
            original, after,
            "existing edge file untouched by prototype edit"
        );
        assert!(
            after.contains("weight: Certain"),
            "old materialised value still on edge"
        );
        assert!(
            !after.contains("weight: Improbable"),
            "new template value not applied"
        );
    }

    #[test]
    fn edge_without_inherits_from_passes_through_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let edge = serde_json::json!({
            "to": "some-target",
            "weight": "Probable",
            "justification": "no inheritance here"
        });

        let fields = TaskFields {
            title: "Plain edge".into(),
            parent: Some("parent-001".into()),
            project: Some("aops".into()),
            contributes_to: vec![edge],
            ..Default::default()
        };

        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("weight: Probable"));
        assert!(!content.contains("inherits_from"));
    }

    #[test]
    fn inherits_from_with_missing_prototype_passes_through() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        let edge = serde_json::json!({
            "to": "task-missing",
            "inherits_from": "task-missing",
            "weight": "Expected"
        });

        let fields = TaskFields {
            title: "Dangling inherits".into(),
            parent: Some("parent-001".into()),
            project: Some("aops".into()),
            contributes_to: vec![edge],
            ..Default::default()
        };

        let path = create_task(root, fields).unwrap();
        let content = fs::read_to_string(&path).unwrap();
        // Edge written; provenance preserved; no extra fields synthesized.
        assert!(content.contains("inherits_from: task-missing"));
        assert!(content.contains("weight: Expected"));
        assert!(!content.contains("severity:"));
    }

    #[test]
    fn update_document_materialises_inheritance_on_contributes_to() {
        let (_tmp, root) = setup_pkb_with_prototype(
            "edge_template:\n  weight: Certain\n  goal_type: committed\n  severity: 3\n",
        );

        // Create a plain task without contributes_to.
        let fields = TaskFields {
            title: "Will gain edge later".into(),
            parent: Some("demo-proto-1".into()),
            project: Some("aops".into()),
            ..Default::default()
        };
        let task_path = create_task(&root, fields).unwrap();

        // Update with contributes_to via update_document.
        let edge = serde_json::json!([{
            "to": "demo-proto-1",
            "inherits_from": "demo-proto-1",
            "justification": "added later"
        }]);
        let mut updates = HashMap::new();
        updates.insert("contributes_to".to_string(), edge);
        update_document(&task_path, updates).unwrap();

        let content = fs::read_to_string(&task_path).unwrap();
        assert!(
            content.contains("weight: Certain"),
            "materialised weight: {content}"
        );
        assert!(
            content.contains("severity: 3"),
            "materialised severity: {content}"
        );
        assert!(
            content.contains("inherits_from: demo-proto-1"),
            "provenance preserved: {content}"
        );
    }

    // ── Bug 1: write path must not clobber frontmatter ──

    /// A task file whose on-disk frontmatter is unparseable (duplicate keys
    /// from a bad line-based merge) must NOT be rewritten to a subset.
    /// update_document must fail loud and leave the file untouched, never
    /// reducing it to `{modified, status}` and destroying id/title/type.
    #[test]
    fn update_document_refuses_to_clobber_unparseable_frontmatter() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-dup.md");
        // Two `status:` keys + doubled `title:` — exactly the shape produced by
        // git's default line merge of two conflicting task files.
        let original = "---\nid: demo-0001\ntitle: Important\ntitle: Important Dup\ntype: task\nstatus: ready\nstatus: cancelled\npriority: 1\ndepends_on:\n  - task-x\n  - task-y\ntags:\n  - mem\n  - bug\n---\n\n# Body\n";
        std::fs::write(&path, original).unwrap();

        let mut updates = HashMap::new();
        updates.insert("status".to_string(), serde_json::json!("cancelled"));
        let res = update_document(&path, updates);

        assert!(
            res.is_err(),
            "update on unparseable (duplicate-key) frontmatter must fail loud"
        );
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after, original,
            "file must be left byte-for-byte untouched on refusal"
        );
        // Explicitly: must NOT have collapsed to the destructive `{modified, status}` subset.
        assert!(after.contains("id: demo-0001"), "id must survive");
        assert!(after.contains("type: task"), "type must survive");
        assert!(after.contains("depends_on"), "depends_on must survive");
    }

    /// The happy path: a normal, parseable update must round-trip every
    /// existing frontmatter key, changing only what was asked.
    #[test]
    fn update_document_preserves_all_keys_on_normal_update() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-ok.md");
        std::fs::write(
            &path,
            "---\nid: task-abc\ntitle: Keep Me\ntype: task\nstatus: ready\nparent: epic-1\ntags:\n  - a\n  - b\ndepends_on:\n  - task-z\n---\n\n# Body\n",
        )
        .unwrap();

        let mut updates = HashMap::new();
        updates.insert("status".to_string(), serde_json::json!("in_progress"));
        update_document(&path, updates).unwrap();

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after.contains("status: in_progress"),
            "status updated: {after}"
        );
        assert!(after.contains("id: task-abc"), "id preserved: {after}");
        assert!(after.contains("title: Keep Me"), "title preserved: {after}");
        assert!(after.contains("type: task"), "type preserved: {after}");
        assert!(
            after.contains("parent: epic-1"),
            "parent preserved: {after}"
        );
        assert!(after.contains("task-z"), "depends_on preserved: {after}");
        assert!(
            after.contains("- a") && after.contains("- b"),
            "tags preserved: {after}"
        );
    }

    // ── #1908: a JSON null value must REMOVE the field, generally ──

    /// update_document: a `null` value deletes the key from frontmatter (and
    /// still bumps `modified`), while every other key round-trips untouched.
    /// Covers both `priority` (the reported case) and `assignee` (generality).
    #[test]
    fn update_document_null_removes_field() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-null.md");
        std::fs::write(
            &path,
            "---\nid: task-null1\ntitle: Clear Me\ntype: task\nstatus: ready\nintent: 2\nassignee: alice\nmodified: 2020-01-01T00:00:00Z\n---\n\n# Body\n",
        )
        .unwrap();

        let mut updates = HashMap::new();
        updates.insert("intent".to_string(), serde_json::Value::Null);
        updates.insert("assignee".to_string(), serde_json::Value::Null);
        update_document(&path, updates).unwrap();

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            !after.contains("intent:"),
            "intent field must be removed: {after}"
        );
        assert!(
            !after.contains("assignee:"),
            "assignee field must be removed: {after}"
        );
        // Other fields survive and modified is bumped off the stale value.
        assert!(after.contains("id: task-null1"), "id preserved: {after}");
        assert!(after.contains("status: ready"), "status preserved: {after}");
        assert!(
            !after.contains("2020-01-01"),
            "modified must be bumped: {after}"
        );
    }

    /// Empty updates map must be a no-op: no write, modified not bumped.
    #[test]
    fn update_document_empty_updates_is_noop() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-empty.md");
        let initial_content = "---\nid: task-empty1\ntitle: Empty Updates\ntype: task\nstatus: ready\nmodified: 2020-01-01T00:00:00Z\n---\n\n# Body\n";
        std::fs::write(&path, initial_content).unwrap();

        let updates = HashMap::new();
        update_document(&path, updates).unwrap();

        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after, initial_content,
            "file must be completely untouched when updates map is empty"
        );
    }

    /// End-to-end through the MCP write path: `expand_special_update_keys`
    /// must NOT swallow a `null` value as a no-op (the #1908 root cause), so a
    /// `priority: null` update flows through to `update_document` and the field
    /// is gone on read-back. Verified for priority plus a non-special field.
    #[test]
    fn expand_then_update_null_removes_field_via_graph_node() {
        use crate::graph::GraphNode;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        // Create a task with an explicit intent so there is a value to clear.
        let fields = TaskFields {
            title: "Wrongly stamped P2".to_string(),
            parent: Some("parent-001".to_string()),
            project: Some("aops".to_string()),
            intent: Some(2),
            ..Default::default()
        };
        let path = create_task(root, fields).unwrap();
        assert!(
            fs::read_to_string(&path).unwrap().contains("intent: 2"),
            "precondition: task has intent 2"
        );

        // Build the graph node exactly as the MCP server does before updating.
        let doc = crate::pkb::parse_file(&path).expect("parse created task");
        let node = GraphNode::from_pkb_document(&doc);
        assert_eq!(node.intent, Some(2), "node carries the on-disk intent");

        // Caller sends intent=null (clear) plus a generic field=null.
        let mut updates_map = serde_json::Map::new();
        updates_map.insert("intent".to_string(), serde_json::Value::Null);
        updates_map.insert("custom_field".to_string(), serde_json::Value::Null);

        let effective = expand_special_update_keys(&node, &updates_map).unwrap();
        assert!(
            effective.contains_key("intent"),
            "null intent must NOT be dropped as a no-op (#1908): {effective:?}"
        );
        assert!(
            effective
                .get("intent")
                .map(|v| v.is_null())
                .unwrap_or(false),
            "intent must still be null going into the writer"
        );

        update_document(&path, effective).unwrap();

        let after = fs::read_to_string(&path).unwrap();
        assert!(
            !after.contains("intent:"),
            "intent must be removed from frontmatter on read-back: {after}"
        );
    }

    /// Regression, instance 4: `update_task` silently dropped
    /// `parent` whenever the stored reference already *resolved* to the requested
    /// node — which is exactly the case a repair call is trying to fix.
    ///
    /// Fixture reproduces the live residue on `child-0002`: frontmatter says
    /// `parent: personal`, which resolves to `root-0001` only because a
    /// file called `personal.md` happens to hold that id. Asking for the
    /// canonical id must be a real change, not a no-op.
    #[test]
    fn update_parent_is_not_a_noop_when_only_the_resolved_value_matches() {
        use crate::graph_store::GraphStore;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("personal")).unwrap();
        fs::create_dir_all(root.join("projects")).unwrap();

        let root_path = root.join("personal/personal.md");
        fs::write(
            &root_path,
            "---\nid: root-0001\ntitle: Personal\ntype: epic\nstatus: ready\n---\n\nRoot.\n",
        )
        .unwrap();
        let child_path = root.join("projects/child-0002-sample.md");
        fs::write(
            &child_path,
            "---\nid: child-0002\ntitle: Child project\ntype: epic\nstatus: ready\nparent: personal\n---\n\nChild.\n",
        )
        .unwrap();

        let docs: Vec<_> = [&root_path, &child_path]
            .iter()
            .map(|p| crate::pkb::parse_file(p).expect("parse fixture"))
            .collect();
        let graph = GraphStore::build(&docs, root);
        let node = graph.resolve("child-0002").expect("child in graph");

        // Precondition: this is the masking situation, not a plain mismatch.
        assert_eq!(
            node.parent.as_deref(),
            Some("root-0001"),
            "precondition: the stored value resolves to the canonical node"
        );
        assert_eq!(
            node.parent_raw.as_deref(),
            Some("personal"),
            "precondition: but the file still stores the unnormalised string"
        );

        let mut updates_map = serde_json::Map::new();
        updates_map.insert("parent".to_string(), serde_json::json!("root-0001"));
        let effective = expand_special_update_keys(node, &updates_map).unwrap();

        assert!(
            effective.contains_key("parent"),
            "parent must survive into the writer; dropping it here is what let \
             update_task return `Task updated` while leaving `parent: personal` \
             on disk: {effective:?}"
        );

        update_document(&child_path, effective).unwrap();
        let after = fs::read_to_string(&child_path).unwrap();
        assert!(
            after.contains("parent: root-0001"),
            "the repaired parent must be on disk after the write: {after}"
        );
    }

    /// The no-op guard must still hold when the file already stores the exact
    /// value — otherwise every write bumps `modified` for nothing.
    #[test]
    fn update_parent_is_still_a_noop_when_the_stored_string_already_matches() {
        use crate::graph::GraphNode;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("projects")).unwrap();
        let p = root.join("projects/child.md");
        fs::write(
            &p,
            "---\nid: child-1\ntitle: Child\ntype: epic\nstatus: ready\nparent: root-0001\n---\n\nChild.\n",
        )
        .unwrap();

        let doc = crate::pkb::parse_file(&p).expect("parse fixture");
        let node = GraphNode::from_pkb_document(&doc);
        let mut updates_map = serde_json::Map::new();
        updates_map.insert("parent".to_string(), serde_json::json!("root-0001"));
        let effective = expand_special_update_keys(&node, &updates_map).unwrap();
        assert!(
            !effective.contains_key("parent"),
            "an identical stored value is a genuine no-op: {effective:?}"
        );
    }

    /// `merge_node` must not report a redirect it could not write.
    ///
    /// The write was `let _ = std::fs::write(...)`, so an IO failure was
    /// discarded while `files_updated` / `refs_redirected` still incremented and
    /// the call returned `Ok`. A caller had no way to tell a refused write from a
    /// completed one.
    #[test]
    fn merge_node_fails_loudly_when_a_reference_rewrite_cannot_be_written() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        fs::create_dir_all(root.join("tasks")).unwrap();

        for (name, id) in [("canon.md", "canon-1"), ("src.md", "src-1")] {
            fs::write(
                root.join("tasks").join(name),
                format!("---\nid: {id}\ntitle: {id}\ntype: task\nstatus: ready\n---\n\nBody.\n"),
            )
            .unwrap();
        }
        // Carries a wikilink to the source, so merge_node must rewrite it.
        let referrer = root.join("tasks/ref.md");
        fs::write(
            &referrer,
            "---\nid: ref-1\ntitle: Referrer\ntype: task\nstatus: ready\n---\n\nSee [[src-1]].\n",
        )
        .unwrap();

        // Readable (so the scan finds the reference) but not writable.
        fs::set_permissions(&referrer, fs::Permissions::from_mode(0o444)).unwrap();
        if fs::write(&referrer, "probe").is_ok() {
            // Running with privileges that ignore the mode bit (e.g. root); the
            // fixture cannot create the condition under test, so assert nothing
            // rather than pass vacuously.
            eprintln!("skipped: this user can write a 0444 file");
            return;
        }

        let result = merge_node(root, &["src-1".to_string()], "canon-1", false);

        assert!(
            result.is_err(),
            "merge_node reported success for a rewrite it could not write: {:?}",
            result.map(|s| (s.files_updated, s.refs_redirected))
        );
        let msg = format!("{:#}", result.unwrap_err());
        assert!(
            msg.contains("failed to redirect references"),
            "error must name what failed, got: {msg}"
        );

        fs::set_permissions(&referrer, fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[test]
    fn extract_raw_frontmatter_handles_block_and_no_block() {
        // Well-formed block: returns the inner YAML, sans delimiters.
        let raw = extract_raw_frontmatter("---\nid: x\ntitle: T\n---\n\nbody\n");
        assert_eq!(
            raw,
            RawFrontmatter::Present("id: x\ntitle: T\n".to_string())
        );
        // No leading delimiter -> no block (safe case).
        assert_eq!(
            extract_raw_frontmatter("# just a heading\n"),
            RawFrontmatter::None
        );
        // Opening delimiter but no closing -> Unterminated (must NOT be treated as None/safe).
        assert_eq!(
            extract_raw_frontmatter("---\nid: x\nno closing\n"),
            RawFrontmatter::Unterminated
        );
        // Glued terminator (e.g. ---# Title) -> Unterminated.
        assert_eq!(
            extract_raw_frontmatter("---\nid: x\n---# Title\n"),
            RawFrontmatter::Unterminated
        );
    }

    // ── malformed / unterminated frontmatter must fail closed ──

    /// A file whose frontmatter terminator is malformed (e.g. `---# Title` from
    /// an earlier bug or manual edit) must NOT be rewritten from an empty frontmatter map.
    /// update_document must fail loud and leave disk bytes completely untouched.
    #[test]
    fn update_document_refuses_to_clobber_glued_frontmatter_terminator() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-glued.md");
        let original = "---\nid: task-glued1\ntitle: Glued Title Defect\ntype: task\nstatus: ready\nparent: root-glued-parent\ntags:\n  - pkb\n  - write-path\ndepends_on:\n  - task-upstream\n---# Title\n\n# Body content\n";
        std::fs::write(&path, original).unwrap();

        let mut updates = HashMap::new();
        updates.insert("status".to_string(), serde_json::json!("in_progress"));
        let res = update_document(&path, updates);

        assert!(
            res.is_err(),
            "update on malformed/glued frontmatter terminator must fail closed"
        );
        let err_msg = format!("{:#}", res.unwrap_err());
        assert!(
            err_msg.contains("no valid closing '---' delimiter"),
            "error message must describe the delimiter issue, got: {err_msg}"
        );

        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after, original,
            "file on disk must remain byte-for-byte identical after refusal"
        );
        assert!(after.contains("id: task-glued1"), "id must survive on disk");
        assert!(
            after.contains("title: Glued Title Defect"),
            "title must survive on disk"
        );
        assert!(after.contains("type: task"), "type must survive on disk");
        assert!(
            after.contains("parent: root-glued-parent"),
            "parent must survive on disk"
        );
        assert!(after.contains("tags:"), "tags must survive on disk");
        assert!(
            after.contains("depends_on:"),
            "depends_on must survive on disk"
        );
    }

    /// A file with leading `---` but no closing delimiter at all must fail closed.
    #[test]
    fn update_document_refuses_to_clobber_unterminated_frontmatter() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-unclosed.md");
        let original =
            "---\nid: task-unclosed1\ntitle: Unclosed\ntype: task\nstatus: ready\nparent: epic-1\n";
        std::fs::write(&path, original).unwrap();

        let mut updates = HashMap::new();
        updates.insert("status".to_string(), serde_json::json!("in_progress"));
        let res = update_document(&path, updates);

        assert!(
            res.is_err(),
            "update on unclosed frontmatter must fail closed"
        );
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after, original,
            "file on disk must remain byte-for-byte identical after refusal"
        );
    }

    /// Safe case (AC3): A document with no leading `---` at all must still write successfully.
    #[test]
    fn update_document_succeeds_on_document_with_no_frontmatter() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("plain-note.md");
        let original = "# Plain Document\n\nThis document has no frontmatter.\n";
        std::fs::write(&path, original).unwrap();

        let mut updates = HashMap::new();
        updates.insert("status".to_string(), serde_json::json!("in_progress"));
        let res = update_document(&path, updates);

        assert!(
            res.is_ok(),
            "update on document without frontmatter must succeed (safe case)"
        );
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after.contains("status: in_progress"),
            "status must be written in frontmatter"
        );
        assert!(after.contains("# Plain Document"), "body must be preserved");
    }

    /// `add_observations` and `delete_observations` must fail closed on glued frontmatter.
    #[test]
    fn observations_crud_refuses_glued_frontmatter_terminator() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("obs-glued.md");
        let original = "---\nid: obs-glued1\ntitle: Observations Glued\ntype: task\nstatus: in_progress\nmodified: 2026-08-31T00:00:00Z\n---# Title\n\n## Observations\n- Old observation\n";
        std::fs::write(&path, original).unwrap();

        // add_observations refusal
        let add_res = add_observations(
            &path,
            &["New observation".to_string()],
            Some("Observations"),
            false,
            None,
        );
        assert!(
            add_res.is_err(),
            "add_observations must fail closed on glued frontmatter"
        );
        let after_add = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after_add, original,
            "disk must remain byte-identical after add_observations failure"
        );

        // delete_observations refusal
        let del_res = delete_observations(&path, &["Old observation".to_string()], None);
        assert!(
            del_res.is_err(),
            "delete_observations must fail closed on glued frontmatter"
        );
        let after_del = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after_del, original,
            "disk must remain byte-identical after delete_observations failure"
        );
    }

    /// `edit_body` and `rewrite_body` must fail closed on glued frontmatter when preserve_frontmatter is true.
    #[test]
    fn edit_and_rewrite_body_refuse_glued_frontmatter_terminator() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("body-glued.md");
        let original = "---\nid: body-glued1\ntitle: Body Glued\ntype: task\nstatus: in_progress\n---# Title\n\nOriginal body\n";
        std::fs::write(&path, original).unwrap();

        let rewrite_res = rewrite_body(&path, "New body", true, None);
        assert!(
            rewrite_res.is_err(),
            "rewrite_body must fail closed on glued frontmatter when preserving frontmatter"
        );
        let after_rewrite = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after_rewrite, original,
            "disk must remain byte-identical after rewrite_body failure"
        );
    }

    #[test]
    fn ensure_adhoc_sessions_root_writes_canonical_id() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);

        ensure_adhoc_sessions_root(root).unwrap();

        let adhoc_path = root.join("projects").join("adhoc-sessions.md");
        assert!(adhoc_path.exists(), "adhoc-sessions.md must be created");

        let content = std::fs::read_to_string(&adhoc_path).unwrap();
        assert!(
            content.contains("id: adhoc-826c89bd"),
            "canonical id must be adhoc-826c89bd, got: {content}"
        );
        assert!(
            content.contains("adhoc-sessions"),
            "alias adhoc-sessions must appear in the file"
        );
        assert!(
            !content.contains("id: adhoc-sessions"),
            "alias string must not be used as the id"
        );
    }

    #[test]
    fn ensure_adhoc_sessions_root_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);

        // First call creates the file
        ensure_adhoc_sessions_root(root).unwrap();
        let adhoc_path = root.join("projects").join("adhoc-sessions.md");
        let content_first = std::fs::read_to_string(&adhoc_path).unwrap();

        // Second call must not overwrite
        ensure_adhoc_sessions_root(root).unwrap();
        let content_second = std::fs::read_to_string(&adhoc_path).unwrap();
        assert_eq!(
            content_first, content_second,
            "second call must not modify the file"
        );
    }

    #[test]
    fn test_append_heading_preserves_column_0_and_blank_line() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_node.md");
        std::fs::write(
            &file_path,
            "---\nid: test-123\ntitle: Test Node\ntype: log\n---\n\n# Existing Heading\n\nSome body text.\n",
        )
        .unwrap();

        append_to_document(
            &file_path,
            "## New Section\n\nAppended body content.",
            None,
            None,
        )
        .unwrap();

        let readback = std::fs::read_to_string(&file_path).unwrap();
        assert!(
            readback.contains("Some body text.\n\n**"),
            "Expected blank line before timestamp block, but got:\n{}",
            readback
        );
        assert!(
            readback.contains("\n\n## New Section\n\nAppended body content."),
            "Expected heading to be at column 0 and properly spaced, but got:\n{}",
            readback
        );
        assert!(
            !readback.contains("— ## New Section"),
            "Heading should not be fused to timestamp"
        );
    }

    #[test]
    fn test_append_list_item_preserves_column_0() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_list.md");
        std::fs::write(
            &file_path,
            "---\nid: test-list\ntitle: Test List\ntype: log\n---\n\nInitial content.\n",
        )
        .unwrap();

        append_to_document(&file_path, "- Item one\n- Item two", None, None).unwrap();

        let readback = std::fs::read_to_string(&file_path).unwrap();
        assert!(
            readback.contains("Initial content.\n\n**"),
            "Expected blank line before timestamp block, but got:\n{}",
            readback
        );
        assert!(
            readback.contains("\n\n- Item one\n- Item two"),
            "Expected list item to be at column 0 with proper spacing, but got:\n{}",
            readback
        );
        assert!(
            !readback.contains("— - Item one"),
            "List item should not be fused to timestamp"
        );
    }

    #[test]
    fn test_append_plain_prose_preserves_column_0() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_prose.md");
        std::fs::write(
            &file_path,
            "---\nid: test-prose\ntitle: Test Prose\ntype: log\n---\n\nInitial paragraph.\n",
        )
        .unwrap();

        append_to_document(&file_path, "Plain prose appended block.", None, None).unwrap();

        let readback = std::fs::read_to_string(&file_path).unwrap();
        assert!(
            readback.contains("Initial paragraph.\n\n**"),
            "Expected blank line before timestamp block, but got:\n{}",
            readback
        );
        assert!(
            readback.contains("\n\nPlain prose appended block."),
            "Expected prose to be at column 0 with proper spacing, but got:\n{}",
            readback
        );
        assert!(
            !readback.contains("— Plain prose"),
            "Prose should not be fused to timestamp with a dash"
        );
    }

    #[test]
    fn test_append_with_section_preserves_spacing_and_heading() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_section.md");
        std::fs::write(
            &file_path,
            "---\nid: test-sec\ntitle: Test Sec\ntype: log\n---\n\n# Doc Title\n\n## Log\n\n**2026-08-01 10:00 UTC**\n\nOld log\n\n## Next\n\nNext content\n",
        )
        .unwrap();

        append_to_document(&file_path, "## Subheading\n\nLog text", Some("Log"), None).unwrap();

        let readback = std::fs::read_to_string(&file_path).unwrap();
        assert!(
            readback.contains("Old log\n\n**"),
            "Expected blank line between old log and new timestamp, but got:\n{}",
            readback
        );
        assert!(
            readback.contains("\n\n## Subheading\n\nLog text\n\n## Next"),
            "Expected subheading at column 0 and blank line before ## Next, but got:\n{}",
            readback
        );
    }

    #[test]
    fn test_update_document_rejects_prose_length_scalar_strings() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-prose.md");
        std::fs::write(
            &path,
            "---\nid: task-prose1\ntitle: Short Title\ntype: task\nstatus: ready\n---\n\n# Body\n",
        )
        .unwrap();

        // 501 characters string
        let long_str = "a".repeat(501);
        let mut updates = HashMap::new();
        updates.insert("consequence".to_string(), serde_json::json!(long_str));
        let res = update_document(&path, updates);
        assert!(res.is_err(), "must reject string > 500 chars");
        let err_msg = res.unwrap_err().to_string();
        assert!(
            err_msg.contains("consequence") && err_msg.contains("body"),
            "error must identify field and direct content to body: {err_msg}"
        );

        // Verify file is untouched
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(
            !content.contains("consequence"),
            "file must not be modified on rejection"
        );
    }

    #[test]
    fn test_update_document_allows_strings_within_threshold() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-short.md");
        std::fs::write(
            &path,
            "---\nid: task-short1\ntitle: Short Title\ntype: task\nstatus: ready\n---\n\n# Body\n",
        )
        .unwrap();

        // Exactly 500 characters string
        let valid_str = "a".repeat(500);
        let mut updates = HashMap::new();
        updates.insert("consequence".to_string(), serde_json::json!(valid_str));
        let res = update_document(&path, updates);
        assert!(res.is_ok(), "500 chars should be accepted");

        let content = std::fs::read_to_string(&path).unwrap();
        assert!(
            content.contains(&valid_str),
            "consequence should be written"
        );
    }

    #[test]
    fn test_update_document_rejects_long_strings_in_arrays() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-arr.md");
        std::fs::write(
            &path,
            "---\nid: task-arr1\ntitle: Short Title\ntype: task\nstatus: ready\n---\n\n# Body\n",
        )
        .unwrap();

        let long_str = "t".repeat(501);
        let mut updates = HashMap::new();
        updates.insert(
            "tags".to_string(),
            serde_json::json!(["short_tag", long_str]),
        );
        let res = update_document(&path, updates);
        assert!(
            res.is_err(),
            "must reject array containing scalar > 500 chars"
        );
        let err_msg = res.unwrap_err().to_string();
        assert!(
            err_msg.contains("tags") && err_msg.contains("body"),
            "error must identify field and direct content to body: {err_msg}"
        );
    }

    #[test]
    fn test_update_document_tunable_threshold_via_scoped_override() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-env.md");
        std::fs::write(
            &path,
            "---\nid: task-env1\ntitle: Short Title\ntype: task\nstatus: ready\n---\n\n# Body\n",
        )
        .unwrap();

        // With scoped threshold set to 100 on current thread without mutating process-global env
        let str_150 = "x".repeat(150);
        let mut updates = HashMap::new();
        updates.insert("consequence".to_string(), serde_json::json!(str_150));
        let res = with_max_frontmatter_scalar_len(100, || update_document(&path, updates));

        assert!(
            res.is_err(),
            "must reject when exceeding tuned threshold (100)"
        );
        let err_msg = res.unwrap_err().to_string();
        assert!(
            err_msg.contains("maximum is 100"),
            "error must mention configured maximum: {err_msg}"
        );
    }

    #[test]
    fn test_with_max_frontmatter_scalar_len_scoped_isolation() {
        assert_eq!(
            max_frontmatter_scalar_len(),
            DEFAULT_MAX_FRONTMATTER_SCALAR_LEN
        );
        let inside = with_max_frontmatter_scalar_len(42, max_frontmatter_scalar_len);
        assert_eq!(inside, 42);
        assert_eq!(
            max_frontmatter_scalar_len(),
            DEFAULT_MAX_FRONTMATTER_SCALAR_LEN
        );
    }

    #[test]
    fn test_update_document_preserves_custom_unrecognised_keys_at_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-custom.md");
        std::fs::write(
            &path,
            "---\nid: task-custom1\ntitle: Custom Task\ntype: task\nstatus: ready\ncustom_user_key: 12345\nanother_field: \"preserved string\"\n---\n\n# Body\n",
        )
        .unwrap();

        let mut updates = HashMap::new();
        updates.insert("status".to_string(), serde_json::json!("in_progress"));
        update_document(&path, updates).unwrap();

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains("status: in_progress"));
        assert!(
            after.contains("custom_user_key: 12345"),
            "custom_user_key must be preserved unmodified: {after}"
        );
        assert!(
            after.contains("another_field: preserved string")
                || after.contains("another_field: \"preserved string\""),
            "another_field must be preserved: {after}"
        );
    }

    #[test]
    fn test_create_task_rejects_long_prose_scalars() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write_test_polecat_yaml(root, &["aops", "mem"]);
        std::fs::create_dir_all(root.join("tasks")).unwrap();

        let long_consequence = "c".repeat(501);
        let fields = TaskFields {
            title: "Task with huge consequence".into(),
            parent: Some("task-root".into()),
            project: Some("aops".into()),
            consequence: Some(long_consequence),
            ..Default::default()
        };
        let res = create_task(root, fields);
        assert!(
            res.is_err(),
            "create_task must reject consequence > 500 chars"
        );
        let err_msg = res.unwrap_err().to_string();
        assert!(
            err_msg.contains("consequence") && err_msg.contains("body"),
            "error must direct to body: {err_msg}"
        );
    }

    #[test]
    fn test_yaml_escape_double_quoted_escapes_properly() {
        let input = "Line 1\nLine 2\r\n\"Quoted\" \\ Backslash";
        let escaped = yaml_escape_double_quoted(input);
        assert_eq!(
            escaped,
            "Line 1\\nLine 2\\r\\n\\\"Quoted\\\" \\\\ Backslash"
        );
    }

    #[test]
    fn create_round_trips_tricky_titles() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        let tricky_titles = [
            "Universal research workflows: let writing overlap analysis (two generic edits)",
            "Title with \"quotes\", \\backslash, and #hash",
            "Multi\nline\r\ntitle\n---\nwith frontmatter fence",
            "Control chars:\t\x07\x08\x1b\x7f and null:\0",
            "Unicode line seps:\u{0085}\u{2028}\u{2029}",
            "YAML specials: *alias &anchor [1, 2] {k: v} > | !tag",
        ];

        for (i, title) in tricky_titles.iter().enumerate() {
            let task_path = create_task(
                root,
                TaskFields {
                    title: (*title).to_string(),
                    id: Some(format!("task_tricky_{i}")),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("create_task failed for title {title:?}: {e}"));
            let parsed_task = crate::pkb::parse_file(&task_path)
                .unwrap_or_else(|| panic!("parse_file returned None for task {title:?}"));
            assert_eq!(
                parsed_task.title, *title,
                "task title did not round-trip for {title:?}"
            );

            let doc_path = create_document(
                root,
                DocumentFields {
                    title: (*title).to_string(),
                    doc_type: "knowledge".to_string(),
                    id: Some(format!("know_tricky_{i}")),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("create_document failed for title {title:?}: {e}"));
            let parsed_doc = crate::pkb::parse_file(&doc_path)
                .unwrap_or_else(|| panic!("parse_file returned None for doc {title:?}"));
            assert_eq!(
                parsed_doc.title, *title,
                "document title did not round-trip for {title:?}"
            );
        }
    }

    #[test]
    fn create_fails_loudly_without_leaving_file_on_invalid_frontmatter() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        // A tag containing unclosed flow-sequence syntax breaks YAML parsing when emitted unquoted.
        let err = create_task(
            root,
            TaskFields {
                title: "Valid title".to_string(),
                id: Some("task_invalid_fm".to_string()),
                tags: vec!["[unclosed".to_string()],
                ..Default::default()
            },
        )
        .expect_err("create_task must fail when generated frontmatter is invalid YAML");

        assert!(
            !err.to_string().is_empty(),
            "error message must explain the frontmatter failure"
        );
        let tasks_dir = root.join("tasks");
        let left_files: Vec<_> = if tasks_dir.is_dir() {
            std::fs::read_dir(&tasks_dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .collect()
        } else {
            vec![]
        };
        assert!(
            left_files.is_empty(),
            "no file may be left on disk when frontmatter validation fails, found: {left_files:?}"
        );
    }

    #[test]
    fn test_frontmatter_editing_performance() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("task-perf.md");
        std::fs::write(
            &path,
            "---\nid: task-perf1\ntitle: Performance Test\ntype: task\nstatus: ready\npriority: 2\n---\n\n# Large Body Section\n\nThis is a body section with multiple paragraphs.\n",
        )
        .unwrap();

        let iterations = 50;
        let start = std::time::Instant::now();
        for i in 0..iterations {
            let mut updates = HashMap::new();
            let new_status = if i % 2 == 0 { "in_progress" } else { "ready" };
            updates.insert("status".to_string(), serde_json::json!(new_status));
            updates.insert("priority".to_string(), serde_json::json!((i % 4) as i64));
            update_document(&path, updates).unwrap();
        }
        let total_elapsed = start.elapsed();
        let avg_micros = total_elapsed.as_micros() as f64 / iterations as f64;
        let avg_ms = avg_micros / 1000.0;

        // Frontmatter update reporting benchmark: record average duration without failing builds on runner speed
        eprintln!("PERF: update_document average duration: {avg_ms:.3}ms ({avg_micros:.1}µs) across {iterations} iterations");
    }

    #[test]
    fn test_add_observations_existing_section() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_obs.md");
        let initial_content = "---\nid: test-obs\nmodified: '2026-08-01T00:00:00Z'\ntitle: Test\n---\n\n# Main Title\n\n## Observations\n\n- first obs\n- second obs\n\n## Next Section\n\nUntouched content.\n";
        std::fs::write(&file_path, initial_content).unwrap();

        let res = add_observations(
            &file_path,
            &["third obs".to_string(), "- fourth obs".to_string()],
            Some("Observations"),
            false,
            Some("2026-08-01T00:00:00Z"),
        )
        .unwrap();

        assert_eq!(res.added_count, 2);
        assert_ne!(res.modified, "2026-08-01T00:00:00Z");

        let readback = std::fs::read_to_string(&file_path).unwrap();
        assert!(readback.contains("- first obs\n- second obs\n- third obs\n- fourth obs\n\n## Next Section\n\nUntouched content."));
        assert!(readback.contains("# Main Title\n\n## Observations"));
    }

    #[test]
    fn test_add_observations_creates_section() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_obs_create_sec.md");
        let initial_content =
            "---\nid: test-create\ntitle: Test\n---\n\n# Main Title\n\nSome body.\n";
        std::fs::write(&file_path, initial_content).unwrap();

        let res = add_observations(
            &file_path,
            &["new observation".to_string()],
            Some("Observations"),
            false,
            None,
        )
        .unwrap();

        assert_eq!(res.added_count, 1);
        let readback = std::fs::read_to_string(&file_path).unwrap();
        assert!(readback.contains("Some body.\n\n## Observations\n\n- new observation\n"));
    }

    #[test]
    fn test_add_observations_no_section() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_obs_no_sec.md");
        let initial_content =
            "---\nid: test-no-sec\ntitle: Test\n---\n\n# Main Title\n\nSome body text.\n";
        std::fs::write(&file_path, initial_content).unwrap();

        let res = add_observations(
            &file_path,
            &["trailing observation".to_string()],
            None,
            false,
            None,
        )
        .unwrap();

        assert_eq!(res.added_count, 1);
        let readback = std::fs::read_to_string(&file_path).unwrap();
        assert!(readback.contains("Some body text.\n- trailing observation"));
    }

    #[test]
    fn test_add_observations_timestamped() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_obs_ts.md");
        let initial_content = "---\nid: test-ts\ntitle: Test\n---\n\n## Observations\n";
        std::fs::write(&file_path, initial_content).unwrap();

        let res = add_observations(
            &file_path,
            &["- timestamped observation".to_string()],
            Some("Observations"),
            true,
            None,
        )
        .unwrap();

        assert_eq!(res.added_count, 1);
        let readback = std::fs::read_to_string(&file_path).unwrap();
        assert!(readback.contains("- **"));
        assert!(readback.contains("UTC** — timestamped observation"));
    }

    #[test]
    fn test_add_observations_cas() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_obs_cas.md");
        let initial_content = "---\nid: test-cas\nmodified: '2026-08-01T00:00:00Z'\ntitle: Test\n---\n\n## Observations\n";
        std::fs::write(&file_path, initial_content).unwrap();

        // Stale write rejection
        let err = add_observations(
            &file_path,
            &["obs".to_string()],
            Some("Observations"),
            false,
            Some("2026-07-01T00:00:00Z"),
        )
        .unwrap_err();

        assert!(err.downcast_ref::<StaleWrite>().is_some());
        // Verify disk untouched
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            initial_content
        );

        // Matching write success
        let ok = add_observations(
            &file_path,
            &["obs".to_string()],
            Some("Observations"),
            false,
            Some("2026-08-01T00:00:00Z"),
        );
        assert!(ok.is_ok());
    }

    #[test]
    fn test_add_observations_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_obs_val.md");
        std::fs::write(&file_path, "---\nid: test-val\ntitle: Test\n---\n\nBody\n").unwrap();

        // Empty lines list
        assert!(add_observations(&file_path, &[], None, false, None).is_err());
        // Multiline line
        assert!(add_observations(
            &file_path,
            &["line 1\nline 2".to_string()],
            None,
            false,
            None
        )
        .is_err());
        // Empty line
        assert!(add_observations(&file_path, &["   ".to_string()], None, false, None).is_err());
    }

    #[test]
    fn test_delete_observations_exact_and_bullet_match() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_del.md");
        let initial_content = "---\nid: test-del\nmodified: '2026-08-01T00:00:00Z'\ntitle: Test\n---\n\n# Title\n\n## Observations\n- first obs\n- second obs\n- third obs\n\n## Next\nContent\n";
        std::fs::write(&file_path, initial_content).unwrap();

        // Delete "first obs" (without bullet) and "- third obs" (with bullet)
        let res = delete_observations(
            &file_path,
            &["first obs".to_string(), "- third obs".to_string()],
            Some("2026-08-01T00:00:00Z"),
        )
        .unwrap();

        assert_eq!(res.deleted_count, 2);
        assert_ne!(res.modified, "2026-08-01T00:00:00Z");

        let readback = std::fs::read_to_string(&file_path).unwrap();
        assert!(readback.contains("## Observations\n- second obs\n\n## Next\nContent\n"));
        assert!(!readback.contains("first obs"));
        assert!(!readback.contains("third obs"));
    }

    #[test]
    fn test_delete_observations_missing_selector_fails_loud() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_del_fail.md");
        let initial_content = "---\nid: test-del-fail\nmodified: '2026-08-01T00:00:00Z'\ntitle: Test\n---\n\n## Observations\n- existing obs\n";
        std::fs::write(&file_path, initial_content).unwrap();

        let err = delete_observations(
            &file_path,
            &["existing obs".to_string(), "nonexistent obs".to_string()],
            None,
        )
        .unwrap_err();

        let not_found = err.downcast_ref::<SelectorNotFound>().unwrap();
        assert_eq!(not_found.0, "nonexistent obs");

        // Verify disk was NOT changed (no partial delete, no silent success)
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            initial_content
        );
    }

    #[test]
    fn test_delete_observations_cas() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_del_cas.md");
        let initial_content = "---\nid: test-del-cas\nmodified: '2026-08-01T00:00:00Z'\ntitle: Test\n---\n\n## Observations\n- existing obs\n";
        std::fs::write(&file_path, initial_content).unwrap();

        let err = delete_observations(
            &file_path,
            &["existing obs".to_string()],
            Some("2026-07-01T00:00:00Z"),
        )
        .unwrap_err();

        assert!(err.downcast_ref::<StaleWrite>().is_some());
        assert_eq!(
            std::fs::read_to_string(&file_path).unwrap(),
            initial_content
        );
    }

    #[test]
    fn test_observations_byte_identity_preservation() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_byte_id.md");
        let initial_content = "---\nid: test-byte-id\nmodified: '2026-08-01T00:00:00Z'\ntitle: Test\n---\n\n# Title with   spaces\n\n```python\ndef foo():\n    return 42\n```\n\n| Col A | Col B |\n|---|---|\n| 1 | 2 |\n\n## Observations\n\n- obs alpha\n- obs beta\n\n## Trailing\n\nEnd text with trailing newlines.\n\n\n";
        std::fs::write(&file_path, initial_content).unwrap();

        // Add an observation
        add_observations(
            &file_path,
            &["obs gamma".to_string()],
            Some("Observations"),
            false,
            None,
        )
        .unwrap();

        let intermediate = std::fs::read_to_string(&file_path).unwrap();
        assert!(intermediate.contains("```python\ndef foo():\n    return 42\n```\n\n| Col A | Col B |\n|---|---|\n| 1 | 2 |\n\n## Observations\n\n- obs alpha\n- obs beta\n- obs gamma\n\n## Trailing\n\nEnd text with trailing newlines.\n\n\n"));

        // Delete obs beta
        delete_observations(&file_path, &["obs beta".to_string()], None).unwrap();

        let final_content = std::fs::read_to_string(&file_path).unwrap();
        assert!(final_content.contains("```python\ndef foo():\n    return 42\n```\n\n| Col A | Col B |\n|---|---|\n| 1 | 2 |\n\n## Observations\n\n- obs alpha\n- obs gamma\n\n## Trailing\n\nEnd text with trailing newlines.\n\n\n"));
    }

    #[test]
    fn test_add_observations_frontmatter_delimiter_without_leading_newline_in_body() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_add_no_newline.md");
        // Document whose body starts immediately with # Title (no blank line after ---)
        let initial_content = "---\nid: test-add-no-nl\nmodified: '2026-08-01T00:00:00Z'\nstatus: ready\ntitle: Immediate Title\ntype: task\n---\n# Title\n\n## Observations\n- existing\n";
        std::fs::write(&file_path, initial_content).unwrap();

        let res = add_observations(
            &file_path,
            &["new obs line".to_string()],
            Some("Observations"),
            false,
            Some("2026-08-01T00:00:00Z"),
        )
        .unwrap();

        assert_eq!(res.added_count, 1);

        let on_disk = std::fs::read_to_string(&file_path).unwrap();
        // The closing delimiter MUST occupy its own line
        assert!(
            !on_disk.contains("---#"),
            "Closing delimiter must not be concatenated with '# Title'"
        );
        assert!(
            on_disk.contains("---\n# Title"),
            "Closing delimiter must be followed by newline before '# Title'"
        );

        // Round-trip through real read path (pkb::parse_file) with frontmatter intact
        let doc = crate::pkb::parse_file(&file_path).expect("parse_file must succeed");
        assert_eq!(doc.title, "Immediate Title");
        assert_eq!(doc.doc_type.as_deref(), Some("task"));
        assert_eq!(doc.status.as_deref(), Some("ready"));
        assert!(doc.frontmatter.is_some());
    }

    #[test]
    fn test_delete_observations_frontmatter_delimiter_without_leading_newline_in_body() {
        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("test_del_no_newline.md");
        // Document whose body starts immediately with # Title (no blank line after ---)
        let initial_content = "---\nid: test-del-no-nl\nmodified: '2026-08-01T00:00:00Z'\nstatus: ready\ntitle: Immediate Title\ntype: task\n---\n# Title\n\n## Observations\n- existing to delete\n";
        std::fs::write(&file_path, initial_content).unwrap();

        let res = delete_observations(
            &file_path,
            &["existing to delete".to_string()],
            Some("2026-08-01T00:00:00Z"),
        )
        .unwrap();

        assert_eq!(res.deleted_count, 1);

        let on_disk = std::fs::read_to_string(&file_path).unwrap();
        // The closing delimiter MUST occupy its own line
        assert!(
            !on_disk.contains("---#"),
            "Closing delimiter must not be concatenated with '# Title'"
        );
        assert!(
            on_disk.contains("---\n# Title"),
            "Closing delimiter must be followed by newline before '# Title'"
        );

        // Round-trip through real read path (pkb::parse_file) with frontmatter intact
        let doc = crate::pkb::parse_file(&file_path).expect("parse_file must succeed");
        assert_eq!(doc.title, "Immediate Title");
        assert_eq!(doc.doc_type.as_deref(), Some("task"));
        assert_eq!(doc.status.as_deref(), Some("ready"));
        assert!(doc.frontmatter.is_some());
    }
}

// ── Merge node ────────────────────────────────────────────────────────────

/// Summary of a `merge_node` operation.
#[derive(Debug)]
pub struct MergeNodeSummary {
    /// Number of files in which at least one reference was updated.
    pub files_updated: usize,
    /// Total number of individual references redirected.
    pub refs_redirected: usize,
    /// Number of source nodes archived (status=done, superseded_by=canonical).
    pub nodes_archived: usize,
    pub dry_run: bool,
    /// Absolute paths of all files written during this merge — both files
    /// where references were redirected AND the archived source files.
    /// Used by callers to re-embed only the affected docs.
    pub modified_paths: Vec<PathBuf>,
}

fn frontmatter_normalized_type(
    fm: &serde_json::Map<String, serde_json::Value>,
) -> Option<&'static str> {
    let genre = fm
        .get("genre")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    fm.get("type")
        .and_then(|v| v.as_str())
        .map(|t| crate::graph::normalize_node_type_with_genre(t, genre))
}

#[allow(dead_code)]
fn frontmatter_excluded_from_consolidation(
    fm: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    crate::graph::is_excluded_from_consolidation(frontmatter_normalized_type(fm))
}

/// Merge one or more source nodes into a canonical node.
///
/// For each source ID this function:
/// 1. Scans every PKB file and rewrites all references to the source ID
///    (`parent`, `depends_on`, `soft_depends_on`, `blocks`, `soft_blocks`,
///    `supersedes`, and wikilinks) to point to `canonical_id` instead — but
///    leaves the source file's own `id:` field untouched.
/// 2. Archives the source node by setting `status: done`.
/// 3. Appends each source id to the canonical node's own `supersedes` list.
///    `superseded_by` is never written directly — it is a
///    computed reverse index of `supersedes` edges, materialised at
///    graph-build time, so every source node picks it up automatically.
///
/// Unlike `rename_id` (which changes the node's own ID), this operation
/// preserves the source node as an archived record.
pub fn merge_node(
    pkb_root: &Path,
    source_ids: &[String],
    canonical_id: &str,
    dry_run: bool,
) -> Result<MergeNodeSummary> {
    use gray_matter::engine::YAML;
    use gray_matter::Matter;
    use std::collections::HashSet;

    if source_ids.is_empty() {
        anyhow::bail!("source_ids must not be empty");
    }

    let source_set: HashSet<&str> = source_ids.iter().map(|s| s.as_str()).collect();
    let ref_fields = [
        "parent",
        "depends_on",
        "soft_depends_on",
        "blocks",
        "soft_blocks",
        "supersedes",
    ];

    let files = crate::pkb::scan_directory(pkb_root);
    let mut files_updated = 0usize;
    let mut refs_redirected = 0usize;
    let mut modified_paths: Vec<PathBuf> = Vec::new();
    // Track each source ID → its file path for archiving
    let mut source_paths: HashMap<String, PathBuf> = HashMap::new();
    // Track the canonical node's own path + its already-stored `supersedes`
    // list, so the archive step below can append to it instead of writing a
    // hand-written `superseded_by` on each source (note:
    // `superseded_by` is a computed reverse index of `supersedes`, never
    // written directly).
    let mut canonical_path: Option<PathBuf> = None;
    let mut canonical_supersedes: Vec<String> = Vec::new();
    let mut pending_rewrites: Vec<(PathBuf, String)> = Vec::new();

    for file_path in &files {
        let content = match std::fs::read_to_string(file_path) {
            Ok(c) => c,
            Err(_) => continue,
        };

        let matter = Matter::<YAML>::new();
        let parsed = matter.parse(&content);
        let fm_data = parsed
            .data
            .as_ref()
            .and_then(|d| d.deserialize::<serde_json::Value>().ok());
        let fm = match fm_data.as_ref().and_then(|v| v.as_object()) {
            Some(m) => m,
            None => continue,
        };

        let file_norm_type = frontmatter_normalized_type(fm);
        let file_excluded = crate::graph::is_excluded_from_consolidation(file_norm_type);

        // Track source file paths for later archiving
        if let Some(file_id) = fm.get("id").and_then(|v| v.as_str()) {
            if source_set.contains(file_id) {
                if file_excluded {
                    anyhow::bail!(
                        "Cannot merge authored '{}' source node '{}'",
                        file_norm_type.unwrap_or("work"),
                        file_id
                    );
                }
                source_paths.insert(file_id.to_string(), file_path.clone());
                // Don't update reference fields in source files —
                // they'll be archived separately.
                continue;
            }
            if file_id == canonical_id {
                canonical_path = Some(file_path.clone());
                canonical_supersedes = crate::graph::parse_string_array(
                    &serde_json::Value::Object(fm.clone()),
                    "supersedes",
                );
            }
        }

        let mut modified = false;
        let mut new_content = content.clone();

        // Redirect frontmatter reference fields
        for field in &ref_fields {
            if let Some(val) = fm.get(*field) {
                match val {
                    serde_json::Value::String(s) if source_set.contains(s.as_str()) => {
                        let old_line = format!("{}: {}", field, s);
                        let new_line = format!("{}: {}", field, canonical_id);
                        if new_content.contains(&old_line) {
                            new_content = new_content.replace(&old_line, &new_line);
                            modified = true;
                            refs_redirected += 1;
                        }
                    }
                    serde_json::Value::Array(arr) => {
                        for item in arr {
                            if let Some(ref_id) = item.as_str() {
                                if source_set.contains(ref_id) {
                                    let old_item = format!("- {}", ref_id);
                                    let new_item = format!("- {}", canonical_id);
                                    if new_content.contains(&old_item) {
                                        new_content = new_content.replacen(&old_item, &new_item, 1);
                                        modified = true;
                                        refs_redirected += 1;
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // Redirect wikilinks (skip `work` and `workflow` documents so authored writing and workflows are untouched)
        if !file_excluded {
            for source_id in source_ids {
                let wiki_plain = format!("[[{}]]", source_id);
                let wiki_plain_new = format!("[[{}]]", canonical_id);
                if new_content.contains(&wiki_plain) {
                    new_content = new_content.replace(&wiki_plain, &wiki_plain_new);
                    modified = true;
                    refs_redirected += 1;
                }
                let wiki_alias = format!("[[{}|", source_id);
                let wiki_alias_new = format!("[[{}|", canonical_id);
                if new_content.contains(&wiki_alias) {
                    new_content = new_content.replace(&wiki_alias, &wiki_alias_new);
                    modified = true;
                    refs_redirected += 1;
                }
            }
        }

        if modified {
            if !dry_run {
                pending_rewrites.push((file_path.clone(), new_content));
            }
            files_updated += 1;
        }
    }

    for (file_path, new_content) in pending_rewrites {
        // Propagate, never discard: every reference rewrite error aborts loudly.
        atomic_write_file(&file_path, &new_content, "merge_node").with_context(|| {
            format!(
                "merge_node: failed to redirect references in {}",
                file_path.display()
            )
        })?;
        modified_paths.push(file_path);
    }

    // Archive source nodes: status=done only. `superseded_by` is never
    // written directly — it is a computed reverse index of
    // the canonical node's `supersedes` edges, updated below.
    let mut nodes_archived = 0usize;
    for (src_id, src_path) in &source_paths {
        if !dry_run {
            let mut updates = HashMap::new();
            updates.insert(
                "status".to_string(),
                serde_json::Value::String("done".to_string()),
            );
            update_document(src_path, updates)
                .with_context(|| format!("Failed to archive source node '{src_id}'"))?;
            nodes_archived += 1;
            modified_paths.push(src_path.clone());
        } else {
            nodes_archived += 1;
        }
    }

    // Record the merge on the canonical node's own `supersedes` list — the
    // one hand-writable half of the pair; `superseded_by` on each source is
    // derived from this at graph-build time, never written here.
    if !dry_run {
        if let Some(path) = &canonical_path {
            let mut merged = canonical_supersedes.clone();
            for src_id in source_ids {
                if !merged.contains(src_id) {
                    merged.push(src_id.clone());
                }
            }
            if merged != canonical_supersedes {
                let mut updates = HashMap::new();
                updates.insert(
                    "supersedes".to_string(),
                    serde_json::Value::Array(
                        merged.into_iter().map(serde_json::Value::String).collect(),
                    ),
                );
                update_document(path, updates).with_context(|| {
                    format!("Failed to record supersedes on canonical '{canonical_id}'")
                })?;
                modified_paths.push(path.clone());
            }
        } else {
            anyhow::bail!(
                "Canonical node '{}' not found on disk; supersedes not recorded",
                canonical_id
            );
        }
    }

    Ok(MergeNodeSummary {
        files_updated,
        refs_redirected,
        nodes_archived,
        dry_run,
        modified_paths,
    })
}

// ── Special Keys Expansion ──────────────────────────────────────────────────────────

/// Validate the format of a single field update. Shared by `update_task`, `batch_update`,
/// and `update_document`. Unrecognised keys pass through untouched (`_ => Ok(())`).
/// Frontmatter keys the task tools may set. `_add_*`/`_remove_*` list operations and
/// `_`-prefixed envelope keys are exempt. Everything else (run metadata, retired
/// fields) is rejected on write; files that already carry such keys stay readable and
/// a `null` value is accepted so they can be stripped.
const TASK_WRITABLE_KEYS: &[&str] = &[
    "title",
    "type",
    "status",
    "parent",
    "project",
    "depends_on",
    "links",
    "tags",
    "alias",
    "assignee",
    "complexity",
    "effort",
    "due",
    "deadline_class",
    "classification",
    "priority",
    "goal_type",
    "worth",
    "consequence",
    "waiting_since",
    "released_at",
    "handled_at",
    "handled_by",
    "role",
    "genre",
    "supersedes",
    "contributes_to",
    "body",
    "content",
];

/// Reject any key a task write may not set. `extra` are call arguments that are not
/// frontmatter (e.g. `slug` on create, `completion_evidence` on update).
pub(crate) fn check_task_keys<'a>(
    entries: impl Iterator<Item = (&'a String, &'a serde_json::Value)>,
    extra: &[&str],
) -> Result<(), String> {
    for (key, value) in entries {
        let k = key.as_str();
        if k.starts_with('_')
            || value.is_null()
            || TASK_WRITABLE_KEYS.contains(&k)
            || extra.contains(&k)
        {
            continue;
        }
        return Err(format!(
            "'{k}' is not a task field. Task fields: {}. See pkb://guides/task-graph.",
            TASK_WRITABLE_KEYS.join(", ")
        ));
    }
    Ok(())
}

pub fn validate_update_field(key: &str, value: &serde_json::Value) -> Result<(), String> {
    validate_update_field_with_options(key, value, false)
}

fn validate_update_field_with_options(
    key: &str,
    value: &serde_json::Value,
    allow_internal_status: bool,
) -> Result<(), String> {
    if key == "blocked" {
        return Err("'blocked' is a reserved computed keyword and cannot be set manually. Use 'depends_on' to add hard dependencies.".to_string());
    }
    if key == "superseded_by" {
        return Err("'superseded_by' is a reserved computed keyword and cannot be set manually — it is derived from other nodes' 'supersedes' edges. Set 'supersedes' on the superseding node instead.".to_string());
    }
    if key == "follow_up_tasks" {
        return Err("'follow_up_tasks' is no longer supported and cannot be set. The PKB no longer accepts follow-up task input.".to_string());
    }
    if key == "verdict_id" {
        return Err("'verdict_id' is immutable and set only by the release_task verifier; it cannot be modified or cleared manually.".to_string());
    }
    if key == "verdict_history" {
        return Err("'verdict_history' is immutable and managed only by the server; it cannot be modified or cleared manually.".to_string());
    }
    if value.is_null() && !matches!(key, "_add_links" | "_remove_links") {
        if key == "title" {
            return Err("title cannot be null or empty; task must have a title".to_string());
        }
        return Ok(());
    }

    match key {
        "title" => {
            if let Some(s) = value.as_str() {
                if s.trim().is_empty() {
                    return Err("title cannot be empty".to_string());
                }
                Ok(())
            } else {
                Err(format!("title must be a non-empty string; got {value}"))
            }
        }
        "status" => {
            if let Some(s) = value.as_str() {
                if !crate::graph::is_valid_status(s) {
                    return Err(format!(
                        "Invalid status \"{s}\". Must be one of: {}.",
                        crate::graph::VALID_STATUSES.join(", ")
                    ));
                }
                if !allow_internal_status && s == "settling" {
                    return Err("'settling' is a server-managed lifecycle status and cannot be set manually; use release_task(status=\"done\") instead.".to_string());
                }
                Ok(())
            } else {
                Err(format!(
                    "status must be a string (one of: {}); got {value}",
                    crate::graph::VALID_STATUSES.join(", ")
                ))
            }
        }
        "type" => {
            if let Some(t) = value.as_str() {
                if !crate::graph::is_valid_node_type(t) {
                    return Err(format!(
                        "Invalid document type \"{t}\". Must be one of: {}.",
                        crate::graph::VALID_NODE_TYPES.join(", ")
                    ));
                }
                Ok(())
            } else {
                Err(format!(
                    "type must be a string (one of: {}); got {value}",
                    crate::graph::VALID_NODE_TYPES.join(", ")
                ))
            }
        }
        "intent" | "priority" => {
            if let Some(p) = value.as_i64() {
                if !crate::graph::is_valid_intent(p as i32) {
                    return Err(format!("Invalid intent: {p}. Must be between 0 and 4."));
                }
                Ok(())
            } else {
                Err(format!(
                    "{key} must be an integer between 0 and 4; got {value}"
                ))
            }
        }
        "severity" => {
            if let Some(n) = value.as_i64() {
                if (0..=4).contains(&n) {
                    Ok(())
                } else {
                    Err(format!(
                        "Invalid severity: {n}. Must be an integer between 0 and 4 (SEV0–SEV4)."
                    ))
                }
            } else {
                Err(format!(
                    "severity must be an integer between 0 and 4 (SEV0–SEV4); got {value}"
                ))
            }
        }
        "effort" => {
            if let Some(e) = value.as_str() {
                if !crate::graph::is_valid_effort(e) {
                    return Err(format!(
                        "Invalid effort: {e}. Expected duration string like '1d', '2h', '1w' (minimum '1h'). For size labels like 'S', 'M', 'L', use 'complexity' instead."
                    ));
                }
                Ok(())
            } else {
                Err(format!(
                    "effort must be a string duration like '1d', '2h', '1w'; got {value}"
                ))
            }
        }
        "goal_type" => {
            if let Some(gt) = value.as_str() {
                if !matches!(gt, "committed" | "aspirational" | "learning") {
                    return Err(format!(
                        "Invalid goal_type \"{gt}\". Must be one of: committed, aspirational, learning."
                    ));
                }
                Ok(())
            } else {
                Err(format!(
                    "goal_type must be a string in {{committed, aspirational, learning}}; got {value}"
                ))
            }
        }
        "tags" | "_add_tags" | "_remove_tags" => {
            if let Some(arr) = value.as_array() {
                for (i, item) in arr.iter().enumerate() {
                    if !item.is_string() {
                        return Err(format!("{key}[{i}] must be a string; got {item}"));
                    }
                }
                Ok(())
            } else {
                Err(format!("{key} must be an array of strings; got {value}"))
            }
        }
        "contributes_to" => crate::graph::validate_contributes_to_value(value),
        "links" => crate::graph::validate_links_value(value),
        "_add_links" => {
            if !value.is_array() {
                return Err(format!(
                    "_add_links must be an array of objects; got {value}"
                ));
            }
            crate::graph::validate_links_value_for("_add_links", value)
        }
        "_remove_links" => validate_remove_links_value(value),
        "worth" => crate::graph::validate_worth_value(value),
        "deadline_class" => crate::graph::validate_deadline_class_value(value),
        "parent" => {
            if value.is_string() {
                Ok(())
            } else {
                Err(format!("parent must be a string or null; got {value}"))
            }
        }
        "depends_on" | "soft_depends_on" | "blocks" | "soft_blocks" | "_add_depends_on"
        | "_remove_depends_on" | "supersedes" => {
            if let Some(arr) = value.as_array() {
                for (i, item) in arr.iter().enumerate() {
                    if item.is_string() {
                        continue;
                    }
                    if let Some(obj) = item.as_object() {
                        if obj.contains_key("to")
                            || obj.contains_key("id")
                            || obj.contains_key("target")
                        {
                            continue;
                        }
                    }
                    return Err(format!("{key}[{i}] must be a string ID; got {item}"));
                }
                Ok(())
            } else if value.is_string() {
                Ok(())
            } else {
                Err(format!(
                    "{key} must be an array of strings or a string; got {value}"
                ))
            }
        }
        "assignee"
        | "handled_at"
        | "handled_by"
        | "complexity"
        | "consequence"
        | "body"
        | "content"
        | "stakeholder"
        | "waiting_since"
        | "due"
        | "project"
        | "session_id"
        | "issue_url"
        | "release_summary"
        | "released_at"
        | "blocker"
        | "reason"
        | "completion_evidence"
        | "evidence"
        | "pr_url"
        | "classification"
        | "genre"
        | "name"
        | "kind"
        | "email"
        | "org"
        | "organization"
        | "organisation"
        | "affiliation"
        | "role"
        | "phone"
        | "url"
        | "handle"
        | "orcid"
        | "branch"
        | "container" => {
            if value.is_string() {
                Ok(())
            } else {
                Err(format!("{key} must be a string; got {value}"))
            }
        }
        "alias" => {
            if value.is_string() {
                Ok(())
            } else if let Some(arr) = value.as_array() {
                for (i, item) in arr.iter().enumerate() {
                    if !item.is_string() {
                        return Err(format!("alias[{i}] must be a string; got {item}"));
                    }
                }
                Ok(())
            } else {
                Err(format!(
                    "alias must be a string or array of strings; got {value}"
                ))
            }
        }
        _ => Ok(()),
    }
}

/// Validate `_remove_links` entries: array of objects each specifying one of `to` or `from`
/// and an optional valid `label`.
pub(crate) fn validate_remove_links_value(val: &serde_json::Value) -> Result<(), String> {
    let arr = val
        .as_array()
        .ok_or_else(|| format!("_remove_links must be an array of objects; got {val}"))?;
    for (i, entry) in arr.iter().enumerate() {
        let obj = entry
            .as_object()
            .ok_or_else(|| format!("_remove_links[{i}] must be an object; got {entry}"))?;
        let has_to = obj
            .get("to")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some();
        let has_from = obj
            .get("from")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some();
        if has_to && has_from {
            return Err(format!(
                "_remove_links[{i}] cannot have both 'to' and 'from'"
            ));
        }
        if !has_to && !has_from {
            return Err(format!(
                "_remove_links[{i}] must have exactly one of 'to' or 'from'"
            ));
        }
        if let Some(lbl_val) = obj.get("label") {
            if !lbl_val.is_null() {
                let s = lbl_val
                    .as_str()
                    .ok_or_else(|| format!("_remove_links[{i}].label must be a string"))?;
                if crate::graph::LinkLabel::from_str(s).is_none() {
                    return Err(format!(
                        "_remove_links[{i}].label \"{s}\" {}",
                        crate::graph::LinkLabel::rejection(s)
                    ));
                }
            }
        }
    }
    Ok(())
}

struct RawLinkIdentity {
    is_to: bool,
    target: String,
    /// `None` if `label` was omitted or null; `Some(parsed)` if a non-null label was present.
    explicit_label: Option<Option<crate::graph::LinkLabel>>,
}

impl RawLinkIdentity {
    fn effective_label(&self) -> Option<crate::graph::LinkLabel> {
        match self.explicit_label {
            None => Some(crate::graph::LinkLabel::Serves),
            Some(lbl) => lbl,
        }
    }

    fn selector_label(&self) -> Option<crate::graph::LinkLabel> {
        self.explicit_label.flatten()
    }
}

/// Extract endpoint direction, target, and optional label from a raw link JSON value.
fn raw_link_identity(val: &serde_json::Value) -> Option<RawLinkIdentity> {
    let obj = val.as_object()?;
    let to_val = obj
        .get("to")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let from_val = obj
        .get("from")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (is_to, target) = match (to_val, from_val) {
        (Some(t), None) => (true, t.to_string()),
        (None, Some(f)) => (false, f.to_string()),
        _ => return None,
    };
    let explicit_label = obj
        .get("label")
        .filter(|v| !v.is_null())
        .map(|v| v.as_str().and_then(crate::graph::LinkLabel::from_str));
    Some(RawLinkIdentity {
        is_to,
        target,
        explicit_label,
    })
}

/// Expand special update keys like `_add_depends_on` and `_remove_tags` into effective document state updates.
pub fn expand_special_update_keys(
    node: &crate::graph::GraphNode,
    updates_map: &serde_json::Map<String, serde_json::Value>,
) -> anyhow::Result<std::collections::HashMap<String, serde_json::Value>> {
    let mut effective = std::collections::HashMap::new();
    let special_keys = [
        "_add_tags",
        "_remove_tags",
        "_add_depends_on",
        "_remove_depends_on",
        "_add_links",
        "_remove_links",
    ];

    if updates_map.contains_key("links")
        && (updates_map.contains_key("_add_links") || updates_map.contains_key("_remove_links"))
    {
        anyhow::bail!("Cannot specify 'links' alongside '_add_links' or '_remove_links'");
    }

    for (key, value) in updates_map {
        if special_keys.contains(&key.as_str()) {
            continue;
        }

        // #1908: a JSON `null` is an explicit "remove this field" request.
        // It is a no-op only when the field is already absent on the node —
        // in that case there is nothing to remove and we skip the write so
        // that `modified` is not bumped spuriously. For unknown fields we
        // cannot know the on-disk state so we always apply (safe default).
        let is_noop = if value.is_null() {
            match key.as_str() {
                "status" => node.status.is_none(),
                "intent" | "priority" => node.intent.is_none(),
                "assignee" => node.assignee.is_none(),
                "complexity" => node.complexity.is_none(),
                // As below: the stored value, not the resolved one. A node whose
                // `parent:` fails to resolve still HAS a parent line to remove.
                "parent" => node.parent_raw.is_none(),
                _ => false,
            }
        } else {
            match key.as_str() {
                "status" => node.status.as_deref() == value.as_str(),
                "intent" | "priority" => node.intent == value.as_i64().map(|v| v as i32),
                "assignee" => node.assignee.as_deref() == value.as_str(),
                "complexity" => node.complexity.as_deref() == value.as_str(),
                // Compare what the FILE says, not what the graph resolved it to.
                // `node.parent` is rewritten to a canonical id during graph
                // build, so comparing against it declared a reparent a no-op
                // whenever the stored string merely *resolved* to the requested
                // node — including when it resolved there by accident, via a
                // filename stem or a scraped id-prefix. The key was then dropped
                // from the update while the write still went ahead and bumped
                // `modified`, so the caller got "Task updated" and an unchanged
                // edge. The stored string is the only thing a write can change.
                "parent" => node.parent_raw.as_deref() == value.as_str(),
                _ => false,
            }
        };

        if !is_noop {
            effective.insert(key.clone(), value.clone());
        }
    }

    // Handle _add_tags
    if let Some(add_tags_val) = updates_map.get("_add_tags") {
        let add_tags = add_tags_val
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("_add_tags must be an array of strings"))?;
        let new_tags: Vec<String> = add_tags
            .iter()
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .ok_or_else(|| anyhow::anyhow!("_add_tags elements must be strings"))
            })
            .collect::<anyhow::Result<Vec<String>>>()?
            .into_iter()
            .filter(|t| !node.tags.contains(t))
            .collect();
        if !new_tags.is_empty() {
            let mut all_tags = node.tags.clone();
            all_tags.extend(new_tags);
            effective.insert(
                "tags".to_string(),
                serde_json::Value::Array(
                    all_tags
                        .into_iter()
                        .map(serde_json::Value::String)
                        .collect(),
                ),
            );
        }
    }

    // Handle _remove_tags
    if let Some(remove_tags_val) = updates_map.get("_remove_tags") {
        let remove_tags = remove_tags_val
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("_remove_tags must be an array of strings"))?;
        let remove_set: std::collections::HashSet<&str> = remove_tags
            .iter()
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| anyhow::anyhow!("_remove_tags elements must be strings"))
            })
            .collect::<anyhow::Result<std::collections::HashSet<&str>>>()?;
        if node.tags.iter().any(|t| remove_set.contains(t.as_str())) {
            let remaining: Vec<String> = node
                .tags
                .iter()
                .filter(|t| !remove_set.contains(t.as_str()))
                .cloned()
                .collect();
            effective.insert(
                "tags".to_string(),
                serde_json::Value::Array(
                    remaining
                        .into_iter()
                        .map(serde_json::Value::String)
                        .collect(),
                ),
            );
        }
    }

    // Handle _add_depends_on
    if let Some(add_deps_val) = updates_map.get("_add_depends_on") {
        let add_deps = add_deps_val
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("_add_depends_on must be an array of strings"))?;
        let new_deps: Vec<String> = add_deps
            .iter()
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .ok_or_else(|| anyhow::anyhow!("_add_depends_on elements must be strings"))
            })
            .collect::<anyhow::Result<Vec<String>>>()?
            .into_iter()
            .filter(|d| !node.depends_on.contains(d))
            .collect();
        if !new_deps.is_empty() {
            let mut all_deps = node.depends_on.clone();
            all_deps.extend(new_deps);
            effective.insert(
                "depends_on".to_string(),
                serde_json::Value::Array(
                    all_deps
                        .into_iter()
                        .map(serde_json::Value::String)
                        .collect(),
                ),
            );
        }
    }

    // Handle _remove_depends_on
    if let Some(remove_deps_val) = updates_map.get("_remove_depends_on") {
        let remove_deps = remove_deps_val
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("_remove_depends_on must be an array of strings"))?;
        let remove_set: std::collections::HashSet<&str> = remove_deps
            .iter()
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| anyhow::anyhow!("_remove_depends_on elements must be strings"))
            })
            .collect::<anyhow::Result<std::collections::HashSet<&str>>>()?;
        if node
            .depends_on
            .iter()
            .any(|d| remove_set.contains(d.as_str()))
        {
            let remaining: Vec<String> = node
                .depends_on
                .iter()
                .filter(|d| !remove_set.contains(d.as_str()))
                .cloned()
                .collect();
            effective.insert(
                "depends_on".to_string(),
                serde_json::Value::Array(
                    remaining
                        .into_iter()
                        .map(serde_json::Value::String)
                        .collect(),
                ),
            );
        }
    }

    // Handle _remove_links and _add_links against raw frontmatter links (preserving surviving entries verbatim)
    if updates_map.contains_key("_remove_links") || updates_map.contains_key("_add_links") {
        let mut updated_links = node.links_raw.clone();
        let mut links_changed = false;

        if let Some(remove_links_val) = updates_map.get("_remove_links") {
            validate_remove_links_value(remove_links_val).map_err(|e| anyhow::anyhow!("{e}"))?;
            let remove_arr = remove_links_val
                .as_array()
                .expect("checked by validate_remove_links_value");
            let selectors: Vec<RawLinkIdentity> =
                remove_arr.iter().filter_map(raw_link_identity).collect();
            let before_len = updated_links.len();
            updated_links.retain(|entry| {
                let Some(ex) = raw_link_identity(entry) else {
                    return true;
                };
                !selectors.iter().any(|sel| {
                    sel.is_to == ex.is_to
                        && sel.target == ex.target
                        && match sel.selector_label() {
                            Some(lbl) => ex.effective_label() == Some(lbl),
                            None => true,
                        }
                })
            });
            if updated_links.len() != before_len {
                links_changed = true;
            }
        }

        if let Some(add_links_val) = updates_map.get("_add_links") {
            if !add_links_val.is_array() {
                anyhow::bail!("_add_links must be an array of objects; got {add_links_val}");
            }
            crate::graph::validate_links_value_for("_add_links", add_links_val)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            let add_arr = add_links_val.as_array().expect("checked is_array");
            for new_entry in add_arr {
                let Some(add) = raw_link_identity(new_entry) else {
                    continue;
                };
                let Some(add_lbl) = add.effective_label() else {
                    continue;
                };
                let already_exists = updated_links.iter().any(|existing| {
                    raw_link_identity(existing).is_some_and(|ex| {
                        ex.is_to == add.is_to
                            && ex.target == add.target
                            && ex.effective_label() == Some(add_lbl)
                    })
                });
                if !already_exists {
                    updated_links.push(new_entry.clone());
                    links_changed = true;
                }
            }
        }

        if links_changed {
            strip_dead_set_by_from_links(&mut updated_links);
            effective.insert("links".to_string(), serde_json::Value::Array(updated_links));
        }
    }

    // `superseded_by` is no longer a hand-writable field — it
    // is passed through unchanged into `effective` so `update_document`'s
    // reserved-keyword guard rejects it loudly, instead of silently
    // swallowing it (as the old special-case here did) or writing a second,
    // stale copy of what `supersedes` (on the OTHER node) already encodes.

    Ok(effective)
}

#[cfg(test)]
mod additional_tests {
    use super::*;

    #[test]
    fn test_title_to_snake_case() {
        assert_eq!(title_to_snake_case("Hello World"), "hello_world");
        assert_eq!(title_to_snake_case("A & B: C!"), "a_b_c");
        assert_eq!(title_to_snake_case("  spaces  "), "spaces");
    }

    #[test]
    fn test_generate_filename() {
        assert_eq!(
            generate_filename("task-123", "Hello World").unwrap(),
            "task-123_hello_world.md"
        );
        assert_eq!(generate_filename("task-123", "   ").unwrap(), "task-123.md");
        assert_eq!(
            generate_filename("task-123", "a b").unwrap(),
            "task-123_a_b.md"
        );
        assert_eq!(
            generate_filename("20261009-daily", "20261009-daily-Friday").unwrap(),
            "20261009-daily.md"
        );
        let long_title = "word ".repeat(25);
        let filename = generate_filename("task-123", &long_title).unwrap();
        assert!(
            filename.chars().count() <= MAX_FILENAME_LEN,
            "overlong title must be cut to fit within limit, got: {filename}"
        );
        let overlong_prefix = "p".repeat(85);
        let err = generate_filename(&overlong_prefix, "title").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("80") && msg.contains("characters"),
            "error message must state limit and length, got: {msg}"
        );
    }

    #[test]
    fn test_default_subdir_for_type_daily() {
        assert_eq!(default_subdir_for_type("daily"), "daily");
    }

    #[test]
    fn create_paths_omit_alias_and_redundant_permalink() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("polecat.yaml"), "projects:\n  mem: {}\n").unwrap();

        let doc_path = create_document(
            root,
            DocumentFields {
                title: "My Knowledge".to_string(),
                doc_type: "knowledge".to_string(),
                slug: Some("my_note".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        let doc_text = std::fs::read_to_string(&doc_path).unwrap();
        assert!(
            !doc_text.contains("\nalias:"),
            "create_document must not write alias: {doc_text}"
        );
        assert!(
            !doc_text.contains("\npermalink:"),
            "create_document must not write redundant permalink: {doc_text}"
        );

        let doc_task_path = create_document(
            root,
            DocumentFields {
                title: "Epic via create".to_string(),
                doc_type: "task".to_string(),
                slug: Some("epic_via_create".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        let doc_task_text = std::fs::read_to_string(&doc_task_path).unwrap();
        assert!(
            doc_task_text.contains("\nstatus: inbox\n"),
            "create_document(task) must default status to inbox: {doc_task_text}"
        );

        let daily_path = create_document(
            root,
            DocumentFields {
                title: "2026-12-07".to_string(),
                doc_type: "log".to_string(),
                genre: Some("daily".to_string()),
                id: Some("20261207-daily".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        let daily_text = std::fs::read_to_string(&daily_path).unwrap();
        assert!(
            daily_text.contains("\ndate: 2026-12-07\n"),
            "create_document(daily log) must write date: {daily_text}"
        );

        let task_path = create_task(
            root,
            TaskFields {
                title: "My Task".to_string(),
                project: Some("mem".to_string()),
                slug: Some("my_task".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        let task_text = std::fs::read_to_string(&task_path).unwrap();
        assert!(
            !task_text.contains("\nalias:"),
            "create_task must not write alias: {task_text}"
        );
        assert!(
            !task_text.contains("\npermalink:"),
            "create_task must not write redundant permalink: {task_text}"
        );

        let mem_path = create_memory(
            root,
            MemoryFields {
                title: "My Memory".to_string(),
                slug: Some("my_memory".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        let mem_text = std::fs::read_to_string(&mem_path).unwrap();
        assert!(
            !mem_text.contains("\nalias:"),
            "create_memory must not write alias: {mem_text}"
        );
        assert!(
            !mem_text.contains("\npermalink:"),
            "create_memory must not write redundant permalink: {mem_text}"
        );

        let tpl_path = claim_template_instance(
            root,
            TemplateInstanceFields {
                template_title: "Daily Review".to_string(),
                template_body: "Check items".to_string(),
                template_id: "tpl_daily".to_string(),
                ..Default::default()
            },
        )
        .unwrap();
        let tpl_text = std::fs::read_to_string(&tpl_path).unwrap();
        assert!(
            !tpl_text.contains("\nalias:"),
            "claim_template_instance must not write alias: {tpl_text}"
        );
        assert!(
            !tpl_text.contains("\npermalink:"),
            "claim_template_instance must not write redundant permalink: {tpl_text}"
        );

        ensure_adhoc_sessions_root(root).unwrap();
        let adhoc_text = std::fs::read_to_string(root.join("projects/adhoc-sessions.md")).unwrap();
        assert!(
            !adhoc_text.contains("\nalias:"),
            "ensure_adhoc_sessions_root must not write alias: {adhoc_text}"
        );
        assert!(
            adhoc_text.contains("\npermalink: adhoc-sessions\n"),
            "ensure_adhoc_sessions_root must keep distinct permalink: {adhoc_text}"
        );
    }

    #[test]
    fn convert_document_rename_adds_old_name_alias_without_self_id() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("notes")).unwrap();

        // Case 1: old stem differs from id -> alias records old_stem, NOT id
        let old_path = root.join("notes/old_custom_name.md");
        std::fs::write(
            &old_path,
            "---\nid: note-1234\ntitle: Old Title\ntype: note\n---\n\nBody.\n",
        )
        .unwrap();
        let res = convert_document(
            root,
            &old_path,
            "note-1234",
            "Old Title",
            Some("task"),
            Some("New Title"),
            Some("new_slug"),
            None,
            None,
        )
        .unwrap();
        let text = std::fs::read_to_string(&res.new_path).unwrap();
        assert!(
            text.contains("old_custom_name"),
            "alias must preserve old stem: {text}"
        );
        assert!(
            !text.contains("- note-1234\n"),
            "alias must not include self id: {text}"
        );

        // Case 2: old stem equals id -> no alias field written
        let same_stem_path = root.join("notes/note-5678.md");
        std::fs::write(
            &same_stem_path,
            "---\nid: note-5678\ntitle: Same Stem\ntype: note\n---\n\nBody.\n",
        )
        .unwrap();
        let res2 = convert_document(
            root,
            &same_stem_path,
            "note-5678",
            "Same Stem",
            Some("task"),
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let text2 = std::fs::read_to_string(&res2.new_path).unwrap();
        assert!(
            !text2.contains("\nalias:"),
            "when old_stem == id, alias must not be written: {text2}"
        );
    }

    #[test]
    fn update_document_id_rename_preserves_old_id_in_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("node.md");
        std::fs::write(
            &path,
            "---\nid: old-node-id\ntitle: Node\ntype: note\n---\n\nBody.\n",
        )
        .unwrap();

        let mut updates = HashMap::new();
        updates.insert("id".to_string(), serde_json::json!("new-node-id"));
        update_document(&path, updates).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("id: new-node-id"), "{text}");
        assert!(
            text.contains("old-node-id"),
            "old id must be preserved in alias: {text}"
        );
    }

    #[test]
    fn create_memory_rejects_invalid_memory_type() {
        let tmp = tempfile::tempdir().unwrap();
        let err = create_memory(
            tmp.path(),
            MemoryFields {
                title: "Invalid Type Test".to_string(),
                memory_type: Some("not_a_valid_type".to_string()),
                ..Default::default()
            },
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("Invalid memory type 'not_a_valid_type'"),
            "expected invalid memory type error, got: {msg}"
        );
    }

    #[test]
    fn merge_node_rejects_work_source_and_skips_work_wikilinks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("tasks")).unwrap();
        std::fs::create_dir_all(root.join("works")).unwrap();
        std::fs::create_dir_all(root.join("notes")).unwrap();

        std::fs::write(
            root.join("tasks/canon-1.md"),
            "---\nid: canon-1\ntitle: Canonical\ntype: task\nstatus: ready\n---\n\nBody.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("tasks/src-task.md"),
            "---\nid: src-task\ntitle: Source Task\ntype: task\nstatus: ready\n---\n\nBody.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("works/src-work.md"),
            "---\nid: src-work\ntitle: Authored Work\ntype: work\n---\n\nAuthored prose.\n",
        )
        .unwrap();

        let task_ref = root.join("tasks/ref-task.md");
        std::fs::write(
            &task_ref,
            "---\nid: ref-task\ntitle: Task Referrer\ntype: task\nstatus: ready\n---\n\nSee [[src-task]] and [[src-work]].\n",
        )
        .unwrap();
        let work_ref = root.join("works/ref-work.md");
        let work_ref_orig =
            "---\nid: ref-work\ntitle: Work Referrer\ntype: work\n---\n\nCites [[src-task]] and [[src-task|Source]].\n";
        std::fs::write(&work_ref, work_ref_orig).unwrap();
        // A retired `immutable: true` key has no effect: this note is merged like any other.
        let retired_ref = root.join("notes/ref-retired.md");
        std::fs::write(
            &retired_ref,
            "---\nid: ref-retired\ntitle: Retired Key Note\ntype: knowledge\nimmutable: true\n---\n\nCites [[src-task]].\n",
        )
        .unwrap();

        // Reject merging a `work` source node and leave task_ref untouched
        let err_work = merge_node(root, &["src-work".to_string()], "canon-1", false).unwrap_err();
        assert!(
            err_work.to_string().contains("authored 'work'"),
            "unexpected error for work source: {err_work}"
        );
        assert!(
            std::fs::read_to_string(&task_ref)
                .unwrap()
                .contains("[[src-work]]"),
            "failed merge must not mutate referrer files"
        );

        // Merging a non-work source redirects wikilinks everywhere except in work files
        let summary = merge_node(root, &["src-task".to_string()], "canon-1", false).unwrap();
        assert_eq!(summary.files_updated, 2);
        assert_eq!(summary.refs_redirected, 2);
        assert!(
            std::fs::read_to_string(&task_ref)
                .unwrap()
                .contains("[[canon-1]]"),
            "mutable referrer wikilink must redirect"
        );
        assert_eq!(
            std::fs::read_to_string(&work_ref).unwrap(),
            work_ref_orig,
            "work file wikilinks must not be rewritten"
        );
        assert!(
            std::fs::read_to_string(&retired_ref)
                .unwrap()
                .contains("[[canon-1]]"),
            "a retired immutable key must not block link rewriting"
        );
    }

    #[test]
    fn merge_node_rejects_workflow_source_and_skips_workflow_wikilinks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("tasks")).unwrap();
        std::fs::create_dir_all(root.join("workflows")).unwrap();

        std::fs::write(
            root.join("tasks/canon-1.md"),
            "---\nid: canon-1\ntitle: Canonical\ntype: task\nstatus: ready\n---\n\nBody.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("tasks/src-task.md"),
            "---\nid: src-task\ntitle: Source Task\ntype: task\nstatus: ready\n---\n\nBody.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("workflows/src-wf.md"),
            "---\nid: src-wf\ntitle: Reusable Workflow\ntype: workflow\n---\n\nSteps.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("workflows/src-legacy-wf.md"),
            "---\nid: src-legacy-wf\ntitle: Legacy Workflow\ntype: work\ngenre: template\n---\n\nSteps.\n",
        )
        .unwrap();

        let task_ref = root.join("tasks/ref-task.md");
        std::fs::write(
            &task_ref,
            "---\nid: ref-task\ntitle: Task Referrer\ntype: task\nstatus: ready\n---\n\nSee [[src-task]], [[src-wf]], and [[src-legacy-wf]].\n",
        )
        .unwrap();
        let wf_ref = root.join("workflows/ref-wf.md");
        let wf_ref_orig =
            "---\nid: ref-wf\ntitle: Workflow Referrer\ntype: workflow\n---\n\nUses [[src-task]] and [[src-task|Source]].\n";
        std::fs::write(&wf_ref, wf_ref_orig).unwrap();

        // Reject merging a canonical `workflow` source node and leave task_ref untouched
        let err_wf = merge_node(root, &["src-wf".to_string()], "canon-1", false).unwrap_err();
        assert!(
            err_wf.to_string().contains("authored 'workflow'"),
            "unexpected error for workflow source: {err_wf}"
        );
        assert!(
            std::fs::read_to_string(&task_ref)
                .unwrap()
                .contains("[[src-wf]]"),
            "failed merge must not mutate referrer files"
        );

        // Reject merging a legacy `type: work, genre: template` source node
        let err_legacy =
            merge_node(root, &["src-legacy-wf".to_string()], "canon-1", false).unwrap_err();
        assert!(
            err_legacy.to_string().contains("authored 'workflow'"),
            "unexpected error for legacy workflow source: {err_legacy}"
        );
        assert!(
            std::fs::read_to_string(&task_ref)
                .unwrap()
                .contains("[[src-legacy-wf]]"),
            "failed merge must not mutate referrer files"
        );

        // Merging a normal task redirects wikilinks in mutable files while leaving workflow files untouched
        let summary = merge_node(root, &["src-task".to_string()], "canon-1", false).unwrap();
        assert_eq!(summary.files_updated, 1);
        assert_eq!(summary.refs_redirected, 1);
        assert!(
            std::fs::read_to_string(&task_ref)
                .unwrap()
                .contains("[[canon-1]]"),
            "mutable referrer wikilink must redirect"
        );
        assert_eq!(
            std::fs::read_to_string(&wf_ref).unwrap(),
            wf_ref_orig,
            "workflow file wikilinks must not be rewritten"
        );
    }
}
