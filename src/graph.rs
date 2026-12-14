//! Core graph data structures and PKB document extraction.
//!
//! Provides [`GraphNode`] (extracted from [`PkbDocument`]), edge types,
//! and link resolution helpers for building knowledge graphs over a PKB.

use crate::pkb::{fallback_id, PkbDocument};
use regex::Regex;
use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static TASK_ID_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([a-zA-Z0-9]+[_-][a-zA-Z0-9]+)(?:[_-]|$)").unwrap());

// ===========================================================================
// Types
// ===========================================================================

/// Edge types for knowledge graph relationships.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
pub enum EdgeType {
    /// Hard dependency (blocking) — solid line
    #[serde(rename = "depends_on")]
    DependsOn,
    /// Soft dependency (informational, non-blocking) — dashed line
    #[serde(rename = "soft_depends_on")]
    SoftDependsOn,
    /// Parent-child hierarchy — thick line
    #[serde(rename = "parent")]
    Parent,
    /// Wiki/markdown link reference — thin line
    #[serde(rename = "link")]
    Link,
    /// Supersedes relationship (this node replaces the target)
    #[serde(rename = "supersedes")]
    Supersedes,
    /// Closes relationship (this node completes the target task/PR/epic)
    #[serde(rename = "closes")]
    Closes,
    /// Strategic contribution (importance propagation) — blue line
    #[serde(rename = "contributes_to")]
    ContributesTo,
    /// Semantic similarity relationship (automatically discovered) — gray line
    #[serde(rename = "similar_to")]
    SimilarTo,
}

impl EdgeType {
    pub fn as_str(&self) -> &'static str {
        match self {
            EdgeType::DependsOn => "depends_on",
            EdgeType::SoftDependsOn => "soft_depends_on",
            EdgeType::Parent => "parent",
            EdgeType::Link => "link",
            EdgeType::Supersedes => "supersedes",
            EdgeType::Closes => "closes",
            EdgeType::ContributesTo => "contributes_to",
            EdgeType::SimilarTo => "similar_to",
        }
    }
}

/// A directed edge in the knowledge graph.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Edge {
    pub source: String,
    pub target: String,
    #[serde(rename = "type")]
    pub edge_type: EdgeType,
}

fn deserialize_stated_weight<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    struct WeightVisitor;

    impl<'de> Visitor<'de> for WeightVisitor {
        type Value = String;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a string or a number")
        }

        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(v.to_string())
        }

        fn visit_string<E>(self, v: String) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(v)
        }

        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(v.to_string())
        }

        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(v.to_string())
        }

        fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(v.to_string())
        }
    }

    deserializer.deserialize_any(WeightVisitor)
}

// ===========================================================================
// Flow Engine Schema (§3: R4–R10, R25, R26)
// ===========================================================================

pub const DEFAULT_QUANTUM: f64 = 0.0;
pub const PART_OF_QUANTUM: f64 = 0.0;
pub const NEEDS_QUANTUM: f64 = 1.0;
pub const SETTLES_QUANTUM: f64 = 1.0;
pub const ALTERNATIVE_QUANTUM: f64 = 0.0;
pub const SUPPORTS_QUANTUM: f64 = 0.0;
pub const SERVES_QUANTUM: f64 = 0.0;
pub const MIGRATED_SUPPORTS_QUANTUM: f64 = 0.3;

/// The edge-label schema: the single definition of the edge-label set.
///
/// `stored` rows are the labels a frontmatter `links[].label` may carry
/// (flow-rule §5.2, Q21). `computed` rows are labels the server emits in tool
/// output but never reads from frontmatter; each names the stored label that
/// replaces it. Rows are `Variant => "canonical" [| "alias" ...], default_quantum`
/// (computed rows add `=> Replacement`).
///
/// The enum, [`LinkLabel::ALL`], [`LinkLabel::STORED`], [`LinkLabel::COMPUTED`],
/// [`LinkLabel::as_str`], [`LinkLabel::from_str`], [`LinkLabel::default_quantum`],
/// [`LinkLabel::replacement`], [`LinkLabel::expected_set`] and
/// [`LinkLabel::rejection`] are all generated from this table. The frontmatter
/// parser, write-path validation, write-path error messages and `pkb lint` read
/// the set only through these, so adding a row here is the whole change needed
/// to admit a new label (enforced by `edge_label_schema_tests`).
macro_rules! edge_label_schema {
    (
        stored { $( $(#[$sdoc:meta])* $svar:ident => $sname:literal $(| $salias:literal)*, $sq:expr; )+ }
        computed { $( $(#[$cdoc:meta])* $cvar:ident => $cname:literal, $cq:expr => $crepl:ident; )* }
    ) => {
        /// Edge labels for flow rule links (flow-rule §5.2, pkb-flow-engine §3.1).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        pub enum LinkLabel {
            $( $(#[$sdoc])* #[serde(rename = $sname)] $svar, )+
            $( $(#[$cdoc])* #[serde(rename = $cname)] $cvar, )*
        }

        impl LinkLabel {
            /// Labels a frontmatter `links[].label` may carry, in schema order.
            pub const STORED: &'static [LinkLabel] = &[$( LinkLabel::$svar ),+];
            /// Labels emitted in tool output only; refused on read, write and lint.
            pub const COMPUTED: &'static [LinkLabel] = &[$( LinkLabel::$cvar ),*];
            /// Every label: stored, then computed.
            pub const ALL: &'static [LinkLabel] =
                &[$( LinkLabel::$svar, )+ $( LinkLabel::$cvar, )*];

            pub fn as_str(&self) -> &'static str {
                match self {
                    $( LinkLabel::$svar => $sname, )+
                    $( LinkLabel::$cvar => $cname, )*
                }
            }

            /// Parse a stored label (trimmed, case-insensitive, aliases
            /// accepted). Computed labels and unknown strings return `None`.
            #[allow(clippy::should_implement_trait)]
            pub fn from_str(s: &str) -> Option<LinkLabel> {
                match s.trim().to_lowercase().as_str() {
                    $( $sname $(| $salias)* => Some(LinkLabel::$svar), )+
                    _ => None,
                }
            }

            pub fn default_quantum(&self) -> f64 {
                match self {
                    $( LinkLabel::$svar => $sq, )+
                    $( LinkLabel::$cvar => $cq, )*
                }
            }

            /// For a computed label, the stored label to write instead.
            pub fn replacement(&self) -> Option<LinkLabel> {
                match self {
                    $( LinkLabel::$cvar => Some(LinkLabel::$crepl), )*
                    _ => None,
                }
            }

            pub fn is_stored(&self) -> bool {
                Self::STORED.contains(self)
            }
        }
    };
}

edge_label_schema! {
    stored {
        Serves => "serves", DEFAULT_QUANTUM;
        Needs => "needs", NEEDS_QUANTUM;
        PartOf => "part_of" | "part-of", PART_OF_QUANTUM;
        Supports => "supports", SUPPORTS_QUANTUM;
        Alternative => "alternative", ALTERNATIVE_QUANTUM;
        Settles => "settles", SETTLES_QUANTUM;
    }
    computed {
        /// A body wikilink, as it appears in `links_in`. Wikilinks are not
        /// flow edges (flow-rule §5.2, Q23), so `link` is never stored; an
        /// unvalued `serves` carries the same zero default quantum.
        Link => "link", DEFAULT_QUANTUM => Serves;
    }
}

impl LinkLabel {
    /// The stored label set as written in error messages: `{serves, needs, ...}`.
    pub fn expected_set() -> String {
        let names: Vec<&str> = Self::STORED.iter().map(|l| l.as_str()).collect();
        format!("{{{}}}", names.join(", "))
    }

    /// The reason a string is refused as a stored label, shared by the
    /// parser, write-path validation and `pkb lint`:
    /// `not in {serves, ...}` plus, for a computed label, its replacement.
    pub fn rejection(s: &str) -> String {
        let norm = s.trim().to_lowercase();
        let computed = Self::COMPUTED.iter().find(|l| l.as_str() == norm);
        match computed.and_then(|l| l.replacement().map(|r| (l, r))) {
            Some((l, r)) => format!(
                "not in {}; `{l}` is computed for output, not stored: use `{r}`",
                Self::expected_set()
            ),
            None => format!("not in {}", Self::expected_set()),
        }
    }
}

impl std::fmt::Display for LinkLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Link effect: helps or harms (flow-rule §5.1, §4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LinkEffect {
    #[default]
    Helps,
    Harms,
}

impl LinkEffect {
    pub fn as_str(&self) -> &'static str {
        match self {
            LinkEffect::Helps => "helps",
            LinkEffect::Harms => "harms",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<LinkEffect> {
        match s.trim().to_lowercase().as_str() {
            "helps" => Some(LinkEffect::Helps),
            "harms" => Some(LinkEffect::Harms),
            _ => None,
        }
    }
}

/// Provenance of a link: nic | agent-proposed | migrated | unattributed (R26, R27, E17).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LinkSetBy {
    Nic,
    AgentProposed,
    Migrated,
    #[default]
    Unattributed,
}

impl LinkSetBy {
    pub fn as_str(&self) -> &'static str {
        match self {
            LinkSetBy::Nic => "nic",
            LinkSetBy::AgentProposed => "agent-proposed",
            LinkSetBy::Migrated => "migrated",
            LinkSetBy::Unattributed => "unattributed",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<LinkSetBy> {
        match s.trim().to_lowercase().as_str() {
            "nic" => Some(LinkSetBy::Nic),
            "agent-proposed" | "agent_proposed" => Some(LinkSetBy::AgentProposed),
            "migrated" => Some(LinkSetBy::Migrated),
            "unattributed" => Some(LinkSetBy::Unattributed),
            _ => None,
        }
    }
}

/// Deadline classification for dated nodes: fake | soft | hard (R10, U15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeadlineClass {
    Fake,
    Soft,
    Hard,
}

impl DeadlineClass {
    pub fn as_str(&self) -> &'static str {
        match self {
            DeadlineClass::Fake => "fake",
            DeadlineClass::Soft => "soft",
            DeadlineClass::Hard => "hard",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<DeadlineClass> {
        match s.trim().to_lowercase().as_str() {
            "fake" => Some(DeadlineClass::Fake),
            "soft" => Some(DeadlineClass::Soft),
            "hard" => Some(DeadlineClass::Hard),
            _ => None,
        }
    }
}

/// Flow state mapped from task status: open | done | gone (R1, C8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowState {
    Open,
    Done,
    Gone,
}

pub fn status_to_flow_state(status: Option<&str>) -> FlowState {
    match status.map(|s| s.trim().to_lowercase()) {
        Some(s) if s == "cancelled" || s == "failed" || s == "archived" => FlowState::Gone,
        Some(s) if s == "done" || s == "retired" => FlowState::Done,
        None => FlowState::Done,
        Some(s) if s.is_empty() => FlowState::Done,
        Some(_) => FlowState::Open,
    }
}

impl From<FlowState> for crate::flow::FlowState {
    fn from(s: FlowState) -> Self {
        match s {
            FlowState::Open => crate::flow::FlowState::Open,
            FlowState::Done => crate::flow::FlowState::Done,
            FlowState::Gone => crate::flow::FlowState::Gone,
        }
    }
}

/// Derived corpus tier: `knowledge | log | archive`.
///
/// Computed strictly from `type` and `status` at parse/build time — never read
/// from or written to a duplicate `tier:` frontmatter field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CorpusTier {
    #[default]
    Knowledge,
    Log,
    Archive,
}

impl CorpusTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            CorpusTier::Knowledge => "knowledge",
            CorpusTier::Log => "log",
            CorpusTier::Archive => "archive",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "knowledge" => Some(CorpusTier::Knowledge),
            "log" => Some(CorpusTier::Log),
            "archive" => Some(CorpusTier::Archive),
            _ => None,
        }
    }
}

/// Body byte ceiling for `index` router nodes (4,000 B).
pub const INDEX_MAX_BYTES: usize = 4_000;

/// Body byte ceiling for `knowledge` evergreen truth nodes (6,000 B).
pub const KNOWLEDGE_MAX_BYTES: usize = 6_000;

/// Derive the canonical corpus tier from document `type` and `status`.
///
/// - `status == "archived"` (case-insensitive) or raw type `"archive"` -> `CorpusTier::Archive`.
/// - Canonical `type: log` (including normalized `daily`, `meeting`, `session-log`, `transcript`, `verbatim-log`)
///   -> `CorpusTier::Log`.
/// - Otherwise (`index`, `knowledge`, `work`, `contact`, `task`, `target`) -> `CorpusTier::Knowledge`.
pub fn derive_tier(doc_type: Option<&str>, status: Option<&str>) -> CorpusTier {
    if status.is_some_and(|s| s.trim().eq_ignore_ascii_case("archived")) {
        return CorpusTier::Archive;
    }
    if let Some(dt) = doc_type {
        let lower = dt.trim().to_ascii_lowercase();
        if lower == "archive" {
            return CorpusTier::Archive;
        }
        if matches!(
            lower.as_str(),
            "log"
                | "daily"
                | "meeting"
                | "meeting-note"
                | "meeting-notes"
                | "session"
                | "session-log"
                | "session_log"
                | "transcript"
                | "verbatim-log"
                | "verbatim_log"
        ) {
            return CorpusTier::Log;
        }
    }
    CorpusTier::Knowledge
}

/// Frontmatter tags that mark a document as private and excluded from default
/// search and hydration unless explicitly requested.
pub const PRIVATE_TAGS: &[&str] = &["confidential", "private", "sensitive"];

/// Returns true when any frontmatter tag matches [`PRIVATE_TAGS`] (case-insensitive).
pub fn is_private_tags(tags: &[String]) -> bool {
    tags.iter().any(|t| {
        let trimmed = t.trim();
        PRIVATE_TAGS.iter().any(|p| trimmed.eq_ignore_ascii_case(p))
    })
}

/// Folder names whose contents count as the `archive` tier for search and hydration.
pub const ARCHIVE_FOLDER_NAMES: &[&str] = &["archive", "archived"];

/// Folder names whose contents count as private for search and hydration.
pub const SENSITIVE_FOLDER_NAMES: &[&str] = &["sensitive"];

/// Returns true when any directory between `pkb_root` and the file at `path`
/// is named (case-insensitively) in `names`. The file name itself never
/// matches, and neither do directories at or above `pkb_root`.
fn in_folder_named(path: &Path, pkb_root: &Path, names: &[&str]) -> bool {
    let rel = path.strip_prefix(pkb_root).unwrap_or(path);
    let Some(parent) = rel.parent() else {
        return false;
    };
    parent.components().any(|c| match c {
        std::path::Component::Normal(os) => os
            .to_str()
            .is_some_and(|s| names.iter().any(|n| s.eq_ignore_ascii_case(n))),
        _ => false,
    })
}

/// Returns true when the document sits inside an `archive`/`archived` folder
/// anywhere below `pkb_root`.
pub fn in_archive_folder(path: &Path, pkb_root: &Path) -> bool {
    in_folder_named(path, pkb_root, ARCHIVE_FOLDER_NAMES)
}

/// Returns true when the document sits inside a `sensitive` folder anywhere
/// below `pkb_root`.
pub fn in_sensitive_folder(path: &Path, pkb_root: &Path) -> bool {
    in_folder_named(path, pkb_root, SENSITIVE_FOLDER_NAMES)
}

/// Tier used by search and hydration gates: a document inside an archive
/// folder is `Archive` whatever its frontmatter says; otherwise the derived tier.
pub fn effective_tier(tier: CorpusTier, path: &Path, pkb_root: &Path) -> CorpusTier {
    if in_archive_folder(path, pkb_root) {
        CorpusTier::Archive
    } else {
        tier
    }
}

/// Privacy used by search and hydration gates: a private tag or a location
/// inside a `sensitive` folder.
pub fn is_private_doc(tags: &[String], path: &Path, pkb_root: &Path) -> bool {
    is_private_tags(tags) || in_sensitive_folder(path, pkb_root)
}

/// Returns true when `status` is case-insensitively `"superseded"`.
pub fn is_superseded_status(status: Option<&str>) -> bool {
    status.is_some_and(|s| s.trim().eq_ignore_ascii_case("superseded"))
}

/// A stored flow link on a node (pkb-flow-engine §3.1, R4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub label: LinkLabel,
    pub quantum: f64,
    pub probability: f64,
    pub effect: LinkEffect,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    pub set_by: LinkSetBy,
}

impl Link {
    pub fn strength(&self) -> f64 {
        self.quantum * self.probability
    }

    pub fn target(&self) -> &str {
        self.to.as_deref().or(self.from.as_deref()).unwrap_or("")
    }

    pub fn is_to(&self) -> bool {
        self.to.is_some()
    }
}

/// A directed edge in the flow graph, running from the work to what it serves (flow-rule §5.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlowEdge {
    /// Source node ID (the work / from node)
    pub src: String,
    /// Destination node ID (what it serves / to node)
    pub dst: String,
    /// Link label
    pub label: LinkLabel,
    /// Quantum in 0.0..=1.0
    pub quantum: f64,
    /// Probability in 0.0..=1.0
    pub probability: f64,
    /// Effect: helps or harms
    pub effect: LinkEffect,
    /// Free-text justification
    #[serde(skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    /// Provenance
    pub set_by: LinkSetBy,
}

impl FlowEdge {
    pub fn strength(&self) -> f64 {
        self.quantum * self.probability
    }
}

/// A resolved link view for tool output (links_out / links_in, §7.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedLink {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub label: LinkLabel,
    pub quantum: f64,
    pub probability: f64,
    pub effect: LinkEffect,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub justification: Option<String>,
    pub set_by: LinkSetBy,
    pub strength: f64,
}

/// Parse quantum: either a float in 0.0..=1.0 or an anchor word (§5.4).
pub fn parse_quantum_word_or_float(val: &serde_json::Value) -> Result<Option<f64>, String> {
    if val.is_null() {
        return Ok(None);
    }
    if let Some(n) = val.as_f64() {
        if n.is_finite() && (0.0..=1.0).contains(&n) {
            return Ok(Some(n));
        } else {
            return Err(format!(
                "quantum {n} out of range; expected float 0.0..=1.0"
            ));
        }
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim().to_lowercase();
        if trimmed.is_empty() {
            return Ok(None);
        }
        match trimmed.as_str() {
            "all" => Ok(Some(1.00)),
            "most" => Ok(Some(0.60)),
            "a good part" => Ok(Some(0.30)),
            "some" => Ok(Some(0.10)),
            "a little" => Ok(Some(0.03)),
            "none" => Ok(Some(0.00)),
            other => {
                if let Ok(n) = other.parse::<f64>() {
                    if n.is_finite() && (0.0..=1.0).contains(&n) {
                        Ok(Some(n))
                    } else {
                        Err(format!(
                            "quantum {n} out of range; expected float 0.0..=1.0"
                        ))
                    }
                } else {
                    Err(format!("unrecognized quantum word \"{s}\""))
                }
            }
        }
    } else {
        Err(format!("quantum must be a number or string; got {val}"))
    }
}

/// Parse probability: either a float in 0.0..=1.0 or an anchor word (§5.5).
pub fn parse_probability_word_or_float(val: &serde_json::Value) -> Result<Option<f64>, String> {
    if val.is_null() {
        return Ok(None);
    }
    if let Some(n) = val.as_f64() {
        if n.is_finite() && (0.0..=1.0).contains(&n) {
            return Ok(Some(n));
        } else {
            return Err(format!(
                "probability {n} out of range; expected float 0.0..=1.0"
            ));
        }
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim().to_lowercase();
        if trimmed.is_empty() {
            return Ok(None);
        }
        match trimmed.as_str() {
            "certain" | "almost certain" => Ok(Some(1.00)),
            "very probable" | "probable" | "highly likely" => Ok(Some(0.85)),
            "expected" | "likely" => Ok(Some(0.75)),
            "fifty-fifty" | "fifty_fifty" | "fifty fifty" | "even chance" => Ok(Some(0.50)),
            "uncertain" | "possible" | "perhaps" | "maybe" => Ok(Some(0.25)),
            "improbable" | "unlikely" | "very unlikely" | "almost impossible" => Ok(Some(0.15)),
            "impossible" | "none" => Ok(Some(0.00)),
            other => {
                if let Ok(n) = other.parse::<f64>() {
                    if n.is_finite() && (0.0..=1.0).contains(&n) {
                        Ok(Some(n))
                    } else {
                        Err(format!(
                            "probability {n} out of range; expected float 0.0..=1.0"
                        ))
                    }
                } else {
                    Err(format!("unrecognized probability word \"{s}\""))
                }
            }
        }
    } else {
        Err(format!("probability must be a number or string; got {val}"))
    }
}

/// Parse target worth: either any finite float or an anchor word (§5.6, R9).
pub fn parse_worth(val: &serde_json::Value) -> Result<Option<f64>, String> {
    if val.is_null() {
        return Ok(None);
    }
    if let Some(n) = val.as_f64() {
        if n.is_finite() {
            return Ok(Some(n));
        } else {
            return Err(format!("worth {n} is not finite; expected finite float"));
        }
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim().to_lowercase();
        if trimmed.is_empty() {
            return Ok(None);
        }
        match trimmed.as_str() {
            "critical" => Ok(Some(1.00)),
            "high" => Ok(Some(0.60)),
            "substantial" => Ok(Some(0.35)),
            "moderate" => Ok(Some(0.15)),
            "low" => Ok(Some(0.05)),
            "catastrophic loss" => Ok(Some(-1.00)),
            "severe loss" => Ok(Some(-0.60)),
            "substantial loss" => Ok(Some(-0.35)),
            "moderate loss" => Ok(Some(-0.15)),
            "minor loss" => Ok(Some(-0.05)),
            other => {
                if let Ok(n) = other.parse::<f64>() {
                    if n.is_finite() {
                        Ok(Some(n))
                    } else {
                        Err(format!("worth {n} is not finite; expected finite float"))
                    }
                } else {
                    Err(format!("unrecognized worth anchor word \"{s}\""))
                }
            }
        }
    } else {
        Err(format!("worth must be a number or string; got {val}"))
    }
}

/// Write-time validation for a link-array field (`links` or `_add_links`) (A31).
pub fn validate_links_value_for(field_name: &str, val: &serde_json::Value) -> Result<(), String> {
    if val.is_null() {
        return Ok(());
    }
    let arr = val
        .as_array()
        .ok_or_else(|| format!("{field_name} must be an array; got {val}"))?;
    for (i, entry) in arr.iter().enumerate() {
        let obj = entry
            .as_object()
            .ok_or_else(|| format!("{field_name}[{i}] must be an object; got {entry}"))?;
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
            return Err(format!("{field_name}[{i}] cannot have both 'to' and 'from'"));
        }
        if !has_to && !has_from {
            return Err(format!(
                "{field_name}[{i}] must have exactly one of 'to' or 'from'"
            ));
        }
        if let Some(lbl_val) = obj.get("label") {
            let s = lbl_val
                .as_str()
                .ok_or_else(|| format!("{field_name}[{i}].label must be a string"))?;
            if LinkLabel::from_str(s).is_none() {
                return Err(format!(
                    "{field_name}[{i}].label \"{s}\" {}",
                    LinkLabel::rejection(s)
                ));
            }
        }
        if let Some(q_val) = obj.get("quantum") {
            if let Err(e) = parse_quantum_word_or_float(q_val) {
                return Err(format!("{field_name}[{i}].quantum: {e}"));
            }
        }
        if let Some(p_val) = obj.get("probability").or_else(|| obj.get("certainty")) {
            if let Err(e) = parse_probability_word_or_float(p_val) {
                return Err(format!("{field_name}[{i}].probability: {e}"));
            }
        }
        if let Some(eff_val) = obj.get("effect") {
            let s = eff_val
                .as_str()
                .ok_or_else(|| format!("{field_name}[{i}].effect must be a string"))?;
            if LinkEffect::from_str(s).is_none() {
                return Err(format!(
                    "{field_name}[{i}].effect \"{s}\" not in {{helps, harms}}"
                ));
            }
        }
        if let Some(sb_val) = obj.get("set_by") {
            let s = sb_val
                .as_str()
                .ok_or_else(|| format!("{field_name}[{i}].set_by must be a string"))?;
            if LinkSetBy::from_str(s).is_none() {
                return Err(format!(
                    "{field_name}[{i}].set_by \"{s}\" not in {{nic, agent-proposed, migrated, unattributed}}"
                ));
            }
        }
    }
    Ok(())
}

/// Write-time validation for `links` entries (A31).
pub fn validate_links_value(val: &serde_json::Value) -> Result<(), String> {
    validate_links_value_for("links", val)
}

/// Write-time validation for `worth` (A31).
pub fn validate_worth_value(val: &serde_json::Value) -> Result<(), String> {
    if val.is_null() {
        return Ok(());
    }
    parse_worth(val).map(|_| ())
}

/// Write-time validation for `deadline_class` (A31).
pub fn validate_deadline_class_value(val: &serde_json::Value) -> Result<(), String> {
    if val.is_null() {
        return Ok(());
    }
    if let Some(s) = val.as_str() {
        if DeadlineClass::from_str(s).is_some() {
            Ok(())
        } else {
            Err(format!(
                "deadline_class \"{s}\" not in {{fake, soft, hard}}"
            ))
        }
    } else {
        Err(format!("deadline_class must be a string; got {val}"))
    }
}

/// Write-time validation for `contributes_to` entries (mem_07e63c6c).
pub fn validate_contributes_to_value(val: &serde_json::Value) -> Result<(), String> {
    if val.is_null() {
        return Ok(());
    }
    let arr = val
        .as_array()
        .ok_or_else(|| format!("contributes_to must be an array of objects; got {val}"))?;
    for (i, entry) in arr.iter().enumerate() {
        let obj = entry
            .as_object()
            .ok_or_else(|| format!("contributes_to[{i}] must be an object; got {entry}"))?;
        let to_val = obj.get("to").or_else(|| obj.get("target"));
        match to_val {
            Some(serde_json::Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    return Err(format!("contributes_to[{i}] target ID cannot be empty"));
                }
            }
            Some(other) => {
                return Err(format!(
                    "contributes_to[{i}] 'to' or 'target' must be a non-empty string; got {other}"
                ));
            }
            None => {
                return Err(format!(
                    "contributes_to[{i}] must have 'to' or 'target' target ID; got {entry}"
                ));
            }
        }

        if let Some(w_val) = obj.get("stated_weight").or_else(|| obj.get("weight")) {
            match w_val {
                serde_json::Value::String(s) => {
                    let trimmed = s.trim();
                    if !trimmed.is_empty()
                        && !ContributesTo::is_recognized_weight(&trimmed.to_lowercase())
                    {
                        return Err(format!(
                            "contributes_to[{i}].weight \"{trimmed}\" is not a recognized weight term or float"
                        ));
                    }
                }
                serde_json::Value::Number(_) => {}
                other => {
                    return Err(format!(
                        "contributes_to[{i}].weight must be a string or number; got {other}"
                    ));
                }
            }
        }
        if let Some(why_val) = obj.get("justification").or_else(|| obj.get("why")) {
            if !why_val.is_string() {
                return Err(format!(
                    "contributes_to[{i}].justification must be a string; got {why_val}"
                ));
            }
        }
        if let Some(m_val) = obj.get("multiplier").or_else(|| obj.get("x")) {
            if !m_val.is_number() {
                return Err(format!(
                    "contributes_to[{i}].multiplier must be a number; got {m_val}"
                ));
            }
        }
        if let Some(cw_val) = obj.get("current_weight") {
            if !cw_val.is_number() {
                return Err(format!(
                    "contributes_to[{i}].current_weight must be a number; got {cw_val}"
                ));
            }
        }
        if let Some(ih_val) = obj.get("inherits_from") {
            if !ih_val.is_string() {
                return Err(format!(
                    "contributes_to[{i}].inherits_from must be a string; got {ih_val}"
                ));
            }
        }
        if let Some(bh_val) = obj.get("brier_history") {
            let bh_arr = bh_val.as_array().ok_or_else(|| {
                format!(
                    "contributes_to[{i}].brier_history must be an array of numbers; got {bh_val}"
                )
            })?;
            for (j, b) in bh_arr.iter().enumerate() {
                if !b.is_number() {
                    return Err(format!(
                        "contributes_to[{i}].brier_history[{j}] must be a number; got {b}"
                    ));
                }
            }
        }
        if let Some(li_val) = obj.get("last_interacted") {
            if !li_val.is_string() {
                return Err(format!(
                    "contributes_to[{i}].last_interacted must be a string; got {li_val}"
                ));
            }
        }
        if let Some(af_val) = obj.get("anomaly_flag") {
            if !af_val.is_boolean() {
                return Err(format!(
                    "contributes_to[{i}].anomaly_flag must be a boolean; got {af_val}"
                ));
            }
        }
        if let Some(q_val) = obj.get("quantum") {
            if let Err(e) = parse_quantum_word_or_float(q_val) {
                return Err(format!("contributes_to[{i}].quantum: {e}"));
            }
        }
        if let Some(p_val) = obj.get("probability").or_else(|| obj.get("certainty")) {
            if let Err(e) = parse_probability_word_or_float(p_val) {
                return Err(format!("contributes_to[{i}].probability: {e}"));
            }
        }
        if let Some(eff_val) = obj.get("effect") {
            let s = eff_val
                .as_str()
                .ok_or_else(|| format!("contributes_to[{i}].effect must be a string"))?;
            if LinkEffect::from_str(s).is_none() {
                return Err(format!(
                    "contributes_to[{i}].effect \"{s}\" not in {{helps, harms}}"
                ));
            }
        }
        if let Some(sb_val) = obj.get("set_by") {
            let s = sb_val
                .as_str()
                .ok_or_else(|| format!("contributes_to[{i}].set_by must be a string"))?;
            if !matches!(s, "nic" | "agent-proposed" | "migrated" | "unattributed") {
                return Err(format!(
                    "contributes_to[{i}].set_by \"{s}\" not in {{nic, agent-proposed, migrated, unattributed}}"
                ));
            }
        }
    }
    Ok(())
}

/// A contribution relationship from one node to another (strategic priority).
///
/// Implements the Birnbaum importance model where weights are Renooij-Witteman
/// verbal terms or raw floats mapped to non-linear anchors and scaled by an optional
/// float multiplier (passing on x * weight).
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ContributesTo {
    /// Target node ID this node contributes to. Accepts `target:` as an alias
    /// for backward-compatibility with older PKB entries.
    #[serde(alias = "target")]
    pub to: String,
    /// Verbal weight term (e.g. "Expected", "Probable", "Certain") or raw numeric
    /// float string. Defaults to empty string when omitted, which is a neutral "unstated" edge —
    /// `numeric_weight()` returns 0.0 for it, not a fabricated default. A
    /// *non-empty* term that fails to match the recognized verbal scale or parse as a float is
    /// rejected at parse time (`GraphNode::from_pkb_document` pushes a
    /// `ParseWarning`, field `contributes_to.stated_weight`) rather than
    /// silently defaulting to 0.3 — see `ContributesTo::is_recognized_weight`.
    #[serde(
        alias = "weight",
        default,
        deserialize_with = "deserialize_stated_weight"
    )]
    pub stated_weight: String,
    /// Single-sentence justification for the weight. Optional in parsing
    /// (present in well-formed entries; not validated at write time).
    #[serde(alias = "why", default)]
    pub justification: String,
    /// Optional float multiplier scaling the transmitted weight (propagating x * weight).
    #[serde(default, alias = "x", skip_serializing_if = "Option::is_none")]
    pub multiplier: Option<f64>,
    /// Current decayed weight value (persisted, unread field; parked dormant).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_weight: Option<f64>,
    /// Resolved target node ID (computed at build time, not serialized).
    #[serde(skip)]
    pub resolved_to: Option<String>,
    /// Optional provenance (ID of prototype this edge inherits from).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherits_from: Option<String>,
    /// Longitudinal calibration history (Brier scores).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub brier_history: Vec<f64>,
    /// Last interaction timestamp (age-based, not attention-based; feeds dormant decay trigger).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_interacted: Option<String>,
    /// Stated-Revealed Divergence signal.
    #[serde(default, skip_serializing_if = "is_false")]
    pub anomaly_flag: bool,
    /// Optional quantum for flow rule migration (§3.1, §3.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantum: Option<f64>,
    /// Flow provenance: nic | agent-proposed | migrated (§3.1, §3.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_by: Option<String>,
}

impl ContributesTo {
    /// Map verbal Renooij-Witteman terms or raw float values to non-linear importance anchors,
    /// multiplied by the optional `multiplier` factor (propagating x * weight).
    ///
    /// Based on academicOps core calibration for strategic priority:
    /// - Certain: 1.00
    /// - Probable: 0.85
    /// - Expected: 0.75
    /// - Fifty-Fifty: 0.50
    /// - Uncertain: 0.25
    /// - Improbable: 0.15
    /// - Impossible: 0.00
    pub fn numeric_weight(&self) -> f64 {
        if let Some(q) = self.quantum {
            return q.min(1.0);
        }
        let base_weight = match self.stated_weight.to_lowercase().as_str() {
            "certain" | "almost certain" => 1.00,
            "very probable" | "probable" | "highly likely" => 0.85,
            "expected" | "likely" => 0.75,
            "fifty-fifty" | "even chance" => 0.50,
            "uncertain" | "possible" | "perhaps" | "maybe" => 0.25,
            "improbable" | "unlikely" | "very unlikely" | "almost impossible" => 0.15,
            "impossible" | "none" => 0.00,
            s => s
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| v.min(1.0))
                .unwrap_or(0.0),
        };

        match self.multiplier {
            Some(m) if m.is_finite() && m >= 0.0 => {
                if !self.stated_weight.trim().is_empty() {
                    m * base_weight
                } else {
                    m
                }
            }
            _ => base_weight,
        }
    }

    /// Whether `s` (already expected lowercase-trimmed by the caller) is one
    /// of the recognized verbal contribution-weight terms or a parseable float.
    pub fn is_recognized_weight(s: &str) -> bool {
        matches!(
            s,
            "certain"
                | "almost certain"
                | "very probable"
                | "probable"
                | "highly likely"
                | "expected"
                | "likely"
                | "fifty-fifty"
                | "even chance"
                | "uncertain"
                | "possible"
                | "perhaps"
                | "maybe"
                | "improbable"
                | "unlikely"
                | "very unlikely"
                | "almost impossible"
                | "impossible"
                | "none"
        ) || s
            .parse::<f64>()
            .map(|v| v.is_finite() && (0.0..=1.0).contains(&v))
            .unwrap_or(false)
    }
}

/// A graph node extracted from a PKB document.
///
/// Contains all metadata needed for graph building, task management,
/// and centrality computation. Constructed via [`GraphNode::from_pkb_document`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GraphNode {
    pub id: String,
    pub path: PathBuf,
    /// Cached canonical absolute path (string form). Populated lazily on first
    /// graph build that encounters this node and reused on incremental rebuilds.
    /// Skipped from serialization — derived from `path` + pkb_root.
    /// Refs mem-fd02c2f9 (eliminate per-rebuild fs-stat cost).
    #[serde(skip)]
    pub canonical_abs_path: Option<String>,
    pub label: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_node_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consolidated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consolidated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent: Option<i32>,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub order: i32,
    /// Parent, **as resolved against the graph**. `compute_inverses` overwrites
    /// this with the canonical id of whatever node the stored reference resolved
    /// to, so it is NOT what is written in the file. Never compare it against a
    /// caller-supplied value to decide whether a write is needed — use
    /// [`GraphNode::parent_raw`] for that (see `parent_raw`'s docs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Parent exactly as stored in frontmatter, before any resolution.
    ///
    /// `parent` is rewritten to a canonical node id during graph build, which
    /// makes it useless for answering "does the file already say this?". A
    /// reference that resolves to the right node *by accident* — via a filename
    /// stem or a derived id-prefix rather than an exact id — is indistinguishable
    /// from a correct one once resolved. Write paths that skipped a reparent
    /// because the *resolved* parent already matched therefore silently declined
    /// to normalise the stored string, and reported success. Compare against this
    /// field instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_raw: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub closes: Vec<String>,
    /// Eager-materialised ancestors computed against the PKB graph
    /// (parent + contributes_to + closes edges).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub target_ancestors: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    #[serde(skip)]
    pub depends_on_raw: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub soft_depends_on: Vec<String>,
    #[serde(skip)]
    pub soft_depends_on_raw: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<String>,
    #[serde(skip)]
    pub blocks_raw: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub soft_blocks: Vec<String>,
    #[serde(skip)]
    pub soft_blocks_raw: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<String>,
    #[serde(skip)]
    pub children_raw: Vec<String>,
    /// Sub-tasks (type=subtask) — travel with the parent and render as checkboxes.
    /// Computed from edges; not stored in frontmatter.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subtasks: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub released_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handled_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handled_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    /// Who is waiting on this task (e.g. "Jacob", "funding-committee").
    /// Informational field; not a ranking input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stakeholder: Option<String>,
    /// When the stakeholder started waiting (ISO date). Informational field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_since: Option<String>,
    /// Computed: slug/permalink of nearest ancestor with node_type == "project". Set by `compute_project_field` during graph build.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Node's own permalink/slug from frontmatter (`permalink` or `slug` key); falls back to `id` where absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permalink: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub goals: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contributes_to: Vec<ContributesTo>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contributed_by: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub complexity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consequence: Option<String>,
    /// Severity ladder (0-4) for target nodes, as stored in frontmatter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<i32>,
    /// Goal classification: committed | aspirational | learning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maturity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// Hand-writable: the one directed edge of the supersession pair
    /// (survivor -> dead). Accepts a scalar, comma-joined string, or YAML
    /// sequence (via `parse_string_array`), so more than one prior node can
    /// be named.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
    /// Computed reverse index — never read from frontmatter (mem_8035b002).
    /// Materialised from other nodes' `supersedes` edges in
    /// `compute_inverses`, the same way `contributed_by` derives from
    /// `contributes_to`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub superseded_by: Vec<String>,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub depth: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub word_count: i32,
    pub leaf: bool,
    /// Raw wikilinks/md links from body (not serialized — used only during build)
    #[serde(skip)]
    pub raw_links: Vec<String>,
    /// Authoritative resolution keys the document claims as its own identity:
    /// frontmatter `id:` and an explicit `permalink:`. Always win over
    /// [`GraphNode::weak_keys`]. (not serialized)
    #[serde(skip)]
    pub permalinks: Vec<String>,
    /// Derived resolution keys, inferred from the file's location rather than
    /// claimed by it: the filename stem and the id-prefix scraped from it. These
    /// collide by construction, so they are only ever consulted after every
    /// node's authoritative keys have been registered. (not serialized)
    #[serde(skip)]
    pub weak_keys: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Computed status group: "active", "blocked", or "completed"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_group: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub pagerank: f64,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub betweenness: f64,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub indegree: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub outdegree: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub backlink_count: i32,
    /// True if this node is reachable from an active leaf task via upstream BFS
    /// (parent, depends_on, soft_depends_on edges). Used by renderers to show
    /// only the planning-relevant subgraph.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reachable: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<Assumption>,
    /// Optional content classification (e.g. "bug", "feature", "action", "milestone").
    /// Display/filter only — does not affect graph behaviour.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classification: Option<String>,
    /// True if the body contains acceptance criteria (## Acceptance Criteria, done when, etc.).
    /// Used for inbox -> ready classification gate.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_acceptance_criteria: bool,
    /// True if the document contains an open epistemic question / investigation.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_open_question: bool,
    /// Subtree size: recursive count of all descendants via parent-child edges.
    /// Computed during graph build (after inverse relationships are resolved).
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub scope: i32,
    /// Residual epistemic uncertainty score [0.0–1.0].
    /// Driven by explicit elicited confidence (1.0 - confidence) or open question signal.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub uncertainty: f64,
    /// Pre-flow `standing_weight` frontmatter (float 0.0..=1.0). Read as
    /// [`GraphNode::worth`] when `worth` is absent, until the flow migration
    /// retires the key (specs/flow-migration.md).
    #[serde(skip_serializing)]
    pub standing_weight: Option<f64>,
    /// Edge template for `type: prototype` nodes (specs/multi-parent.md §1.5).
    /// Resolved at edge-creation time per §2.5.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge_template: Option<EdgeTemplate>,
    /// Consolidated flow links (spec pkb-flow-engine §3.1).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    /// Raw `links:` entries as stored in YAML frontmatter (excluding mapped old keys).
    #[serde(skip)]
    pub links_raw: Vec<serde_json::Value>,
    /// Optional genre for authored `work` nodes (e.g. `manuscript`, `grant`, `review`, `case`, `spec`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
    /// True for nodes immune to automated curation / gardening (always `true` for `type: work`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub immutable: bool,
    /// Structured person/organisation fields for `type: contact` nodes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<ContactFields>,
    /// Open-ended finite target worth (spec pkb-flow-engine §3.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worth: Option<f64>,
    /// Deadline class for dated nodes: fake | soft | hard (spec pkb-flow-engine §3.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_class: Option<DeadlineClass>,
    /// Computed flow output (pkb-flow-engine §7.1, §7.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<crate::flow::FlowOutput>,
    /// Derived corpus tier (`knowledge | log | archive`), computed at parse/build time.
    #[serde(default)]
    pub tier: CorpusTier,
    /// Structured parse warnings collected during frontmatter validation.
    /// Surfaced by the linter and `/maintain`; non-fatal at parse time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parse_warnings: Vec<ParseWarning>,
}

/// Structured person/organisation metadata attached to `type: contact` nodes.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContactFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orcid: Option<String>,
}

/// An assumption attached to a planning node.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Assumption {
    pub text: String,
    #[serde(default = "default_assumption_status")]
    pub status: String,
}

/// Edge template for `type: prototype` nodes (specs/multi-parent.md §1.5).
///
/// A prototype is class-like: at edge-creation time, fields are inherited
/// onto the freshly-created edge and may be overridden at the call site.
/// All fields are optional — overrides are applied only when present.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct EdgeTemplate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consequence: Option<String>,
}

/// A structured frontmatter parse error/warning.
///
/// Returned via [`GraphNode::parse_warnings`] when a known field has the wrong
/// shape (e.g. non-integer severity, unknown goal_type). The node is still
/// constructed with the offending field dropped, so this is non-fatal — but
/// the linter and `/maintain` surface these as actionable parse errors.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ParseWarning {
    /// Frontmatter key that failed validation (e.g. "severity").
    pub field: String,
    /// Human-readable error reason (e.g. "expected integer 0..=4, got string \"high\"").
    pub message: String,
}

fn default_assumption_status() -> String {
    "untested".to_string()
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}
fn is_false(v: &bool) -> bool {
    !*v
}
fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

// ===========================================================================
// Parsing helpers
// ===========================================================================

/// Generate a new random ID with the given prefix: `{prefix}-{8 random hex chars}`.
///
/// Used when creating new documents. For reading existing documents without an
/// explicit `id` field, use the filename stem as the fallback ID instead.
pub fn create_id(prefix: &str) -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    let random: u32 = rng.random();
    let snake_prefix = prefix.to_lowercase().replace('-', "_");
    format!("{}_{:08x}", snake_prefix, random)
}

/// Generate an ID by appending a random hex suffix to `prefix` verbatim —
/// unlike [`create_id`], the prefix is not lowercased or underscore-normalized.
/// Used for convention-specific ids (e.g. daily notes: `<date>-<hex>`) where the
/// prefix's internal hyphens (a date like `2026-08-28`) must be preserved exactly.
pub fn create_id_verbatim(prefix: &str) -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    let random: u32 = rng.random();
    format!("{}-{:08x}", prefix, random)
}

/// Normalize legacy/alternate status values to the canonical set defined in
/// `references/TAXONOMY.md`. Canonical statuses pass through unchanged.
///
/// Canonical set (11 values): `inbox, ready, queued, in_progress,
/// review, done, blocked, paused, someday, cancelled, partial`.
pub fn resolve_status_alias(status: &str) -> &str {
    match status {
        // Passthrough — canonical values
        "inbox" | "ready" | "queued" | "in_progress" | "settling" | "review" | "done"
        | "paused" | "someday" | "cancelled" | "partial" | "failed" => status,

        // Legacy "active" = in-flight / claimed work. The old
        // taxonomy collapsed ready/queued/in_progress into one "active" label, but
        // the load-bearing meaning of a node someone marked "active" is that work is
        // underway — so map it to "in_progress", not "ready". Computed graduation
        // (leaf + no unmet deps + AC) surfaces `inbox` tasks as ready on its own.
        "active" => "in_progress",

        // Inbox-family: untriaged capture
        "todo" | "open" | "draft" | "early-scaffold" | "planning" | "seed" | "incoming" => "inbox",

        // In-progress spellings (decomposing = was active work mid-flight)
        "in-progress" | "in-preparation" | "decomposing" | "growing" => "in_progress",

        // Review-family: awaiting human or external decision
        "in_review"
        | "in-review"
        | "ready-for-review"
        | "ISSUES_FOUND"
        | "conditionally-accepted"
        | "revise-and-resubmit"
        | "waiting"
        | "invited"
        | "awaiting-approval"
        | "submitted" => "review",

        // Done-family: completed externally or internally
        "complete" | "completed" | "closed" | "resolved" | "published-spir" | "historical"
        | "accepted" => "done",

        // Cancelled-family — "superseded" means replaced by a newer artefact,
        // which is functionally equivalent to cancelled (no longer in play).
        "dead" | "superseded" | "canceled" => "cancelled",

        // Paused-family
        "deferred" | "dormant" => "paused",

        // Unknown → passthrough so linter can flag
        other => other,
    }
}

/// Returns true if the status is a valid canonical status.
pub fn is_valid_status(status: &str) -> bool {
    VALID_STATUSES.contains(&status)
}

/// Parse the canonical status set from the vendored `references/TAXONOMY.md`.
///
/// Reads the `## Status Values and Transitions` table and extracts every status
/// token from the first column. Used by the `taxonomy_status_set_in_sync` test
/// to guarantee `VALID_STATUSES` cannot drift from the spec.
///
/// The taxonomy file is embedded into the binary at compile time, so the check
/// runs without filesystem access and the embedded snapshot is what ships.
#[doc(hidden)]
pub fn parse_canonical_statuses_from_taxonomy(md: &str) -> Vec<String> {
    let mut statuses = Vec::new();
    let mut in_status_section = false;
    let mut header_seen = false;
    for line in md.lines() {
        if line.starts_with("## ") {
            in_status_section = line.contains("Status Values and Transitions");
            header_seen = false;
            continue;
        }
        if !in_status_section {
            continue;
        }
        let trimmed = line.trim();
        // Match table rows: `| `token` | ... |`
        if trimmed.starts_with('|') && trimmed.contains('`') {
            // Skip the header separator row `| --- | --- |`
            if trimmed.chars().filter(|&c| c == '-').count() > 3 && !trimmed.contains('`') {
                continue;
            }
            // Skip the header row "| Status | Meaning |" — it has no backticks
            if !header_seen {
                header_seen = true;
            }
            // Extract the first backtick-delimited token in the row
            if let Some(start) = trimmed.find('`') {
                if let Some(end_rel) = trimmed[start + 1..].find('`') {
                    let token = &trimmed[start + 1..start + 1 + end_rel];
                    if !token.is_empty() {
                        statuses.push(token.to_string());
                    }
                }
            }
        } else if header_seen && trimmed.is_empty() {
            // Blank line after the table ends the section
            break;
        }
    }
    statuses
}

#[cfg(test)]
mod taxonomy_sync_tests {
    use super::*;

    /// The vendored snapshot of the canonical taxonomy. Re-sync from the
    /// canonical taxonomy specification whenever the spec changes — this test
    /// will fail until `VALID_STATUSES` is updated to match.
    const VENDORED_TAXONOMY: &str = include_str!("../references/TAXONOMY.md");

    #[test]
    fn taxonomy_status_set_in_sync() {
        let parsed = parse_canonical_statuses_from_taxonomy(VENDORED_TAXONOMY);
        assert!(
            !parsed.is_empty(),
            "Failed to parse any statuses from references/TAXONOMY.md — \
             check that the '## Status Values and Transitions' table is intact"
        );

        let parsed_set: std::collections::BTreeSet<&str> =
            parsed.iter().map(|s| s.as_str()).collect();
        let code_set: std::collections::BTreeSet<&str> = VALID_STATUSES.iter().copied().collect();

        assert_eq!(
            parsed_set, code_set,
            "VALID_STATUSES drifted from references/TAXONOMY.md.\n\
             Spec has: {:?}\n\
             Code has: {:?}\n\
             Either re-sync references/TAXONOMY.md or update VALID_STATUSES \
             in src/graph.rs to match.",
            parsed_set, code_set
        );
    }

    #[test]
    fn active_alias_resolves_to_in_progress() {
        // Legacy "active" means in-flight / claimed work, not "ready".
        assert_eq!(resolve_status_alias("active"), "in_progress");
        // Canonical values still pass through untouched.
        assert_eq!(resolve_status_alias("ready"), "ready");
        assert_eq!(resolve_status_alias("inbox"), "inbox");
    }
}

/// Returns true if the node type is a valid canonical node type.
pub fn is_valid_node_type(node_type: &str) -> bool {
    VALID_NODE_TYPES.contains(&node_type)
}

/// Returns true if the intent is within the valid range [0, 4].
pub fn is_valid_intent(intent: i32) -> bool {
    (0..=4).contains(&intent)
}

/// Legacy alias for is_valid_intent.
pub fn is_valid_priority(priority: i32) -> bool {
    is_valid_intent(priority)
}

/// Returns true if the effort string is a valid duration (e.g., "1d", "2h", "1w", "0.5d").
pub fn is_valid_effort(effort: &str) -> bool {
    parse_effort_days(effort).is_some()
}

/// Returns a rank for statuses to detect backwards transitions.
/// Higher rank = further along in the lifecycle.
pub fn status_rank(status: &str) -> i32 {
    match status {
        "inbox" => 0,
        "ready" => 1,
        "queued" => 2,
        "in_progress" => 3,
        "settling" | "review" => 4,
        "done" => 5,
        // Side states are generally ranked low but high enough to not flag everything.
        // `partial` is a stop-gate shape (worker paused at a seam with a live child),
        // so rank it like the other side states — entering or resuming it must not
        // trip the backwards-transition warning.
        "paused" | "someday" | "cancelled" | "partial" | "failed" | "archived" => -1,
        _ => 0,
    }
}

/// Helper to parse duration strings into days.
///
/// Supports:
/// - 1d = 1
/// - 1w = 7
/// - 2h = ceil(2/8) = 1 (8h workday)
/// - 5 = 5 (bare number = days)
pub fn parse_effort_days(effort: &str) -> Option<i64> {
    let effort = effort.trim().to_lowercase();
    if effort.is_empty() {
        return None;
    }

    if effort.ends_with('w') {
        effort[..effort.len() - 1]
            .parse::<f64>()
            .ok()
            .map(|w| (w * 7.0).ceil() as i64)
    } else if effort.ends_with('d') {
        effort[..effort.len() - 1]
            .parse::<f64>()
            .ok()
            .map(|d| d.ceil() as i64)
    } else if effort.ends_with('h') {
        effort[..effort.len() - 1]
            .parse::<f64>()
            .ok()
            .map(|h| (h / 8.0).ceil() as i64)
    } else {
        effort.parse::<f64>().ok().map(|d| d.ceil() as i64)
    }
}

// ── Canonical status and type values ────────────────────────────────────

/// All recognized canonical status values (post-alias resolution).
/// Single source of truth is `references/TAXONOMY.md` § "Status Values and Transitions".
pub const VALID_STATUSES: &[&str] = &[
    "inbox",
    "ready",
    "queued",
    "in_progress",
    "settling",
    "review",
    "done",
    "paused",
    "someday",
    "cancelled",
    "partial",
    "failed",
    "archived",
];

/// Terminal statuses — no further work expected.
pub const COMPLETED_STATUSES: &[&str] = &["done", "cancelled", "failed", "archived"];

/// Open work items — everything that is neither terminal nor blocked.
/// Used for surfacing active work in dashboards and filters.
pub const ACTIVE_STATUSES: &[&str] = &[
    "inbox",
    "ready",
    "queued",
    "in_progress",
    "settling",
    "review",
    "paused",
    "someday",
    "partial",
];

/// Statuses that are a handback rather than a clean success. Releasing to one
/// of these requires a stated failure reason —
/// the "evidence or a stated failure reason" contract's failure-path half.
/// Canonical home for this list: both `release_task` (single-node MCP path,
/// via `PkbSearchServer::FAILURE_HANDBACK_STATUSES`, aliased to this const)
/// and `batch_update` (bulk path, `mem_84b21efc`) enforce against the same
/// list so a bulk write cannot silently produce a terminal node with no
/// record of why when the single-node path would have refused it.
pub const FAILURE_HANDBACK_STATUSES: &[&str] = &["cancelled", "review", "partial", "failed"];

/// Returns true if the status represents a completed/finished state.
pub fn is_completed(status: Option<&str>) -> bool {
    status
        .map(|s| {
            matches!(
                resolve_status_alias(s),
                "done" | "cancelled" | "failed" | "archived"
            )
        })
        .unwrap_or(false)
}

/// Returns true when a status closes a node for hierarchy purposes.
/// Done/cancelled/archived parents cannot receive new children without `force=true`.
pub fn is_closed_for_hierarchy(status: Option<&str>) -> bool {
    matches!(
        status,
        Some("done") | Some("cancelled") | Some("failed") | Some("archived")
    )
}

/// Returns the coarse status group (`"active"` or `"completed"`)
/// for a given status. Note: the `"active"` group name is a coarse bucket
/// meaning "open work" — it is NOT the retired `active` status value.
pub fn status_group(status: Option<&str>) -> &'static str {
    match status {
        Some(s) if COMPLETED_STATUSES.contains(&s) => "completed",
        _ => "active",
    }
}

/// Node types that represent actionable work items (shown in dashboards).
pub const TASK_TYPES: &[&str] = &["task"];

/// Strategic priority node types ("targets") that must never serve as a structural
/// parent. Work links to targets via `contributes_to` metadata.
pub const STRATEGIC_TARGET_TYPES: &[&str] = &["target"];

/// Returns true when a `node_type` is a strategic target that cannot be a
/// structural parent (linked to via `contributes_to`, never `parent`).
pub fn is_strategic_target(node_type: Option<&str>) -> bool {
    matches!(node_type, Some(t) if STRATEGIC_TARGET_TYPES.contains(&t))
}

/// All 7 canonical primitive node types.
///
/// Legacy frontmatter types collapse deterministically at load time via [`normalize_node_type`].
pub const VALID_NODE_TYPES: &[&str] = &[
    "index",
    "knowledge",
    "work",
    "contact",
    "task",
    "target",
    "log",
];

/// Map a canonical primitive or recognized legacy/alias frontmatter type to one of the 7
/// mechanical primitives (`index`, `knowledge`, `work`, `contact`, `task`, `target`, `log`).
///
/// Returns `None` for unrecognized type names.
pub fn try_normalize_node_type(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "index" => Some("index"),
        "knowledge" | "note" | "notes" | "memory" | "insight" | "observation" | "exploration"
        | "reference" | "article" | "reading-guide" | "talk" | "prototype" => Some("knowledge"),
        "work" | "document" | "review" | "review-notes" | "peer-review" | "case" | "spec"
        | "design" | "audit-report" | "audit" | "template" | "instructions" | "role"
        | "agent" | "bundle" | "manuscript" | "grant" | "paper" => Some("work"),
        "contact" | "person" | "org" | "organization" | "organisation" => Some("contact"),
        "task" | "pr" | "learn" | "epic" | "bug" | "feature" | "action" | "subproject"
        | "milestone" | "project" | "subtask" => Some("task"),
        "target" | "goal" | "capability" => Some("target"),
        "log" | "daily" | "meeting" | "meeting-note" | "meeting-notes" | "session"
        | "session-log" | "session_log" | "transcript" | "verbatim-log" | "verbatim_log"
        | "archive" => Some("log"),
        _ => None,
    }
}

/// Deterministically normalize any frontmatter `type` string into one of the 7 canonical
/// mechanical primitives, defaulting unrecognized strings to `"work"` (uncapped,
/// gardening-immune) so legacy corpus files never fail load or falsely hit size caps.
pub fn normalize_node_type(raw: &str) -> &'static str {
    try_normalize_node_type(raw).unwrap_or("work")
}

/// Infer an optional `genre` when a legacy type collapses into `"work"`.
pub fn infer_work_genre(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "review" | "review-notes" | "peer-review" => Some("review"),
        "case" => Some("case"),
        "spec" | "design" => Some("spec"),
        "audit-report" | "audit" => Some("audit-report"),
        "template" => Some("template"),
        "manuscript" => Some("manuscript"),
        "grant" => Some("grant"),
        "paper" => Some("paper"),
        _ => None,
    }
}

/// Returns `true` when nodes of `node_type` are immutable to automated curation / gardening.
pub fn is_immutable_node_type(node_type: Option<&str>) -> bool {
    matches!(node_type, Some("work"))
}

/// Parse a string array from a JSON frontmatter value.
///
/// Supports array of strings, array of map entries (extracting "to", "id", or "target"),
/// a single map entry, and a single string value (comma-separated).
pub fn parse_string_array(fm: &serde_json::Value, key: &str) -> Vec<String> {
    match fm.get(key) {
        Some(v) if v.is_array() => v
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| {
                if let Some(s) = item.as_str() {
                    Some(s.to_string())
                } else if let Some(obj) = item.as_object() {
                    obj.get("to")
                        .or_else(|| obj.get("id"))
                        .or_else(|| obj.get("target"))
                        .and_then(|t| t.as_str())
                        .map(String::from)
                } else {
                    None
                }
            })
            .collect(),
        Some(v) if v.is_string() => v
            .as_str()
            .unwrap()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Some(v) if v.is_object() => v
            .get("to")
            .or_else(|| v.get("id"))
            .or_else(|| v.get("target"))
            .and_then(|t| t.as_str())
            .map(|s| vec![s.to_string()])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Extract `[[wikilinks]]` and `[md links](target)` from markdown content.
pub fn parse_links(content: &str) -> Vec<String> {
    let mut links = Vec::new();

    // Wiki links: [[target]] or [[target|alias]]
    let wiki_re = Regex::new(r"\[\[([^\]\|]+)(?:\|[^\]]+)?\]\]").unwrap();
    for cap in wiki_re.captures_iter(content) {
        if let Some(m) = cap.get(1) {
            links.push(m.as_str().trim().to_string());
        }
    }

    // Standard MD links: [label](target) — skip http/https and anchors
    let md_re = Regex::new(r"\[([^\]]+)\]\(([^)]+)\)").unwrap();
    for cap in md_re.captures_iter(content) {
        if let Some(m) = cap.get(2) {
            let link = m.as_str().trim();
            if !link.starts_with("http") && !link.starts_with('#') {
                links.push(link.to_string());
            }
        }
    }

    links
}

/// Resolve a wikilink or relative path to a target absolute path.
pub fn resolve_link(
    link: &str,
    source_path: &Path,
    id_map: &HashMap<String, String>,
) -> Option<String> {
    // Try exact lookup, then lowercase
    if let Some(path) = id_map.get(link) {
        return Some(path.clone());
    }
    if let Some(path) = id_map.get(&link.to_lowercase()) {
        return Some(path.clone());
    }

    // Try relative path resolution
    if let Some(parent) = source_path.parent() {
        let joined = parent.join(link);
        if joined.exists() {
            return Some(joined.canonicalize().ok()?.to_string_lossy().to_string());
        }
    }

    None
}

/// Resolve a frontmatter reference (task ID or filename) to a node ID.
pub fn resolve_ref(
    ref_str: &str,
    id_map: &HashMap<String, String>,
    path_to_id: &HashMap<String, String>,
) -> Option<String> {
    id_map
        .get(&ref_str.to_lowercase())
        .and_then(|path| path_to_id.get(path))
        .cloned()
}

/// Deduplicate a string vector in place, preserving order.
pub fn deduplicate_vec(vec: &mut Vec<String>) {
    let mut seen = std::collections::HashSet::new();
    vec.retain(|item| seen.insert(item.clone()));
}

// ===========================================================================
// Acceptance criteria detection
// ===========================================================================

/// Return true if the body contains signals indicating acceptance criteria are specified.
///
/// Checks for common patterns: "Acceptance Criteria" headers, "done when" clauses,
/// and "definition of done" sections.
pub fn detect_acceptance_criteria(body: &str) -> bool {
    static AC_REGEX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(acceptance(?:\s+criteria)?|done when|definition of done|## ac\b)")
            .unwrap()
    });
    AC_REGEX.is_match(body)
}

/// Find unticked acceptance checklist items in a markdown document body.
///
/// Looks for an acceptance section (e.g. `## Acceptance`, `## Acceptance Criteria`,
/// `## AC`, `## Definition of Done`, or a line starting with `Done when:`, `Acceptance criteria:`),
/// and extracts all unticked checkboxes (`- [ ]`, `* [ ]`, `+ [ ]`, `1. [ ]`).
/// Checkboxes outside the acceptance section (e.g. under `## Instructions` or `## Notes`)
/// are ignored. If no acceptance section exists, returns an empty Vec.
pub fn find_unticked_acceptance_items(body: &str) -> Vec<String> {
    static CHECKBOX_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^\s*(?:[-*+]|\d+\.)\s*\[([ xX])\]\s*(.*)$").unwrap()
    });

    let mut unticked = Vec::new();
    let mut in_acceptance = false;
    let mut acceptance_heading_level = 0;
    let mut current_item: Option<String> = None;

    for line in body.lines() {
        let trimmed = line.trim();

        // Check for markdown heading: 1-6 '#'
        if trimmed.starts_with('#') {
            let hashes = trimmed.chars().take_while(|c| *c == '#').count();
            if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(char::is_whitespace) {
                let title = trimmed[hashes..].trim();
                if is_acceptance_heading(title) {
                    if let Some(item) = current_item.take() {
                        unticked.push(item);
                    }
                    in_acceptance = true;
                    acceptance_heading_level = hashes;
                    continue;
                } else if in_acceptance
                    && (acceptance_heading_level == 0 || hashes <= acceptance_heading_level)
                {
                    // Encountered a heading of equal or higher level that is NOT an acceptance heading
                    if let Some(item) = current_item.take() {
                        unticked.push(item);
                    }
                    in_acceptance = false;
                    acceptance_heading_level = 0;
                }
            }
        }

        // Also check for non-heading starters like "Done when:", "Acceptance criteria:"
        if !in_acceptance {
            let lower = trimmed.to_lowercase();
            if lower.starts_with("done when:")
                || lower.starts_with("acceptance criteria:")
                || lower.starts_with("definition of done:")
                || lower.starts_with("acceptance:")
            {
                in_acceptance = true;
                acceptance_heading_level = 0;
                continue;
            }
        }

        if in_acceptance {
            if let Some(caps) = CHECKBOX_RE.captures(line) {
                if let Some(item) = current_item.take() {
                    unticked.push(item);
                }
                let check_char = caps.get(1).map(|m| m.as_str()).unwrap_or(" ");
                let item_text = caps.get(2).map(|m| m.as_str().trim()).unwrap_or("");
                if check_char == " " {
                    current_item = Some(if item_text.is_empty() {
                        "(empty acceptance item)".to_string()
                    } else {
                        item_text.to_string()
                    });
                }
            } else if let Some(ref mut item) = current_item {
                // Continuation line of an unticked item:
                // An indented, non-empty line that doesn't start a new list item or heading
                if !trimmed.is_empty()
                    && (line.starts_with("  ") || line.starts_with('\t'))
                    && !trimmed.starts_with('#')
                {
                    item.push(' ');
                    item.push_str(trimmed);
                } else {
                    unticked.push(current_item.take().unwrap());
                }
            }
        }
    }

    if let Some(item) = current_item {
        unticked.push(item);
    }

    unticked
}

fn is_acceptance_heading(title: &str) -> bool {
    let t = title.trim().to_lowercase();
    let cleaned = t.trim_end_matches(':').trim();
    cleaned == "acceptance"
        || cleaned == "acceptance criteria"
        || cleaned == "definition of done"
        || cleaned == "ac"
        || cleaned.starts_with("acceptance criteria")
        || cleaned.starts_with("acceptance:")
        || cleaned.starts_with("acceptance ")
        || cleaned.starts_with("ac:")
        || cleaned.starts_with("ac ")
        || cleaned.starts_with("definition of done")
}

// ===========================================================================
// Open question & confidence parsing (Phase 3 Honest Uncertainty)
// ===========================================================================

/// Parse confidence from frontmatter JSON value.
///
/// Accepts:
/// - Numeric float/int: 0.0 - 1.0 (clamped)
/// - Verbal anchor string: "certain", "probable", "expected", "fifty-fifty", "uncertain", "improbable", "impossible"
/// - Numeric string: "0.85"
/// - Structured map: {"value": ..., "why": ...} or {"score": ..., "justification": ...}
pub fn parse_confidence(val: &serde_json::Value) -> Option<f64> {
    match val {
        serde_json::Value::Number(n) => n.as_f64().map(|f| f.clamp(0.0, 1.0)),
        serde_json::Value::String(s) => parse_verbal_confidence(s),
        serde_json::Value::Object(map) => map
            .get("value")
            .or_else(|| map.get("stated_confidence"))
            .or_else(|| map.get("score"))
            .or_else(|| map.get("confidence"))
            .and_then(parse_confidence),
        _ => None,
    }
}

/// Map verbal confidence terms to non-linear anchors.
///
/// Renooij-Witteman verbal scale:
/// - Certain / Almost Certain: 1.00
/// - Probable / Very Probable / Highly Likely: 0.85
/// - Expected / Likely: 0.75
/// - Fifty-Fifty / Even Chance: 0.50
/// - Uncertain / Possible / Perhaps / Maybe: 0.25
/// - Improbable / Unlikely / Very Unlikely / Almost Impossible: 0.15
/// - Impossible / None: 0.00
pub fn parse_verbal_confidence(s: &str) -> Option<f64> {
    let trimmed = s.trim();
    if let Ok(f) = trimmed.parse::<f64>() {
        return Some(f.clamp(0.0, 1.0));
    }
    match trimmed.to_lowercase().as_str() {
        "certain" | "almost certain" => Some(1.00),
        "very probable" | "probable" | "highly likely" => Some(0.85),
        "expected" | "likely" => Some(0.75),
        "fifty-fifty" | "even chance" => Some(0.50),
        "uncertain" | "possible" | "perhaps" | "maybe" => Some(0.25),
        "improbable" | "unlikely" | "very unlikely" | "almost impossible" => Some(0.15),
        "impossible" | "none" => Some(0.00),
        _ => None,
    }
}

/// Return true if the body contains signals indicating an open epistemic question / investigation.
///
/// Looks for:
/// - Open questions headings ("## Open Question", "## Questions", "## Research Questions", etc.)
///   with non-empty content below them.
/// - Explicit inquiry checklist items (`- [ ] ?`, `- [ ] Investigate...`, `- [ ] Determine whether...`).
/// - Inquiry patterns ("open question:", "spike:", "hypothesis:", "to determine whether", etc.).
///
/// Rejects:
/// - Empty questions sections (anti-gaming defense against empty `## Open Questions` headers).
/// - Explicitly settled / resolved / closed sections (e.g. `## Adhesive — settled`, "question is closed", "settled question").
pub fn detect_open_question(body: &str) -> bool {
    let lower = body.to_lowercase();

    // Check if the whole text indicates the question is settled/closed with no open questions.
    //
    // Anti-gaming (mem_b320cf42, bypass 1 — mem_7b139fb6 attack F): this MUST be
    // evaluated before the section scan below, not only in a post-loop fallback.
    // The section scan below returns early (`found_valid_open_section`) as soon as
    // it sees a plausible open-question heading with any content, which previously
    // meant the settled-phrase check further down was dead code whenever the
    // settled phrase appeared *inside* a matched section — the exact phrase
    // "question is settled" typed under an "## Open Questions" heading still
    // returned `true`, defeating the defense it was meant to invoke.
    let has_settled_overall = lower.contains("question is closed")
        || lower.contains("question is settled")
        || lower.contains("settled question")
        || lower.contains("question resolved")
        || lower.contains("question is resolved");

    if has_settled_overall {
        return false;
    }

    let lines: Vec<&str> = body.lines().collect();
    let mut in_open_section = false;
    let mut section_has_content = false;
    let mut found_valid_open_section = false;

    for line in &lines {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            if in_open_section && section_has_content {
                found_valid_open_section = true;
                break;
            }
            in_open_section = false;
            section_has_content = false;

            let h_lower = trimmed.to_lowercase();
            let is_settled_header = h_lower.contains("settled")
                || h_lower.contains("resolved")
                || h_lower.contains("closed")
                || h_lower.contains("decided")
                || h_lower.contains("answered");

            if !is_settled_header {
                let header_text = trimmed.trim_start_matches('#').trim();
                let ht_lower = header_text.to_lowercase();
                if ht_lower.starts_with("open question")
                    || ht_lower.starts_with("question")
                    || ht_lower.starts_with("research question")
                    || ht_lower.starts_with("spike question")
                    || ht_lower.starts_with("uncertaint")
                    || ht_lower.starts_with("hypothesis")
                    || ht_lower == "open issues"
                {
                    in_open_section = true;
                }
            }
        } else if in_open_section {
            // Anti-gaming (mem_b320cf42, bypass 1 — mem_7b139fb6 attack A): any
            // non-empty line used to count as section content, so a heading match
            // followed by a single filler word (e.g. "tbd") earned the full bonus.
            // Content must now plausibly read as an actual inquiry: a literal
            // question, or text invoking an investigation/uncertainty term drawn
            // from the same vocabulary as `OPEN_PATTERNS` below.
            if !trimmed.is_empty()
                && trimmed != "---"
                && !trimmed.starts_with("<!--")
                && looks_like_open_question_content(trimmed)
            {
                section_has_content = true;
            }
        }
    }

    if in_open_section && section_has_content {
        found_valid_open_section = true;
    }

    if found_valid_open_section {
        return true;
    }

    // Pattern checks across body
    static OPEN_PATTERNS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:- \[[ x]\]\s*\?|open question:|spike question:|investigate whether|to determine whether|unknown whether|hypothes(?:is|es):)").unwrap()
    });

    OPEN_PATTERNS.is_match(body)
}

/// Anti-gaming content gate for `detect_open_question` (mem_b320cf42, bypass 1).
///
/// A line inside an "open question"-style section only counts as genuine section
/// content if it plausibly reads as an actual inquiry — a literal question, or
/// text invoking an investigation/uncertainty verb drawn from the same
/// vocabulary as `OPEN_PATTERNS` — rather than arbitrary non-empty filler.
fn looks_like_open_question_content(line: &str) -> bool {
    if line.ends_with('?') {
        return true;
    }
    static INQUIRY_WORDS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(investigat|determin|unclear|unsure|unknown|hypothes|uncertain)")
            .unwrap()
    });
    INQUIRY_WORDS.is_match(line)
}

// ===========================================================================
// GraphNode construction
// ===========================================================================

impl GraphNode {
    /// Extract graph-relevant fields from a `PkbDocument`.
    ///
    /// Uses the frontmatter JSON for structured fields and parses the body
    /// for wikilinks/markdown links. No file I/O is performed.
    pub fn from_pkb_document(doc: &PkbDocument) -> Self {
        let fm = &doc.frontmatter;

        let task_id = fm
            .as_ref()
            .and_then(|f| f.get("id").and_then(|v| v.as_str()).map(String::from));
        let id = task_id.clone().unwrap_or_else(|| fallback_id(&doc.path));

        let mut parse_warnings: Vec<ParseWarning> = Vec::new();

        // Raw frontmatter type before clean-break 7-primitive normalization.
        let raw_node_type = fm
            .as_ref()
            .and_then(|f| f.get("type").and_then(|v| v.as_str()).map(String::from));
        let node_type = match raw_node_type.as_deref() {
            Some(t) => {
                let canonical = normalize_node_type(t);
                if try_normalize_node_type(t).is_none() {
                    parse_warnings.push(ParseWarning {
                        field: "type".to_string(),
                        message: format!(
                            "unrecognized type '{t}'; normalized to '{canonical}'"
                        ),
                    });
                }
                Some(canonical.to_string())
            }
            None => {
                if task_id.is_some() {
                    parse_warnings.push(ParseWarning {
                        field: "type".to_string(),
                        message: "missing 'type' field on id-bearing node; defaulted to 'task'"
                            .to_string(),
                    });
                    Some("task".to_string())
                } else {
                    None
                }
            }
        };
        let status = fm.as_ref().and_then(|f| {
            f.get("status")
                .and_then(|v| v.as_str())
                .map(|s| resolve_status_alias(s).to_string())
        });
        let intent = fm.as_ref().and_then(|f| {
            f.get("intent")
                .or_else(|| f.get("priority"))
                .and_then(|v| v.as_i64())
                .map(|v| v as i32)
        });
        let order = fm
            .as_ref()
            .and_then(|f| f.get("order").and_then(|v| v.as_i64()).map(|v| v as i32))
            .unwrap_or(0);
        let parent = fm.as_ref().and_then(|f| {
            f.get("parent").and_then(|v| {
                if let Some(s) = v.as_str() {
                    Some(s.to_string())
                } else if let Some(obj) = v.as_object() {
                    obj.get("to")
                        .or_else(|| obj.get("id"))
                        .or_else(|| obj.get("target"))
                        .and_then(|t| t.as_str())
                        .map(String::from)
                } else {
                    None
                }
            })
        });
        let due = fm
            .as_ref()
            .and_then(|f| f.get("due").and_then(|v| v.as_str()).map(String::from));
        let complexity = fm.as_ref().and_then(|f| {
            f.get("complexity")
                .and_then(|v| v.as_str())
                .map(String::from)
        });
        let effort = fm
            .as_ref()
            .and_then(|f| f.get("effort").and_then(|v| v.as_str()).map(String::from));
        let consequence = fm.as_ref().and_then(|f| {
            f.get("consequence")
                .and_then(|v| v.as_str())
                .map(String::from)
        });

        // Severity: integer 0..=4. Anything else is rejected with a structured warning.
        let severity = match fm.as_ref().and_then(|f| f.get("severity")) {
            Some(v) => {
                if let Some(n) = v.as_i64() {
                    if (0..=4).contains(&n) {
                        Some(n as i32)
                    } else {
                        parse_warnings.push(ParseWarning {
                            field: "severity".to_string(),
                            message: format!("severity {n} out of range; expected integer 0..=4"),
                        });
                        None
                    }
                } else if !v.is_null() {
                    parse_warnings.push(ParseWarning {
                        field: "severity".to_string(),
                        message: format!("severity must be an integer 0..=4; got {}", v),
                    });
                    None
                } else {
                    None
                }
            }
            None => None,
        };

        // goal_type: enum { committed, aspirational, learning }.
        let goal_type = match fm.as_ref().and_then(|f| f.get("goal_type")) {
            Some(v) => {
                if let Some(s) = v.as_str() {
                    if matches!(s, "committed" | "aspirational" | "learning") {
                        Some(s.to_string())
                    } else {
                        parse_warnings.push(ParseWarning {
                            field: "goal_type".to_string(),
                            message: format!(
                                "goal_type \"{s}\" not in {{committed, aspirational, learning}}"
                            ),
                        });
                        None
                    }
                } else if !v.is_null() {
                    parse_warnings.push(ParseWarning {
                        field: "goal_type".to_string(),
                        message: format!("goal_type must be a string; got {v}"),
                    });
                    None
                } else {
                    None
                }
            }
            None => None,
        };

        // standing_weight: float 0.0..=1.0, elicited only on committed
        // targets/goals (pkb-standing-weight-elicitation-instrument §1 scope
        // guard). Out-of-range or wrong-type input is rejected with a
        // ParseWarning rather than clamped or defaulted — "Zero Defaults /
        // Zero Inference" applies to this field above all others, since it is
        // the one input Nic prices by hand.
        let standing_weight = match fm.as_ref().and_then(|f| f.get("standing_weight")) {
            Some(v) => {
                if let Some(n) = v.as_f64() {
                    if (0.0..=1.0).contains(&n) {
                        Some(n)
                    } else {
                        parse_warnings.push(ParseWarning {
                            field: "standing_weight".to_string(),
                            message: format!(
                                "standing_weight {n} out of range; expected float 0.0..=1.0"
                            ),
                        });
                        None
                    }
                } else if !v.is_null() {
                    parse_warnings.push(ParseWarning {
                        field: "standing_weight".to_string(),
                        message: format!("standing_weight must be a float 0.0..=1.0; got {v}"),
                    });
                    None
                } else {
                    None
                }
            }
            None => None,
        };

        // worth: any finite float or anchor word (pkb-flow-engine §3.2, R9).
        // Out-of-range or unknown words emit a ParseWarning and are read as unpriced.
        // standing_weight is read as worth until retired. If both are present, worth wins with a warning.
        let parsed_worth = match fm.as_ref().and_then(|f| f.get("worth")) {
            Some(v) => match parse_worth(v) {
                Ok(Some(w)) => Some(w),
                Ok(None) => None,
                Err(err) => {
                    parse_warnings.push(ParseWarning {
                        field: "worth".to_string(),
                        message: err,
                    });
                    None
                }
            },
            None => None,
        };
        let worth = match (parsed_worth, standing_weight) {
            (Some(w), Some(_)) => {
                parse_warnings.push(ParseWarning {
                    field: "worth".to_string(),
                    message: "both worth and standing_weight are present; worth wins".to_string(),
                });
                Some(w)
            }
            (Some(w), None) => Some(w),
            (None, Some(sw)) => {
                if fm.as_ref().and_then(|f| f.get("worth")).is_some() {
                    parse_warnings.push(ParseWarning {
                        field: "worth".to_string(),
                        message: "both worth and standing_weight are present; worth wins"
                            .to_string(),
                    });
                    None
                } else {
                    Some(sw)
                }
            }
            (None, None) => None,
        };

        // deadline_class: fake | soft | hard sits on any node with a due date (R10, Q18).
        // Unclassed due date is read as fake. Nodes without due date have deadline_class: None.
        let deadline_class = if due.is_some() {
            match fm.as_ref().and_then(|f| f.get("deadline_class")) {
                Some(v) => {
                    if let Some(s) = v.as_str() {
                        match DeadlineClass::from_str(s) {
                            Some(dc) => Some(dc),
                            None => {
                                parse_warnings.push(ParseWarning {
                                    field: "deadline_class".to_string(),
                                    message: format!(
                                        "deadline_class \"{s}\" not in {{fake, soft, hard}}; read as fake"
                                    ),
                                });
                                Some(DeadlineClass::Fake)
                            }
                        }
                    } else if !v.is_null() {
                        parse_warnings.push(ParseWarning {
                            field: "deadline_class".to_string(),
                            message: format!(
                                "deadline_class must be a string; got {v}; read as fake"
                            ),
                        });
                        Some(DeadlineClass::Fake)
                    } else {
                        Some(DeadlineClass::Fake)
                    }
                }
                None => Some(DeadlineClass::Fake),
            }
        } else {
            None
        };
        // edge_template: nested object on `type: prototype` nodes (spec §1.6).
        // Each sub-field is validated with the same rules as the corresponding
        // top-level field on a target node.
        let edge_template = fm.as_ref().and_then(|f| f.get("edge_template")).and_then(|v| {
            if !v.is_object() {
                if !v.is_null() {
                    parse_warnings.push(ParseWarning {
                        field: "edge_template".to_string(),
                        message: format!("edge_template must be a mapping; got {v}"),
                    });
                }
                return None;
            }
            let tmpl_severity = match v.get("severity") {
                Some(sv) => {
                    if let Some(n) = sv.as_i64() {
                        if (0..=4).contains(&n) {
                            Some(n as i32)
                        } else {
                            parse_warnings.push(ParseWarning {
                                field: "edge_template.severity".to_string(),
                                message: format!(
                                    "edge_template.severity {n} out of range; expected integer 0..=4"
                                ),
                            });
                            None
                        }
                    } else if !sv.is_null() {
                        parse_warnings.push(ParseWarning {
                            field: "edge_template.severity".to_string(),
                            message: format!(
                                "edge_template.severity must be an integer 0..=4; got {sv}"
                            ),
                        });
                        None
                    } else {
                        None
                    }
                }
                None => None,
            };
            let tmpl_goal_type = match v.get("goal_type") {
                Some(gv) => {
                    if let Some(s) = gv.as_str() {
                        if matches!(s, "committed" | "aspirational" | "learning") {
                            Some(s.to_string())
                        } else {
                            parse_warnings.push(ParseWarning {
                                field: "edge_template.goal_type".to_string(),
                                message: format!(
                                    "edge_template.goal_type \"{s}\" not in {{committed, aspirational, learning}}"
                                ),
                            });
                            None
                        }
                    } else if !gv.is_null() {
                        parse_warnings.push(ParseWarning {
                            field: "edge_template.goal_type".to_string(),
                            message: format!("edge_template.goal_type must be a string; got {gv}"),
                        });
                        None
                    } else {
                        None
                    }
                }
                None => None,
            };
            let tmpl_weight = v
                .get("weight")
                .and_then(|wv| wv.as_str().map(String::from));
            let tmpl_consequence = v
                .get("consequence")
                .and_then(|cv| cv.as_str().map(String::from));
            // Only return Some if at least one field is present.
            if tmpl_severity.is_none()
                && tmpl_goal_type.is_none()
                && tmpl_weight.is_none()
                && tmpl_consequence.is_none()
            {
                None
            } else {
                Some(EdgeTemplate {
                    severity: tmpl_severity,
                    goal_type: tmpl_goal_type,
                    weight: tmpl_weight,
                    consequence: tmpl_consequence,
                })
            }
        });

        let goals = fm
            .as_ref()
            .map(|f| parse_string_array(f, "goals"))
            .unwrap_or_default();
        let contributes_to: Vec<ContributesTo> = fm
            .as_ref()
            .and_then(|f| f.get("contributes_to"))
            .and_then(|v| {
                serde_json::from_value::<Vec<ContributesTo>>(v.clone())
                    .ok()
                    .or_else(|| {
                        v.as_array().map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    let mut cloned = item.clone();
                                    if let Some(obj) = cloned.as_object_mut() {
                                        if let Some(qv) = obj.get("quantum").cloned() {
                                            if let Ok(Some(qf)) = parse_quantum_word_or_float(&qv) {
                                                if let Some(n) = serde_json::Number::from_f64(qf) {
                                                    obj.insert(
                                                        "quantum".to_string(),
                                                        serde_json::Value::Number(n),
                                                    );
                                                }
                                            }
                                        }
                                    }
                                    serde_json::from_value::<ContributesTo>(cloned).ok()
                                })
                                .collect()
                        })
                    })
            })
            .unwrap_or_default();
        // Reject out-of-scale stated_weight at parse time instead of silently
        // defaulting to 0.3 (`ContributesTo::numeric_weight`'s catch-all is
        // 0.0). A genuinely empty/omitted weight is not an error — it's a
        // deliberately unstated edge — so only a *non-empty* term that fails
        // to match the verbal scale is flagged.
        for ct in &contributes_to {
            let w = ct.stated_weight.trim();
            if !w.is_empty() && !ContributesTo::is_recognized_weight(&w.to_lowercase()) {
                parse_warnings.push(ParseWarning {
                    field: "contributes_to.stated_weight".to_string(),
                    message: format!(
                        "stated_weight \"{}\" (edge to \"{}\") is not a recognized verbal \
                         contribution-weight term {{certain, probable, expected, fifty-fifty, \
                         uncertain, improbable, impossible}} or float; treated as zero contribution, not \
                         defaulted to 0.3",
                        ct.stated_weight, ct.to
                    ),
                });
            }
        }
        let source = fm
            .as_ref()
            .and_then(|f| f.get("source").and_then(|v| v.as_str()).map(String::from));
        let created = fm
            .as_ref()
            .and_then(|f| f.get("created").and_then(|v| v.as_str()).map(String::from));
        let fm_nonempty_str = |key: &str| -> Option<String> {
            fm.as_ref().and_then(|f| {
                f.get(key)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            })
        };
        let released_at = fm_nonempty_str("released_at");
        let origin_agent = fm_nonempty_str("origin_agent");
        let handled_at = fm_nonempty_str("handled_at");
        let handled_by = fm_nonempty_str("handled_by");
        let pr_url = fm_nonempty_str("pr_url");
        let branch = fm_nonempty_str("branch");
        let release_summary = fm_nonempty_str("release_summary");
        let reason = fm_nonempty_str("reason");
        let depth = fm
            .as_ref()
            .and_then(|f| f.get("depth").and_then(|v| v.as_i64()).map(|v| v as i32))
            .unwrap_or(0);
        let leaf = fm
            .as_ref()
            .and_then(|f| f.get("leaf").and_then(|v| v.as_bool()))
            .unwrap_or(true);
        let assignee = fm
            .as_ref()
            .and_then(|f| f.get("assignee").and_then(|v| v.as_str()).map(String::from));
        let stakeholder = fm.as_ref().and_then(|f| {
            f.get("stakeholder")
                .and_then(|v| v.as_str())
                .map(String::from)
        });
        let waiting_since = fm.as_ref().and_then(|f| {
            f.get("waiting_since")
                .and_then(|v| v.as_str())
                .map(String::from)
        });
        let project = fm
            .as_ref()
            .and_then(|f| f.get("project").and_then(|v| v.as_str()).map(String::from));
        // `permalink` is the node's own slug/identifier. Fall back to the `project`
        // frontmatter field ONLY for legacy `type: project` containers (keyed on
        // the RAW type — coercion above renames them to epic) — for a task/epic
        // the `project` field names its routing slug, not its own permalink, so
        // using it here would serialize semantically wrong metadata.
        let permalink = fm
            .as_ref()
            .and_then(|f| {
                f.get("permalink")
                    .and_then(|v| v.as_str())
                    .or_else(|| f.get("slug").and_then(|v| v.as_str()))
                    .or_else(|| {
                        if raw_node_type.as_deref() == Some("project") {
                            f.get("project").and_then(|v| v.as_str())
                        } else {
                            None
                        }
                    })
            })
            .map(|s| s.trim().to_string());
        let as_at = fm_nonempty_str("as_at");
        let maturity = fm_nonempty_str("maturity");
        let confidence = fm
            .as_ref()
            .and_then(|f| f.get("confidence"))
            .and_then(parse_confidence);
        // Anti-gaming (mem_b320cf42, bypass 3 — mem_7b139fb6 attack J): `has_open_question`
        // is derived exclusively from body content via `detect_open_question`. This
        // used to also accept a bare frontmatter `open_question` / `has_open_question`
        // boolean, or a non-empty `open_questions` array, as an alternate route that
        // skipped body detection entirely — letting a single frontmatter line with an
        // empty body earn the same uncertainty as a genuinely documented spike (the
        // cheapest of the confirmed gaming attacks: zero body edits required).
        let has_open_question = detect_open_question(&doc.body);
        let supersedes = fm
            .as_ref()
            .map(|f| parse_string_array(f, "supersedes"))
            .unwrap_or_default();
        // superseded_by is never read from frontmatter — it is a computed
        // reverse index of `supersedes` edges, materialised in
        // `compute_inverses` (mem_8035b002).
        let superseded_by: Vec<String> = Vec::new();

        let word_count = doc.body.split_whitespace().count() as i32;
        let has_acceptance_criteria = detect_acceptance_criteria(&doc.body);

        let (depends_on, soft_depends_on, children, blocks, soft_blocks, closes) = match fm {
            Some(f) => (
                parse_string_array(f, "depends_on"),
                parse_string_array(f, "soft_depends_on"),
                parse_string_array(f, "children"),
                parse_string_array(f, "blocks"),
                parse_string_array(f, "soft_blocks"),
                parse_string_array(f, "closes"),
            ),
            None => (vec![], vec![], vec![], vec![], vec![], vec![]),
        };

        // Consolidated flow links (§3.1, R4, R5, R6, R7, R26)
        let links_raw: Vec<serde_json::Value> = fm
            .as_ref()
            .and_then(|f| f.get("links"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut links: Vec<Link> = Vec::new();
        if let Some(links_val) = fm.as_ref().and_then(|f| f.get("links")) {
            if let Some(arr) = links_val.as_array() {
                for (i, item) in arr.iter().enumerate() {
                    let obj = match item.as_object() {
                        Some(o) => o,
                        None => {
                            parse_warnings.push(ParseWarning {
                                field: format!("links[{i}]"),
                                message: format!("expected object in links; got {item}"),
                            });
                            continue;
                        }
                    };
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
                    if to_val.is_some() && from_val.is_some() {
                        parse_warnings.push(ParseWarning {
                            field: format!("links[{i}]"),
                            message: "link cannot have both 'to' and 'from'".to_string(),
                        });
                        continue;
                    }
                    if to_val.is_none() && from_val.is_none() {
                        parse_warnings.push(ParseWarning {
                            field: format!("links[{i}]"),
                            message: "link must have exactly one of 'to' or 'from'".to_string(),
                        });
                        continue;
                    }

                    let label = match obj.get("label") {
                        Some(v) => match v.as_str().and_then(LinkLabel::from_str) {
                            Some(l) => l,
                            None => {
                                parse_warnings.push(ParseWarning {
                                    field: format!("links[{i}].label"),
                                    message: format!(
                                        "unrecognized link label {v}; {}",
                                        LinkLabel::rejection(v.as_str().unwrap_or_default())
                                    ),
                                });
                                continue;
                            }
                        },
                        None => LinkLabel::Serves,
                    };

                    let set_by = match obj.get("set_by") {
                        Some(v) => match v.as_str().and_then(LinkSetBy::from_str) {
                            Some(s) => s,
                            None => {
                                parse_warnings.push(ParseWarning {
                                    field: format!("links[{i}].set_by"),
                                    message: format!("unrecognized set_by \"{v}\""),
                                });
                                LinkSetBy::Unattributed
                            }
                        },
                        None => LinkSetBy::Unattributed,
                    };

                    let quantum = match obj.get("quantum") {
                        Some(v) => match parse_quantum_word_or_float(v) {
                            Ok(Some(q)) => q,
                            Ok(None) => label.default_quantum(),
                            Err(err) => {
                                parse_warnings.push(ParseWarning {
                                    field: format!("links[{i}].quantum"),
                                    message: err,
                                });
                                label.default_quantum()
                            }
                        },
                        None => label.default_quantum(),
                    };

                    let probability = match obj.get("probability").or_else(|| obj.get("certainty"))
                    {
                        Some(v) => match parse_probability_word_or_float(v) {
                            Ok(Some(p)) => p,
                            Ok(None) => 1.00,
                            Err(err) => {
                                parse_warnings.push(ParseWarning {
                                    field: format!("links[{i}].probability"),
                                    message: err,
                                });
                                1.00
                            }
                        },
                        None => 1.00,
                    };

                    let effect = match obj.get("effect") {
                        Some(v) => match v.as_str().and_then(LinkEffect::from_str) {
                            Some(e) => e,
                            None => {
                                parse_warnings.push(ParseWarning {
                                    field: format!("links[{i}].effect"),
                                    message: format!("unrecognized effect \"{v}\""),
                                });
                                LinkEffect::Helps
                            }
                        },
                        None => LinkEffect::Helps,
                    };

                    let justification = obj
                        .get("justification")
                        .and_then(|v| v.as_str())
                        .map(String::from);

                    links.push(Link {
                        to: to_val.map(String::from),
                        from: from_val.map(String::from),
                        label,
                        quantum,
                        probability,
                        effect,
                        justification,
                        set_by,
                    });
                }
            } else if !links_val.is_null() {
                parse_warnings.push(ParseWarning {
                    field: "links".to_string(),
                    message: format!("links must be an array; got {links_val}"),
                });
            }
        }

        // Helper to add mapped links from old keys with precedence (R7)
        let mut add_mapped_link =
            |target: String,
             is_to: bool,
             label: LinkLabel,
             quantum: f64,
             probability: f64,
             effect: LinkEffect,
             justification: Option<String>,
             set_by: LinkSetBy,
             old_key: &str,
             warnings: &mut Vec<ParseWarning>| {
                let conflict = links.iter().any(|l| {
                    l.label == label
                        && ((is_to && l.to.as_deref() == Some(&target))
                            || (!is_to && l.from.as_deref() == Some(&target)))
                });
                if conflict {
                    warnings.push(ParseWarning {
                    field: old_key.to_string(),
                    message: format!(
                        "node carries both mapped old key '{old_key}' and explicit links entry for '{target}' with label {label:?}; links entry wins"
                    ),
                });
                } else {
                    let (to, from) = if is_to {
                        (Some(target), None)
                    } else {
                        (None, Some(target))
                    };
                    links.push(Link {
                        to,
                        from,
                        label,
                        quantum,
                        probability,
                        effect,
                        justification,
                        set_by,
                    });
                }
            };

        // R7: Map depends_on
        if let Some(dep_val) = fm.as_ref().and_then(|f| f.get("depends_on")) {
            if let Some(arr) = dep_val.as_array() {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        let t = s.trim();
                        if !t.is_empty() {
                            add_mapped_link(
                                t.to_string(),
                                false,
                                LinkLabel::Needs,
                                NEEDS_QUANTUM,
                                1.0,
                                LinkEffect::Helps,
                                None,
                                LinkSetBy::Migrated,
                                "depends_on",
                                &mut parse_warnings,
                            );
                        }
                    } else if let Some(obj) = item.as_object() {
                        if let Some(t) = obj
                            .get("to")
                            .or_else(|| obj.get("id"))
                            .or_else(|| obj.get("target"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            let q = obj
                                .get("quantum")
                                .and_then(|v| parse_quantum_word_or_float(v).ok().flatten())
                                .unwrap_or(NEEDS_QUANTUM);
                            let sb = obj
                                .get("set_by")
                                .and_then(|v| v.as_str())
                                .and_then(LinkSetBy::from_str)
                                .unwrap_or(LinkSetBy::Migrated);
                            let p = obj
                                .get("probability")
                                .or_else(|| obj.get("certainty"))
                                .and_then(|v| parse_probability_word_or_float(v).ok().flatten())
                                .unwrap_or(1.0);
                            let eff = obj
                                .get("effect")
                                .and_then(|v| v.as_str())
                                .and_then(LinkEffect::from_str)
                                .unwrap_or(LinkEffect::Helps);
                            let just = obj
                                .get("justification")
                                .and_then(|v| v.as_str())
                                .map(String::from);
                            add_mapped_link(
                                t.to_string(),
                                false,
                                LinkLabel::Needs,
                                q,
                                p,
                                eff,
                                just,
                                sb,
                                "depends_on",
                                &mut parse_warnings,
                            );
                        }
                    }
                }
            } else if let Some(s) = dep_val.as_str() {
                for part in s.split(',') {
                    let t = part.trim();
                    if !t.is_empty() {
                        add_mapped_link(
                            t.to_string(),
                            false,
                            LinkLabel::Needs,
                            NEEDS_QUANTUM,
                            1.0,
                            LinkEffect::Helps,
                            None,
                            LinkSetBy::Migrated,
                            "depends_on",
                            &mut parse_warnings,
                        );
                    }
                }
            }
        }

        // R7: Map soft_depends_on
        if let Some(sdep_val) = fm.as_ref().and_then(|f| f.get("soft_depends_on")) {
            if let Some(arr) = sdep_val.as_array() {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        let t = s.trim();
                        if !t.is_empty() {
                            add_mapped_link(
                                t.to_string(),
                                false,
                                LinkLabel::Supports,
                                MIGRATED_SUPPORTS_QUANTUM,
                                1.0,
                                LinkEffect::Helps,
                                None,
                                LinkSetBy::Migrated,
                                "soft_depends_on",
                                &mut parse_warnings,
                            );
                        }
                    } else if let Some(obj) = item.as_object() {
                        if let Some(t) = obj
                            .get("to")
                            .or_else(|| obj.get("id"))
                            .or_else(|| obj.get("target"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            let q = obj
                                .get("quantum")
                                .and_then(|v| parse_quantum_word_or_float(v).ok().flatten())
                                .unwrap_or(MIGRATED_SUPPORTS_QUANTUM);
                            let sb = obj
                                .get("set_by")
                                .and_then(|v| v.as_str())
                                .and_then(LinkSetBy::from_str)
                                .unwrap_or(LinkSetBy::Migrated);
                            let p = obj
                                .get("probability")
                                .or_else(|| obj.get("certainty"))
                                .and_then(|v| parse_probability_word_or_float(v).ok().flatten())
                                .unwrap_or(1.0);
                            let eff = obj
                                .get("effect")
                                .and_then(|v| v.as_str())
                                .and_then(LinkEffect::from_str)
                                .unwrap_or(LinkEffect::Helps);
                            let just = obj
                                .get("justification")
                                .and_then(|v| v.as_str())
                                .map(String::from);
                            add_mapped_link(
                                t.to_string(),
                                false,
                                LinkLabel::Supports,
                                q,
                                p,
                                eff,
                                just,
                                sb,
                                "soft_depends_on",
                                &mut parse_warnings,
                            );
                        }
                    }
                }
            } else if let Some(s) = sdep_val.as_str() {
                for part in s.split(',') {
                    let t = part.trim();
                    if !t.is_empty() {
                        add_mapped_link(
                            t.to_string(),
                            false,
                            LinkLabel::Supports,
                            MIGRATED_SUPPORTS_QUANTUM,
                            1.0,
                            LinkEffect::Helps,
                            None,
                            LinkSetBy::Migrated,
                            "soft_depends_on",
                            &mut parse_warnings,
                        );
                    }
                }
            }
        }

        // R7: Map contributes_to
        if let Some(ct_arr) = fm
            .as_ref()
            .and_then(|f| f.get("contributes_to"))
            .and_then(|v| v.as_array())
        {
            for (i, item) in ct_arr.iter().enumerate() {
                if let Some(s) = item.as_str() {
                    let t = s.trim();
                    if !t.is_empty() {
                        add_mapped_link(
                            t.to_string(),
                            true,
                            LinkLabel::Serves,
                            DEFAULT_QUANTUM,
                            1.0,
                            LinkEffect::Helps,
                            None,
                            LinkSetBy::Migrated,
                            "contributes_to",
                            &mut parse_warnings,
                        );
                    }
                } else if let Some(obj) = item.as_object() {
                    let Some(t) = obj
                        .get("to")
                        .or_else(|| obj.get("target"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };

                    let stated_w = obj
                        .get("stated_weight")
                        .or_else(|| obj.get("weight"))
                        .and_then(|v| {
                            v.as_str()
                                .map(String::from)
                                .or_else(|| v.as_f64().map(|n| n.to_string()))
                                .or_else(|| v.as_i64().map(|n| n.to_string()))
                        })
                        .unwrap_or_default();
                    let mult = obj
                        .get("multiplier")
                        .or_else(|| obj.get("x"))
                        .and_then(|v| v.as_f64());
                    let fallback_ct = ContributesTo {
                        to: t.to_string(),
                        stated_weight: stated_w,
                        justification: String::new(),
                        multiplier: mult,
                        current_weight: None,
                        resolved_to: None,
                        inherits_from: None,
                        brier_history: Vec::new(),
                        last_interacted: None,
                        anomaly_flag: false,
                        quantum: None,
                        set_by: None,
                    };
                    let fallback_q = fallback_ct.numeric_weight().min(1.0);

                    let q = match obj.get("quantum") {
                        Some(v) => match parse_quantum_word_or_float(v) {
                            Ok(Some(q)) => q,
                            Ok(None) => fallback_q,
                            Err(err) => {
                                parse_warnings.push(ParseWarning {
                                    field: format!("contributes_to[{i}].quantum"),
                                    message: err,
                                });
                                DEFAULT_QUANTUM
                            }
                        },
                        None => fallback_q,
                    };

                    let p = match obj.get("probability").or_else(|| obj.get("certainty")) {
                        Some(v) => match parse_probability_word_or_float(v) {
                            Ok(Some(p)) => p,
                            Ok(None) => 1.00,
                            Err(err) => {
                                parse_warnings.push(ParseWarning {
                                    field: format!("contributes_to[{i}].probability"),
                                    message: err,
                                });
                                1.00
                            }
                        },
                        None => 1.00,
                    };

                    let sb = match obj.get("set_by") {
                        Some(v) => match v.as_str().and_then(LinkSetBy::from_str) {
                            Some(s) => s,
                            None => {
                                parse_warnings.push(ParseWarning {
                                    field: format!("contributes_to[{i}].set_by"),
                                    message: format!("unrecognized set_by \"{v}\""),
                                });
                                LinkSetBy::Migrated
                            }
                        },
                        None => LinkSetBy::Migrated,
                    };

                    let eff = match obj.get("effect") {
                        Some(v) => match v.as_str().and_then(LinkEffect::from_str) {
                            Some(e) => e,
                            None => {
                                parse_warnings.push(ParseWarning {
                                    field: format!("contributes_to[{i}].effect"),
                                    message: format!("unrecognized effect \"{v}\""),
                                });
                                LinkEffect::Helps
                            }
                        },
                        None => LinkEffect::Helps,
                    };

                    let just = obj
                        .get("justification")
                        .or_else(|| obj.get("why"))
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(String::from);

                    add_mapped_link(
                        t.to_string(),
                        true,
                        LinkLabel::Serves,
                        q,
                        p,
                        eff,
                        just,
                        sb,
                        "contributes_to",
                        &mut parse_warnings,
                    );
                }
            }
        }

        // R6 & R7: Map parent
        if let Some(ref p) = parent {
            let p_obj = fm
                .as_ref()
                .and_then(|f| f.get("parent"))
                .and_then(|v| v.as_object());
            let q = p_obj
                .and_then(|o| o.get("quantum"))
                .and_then(|v| parse_quantum_word_or_float(v).ok().flatten())
                .unwrap_or(PART_OF_QUANTUM);
            let sb = p_obj
                .and_then(|o| o.get("set_by"))
                .and_then(|v| v.as_str())
                .and_then(LinkSetBy::from_str)
                .unwrap_or(LinkSetBy::Migrated);
            let prob = p_obj
                .and_then(|o| o.get("probability").or_else(|| o.get("certainty")))
                .and_then(|v| parse_probability_word_or_float(v).ok().flatten())
                .unwrap_or(1.0);
            let eff = p_obj
                .and_then(|o| o.get("effect"))
                .and_then(|v| v.as_str())
                .and_then(LinkEffect::from_str)
                .unwrap_or(LinkEffect::Helps);
            let just = p_obj
                .and_then(|o| o.get("justification"))
                .and_then(|v| v.as_str())
                .map(String::from);
            add_mapped_link(
                p.clone(),
                true,
                LinkLabel::PartOf,
                q,
                prob,
                eff,
                just,
                sb,
                "parent",
                &mut parse_warnings,
            );
        }

        // Build lookup keys for link/reference resolution, split by authority.
        //
        // `permalinks` holds keys the document CLAIMS as its own identity —
        // frontmatter `id:` and an explicit `permalink:`. `weak_keys` holds keys
        // merely DERIVED from where the file happens to sit on disk — its
        // filename stem, and the id-prefix pattern scraped out of that stem.
        //
        // The split exists because derived keys collide by construction: every
        // `epic-abc123-*.md` file synthesises the key `epic-abc123`, which may be
        // another node's exact id, and a file named `personal.md` claims the key
        // `personal` regardless of what its id is. Flattening both kinds into one
        // namespace let a derived key shadow a real id, so a stored reference
        // silently bound to a node that did not own it. Consumers must therefore
        // consult `permalinks` for every node before falling back to `weak_keys`
        // — see `graph_store::build_lookup_maps` and `build_resolution_map`.
        let mut permalinks = Vec::new();
        let mut weak_keys = Vec::new();
        if let Some(ref f) = fm {
            if let Some(pl) = f.get("permalink").and_then(|v| v.as_str()) {
                permalinks.push(pl.trim().to_lowercase());
            }
            if let Some(fid) = f.get("id").and_then(|v| v.as_str()) {
                permalinks.push(fid.trim().to_lowercase());
            }
            for a in parse_string_array(f, "alias") {
                let trimmed = a.trim().to_lowercase();
                if !trimmed.is_empty() {
                    permalinks.push(trimmed);
                }
            }
            for a in parse_string_array(f, "aliases") {
                let trimmed = a.trim().to_lowercase();
                if !trimmed.is_empty() {
                    permalinks.push(trimmed);
                }
            }
        }
        if let Some(stem) = doc.path.file_stem() {
            let stem_str = stem.to_string_lossy();
            weak_keys.push(stem_str.to_lowercase());
            // Task ID prefix pattern (e.g. "aops-123" from "aops-123-do-something.md")
            if let Some(cap) = TASK_ID_PREFIX_RE.captures(&stem_str) {
                if let Some(m) = cap.get(1) {
                    weak_keys.push(m.as_str().to_lowercase());
                }
            }
        }
        weak_keys.retain(|k| !permalinks.contains(k));
        deduplicate_vec(&mut permalinks);
        deduplicate_vec(&mut weak_keys);

        // Extract links from body content
        let raw_links = parse_links(&doc.body);

        // Parse assumptions from frontmatter
        let assumptions = fm
            .as_ref()
            .and_then(|f| f.get("assumptions"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        if let Some(text) = item.as_str() {
                            // Simple string: "some assumption"
                            Some(Assumption {
                                text: text.to_string(),
                                status: "untested".to_string(),
                            })
                        } else if let Some(obj) = item.as_object() {
                            // Object: { text: "...", status: "..." }
                            let text = obj
                                .get("text")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let status = obj
                                .get("status")
                                .and_then(|v| v.as_str())
                                .unwrap_or("untested")
                                .to_string();
                            if text.is_empty() {
                                None
                            } else {
                                Some(Assumption { text, status })
                            }
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let classification = fm.as_ref().and_then(|f| {
            f.get("classification")
                .and_then(|v| v.as_str())
                .map(String::from)
        });

        if let Some(nt) = node_type.as_deref() {
            if TASK_TYPES.contains(&nt) {
                if let Some(ref st) = status {
                    if matches!(st.as_str(), "ready" | "queued") && project.is_none() {
                        parse_warnings.push(ParseWarning {
                            field: "project".to_string(),
                            message: "Actionable tasks (ready/queued) must have an explicit 'project' field or inherit one from an ancestor".to_string(),
                        });
                    }
                }
            }
        }

        let sg = status.as_deref().map(|s| status_group(Some(s)).to_string());
        let date = fm_nonempty_str("date");
        let tier = derive_tier(
            raw_node_type.as_deref().or(node_type.as_deref()),
            status.as_deref(),
        );

        let genre = fm_nonempty_str("genre").or_else(|| {
            if node_type.as_deref() == Some("work") {
                raw_node_type
                    .as_deref()
                    .and_then(infer_work_genre)
                    .map(String::from)
            } else {
                None
            }
        });
        let immutable = is_immutable_node_type(node_type.as_deref())
            || fm
                .as_ref()
                .and_then(|f| f.get("immutable").or_else(|| f.get("gardening_immune")))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

        let contact = {
            let contact_obj = fm.as_ref().and_then(|f| f.get("contact")).and_then(|v| v.as_object());
            let read_contact_str = |keys: &[&str]| -> Option<String> {
                for k in keys {
                    if let Some(s) = fm_nonempty_str(k) {
                        return Some(s);
                    }
                    if let Some(s) = contact_obj
                        .and_then(|m| m.get(*k))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        return Some(s.to_string());
                    }
                }
                None
            };
            let cf = ContactFields {
                name: read_contact_str(&["name"]),
                kind: read_contact_str(&["kind"]),
                email: read_contact_str(&["email"]),
                org: read_contact_str(&["org", "organization", "organisation", "affiliation"]),
                role: read_contact_str(&["role"]),
                phone: read_contact_str(&["phone"]),
                url: read_contact_str(&["url"]),
                handle: read_contact_str(&["handle"]),
                orcid: read_contact_str(&["orcid"]),
            };
            if cf == ContactFields::default() {
                None
            } else {
                Some(cf)
            }
        };

        GraphNode {
            id,
            path: doc.path.clone(),
            canonical_abs_path: None,
            label: doc.title.clone(),
            tags: doc.tags.clone(),
            node_type,
            raw_node_type,
            status,
            tier,
            date,
            consolidated: doc.consolidated,
            consolidated_at: doc.consolidated_at.clone(),
            intent,
            order,
            parent_raw: parent.clone(),
            parent,
            closes,
            target_ancestors: Vec::new(),
            contributes_to,
            contributed_by: Vec::new(),
            depends_on_raw: depends_on.clone(),
            depends_on,
            soft_depends_on_raw: soft_depends_on.clone(),
            soft_depends_on,
            blocks_raw: blocks.clone(),
            blocks,
            soft_blocks_raw: soft_blocks.clone(),
            soft_blocks,
            children_raw: children.clone(),
            children,
            subtasks: Vec::new(),
            due,
            created,
            modified: doc.modified.clone(),
            released_at,
            origin_agent,
            handled_at,
            handled_by,
            pr_url,
            branch,
            release_summary,
            reason,
            assignee,
            stakeholder,
            waiting_since,
            project,
            permalink,
            goals,
            complexity,
            effort,
            consequence,
            severity,
            goal_type,
            source,
            as_at,
            maturity,
            confidence,
            supersedes,
            superseded_by,
            depth,
            word_count,
            leaf,
            raw_links,
            permalinks,
            weak_keys,
            status_group: sg,
            task_id,
            pagerank: 0.0,
            betweenness: 0.0,
            indegree: 0,
            outdegree: 0,
            backlink_count: 0,
            reachable: false,
            assumptions,
            classification,
            has_acceptance_criteria,
            has_open_question,
            scope: 0,
            uncertainty: 0.0,
            standing_weight,
            edge_template,
            links,
            links_raw,
            genre,
            immutable,
            contact,
            worth,
            deadline_class,
            flow: None,
            parse_warnings,
        }
    }

    /// True if this node represents a daily log (canonical `log` with `daily` genre/raw type, or
    /// `YYYYMMDD-daily` ID convention).
    pub fn is_daily_log(&self) -> bool {
        self.raw_node_type
            .as_deref()
            .is_some_and(|r| r.trim().eq_ignore_ascii_case("daily"))
            || self
                .genre
                .as_deref()
                .is_some_and(|g| g.trim().eq_ignore_ascii_case("daily"))
            || crate::document_crud::is_daily_id(&self.id)
    }

    /// Flow state of this node (open | done | gone) mapped from status (§2, C8).
    pub fn flow_state(&self) -> FlowState {
        status_to_flow_state(self.status.as_deref())
    }
}

#[cfg(test)]
mod target_prototype_tests {
    //! Tests for specs/multi-parent.md §1.1 (target nodes) and §1.5 (prototype nodes).
    use super::*;
    use crate::pkb::PkbDocument;
    use serde_json::json;

    fn doc_with_fm(fm: serde_json::Value) -> PkbDocument {
        PkbDocument {
            path: PathBuf::from("/tmp/fixture.md"),
            title: "Fixture".to_string(),
            tags: vec![],
            doc_type: fm.get("type").and_then(|v| v.as_str()).map(String::from),
            status: None,
            consolidated: None,
            consolidated_at: None,
            modified: None,
            body: "Body text.".to_string(),
            content_hash: "h".to_string(),
            file_hash: "h".to_string(),
            frontmatter: Some(fm),
        }
    }

    #[test]
    fn parses_sev4_target_node() {
        let fm = json!({
            "id": "target-01",
            "type": "target",
            "severity": 4,
            "due": "2026-12-31",
            "consequence": "Lab loses funding.",
            "goal_type": "committed",
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm));
        assert_eq!(n.node_type.as_deref(), Some("target"));
        assert_eq!(n.severity, Some(4));
        assert_eq!(n.goal_type.as_deref(), Some("committed"));
        assert_eq!(n.consequence.as_deref(), Some("Lab loses funding."));
        assert_eq!(n.due.as_deref(), Some("2026-12-31"));
        assert!(n.parse_warnings.is_empty());
        assert!(n.edge_template.is_none());
    }

    #[test]
    fn parses_sev3_target_node() {
        let fm = json!({
            "id": "target-02",
            "type": "target",
            "severity": 3,
            "due": "2026-09-01",
            "consequence": "Reviewer 2 escalates.",
            "goal_type": "committed",
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm));
        assert_eq!(n.severity, Some(3));
        assert_eq!(n.goal_type.as_deref(), Some("committed"));
        assert!(n.parse_warnings.is_empty());
    }

    #[test]
    fn parses_sev2_aspirational_target() {
        let fm = json!({
            "id": "target-03",
            "type": "target",
            "severity": 2,
            "consequence": "Misses internal stretch goal.",
            "goal_type": "aspirational",
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm));
        assert_eq!(n.severity, Some(2));
        assert_eq!(n.goal_type.as_deref(), Some("aspirational"));
        // Aspirational + missing due is allowed at parser level (no LST slack required).
        assert!(n.due.is_none());
        assert!(n.parse_warnings.is_empty());
    }

    #[test]
    fn parses_prototype_with_edge_template() {
        let fm = json!({
            "id": "proto-01",
            "type": "prototype",
            "edge_template": {
                "severity": 3,
                "goal_type": "committed",
                "weight": "Probable",
                "consequence": "Inherited consequence prose.",
            },
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm));
        assert_eq!(n.node_type.as_deref(), Some("knowledge"));
        assert_eq!(n.raw_node_type.as_deref(), Some("prototype"));
        let tmpl = n.edge_template.expect("edge_template should parse");
        assert_eq!(tmpl.severity, Some(3));
        assert_eq!(tmpl.goal_type.as_deref(), Some("committed"));
        assert_eq!(tmpl.weight.as_deref(), Some("Probable"));
        assert_eq!(
            tmpl.consequence.as_deref(),
            Some("Inherited consequence prose.")
        );
        // Prototype is class-like — no `due` at the node level.
        assert!(n.due.is_none());
        assert!(n.parse_warnings.is_empty());
    }

    #[test]
    fn rejects_severity_out_of_range() {
        let fm = json!({
            "id": "target-bad",
            "type": "target",
            "severity": 7,
            "consequence": "x",
            "goal_type": "committed",
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm));
        assert_eq!(n.severity, None);
        assert_eq!(n.parse_warnings.len(), 1);
        assert_eq!(n.parse_warnings[0].field, "severity");
        assert!(n.parse_warnings[0].message.contains("out of range"));
    }

    #[test]
    fn rejects_severity_non_integer() {
        let fm = json!({
            "id": "target-bad2",
            "type": "target",
            "severity": "high",
            "goal_type": "committed",
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm));
        assert_eq!(n.severity, None);
        assert_eq!(n.parse_warnings.len(), 1);
        assert_eq!(n.parse_warnings[0].field, "severity");
    }

    #[test]
    fn rejects_unknown_goal_type() {
        let fm = json!({
            "id": "target-bad3",
            "type": "target",
            "severity": 2,
            "goal_type": "wishful",
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm));
        assert_eq!(n.goal_type, None);
        assert_eq!(n.parse_warnings.len(), 1);
        assert_eq!(n.parse_warnings[0].field, "goal_type");
        assert!(n.parse_warnings[0].message.contains("wishful"));
    }

    #[test]
    fn missing_consequence_is_warning_not_block() {
        // Parser does NOT enforce consequence presence — that's /maintain's job.
        let fm = json!({
            "id": "target-no-cons",
            "type": "target",
            "severity": 1,
            "goal_type": "learning",
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm));
        assert_eq!(n.severity, Some(1));
        assert!(n.consequence.is_none());
        assert!(n.parse_warnings.is_empty());
    }

    #[test]
    fn edge_template_with_invalid_severity_warns() {
        let fm = json!({
            "id": "proto-bad",
            "type": "prototype",
            "edge_template": {
                "severity": 99,
                "goal_type": "committed",
            },
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm));
        let tmpl = n
            .edge_template
            .expect("partial template still returns Some");
        assert_eq!(tmpl.severity, None);
        assert_eq!(tmpl.goal_type.as_deref(), Some("committed"));
        assert!(n
            .parse_warnings
            .iter()
            .any(|w| w.field == "edge_template.severity"));
    }

    #[test]
    fn untyped_node_with_id_defaults_to_task_with_warning() {
        let fm = json!({
            "id": "task-untyped-01",
            "title": "Untyped Task",
            "status": "ready",
            "project": "aops",
            "priority": 2,
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm));
        assert_eq!(n.id, "task-untyped-01");
        assert_eq!(n.node_type.as_deref(), Some("task"));
        assert_eq!(n.parse_warnings.len(), 1);
        assert_eq!(n.parse_warnings[0].field, "type");
        assert!(n.parse_warnings[0].message.contains("missing 'type' field"));
    }

    #[test]
    fn untyped_node_without_id_has_no_type_and_no_warning() {
        let fm = json!({
            "title": "General Note",
            "tags": ["reference"],
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm));
        assert_eq!(n.node_type, None);
        assert!(n.parse_warnings.is_empty());
    }

    #[test]
    fn legacy_priority_frontmatter_parses_as_intent() {
        let fm_legacy = json!({
            "id": "task-legacy-01",
            "title": "Legacy Priority Task",
            "status": "ready",
            "project": "aops",
            "priority": 1,
        });
        let n = GraphNode::from_pkb_document(&doc_with_fm(fm_legacy));
        assert_eq!(n.intent, Some(1));

        let fm_new = json!({
            "id": "task-new-01",
            "title": "New Intent Task",
            "status": "ready",
            "project": "aops",
            "intent": 0,
        });
        let n2 = GraphNode::from_pkb_document(&doc_with_fm(fm_new));
        assert_eq!(n2.intent, Some(0));
    }
}

#[cfg(test)]
mod regex_tests {
    use super::*;

    #[test]
    fn test_task_id_prefix_re() {
        assert_eq!(
            TASK_ID_PREFIX_RE
                .captures("aops_1234_some_title")
                .unwrap()
                .get(1)
                .unwrap()
                .as_str(),
            "aops_1234"
        );
        assert_eq!(
            TASK_ID_PREFIX_RE
                .captures("task-1234-some-title")
                .unwrap()
                .get(1)
                .unwrap()
                .as_str(),
            "task-1234"
        );
        assert!(TASK_ID_PREFIX_RE.captures("invalid1234").is_none());
    }
}

#[cfg(test)]
mod flow_schema_tests {
    use super::*;

    #[test]
    fn test_parse_quantum_words_and_floats() {
        assert_eq!(
            parse_quantum_word_or_float(&serde_json::json!("all")).unwrap(),
            Some(1.0)
        );
        assert_eq!(
            parse_quantum_word_or_float(&serde_json::json!("most")).unwrap(),
            Some(0.60)
        );
        assert_eq!(
            parse_quantum_word_or_float(&serde_json::json!("a good part")).unwrap(),
            Some(0.30)
        );
        assert_eq!(
            parse_quantum_word_or_float(&serde_json::json!("some")).unwrap(),
            Some(0.10)
        );
        assert_eq!(
            parse_quantum_word_or_float(&serde_json::json!("a little")).unwrap(),
            Some(0.03)
        );
        assert_eq!(
            parse_quantum_word_or_float(&serde_json::json!("none")).unwrap(),
            Some(0.00)
        );
        assert_eq!(
            parse_quantum_word_or_float(&serde_json::json!(0.45)).unwrap(),
            Some(0.45)
        );
        assert_eq!(
            parse_quantum_word_or_float(&serde_json::json!("0.75")).unwrap(),
            Some(0.75)
        );
        assert!(parse_quantum_word_or_float(&serde_json::json!(1.5)).is_err());
        assert!(parse_quantum_word_or_float(&serde_json::json!(-0.1)).is_err());
        assert!(parse_quantum_word_or_float(&serde_json::json!("unknown")).is_err());
        assert_eq!(
            parse_quantum_word_or_float(&serde_json::Value::Null).unwrap(),
            None
        );
    }

    #[test]
    fn test_parse_probability_words_and_floats() {
        assert_eq!(
            parse_probability_word_or_float(&serde_json::json!("certain")).unwrap(),
            Some(1.0)
        );
        assert_eq!(
            parse_probability_word_or_float(&serde_json::json!("probable")).unwrap(),
            Some(0.85)
        );
        assert_eq!(
            parse_probability_word_or_float(&serde_json::json!("expected")).unwrap(),
            Some(0.75)
        );
        assert_eq!(
            parse_probability_word_or_float(&serde_json::json!("fifty-fifty")).unwrap(),
            Some(0.50)
        );
        assert_eq!(
            parse_probability_word_or_float(&serde_json::json!("uncertain")).unwrap(),
            Some(0.25)
        );
        assert_eq!(
            parse_probability_word_or_float(&serde_json::json!("improbable")).unwrap(),
            Some(0.15)
        );
        assert_eq!(
            parse_probability_word_or_float(&serde_json::json!("impossible")).unwrap(),
            Some(0.00)
        );
        assert_eq!(
            parse_probability_word_or_float(&serde_json::json!(0.9)).unwrap(),
            Some(0.9)
        );
        assert!(parse_probability_word_or_float(&serde_json::json!(1.2)).is_err());
        assert!(parse_probability_word_or_float(&serde_json::json!("unknown")).is_err());
    }

    #[test]
    fn test_parse_worth_anchors_and_floats() {
        assert_eq!(
            parse_worth(&serde_json::json!("critical")).unwrap(),
            Some(1.00)
        );
        assert_eq!(parse_worth(&serde_json::json!("high")).unwrap(), Some(0.60));
        assert_eq!(
            parse_worth(&serde_json::json!("substantial")).unwrap(),
            Some(0.35)
        );
        assert_eq!(
            parse_worth(&serde_json::json!("moderate")).unwrap(),
            Some(0.15)
        );
        assert_eq!(parse_worth(&serde_json::json!("low")).unwrap(), Some(0.05));
        assert_eq!(
            parse_worth(&serde_json::json!("catastrophic loss")).unwrap(),
            Some(-1.00)
        );
        assert_eq!(
            parse_worth(&serde_json::json!("severe loss")).unwrap(),
            Some(-0.60)
        );
        assert_eq!(
            parse_worth(&serde_json::json!("substantial loss")).unwrap(),
            Some(-0.35)
        );
        assert_eq!(
            parse_worth(&serde_json::json!("moderate loss")).unwrap(),
            Some(-0.15)
        );
        assert_eq!(
            parse_worth(&serde_json::json!("minor loss")).unwrap(),
            Some(-0.05)
        );
        assert_eq!(parse_worth(&serde_json::json!(0.8)).unwrap(), Some(0.8));
        assert_eq!(parse_worth(&serde_json::json!(-0.5)).unwrap(), Some(-0.5));
        assert_eq!(parse_worth(&serde_json::json!(1.5)).unwrap(), Some(1.5));
        assert_eq!(parse_worth(&serde_json::json!(-1.5)).unwrap(), Some(-1.5));
        assert_eq!(parse_worth(&serde_json::json!(50.0)).unwrap(), Some(50.0));
        assert!(parse_worth(&serde_json::json!("unknown")).is_err());
    }

    #[test]
    fn test_status_to_flow_state() {
        assert_eq!(status_to_flow_state(Some("cancelled")), FlowState::Gone);
        assert_eq!(status_to_flow_state(Some("archived")), FlowState::Gone);
        assert_eq!(status_to_flow_state(Some("done")), FlowState::Done);
        assert_eq!(status_to_flow_state(Some("retired")), FlowState::Done);
        assert_eq!(status_to_flow_state(None), FlowState::Done);
        assert_eq!(status_to_flow_state(Some("open")), FlowState::Open);
        assert_eq!(status_to_flow_state(Some("ready")), FlowState::Open);
        assert_eq!(status_to_flow_state(Some("in_progress")), FlowState::Open);
        assert_eq!(status_to_flow_state(Some("paused")), FlowState::Open);
        assert_eq!(status_to_flow_state(Some("blocked")), FlowState::Open);
        assert_eq!(status_to_flow_state(Some("partial")), FlowState::Open);
        assert_eq!(status_to_flow_state(Some("review")), FlowState::Open);
    }

    #[test]
    fn test_detect_and_find_unticked_acceptance_items() {
        let body = r#"
## Goal
Fix something

## Acceptance
- [ ] First unticked item
- [x] Ticked item
- [ ] Second unticked item

## Instructions
- [ ] Don't count instruction checkboxes
"#;
        assert!(detect_acceptance_criteria(body));
        let unticked = find_unticked_acceptance_items(body);
        assert_eq!(
            unticked,
            vec!["First unticked item", "Second unticked item"]
        );

        // When all are ticked
        let all_ticked = r#"
## Acceptance Criteria
- [x] First item
- [X] Second item
"#;
        assert!(detect_acceptance_criteria(all_ticked));
        assert!(find_unticked_acceptance_items(all_ticked).is_empty());

        // When no acceptance section exists
        let no_ac = r#"
# Simple task
Just prose and notes.
- [ ] Checkbox in general notes
"#;
        assert!(!detect_acceptance_criteria(no_ac));
        assert!(find_unticked_acceptance_items(no_ac).is_empty());
    }

    #[test]
    fn test_archive_and_sensitive_folder_detection() {
        let root = Path::new("/srv/archive/brain");
        // Directories above the PKB root never count.
        assert!(!in_archive_folder(&root.join("notes/a.md"), root));
        assert!(in_archive_folder(&root.join("archive/a.md"), root));
        assert!(in_archive_folder(&root.join("x/Archived/y/a.md"), root));
        // File names and partial folder names never count.
        assert!(!in_archive_folder(&root.join("archive.md"), root));
        assert!(!in_archive_folder(&root.join("archives/a.md"), root));
        assert!(in_archive_folder(
            Path::new("archive/daily/2024-01-01.md"),
            root
        ));

        assert!(in_sensitive_folder(&root.join("SENSITIVE/a.md"), root));
        assert!(!in_sensitive_folder(&root.join("sensitive.md"), root));
        assert!(is_private_doc(
            &[],
            &root.join("people/sensitive/a.md"),
            root
        ));
        assert!(is_private_doc(
            &["private".to_string()],
            &root.join("a.md"),
            root
        ));
        assert!(!is_private_doc(&[], &root.join("a.md"), root));

        assert_eq!(
            effective_tier(CorpusTier::Log, &root.join("archive/t.md"), root),
            CorpusTier::Archive
        );
        assert_eq!(
            effective_tier(CorpusTier::Knowledge, &root.join("notes/t.md"), root),
            CorpusTier::Knowledge
        );
    }

    #[test]
    fn test_derive_tier_rules() {
        assert_eq!(derive_tier(Some("note"), None), CorpusTier::Knowledge);
        assert_eq!(derive_tier(Some("knowledge"), None), CorpusTier::Knowledge);
        assert_eq!(derive_tier(Some("work"), None), CorpusTier::Knowledge);
        assert_eq!(derive_tier(Some("index"), None), CorpusTier::Knowledge);
        assert_eq!(derive_tier(Some("task"), Some("ready")), CorpusTier::Knowledge);
        assert_eq!(derive_tier(Some("daily"), None), CorpusTier::Log);
        assert_eq!(derive_tier(Some("template"), None), CorpusTier::Knowledge);
        assert_eq!(derive_tier(None, None), CorpusTier::Knowledge);

        assert_eq!(derive_tier(Some("log"), None), CorpusTier::Log);
        assert_eq!(derive_tier(Some("session-log"), None), CorpusTier::Log);
        assert_eq!(derive_tier(Some("Transcript"), None), CorpusTier::Log);
        assert_eq!(derive_tier(Some("verbatim-log"), None), CorpusTier::Log);

        // Archive overrides log types and case differences
        assert_eq!(derive_tier(Some("note"), Some("archived")), CorpusTier::Archive);
        assert_eq!(derive_tier(Some("session-log"), Some("Archived")), CorpusTier::Archive);
        assert_eq!(derive_tier(Some("transcript"), Some("ARCHIVED")), CorpusTier::Archive);
        assert_eq!(derive_tier(Some("task"), Some("superseded")), CorpusTier::Knowledge);
    }

    #[test]
    fn test_private_tags_and_superseded_status() {
        assert!(!is_private_tags(&[]));
        assert!(!is_private_tags(&["public".to_string(), "notes".to_string()]));
        assert!(is_private_tags(&["Confidential".to_string()]));
        assert!(is_private_tags(&["work".to_string(), "private".to_string()]));
        assert!(is_private_tags(&["sensitive".to_string()]));

        assert!(is_superseded_status(Some("superseded")));
        assert!(is_superseded_status(Some(" Superseded ")));
        assert!(!is_superseded_status(Some("cancelled")));
        assert!(!is_superseded_status(None));
    }

    #[test]
    fn test_settling_status_semantics_and_blocking() {
        use crate::display_rank::{classify_tasks, DisplayTask};
        use chrono::NaiveDate;

        assert!(
            VALID_STATUSES.contains(&"settling"),
            "settling must be present in VALID_STATUSES"
        );
        assert!(
            ACTIVE_STATUSES.contains(&"settling"),
            "settling must be present in ACTIVE_STATUSES"
        );
        assert!(
            !COMPLETED_STATUSES.contains(&"settling"),
            "settling must not be treated as a completed status"
        );
        assert_eq!(resolve_status_alias("settling"), "settling");
        assert_eq!(status_rank("settling"), 4);
        assert!(!is_completed(Some("settling")));
        assert!(!crate::graph_store::is_ready_status("settling", true));

        let mut tasks = HashMap::new();
        tasks.insert(
            "t-up".to_string(),
            DisplayTask {
                id: "t-up".to_string(),
                node_type: Some("task".to_string()),
                status: Some("settling".to_string()),
                is_leaf: true,
                has_acceptance_criteria: true,
                depends_on: Vec::new(),
                blocks: vec!["t-down".to_string()],
                parent: None,
                due: None,
                deadline_class: None,
                effort_days: 1,
                flow: None,
                uncertainty: 0.0,
            },
        );
        tasks.insert(
            "t-down".to_string(),
            DisplayTask {
                id: "t-down".to_string(),
                node_type: Some("task".to_string()),
                status: Some("ready".to_string()),
                is_leaf: true,
                has_acceptance_criteria: true,
                depends_on: vec!["t-up".to_string()],
                blocks: Vec::new(),
                parent: None,
                due: None,
                deadline_class: None,
                effort_days: 1,
                flow: None,
                uncertainty: 0.0,
            },
        );

        let today = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let (ready_ids, blocked_ids, _) = classify_tasks(&tasks, today, 7);
        assert!(
            !ready_ids.contains(&"t-down".to_string()),
            "downstream depends_on task must not be ready while upstream is settling: ready={ready_ids:?}"
        );
        assert!(
            blocked_ids.contains(&"t-down".to_string()),
            "downstream depends_on task must stay blocked while upstream is settling: blocked={blocked_ids:?}"
        );
    }
}
