//! Token-cheap projections and full CRUD operations for .excalidraw and .excalidrawlib files.
//!
//! Supports modes:
//!   Projections: summary, map, style, check, diff, lib, item
//!   Structural Diff: struct-diff
//!   Inspection: nodes, edges, arrows, inspect, get
//!   CRUD: add-node, add-text, connect, set-text, fit, move-elem, delete-elem, batch
//!   Theme: theme export, theme apply
//!   Validation: overlap, arrows-check

use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, IsTerminal, Read};
use std::process;

const INDEX_ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const ID_ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_-";

// ============================================================================
// Terminal Color & Man-Page Help System
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug)]
pub struct Styler {
    pub enabled: bool,
    pub bold: &'static str,
    pub dim: &'static str,
    pub section: &'static str,
    pub category: &'static str,
    pub cmd: &'static str,
    pub flag: &'static str,
    pub arg: &'static str,
    pub example: &'static str,
    pub reset: &'static str,
}

impl Styler {
    pub fn new(colored: bool) -> Self {
        if colored {
            Self {
                enabled: true,
                bold: "\x1b[1m",
                dim: "\x1b[2m",
                section: "\x1b[1;36m",  // Bold Cyan
                category: "\x1b[1;33m", // Bold Yellow
                cmd: "\x1b[1;32m",      // Bold Green
                flag: "\x1b[33m",       // Yellow
                arg: "\x1b[36m",        // Cyan
                example: "\x1b[32m",    // Green
                reset: "\x1b[0m",
            }
        } else {
            Self {
                enabled: false,
                bold: "",
                dim: "",
                section: "",
                category: "",
                cmd: "",
                flag: "",
                arg: "",
                example: "",
                reset: "",
            }
        }
    }
}

pub fn should_color(choice: ColorChoice, is_stdout: bool) -> bool {
    match choice {
        ColorChoice::Always => true,
        ColorChoice::Never => false,
        ColorChoice::Auto => {
            if std::env::var_os("NO_COLOR").is_some() {
                return false;
            }
            if let Ok(term) = std::env::var("TERM") {
                if term == "dumb" {
                    return false;
                }
            }
            if is_stdout {
                io::stdout().is_terminal()
            } else {
                io::stderr().is_terminal()
            }
        }
    }
}

pub struct CommandOption {
    pub flag: &'static str,
    pub default: &'static str,
    pub description: &'static str,
}

pub struct CommandInfo {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub category: &'static str,
    pub synopsis: &'static str,
    pub summary: &'static str,
    pub description: &'static str,
    pub options: &'static [CommandOption],
    pub example: &'static str,
}

pub const COMMAND_REGISTRY: &[CommandInfo] = &[
    // 1. Projections & Inspection
    CommandInfo {
        name: "summary",
        aliases: &[],
        category: "Projections & Inspection",
        synopsis: "pkb-excalidraw FILE [summary]",
        summary: "Print element counts, types, bounding box extents, and index ordering sanity",
        description: "Inspects the canvas file and reports high-level metrics: total element count, counts by element type (rectangle, ellipse, arrow, text, etc.), total bounding box extents [min_x, max_x] and [min_y, max_y], the maximum fractional index, and a sanity check on whether array order matches index order.",
        options: &[],
        example: "pkb-excalidraw diagram.excalidraw summary",
    },
    CommandInfo {
        name: "map",
        aliases: &[],
        category: "Projections & Inspection",
        synopsis: "pkb-excalidraw FILE map",
        summary: "Dense structural TSV map of shapes, text, and arrows with resolved labels",
        description: "Outputs a token-cheap tab-separated map of all active visual elements. For shapes, outputs ID, type, coordinates (X,Y), dimensions (WxH), background color, and bound text label. For arrows, outputs ID, connection (start -> end), and resolved label. For text, outputs ID, type, coordinates, and content.",
        options: &[],
        example: "pkb-excalidraw diagram.excalidraw map",
    },
    CommandInfo {
        name: "nodes",
        aliases: &[],
        category: "Projections & Inspection",
        synopsis: "pkb-excalidraw FILE nodes [--label-only]",
        summary: "Tabular listing of logical nodes (folds bound text into container shape)",
        description: "Filters the canvas down to structural shape elements (rectangles, diamonds, ellipses), resolving container-bound text into the node's label column, and displaying ID, type, coordinates (X,Y), dimensions (WxH), semantic role, and label. With --label-only, prints a low-token structural projection instead: one line per node holding only its ID and resolved label (tab-separated), indented two spaces per level of spatial containment (a node nests under the smallest node whose bounds enclose it).",
        options: &[
            CommandOption { flag: "--label-only", default: "false", description: "Print only IDs, containment (indentation) and resolved labels; omit type, geometry and role" },
        ],
        example: "pkb-excalidraw diagram.excalidraw nodes --label-only",
    },
    CommandInfo {
        name: "edges",
        aliases: &["arrows"],
        category: "Projections & Inspection",
        synopsis: "pkb-excalidraw FILE edges",
        summary: "Tabular listing of directed arrow connections and their resolved labels",
        description: "Outputs a clean table of all directed arrow elements, displaying the arrow ID, source element ID, destination element ID, and any arrow label text bound to it.",
        options: &[],
        example: "pkb-excalidraw diagram.excalidraw edges",
    },
    CommandInfo {
        name: "inspect",
        aliases: &[],
        category: "Projections & Inspection",
        synopsis: "pkb-excalidraw FILE inspect <id>",
        summary: "Deep structural inspection of an individual element by ID",
        description: "Prints comprehensive diagnostic information for a specific canvas element: element ID, type, coordinate bounds (X,Y WxH), resolved label text, semantic role, bound text element ID, inbound arrow IDs, and outbound arrow IDs.",
        options: &[
            CommandOption { flag: "<id>", default: "required", description: "Target element ID to inspect" },
        ],
        example: "pkb-excalidraw diagram.excalidraw inspect rect1",
    },
    CommandInfo {
        name: "get",
        aliases: &[],
        category: "Projections & Inspection",
        synopsis: "pkb-excalidraw FILE get <id>",
        summary: "Output formatted raw JSON for a single element by ID",
        description: "Extracts a single element from the canvas elements array by its ID and prints its pretty-printed JSON representation to stdout.",
        options: &[
            CommandOption { flag: "<id>", default: "required", description: "Target element ID to extract" },
        ],
        example: "pkb-excalidraw diagram.excalidraw get rect1",
    },
    CommandInfo {
        name: "describe",
        aliases: &[],
        category: "Projections & Inspection",
        synopsis: "pkb-excalidraw FILE describe",
        summary: "High-level spatial and semantic overview designed for LLM scene perception",
        description: "Generates a markdown-formatted spatial summary with minimal token consumption: overall canvas bounding box, element counts, row-bucketed elements sorted top-to-bottom and left-to-right, labeled arrow flows, and group hierarchies.",
        options: &[],
        example: "pkb-excalidraw diagram.excalidraw describe",
    },
    CommandInfo {
        name: "style",
        aliases: &[],
        category: "Projections & Inspection",
        synopsis: "pkb-excalidraw FILE style",
        summary: "Statistical distribution of styling attributes across canvas elements",
        description: "Analyzes modal values and frequency distributions across all elements for visual properties including strokeColor, backgroundColor, fillStyle, strokeWidth, strokeStyle, roughness, opacity, and fontFamily.",
        options: &[],
        example: "pkb-excalidraw diagram.excalidraw style",
    },
    CommandInfo {
        name: "query",
        aliases: &[],
        category: "Projections & Inspection",
        synopsis: "pkb-excalidraw FILE query [OPTIONS]",
        summary: "Search and filter canvas elements by type, bounding box, or attribute matchers",
        description: "Queries active canvas elements matching filter criteria. Supports filtering by shape type, spatial bounding box extents, key-value property comparisons (supporting dot notation), and JSON pattern fragments.",
        options: &[
            CommandOption { flag: "--type <type>", default: "any", description: "Filter elements by shape type (rectangle, diamond, ellipse, arrow, text)" },
            CommandOption { flag: "--bbox X1,Y1,X2,Y2", default: "none", description: "Filter elements contained within spatial bounding box extents" },
            CommandOption { flag: "--filter KEY=VAL", default: "none", description: "Filter elements where property KEY equals VAL (repeatable)" },
            CommandOption { flag: "--filter-json '<json>'", default: "none", description: "Filter elements matching JSON pattern object" },
        ],
        example: "pkb-excalidraw diagram.excalidraw query --type rectangle --filter backgroundColor=#ffc9c9",
    },

    // 2. Validation & Integrity
    CommandInfo {
        name: "check",
        aliases: &[],
        category: "Validation & Integrity",
        synopsis: "pkb-excalidraw FILE check [--fix]",
        summary: "Referential integrity and invariant verification across the canvas",
        description: "Audits the entire canvas against core Excalidraw invariants: detects duplicate element IDs, verifies that array ordering matches fractional index ordering and that every index key is a well-formed base-62 fractional index, validates bidirectional container/text bindings, checks that arrow bindings are strictly 2-bound or 0-bound (half-bound arrows are invalid), checks that arrow/line width and height match the points bounding box, and verifies text synchronization (normalizing wrap line-breaks including hyphen wraps). With --fix, repairs malformed/out-of-order fractional index keys and stale linear width/height bounds from points in place before validating. Exits 0 on success, 1 on errors.",
        options: &[
            CommandOption { flag: "--fix", default: "false", description: "Repair invalid/non-monotonic fractional index keys in place before validating" },
        ],
        example: "pkb-excalidraw diagram.excalidraw check",
    },
    CommandInfo {
        name: "reindex",
        aliases: &[],
        category: "Validation & Integrity",
        synopsis: "pkb-excalidraw FILE reindex",
        summary: "Repair malformed, duplicate, or out-of-order fractional index keys in place",
        description: "Re-keys any element whose fractional index key is invalid (under fractional-indexing base-62 validation) or out of order relative to array order, preserving relative z-order and saving atomically.",
        options: &[],
        example: "pkb-excalidraw diagram.excalidraw reindex",
    },
    CommandInfo {
        name: "overlap",
        aliases: &[],
        category: "Validation & Integrity",
        synopsis: "pkb-excalidraw FILE overlap",
        summary: "Detect AABB bounding-box collisions between non-nested sibling elements",
        description: "Audits the canvas for Axis-Aligned Bounding Box (AABB) spatial overlaps between sibling elements. Skips container/bound-text pairs and nested elements. Exits 0 if no collisions detected, 1 if overlaps found.",
        options: &[],
        example: "pkb-excalidraw diagram.excalidraw overlap",
    },
    CommandInfo {
        name: "arrows-check",
        aliases: &[],
        category: "Validation & Integrity",
        synopsis: "pkb-excalidraw FILE arrows-check",
        summary: "Audit arrow polylines to verify they do not collide with unrelated boxes",
        description: "Performs 2D segment-box intersection tests across all arrow polylines to verify that arrows do not cut through unrelated container elements. Exits 0 if clean, 1 if collisions detected.",
        options: &[],
        example: "pkb-excalidraw diagram.excalidraw arrows-check",
    },

    // 3. Comparison & Diffs
    CommandInfo {
        name: "diff",
        aliases: &[],
        category: "Comparison & Diffs",
        synopsis: "pkb-excalidraw FILE1 diff FILE2",
        summary: "Comprehensive 2-way comparison of two canvas files",
        description: "Compares two .excalidraw files and outputs element count deltas, added elements, deleted elements, modified element attributes (geometry, colors, text), and connection changes.",
        options: &[
            CommandOption { flag: "FILE2", default: "required", description: "Path to second Excalidraw file to compare against" },
        ],
        example: "pkb-excalidraw v1.excalidraw diff v2.excalidraw",
    },
    CommandInfo {
        name: "struct-diff",
        aliases: &[],
        category: "Comparison & Diffs",
        synopsis: "pkb-excalidraw FILE1 struct-diff FILE2",
        summary: "Pure semantic structural diff of nodes and edges without coordinate jitter",
        description: "Produces a concise semantic diff DSL focusing purely on structural changes: added nodes (+ node), deleted nodes (- node), relabeled nodes (~ node relabeled), role updates (~ node role), added edges (+ edge), deleted edges (- edge), retargeted edges (~ edge retargeted), and relabeled edges. Ignores minor coordinate floating-point noise.",
        options: &[
            CommandOption { flag: "FILE2", default: "required", description: "Path to second Excalidraw file for semantic structural diff" },
        ],
        example: "pkb-excalidraw v1.excalidraw struct-diff v2.excalidraw",
    },

    // 4. Mutation & CRUD
    CommandInfo {
        name: "add-node",
        aliases: &[],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE add-node --text \"<text>\" [OPTIONS]",
        summary: "Create a shape element with a bound, centered text element",
        description: "Creates a container shape (rectangle, diamond, or ellipse) paired with a bound, centered text element. Automatically mints a new monotonic fractional index, calculates Virgil font text geometry, centers text inside the container, sets bidirectional bindings, and commits changes atomically.",
        options: &[
            CommandOption { flag: "--type <type>", default: "rectangle", description: "Shape element type: rectangle, diamond, ellipse" },
            CommandOption { flag: "--text \"<text>\"", default: "\"\"", description: "Label text displayed inside the container shape" },
            CommandOption { flag: "--at X,Y", default: "auto/offset", description: "Top-left coordinates on canvas" },
            CommandOption { flag: "--size W,H", default: "100,50", description: "Width and height dimensions in pixels" },
            CommandOption { flag: "--role <role>", default: "none", description: "Semantic color role: primary, secondary, alert, muted, accent, highlight" },
            CommandOption { flag: "--color <hex>", default: "auto", description: "Hex background color override (e.g. #ffc9c9)" },
            CommandOption { flag: "--id <id>", default: "auto", description: "Custom element ID for the shape" },
            CommandOption { flag: "--angle <deg>", default: "0", description: "Rotation angle in degrees" },
            CommandOption { flag: "--roughness <num>", default: "1", description: "Stroke roughness level: 0 (architect), 1 (artist), 2 (cartoonist)" },
            CommandOption { flag: "--fill-style <style>", default: "hachure", description: "Fill pattern: hachure, cross-hatch, solid, zigzag" },
            CommandOption { flag: "--stroke-style <style>", default: "solid", description: "Stroke line pattern: solid, dashed, dotted" },
            CommandOption { flag: "--preset <preset>", default: "none", description: "Shape preset styling: card, pill, container, note, cloud" },
        ],
        example: "pkb-excalidraw diagram.excalidraw add-node --type rectangle --text \"API Gateway\" --at 200,300 --size 160,60 --role primary",
    },
    CommandInfo {
        name: "update-node",
        aliases: &[],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE update-node --id <id> [OPTIONS]",
        summary: "Update styling, roughness, angle, fill style, stroke style, or preset of an existing node",
        description: "Updates visual and stylistic properties of an existing node shape without changing its geometry or text bindings. Modifies angle, roughness, fill style, stroke style, or applies a shape preset.",
        options: &[
            CommandOption { flag: "--id <id>", default: "required", description: "Target element ID of the node to update" },
            CommandOption { flag: "--angle <deg>", default: "unchanged", description: "Set rotation angle in degrees" },
            CommandOption { flag: "--roughness <num>", default: "unchanged", description: "Set stroke roughness level (0, 1, 2)" },
            CommandOption { flag: "--fill-style <style>", default: "unchanged", description: "Set fill pattern: hachure, cross-hatch, solid, zigzag" },
            CommandOption { flag: "--stroke-style <style>", default: "unchanged", description: "Set stroke line pattern: solid, dashed, dotted" },
            CommandOption { flag: "--preset <preset>", default: "unchanged", description: "Apply shape preset styling: card, pill, container, note, cloud" },
        ],
        example: "pkb-excalidraw diagram.excalidraw update-node --id rect1 --roughness 0 --fill-style solid",
    },
    CommandInfo {
        name: "add-text",
        aliases: &[],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE add-text --text \"<text>\" [OPTIONS]",
        summary: "Create a standalone unbound text element",
        description: "Creates an independent text element on the canvas (such as a diagram title or floating annotation). Automatically computes width, height, line height, baseline, and mints a fractional index.",
        options: &[
            CommandOption { flag: "--text \"<text>\"", default: "required", description: "Text content to display" },
            CommandOption { flag: "--at X,Y", default: "100,100", description: "Top-left placement coordinates on canvas" },
            CommandOption { flag: "--font-size <size>", default: "16", description: "Font size in pixels" },
            CommandOption { flag: "--color <hex>", default: "#1e1e1e", description: "Text stroke color in hex" },
        ],
        example: "pkb-excalidraw diagram.excalidraw add-text --text \"System Architecture v2\" --at 150,50 --font-size 24",
    },
    CommandInfo {
        name: "connect",
        aliases: &[],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE connect --from <id1> --to <id2> [OPTIONS]",
        summary: "Create a 2-way bound directed arrow connecting two elements",
        description: "Connects two canvas elements with a directed arrow. Computes boundary attachment points (the centre line trimmed to each shape's outline plus a 5px binding gap), generates an arrow element with startBinding and endBinding, registers the arrow in boundElements on both shapes, and optionally creates a centered bound text label. With --curved, adds a perpendicular midpoint deflection so the arrow follows a curved arc distinct from straight.",
        options: &[
            CommandOption { flag: "--from <id1>", default: "required", description: "Source element ID" },
            CommandOption { flag: "--to <id2>", default: "required", description: "Destination element ID" },
            CommandOption { flag: "--label \"<label>\"", default: "none", description: "Text label displayed along the arrow midpoint" },
            CommandOption { flag: "--color <hex>", default: "#1e1e1e", description: "Arrow stroke color in hex" },
            CommandOption { flag: "--curved", default: "false", description: "Route a 3-point curved bezier path with perpendicular midpoint deflection" },
            CommandOption { flag: "--stroke-style <style>", default: "solid", description: "Stroke line pattern: solid, dashed, dotted" },
        ],
        example: "pkb-excalidraw diagram.excalidraw connect --from nodeA --to nodeB --label \"HTTPS / JSON\" --stroke-style dashed --curved",
    },
    CommandInfo {
        name: "set-text",
        aliases: &["fit"],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE set-text <id> \"<new_text>\"",
        summary: "Update element text with dual-layer sync and symmetrical container expansion",
        description: "Updates the text on a node, arrow, or standalone text element. Synchronizes text and originalText identically, recalculates font bounding boxes, re-centers text within its parent container, and expands the container symmetrically around its center point if the new text exceeds existing dimensions.",
        options: &[
            CommandOption { flag: "<id>", default: "required", description: "Target shape, arrow, or text element ID" },
            CommandOption { flag: "\"<new_text>\"", default: "required", description: "New text label content" },
        ],
        example: "pkb-excalidraw diagram.excalidraw set-text rect1 \"Worker Node (Replicas: 3)\"",
    },
    CommandInfo {
        name: "set-stroke-style",
        aliases: &[],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE set-stroke-style <id> <style>",
        summary: "Set the strokeStyle (solid, dashed, dotted) of a single element",
        description: "Sets the strokeStyle of one element (shape, arrow, line, or text) by ID, leaving every other property and binding untouched. Rejects styles other than solid, dashed, or dotted without writing the file.",
        options: &[
            CommandOption { flag: "<id>", default: "required", description: "Target element ID" },
            CommandOption { flag: "<style>", default: "required", description: "Stroke line pattern: solid, dashed, dotted" },
        ],
        example: "pkb-excalidraw diagram.excalidraw set-stroke-style rect1 dashed",
    },
    CommandInfo {
        name: "move-elem",
        aliases: &[],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE move-elem <id> [--to X,Y | --by DX,DY]",
        summary: "Translate element by offset or absolute position, cascading to bound text and arrows",
        description: "Translates a canvas element either to absolute coordinates (--to) or by a relative displacement delta (--by). Cascades translation to bound text elements and dynamically updates the endpoints of connected arrows and midpoint labels.",
        options: &[
            CommandOption { flag: "<id>", default: "required", description: "Target element ID to move" },
            CommandOption { flag: "--to X,Y", default: "none", description: "Absolute destination coordinates" },
            CommandOption { flag: "--by DX,DY", default: "none", description: "Relative displacement offset (e.g. 50,100 or -20,0)" },
        ],
        example: "pkb-excalidraw diagram.excalidraw move-elem rect1 --by 50,100",
    },
    CommandInfo {
        name: "delete-elem",
        aliases: &[],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE delete-elem <id> [--cascade-arrows]",
        summary: "Delete an element and its bound text pair, cleanly unbinding or deleting arrows",
        description: "Removes an element from the canvas. If the element is a container with bound text, deletes the bound text as well. If --cascade-arrows is specified, connected arrows and their labels are also deleted. Otherwise, connected arrows are cleanly unbound (0-bound invariant preserved).",
        options: &[
            CommandOption { flag: "<id>", default: "required", description: "Target element ID to delete" },
            CommandOption { flag: "--cascade-arrows", default: "false", description: "Also delete connected arrows instead of unbinding them" },
        ],
        example: "pkb-excalidraw diagram.excalidraw delete-elem rect1 --cascade-arrows",
    },
    CommandInfo {
        name: "update",
        aliases: &[],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE update <id> --set '<json>'",
        summary: "Patch arbitrary Excalidraw element properties using a JSON object",
        description: "Applies raw JSON field updates to a target element. If text is updated, synchronizes text and originalText and re-centers. If coordinates (x, y) are updated, cascades position shifts to bound text and connected arrow endpoints.",
        options: &[
            CommandOption { flag: "<id>", default: "required", description: "Target element ID to update" },
            CommandOption { flag: "--set '<json>'", default: "required", description: "JSON object containing properties to update" },
        ],
        example: "pkb-excalidraw diagram.excalidraw update rect1 --set '{\"backgroundColor\": \"#ffcc00\", \"roughness\": 0}'",
    },
    CommandInfo {
        name: "apply",
        aliases: &[],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE apply <patch.json | - >",
        summary: "Apply a structured JSON patch containing created, updated, and deleted elements",
        description: "Applies a high-level patch JSON with \"create\", \"update\", and \"delete\" arrays atomically to the canvas. Validates integrity and commits changes to disk only if all operations succeed.",
        options: &[
            CommandOption { flag: "<patch.json | - >", default: "required", description: "Path to patch JSON file or '-' to read from stdin" },
        ],
        example: "pkb-excalidraw diagram.excalidraw apply patch.json",
    },
    CommandInfo {
        name: "batch",
        aliases: &[],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE batch <changes.json | - >",
        summary: "Atomically execute an array of mutation commands from JSON or stdin",
        description: "Executes a batch array of mutation objects in a single atomic transaction. Supported actions include: add-node, update-node, add-text, connect, set-text, move-elem, delete-elem, update, apply-theme, align, distribute, group, ungroup, lock, unlock, duplicate, and clear. If any mutation fails, the transaction is aborted with no changes written.",
        options: &[
            CommandOption { flag: "<changes.json | - >", default: "required", description: "Path to batch mutation JSON file or '-' to read from stdin" },
        ],
        example: "pkb-excalidraw diagram.excalidraw batch changes.json",
    },
    CommandInfo {
        name: "clear",
        aliases: &[],
        category: "Mutation & CRUD",
        synopsis: "pkb-excalidraw FILE clear [--yes]",
        summary: "Remove all live elements from the canvas",
        description: "Wipes all active elements from the canvas file while preserving file wrapper, frontmatter, and metadata. Requires the --yes flag to confirm irreversible erasure.",
        options: &[
            CommandOption { flag: "--yes", default: "required", description: "Confirm deletion of all canvas elements" },
        ],
        example: "pkb-excalidraw diagram.excalidraw clear --yes",
    },

    // 5. Arrangement & Alignment
    CommandInfo {
        name: "arrange",
        aliases: &[],
        category: "Arrangement & Alignment",
        synopsis: "pkb-excalidraw FILE arrange <align|distribute|group|ungroup|lock|unlock|duplicate> [OPTIONS]",
        summary: "Spatial arrangement, alignment, grouping, locking, and cloning suite",
        description: "Provides spatial layout and element grouping commands. Can be invoked as 'arrange <op> [args]' or directly as '<op> [args]'.",
        options: &[
            CommandOption { flag: "<subcommand>", default: "required", description: "Arrangement operation: align, distribute, group, ungroup, lock, unlock, duplicate" },
        ],
        example: "pkb-excalidraw diagram.excalidraw arrange align --ids a,b,c --to left",
    },
    CommandInfo {
        name: "align",
        aliases: &[],
        category: "Arrangement & Alignment",
        synopsis: "pkb-excalidraw FILE align --ids <id1,id2,...> --to <dir>",
        summary: "Align multiple elements to a shared edge or centerline",
        description: "Aligns target shapes along a common axis or boundary based on their collective bounding box: left, center, right, top, middle, or bottom. Synchronously moves bound text elements.",
        options: &[
            CommandOption { flag: "--ids <id1,id2,...>", default: "required", description: "Comma-separated list of element IDs to align" },
            CommandOption { flag: "--to <dir>", default: "required", description: "Alignment edge or centerline: left, center, right, top, middle, bottom" },
        ],
        example: "pkb-excalidraw diagram.excalidraw align --ids node1,node2,node3 --to left",
    },
    CommandInfo {
        name: "distribute",
        aliases: &[],
        category: "Arrangement & Alignment",
        synopsis: "pkb-excalidraw FILE distribute --ids <id1,id2,...> --to <dir>",
        summary: "Distribute multiple elements with equal spacing along an axis",
        description: "Evenly spaces three or more elements along the horizontal or vertical axis between the outermost boundary elements.",
        options: &[
            CommandOption { flag: "--ids <id1,id2,...>", default: "required", description: "Comma-separated list of element IDs to distribute" },
            CommandOption { flag: "--to <dir>", default: "required", description: "Distribution direction: horizontal, vertical" },
        ],
        example: "pkb-excalidraw diagram.excalidraw distribute --ids node1,node2,node3 --to horizontal",
    },
    CommandInfo {
        name: "group",
        aliases: &[],
        category: "Arrangement & Alignment",
        synopsis: "pkb-excalidraw FILE group --ids <id1,id2,...>",
        summary: "Bundle multiple elements into a persistent Excalidraw group",
        description: "Creates a new unique group ID and assigns it to the groupIds array of each specified element, allowing them to be manipulated together in the UI.",
        options: &[
            CommandOption { flag: "--ids <id1,id2,...>", default: "required", description: "Comma-separated list of element IDs to group" },
        ],
        example: "pkb-excalidraw diagram.excalidraw group --ids node1,node2",
    },
    CommandInfo {
        name: "ungroup",
        aliases: &[],
        category: "Arrangement & Alignment",
        synopsis: "pkb-excalidraw FILE ungroup [--group <group_id>] [--ids <id1,id2,...>]",
        summary: "Disband a group or remove specific elements from their groups",
        description: "Removes elements from their containing group. Either pass a specific --group ID to dissolve the entire group, or specify --ids to remove individual elements.",
        options: &[
            CommandOption { flag: "--group <group_id>", default: "none", description: "Dissolve specified group ID across all member elements" },
            CommandOption { flag: "--ids <id1,id2,...>", default: "none", description: "Remove specified element IDs from their current groups" },
        ],
        example: "pkb-excalidraw diagram.excalidraw ungroup --ids node1,node2",
    },
    CommandInfo {
        name: "lock",
        aliases: &[],
        category: "Arrangement & Alignment",
        synopsis: "pkb-excalidraw FILE lock --ids <id1,id2,...>",
        summary: "Lock elements to prevent accidental UI dragging or editing",
        description: "Sets locked: true on specified elements and their bound text containers, freezing them in place on the Excalidraw canvas.",
        options: &[
            CommandOption { flag: "--ids <id1,id2,...>", default: "required", description: "Comma-separated list of element IDs to lock" },
        ],
        example: "pkb-excalidraw diagram.excalidraw lock --ids background_box",
    },
    CommandInfo {
        name: "unlock",
        aliases: &[],
        category: "Arrangement & Alignment",
        synopsis: "pkb-excalidraw FILE unlock --ids <id1,id2,...>",
        summary: "Unlock locked elements to restore editing and dragging",
        description: "Sets locked: false on specified elements and their bound text containers, allowing normal interaction and modification.",
        options: &[
            CommandOption { flag: "--ids <id1,id2,...>", default: "required", description: "Comma-separated list of element IDs to unlock" },
        ],
        example: "pkb-excalidraw diagram.excalidraw unlock --ids background_box",
    },
    CommandInfo {
        name: "duplicate",
        aliases: &[],
        category: "Arrangement & Alignment",
        synopsis: "pkb-excalidraw FILE duplicate --ids <id1,id2,...> [--offset DX,DY]",
        summary: "Clone elements and bound text with newly minted IDs and indices",
        description: "Deep-clones target elements with a positional displacement offset. Generates new unique IDs, remaps internal container/boundElements references within the cloned set, and mints new fractional base-62 indices.",
        options: &[
            CommandOption { flag: "--ids <id1,id2,...>", default: "required", description: "Comma-separated list of element IDs to duplicate" },
            CommandOption { flag: "--offset DX,DY", default: "20,20", description: "Displacement offset in pixels for cloned elements" },
        ],
        example: "pkb-excalidraw diagram.excalidraw duplicate --ids card1 --offset 30,30",
    },

    // 6. Library & Components
    CommandInfo {
        name: "lib",
        aliases: &[],
        category: "Library & Components",
        synopsis: "pkb-excalidraw FILE.excalidrawlib lib",
        summary: "Inspect components in an .excalidrawlib file (v1 or v2 format)",
        description: "Reads an Excalidraw component library file and lists all reusable items: item index (#N), component name/title, element count, bounding dimensions (WxH), and constituent element types.",
        options: &[],
        example: "pkb-excalidraw components.excalidrawlib lib",
    },
    CommandInfo {
        name: "item",
        aliases: &[],
        category: "Library & Components",
        synopsis: "pkb-excalidraw FILE.excalidrawlib item <selector> --after <index> [--at X,Y]",
        summary: "Extract a library item with re-indexed elements for target insertion",
        description: "Extracts a component template from an .excalidrawlib library file by name substring or #N index. Remints all internal IDs, mints monotonic fractional indices ordered after the target file's max index (--after), optionally translates coordinates to --at X,Y, and prints the ready-to-insert JSON array.",
        options: &[
            CommandOption { flag: "<selector>", default: "required", description: "Component name substring or index (e.g. #0 or Database)" },
            CommandOption { flag: "--after <index>", default: "required", description: "Target file's maximum fractional index (from summary)" },
            CommandOption { flag: "--at X,Y", default: "original", description: "Target canvas coordinates to place extracted component" },
        ],
        example: "pkb-excalidraw components.excalidrawlib item \"#0\" --after a5 --at 200,300",
    },

    // 7. Snapshots & Versioning
    CommandInfo {
        name: "snapshot",
        aliases: &[],
        category: "Snapshots & Versioning",
        synopsis: "pkb-excalidraw FILE snapshot <save <name> | list | restore <name>>",
        summary: "Manage local version snapshots in .pkb_snapshots/ directory",
        description: "Maintains local revision snapshots of a canvas file alongside the file in a hidden .pkb_snapshots/ folder. Allows saving named checkpoints before making experimental changes and restoring them if needed.",
        options: &[
            CommandOption { flag: "save <name>", default: "none", description: "Save current canvas state as a named snapshot checkpoint" },
            CommandOption { flag: "list", default: "none", description: "List all available snapshots with timestamps and element counts" },
            CommandOption { flag: "restore <name>", default: "none", description: "Restore canvas state to a previously saved snapshot" },
        ],
        example: "pkb-excalidraw diagram.excalidraw snapshot save checkpoint1",
    },

    // 8. Import, Export & Screenshot
    CommandInfo {
        name: "export",
        aliases: &[],
        category: "Import, Export & Screenshot",
        synopsis: "pkb-excalidraw FILE export [OPTIONS]",
        summary: "Export canvas to stdout or file in JSON or Obsidian Excalidraw Markdown",
        description: "Exports the canvas elements and metadata. Supports outputting either clean standalone Excalidraw JSON or Obsidian-compatible .excalidraw.md markdown format (with YAML frontmatter, text elements list, and drawing JSON block).",
        options: &[
            CommandOption { flag: "--out <path>", default: "stdout", description: "Output destination file path (inferred format if .md)" },
            CommandOption { flag: "--format json|obsidian", default: "json", description: "Target export format: json or obsidian" },
        ],
        example: "pkb-excalidraw diagram.excalidraw export --out diagram.md --format obsidian",
    },
    CommandInfo {
        name: "import",
        aliases: &[],
        category: "Import, Export & Screenshot",
        synopsis: "pkb-excalidraw FILE import <src.json | src.md | - > [--replace]",
        summary: "Import elements from another scene JSON or Obsidian Markdown file",
        description: "Imports elements from an external Excalidraw JSON file, Obsidian .excalidraw.md file, or stdin. By default, appends imported elements and mints new monotonic fractional indices. With --replace, overwrites all existing canvas elements.",
        options: &[
            CommandOption { flag: "<src>", default: "required", description: "Source file path or '-' for stdin" },
            CommandOption { flag: "--replace", default: "false", description: "Replace all canvas elements instead of merging/appending" },
        ],
        example: "pkb-excalidraw diagram.excalidraw import scene.json --replace",
    },
    CommandInfo {
        name: "screenshot",
        aliases: &[],
        category: "Import, Export & Screenshot",
        synopsis: "pkb-excalidraw FILE screenshot [OPTIONS]",
        summary: "Render zero-dependency SVG or system PNG image of the canvas",
        description: "Renders visual whiteboard elements into a standalone image. Supports zero-dependency vector SVG generation with embedded styling and arrowheads, or rasterized PNG output via system utilities (resvg, rsvg-convert, or ImageMagick).",
        options: &[
            CommandOption { flag: "--out <path>", default: "stdout", description: "Output destination image path" },
            CommandOption { flag: "--format svg|png", default: "svg", description: "Output image format: svg or png" },
            CommandOption { flag: "--no-background", default: "false", description: "Omit canvas background color (transparent background)" },
        ],
        example: "pkb-excalidraw diagram.excalidraw screenshot --out diagram.svg --format svg",
    },

    // 9. Themes & Styling
    CommandInfo {
        name: "theme",
        aliases: &[],
        category: "Themes & Styling",
        synopsis: "pkb-excalidraw FILE theme <export [out.json] | apply <palette> [OPTIONS]>",
        summary: "Export or apply semantic color and styling palettes across canvas elements",
        description: "Manages visual palettes and semantic roles. Allows exporting built-in themes (such as retro-terminal or aops-default) or applying them across all elements or a specific element ID.",
        options: &[
            CommandOption { flag: "export [out.json]", default: "none", description: "Export theme palette JSON to file or stdout" },
            CommandOption { flag: "apply <theme>", default: "none", description: "Apply palette: default, retro-terminal, aops-default, or theme.json" },
            CommandOption { flag: "--all", default: "true", description: "Apply theme palette to all canvas elements" },
            CommandOption { flag: "--id <id>", default: "none", description: "Apply theme palette to a single specific element ID" },
        ],
        example: "pkb-excalidraw diagram.excalidraw theme apply retro-terminal --all",
    },
];

pub fn is_known_subcommand(name: &str) -> bool {
    COMMAND_REGISTRY
        .iter()
        .any(|c| c.name == name || c.aliases.contains(&name))
}

pub fn render_full_man_page(styler: &Styler) -> String {
    let mut out = String::new();
    let s = styler;

    // NAME
    out.push_str(&format!("{}NAME{}\n", s.section, s.reset));
    out.push_str("    pkb-excalidraw - companion CLI for inspecting, diffing, mutating, and validating Excalidraw whiteboards\n\n");

    // SYNOPSIS
    out.push_str(&format!("{}SYNOPSIS{}\n", s.section, s.reset));
    out.push_str(&format!(
        "    {}Usage:{} {}pkb-excalidraw{} [OPTIONS] {}FILE{} {}COMMAND{} [ARGS...]\n",
        s.bold, s.reset, s.cmd, s.reset, s.arg, s.reset, s.cmd, s.reset
    ));
    out.push_str(&format!(
        "           {}pkb-excalidraw{} [OPTIONS] {}COMMAND{} {}FILE{} [ARGS...]\n",
        s.cmd, s.reset, s.cmd, s.reset, s.arg, s.reset
    ));
    out.push_str(&format!(
        "           {}pkb-excalidraw{} {}help{} [COMMAND]\n",
        s.cmd, s.reset, s.arg, s.reset
    ));
    out.push_str(&format!(
        "           {}pkb-excalidraw{} {}--help{} [COMMAND]\n\n",
        s.cmd, s.reset, s.flag, s.reset
    ));

    // DESCRIPTION
    out.push_str(&format!("{}DESCRIPTION{}\n", s.section, s.reset));
    out.push_str(
        "    pkb-excalidraw is a zero-dependency (stdlib + serde) companion tool for Excalidraw\n",
    );
    out.push_str(
        "    whiteboard files (.excalidraw and Obsidian .excalidraw.md) and component library\n",
    );
    out.push_str(
        "    files (.excalidrawlib). It operates directly on whiteboard scenes and diagrams\n",
    );
    out.push_str(
        "    without requiring a browser, running server, or active PKB database connection.\n\n",
    );
    out.push_str("    Commands support both prefix syntax (pkb-excalidraw FILE COMMAND ...) and\n");
    out.push_str("    command-first syntax (pkb-excalidraw COMMAND FILE ...) interchangeably.\n\n");
    out.push_str("    Core Invariant Guarantees:\n");
    out.push_str("      1. Dual-Layer Text Sync: text and originalText are kept byte-identical across all mutations.\n");
    out.push_str("      2. Monotonic Indexing: New elements receive lexicographically ordered fractional base-62 indices.\n");
    out.push_str("      3. Referential Integrity: Container shapes and text elements maintain valid bidirectional bindings.\n");
    out.push_str("      4. Symmetrical Bounding Box Fit: Shapes resize outward from their center to prevent text clipping.\n");
    out.push_str("      5. Atomic Writes: Changes stage through temporary files and commit via atomic filesystem rename.\n\n");

    // COMMANDS
    out.push_str(&format!("{}COMMANDS{}\n", s.section, s.reset));
    let mut current_category = "";
    for cmd in COMMAND_REGISTRY {
        if cmd.category != current_category {
            current_category = cmd.category;
            out.push_str(&format!(
                "  {}{}{}\n\n",
                s.category,
                current_category.to_uppercase(),
                s.reset
            ));
        }

        out.push_str(&format!("    {}{}{}", s.cmd, cmd.name, s.reset));
        if !cmd.aliases.is_empty() {
            out.push_str(&format!(
                " {}[alias: {}]{}",
                s.dim,
                cmd.aliases.join(", "),
                s.reset
            ));
        }
        out.push('\n');
        out.push_str(&format!("        {}\n", cmd.summary));
        out.push_str(&format!(
            "        {}Syntax:{} {}\n",
            s.bold, s.reset, cmd.synopsis
        ));
        if !cmd.options.is_empty() {
            out.push_str(&format!("        {}Options:{}\n", s.bold, s.reset));
            for opt in cmd.options {
                if opt.default != "none" && opt.default != "required" && !opt.default.is_empty() {
                    out.push_str(&format!(
                        "          {}{:<24}{} {} (default: {})\n",
                        s.flag, opt.flag, s.reset, opt.description, opt.default
                    ));
                } else if opt.default == "required" {
                    out.push_str(&format!(
                        "          {}{:<24}{} {} [required]\n",
                        s.flag, opt.flag, s.reset, opt.description
                    ));
                } else {
                    out.push_str(&format!(
                        "          {}{:<24}{} {}\n",
                        s.flag, opt.flag, s.reset, opt.description
                    ));
                }
            }
        }
        out.push_str(&format!(
            "        {}Example:{} {}{}{}\n\n",
            s.bold, s.reset, s.example, cmd.example, s.reset
        ));
    }

    // OPTIONS
    out.push_str(&format!("{}OPTIONS{}\n", s.section, s.reset));
    out.push_str(&format!(
        "    {}--help{}, {}-h{}\n",
        s.flag, s.reset, s.flag, s.reset
    ));
    out.push_str("        Print this manual or help for a specific command.\n\n");
    out.push_str(&format!("    {}--color{} <when>\n", s.flag, s.reset));
    out.push_str("        Control colored output: auto (default), always, never.\n\n");
    out.push_str(&format!("    {}--no-color{}\n", s.flag, s.reset));
    out.push_str(
        "        Disable color output (equivalent to --color=never or setting NO_COLOR=1).\n\n",
    );

    // EXAMPLES
    out.push_str(&format!("{}EXAMPLES{}\n", s.section, s.reset));
    out.push_str("    1. Inspecting and validating an existing diagram:\n");
    out.push_str(&format!(
        "       {}pkb-excalidraw diagram.excalidraw summary{}\n",
        s.example, s.reset
    ));
    out.push_str(&format!(
        "       {}pkb-excalidraw diagram.excalidraw map{}\n",
        s.example, s.reset
    ));
    out.push_str(&format!(
        "       {}pkb-excalidraw diagram.excalidraw check{}\n",
        s.example, s.reset
    ));
    out.push_str(&format!(
        "       {}pkb-excalidraw diagram.excalidraw overlap{}\n\n",
        s.example, s.reset
    ));

    out.push_str("    2. Adding nodes and connecting them with a labeled arrow:\n");
    out.push_str(&format!("       {}pkb-excalidraw diagram.excalidraw add-node --type rectangle --text \"API Gateway\" --at 100,200 --role primary{}\n", s.example, s.reset));
    out.push_str(&format!("       {}pkb-excalidraw diagram.excalidraw add-node --type rectangle --text \"Auth Service\" --at 360,200 --role secondary{}\n", s.example, s.reset));
    out.push_str(&format!("       {}pkb-excalidraw diagram.excalidraw connect --from r1 --to r2 --label \"Verify Token\" --stroke-style dashed{}\n\n", s.example, s.reset));

    out.push_str("    3. Updating text and resizing container symmetrically:\n");
    out.push_str(&format!(
        "       {}pkb-excalidraw diagram.excalidraw set-text r1 \"API Gateway (v2 Cluster)\"{}\n\n",
        s.example, s.reset
    ));

    out.push_str("    4. Arranging and aligning nodes:\n");
    out.push_str(&format!(
        "       {}pkb-excalidraw diagram.excalidraw align --ids r1,r2,r3 --to top{}\n",
        s.example, s.reset
    ));
    out.push_str(&format!("       {}pkb-excalidraw diagram.excalidraw distribute --ids r1,r2,r3 --to horizontal{}\n\n", s.example, s.reset));

    out.push_str("    5. Executing an atomic batch mutation transaction:\n");
    out.push_str(&format!(
        "       {}cat mutations.json | pkb-excalidraw diagram.excalidraw batch -{}\n\n",
        s.example, s.reset
    ));

    out.push_str("    6. Version snapshotting and recovery:\n");
    out.push_str(&format!(
        "       {}pkb-excalidraw diagram.excalidraw snapshot save checkpoint-pre-cleanup{}\n",
        s.example, s.reset
    ));
    out.push_str(&format!(
        "       {}pkb-excalidraw diagram.excalidraw snapshot list{}\n",
        s.example, s.reset
    ));
    out.push_str(&format!(
        "       {}pkb-excalidraw diagram.excalidraw snapshot restore checkpoint-pre-cleanup{}\n\n",
        s.example, s.reset
    ));

    out.push_str("    7. Exporting to Obsidian Markdown and rendering an SVG:\n");
    out.push_str(&format!(
        "       {}pkb-excalidraw diagram.excalidraw export --out diagram.md --format obsidian{}\n",
        s.example, s.reset
    ));
    out.push_str(&format!("       {}pkb-excalidraw diagram.excalidraw screenshot --out diagram.svg --format svg{}\n\n", s.example, s.reset));

    // EXIT STATUS
    out.push_str(&format!("{}EXIT STATUS{}\n", s.section, s.reset));
    out.push_str(
        "    0    Success; validation checks passed; diffs identical or cleanly computed.\n",
    );
    out.push_str("    1    Error occurred (syntax error, file I/O failure, JSON parse failure,\n");
    out.push_str(
        "         invariant check failure from 'check', AABB overlap detected from 'overlap',\n",
    );
    out.push_str("         or arrow polyline collision detected from 'arrows-check').\n\n");

    // SEE ALSO
    out.push_str(&format!("{}SEE ALSO{}\n", s.section, s.reset));
    out.push_str("    pkb(1), specs/excalidraw-tooling.md, src/excalidraw/README.md\n");

    out
}

pub fn render_subcommand_help(name: &str, styler: &Styler) -> Option<String> {
    let cmd = COMMAND_REGISTRY
        .iter()
        .find(|c| c.name == name || c.aliases.contains(&name))?;
    let s = styler;
    let mut out = String::new();

    // NAME
    out.push_str(&format!("{}NAME{}\n", s.section, s.reset));
    out.push_str(&format!(
        "    {}pkb-excalidraw {}{} - {}\n\n",
        s.cmd, cmd.name, s.reset, cmd.summary
    ));

    // SYNOPSIS
    out.push_str(&format!("{}SYNOPSIS{}\n", s.section, s.reset));
    out.push_str(&format!("    {}\n\n", cmd.synopsis));

    // DESCRIPTION
    out.push_str(&format!("{}DESCRIPTION{}\n", s.section, s.reset));
    out.push_str(&format!("    {}\n\n", cmd.description));

    // OPTIONS
    if !cmd.options.is_empty() {
        out.push_str(&format!("{}OPTIONS{}\n", s.section, s.reset));
        for opt in cmd.options {
            if opt.default != "none" && opt.default != "required" && !opt.default.is_empty() {
                out.push_str(&format!(
                    "    {}{:<24}{} {} (default: {})\n",
                    s.flag, opt.flag, s.reset, opt.description, opt.default
                ));
            } else if opt.default == "required" {
                out.push_str(&format!(
                    "    {}{:<24}{} {} [required]\n",
                    s.flag, opt.flag, s.reset, opt.description
                ));
            } else {
                out.push_str(&format!(
                    "    {}{:<24}{} {}\n",
                    s.flag, opt.flag, s.reset, opt.description
                ));
            }
        }
        out.push('\n');
    }

    // EXAMPLES
    out.push_str(&format!("{}EXAMPLES{}\n", s.section, s.reset));
    out.push_str(&format!("    {}{}{}\n\n", s.example, cmd.example, s.reset));

    // SEE ALSO
    out.push_str(&format!("{}SEE ALSO{}\n", s.section, s.reset));
    out.push_str("    pkb-excalidraw(1), pkb-excalidraw --help\n");

    Some(out)
}

pub fn render_brief_usage(styler: &Styler) -> String {
    let s = styler;
    let mut out = String::new();
    out.push_str(&format!(
        "    {}Usage:{} {}pkb-excalidraw{} [OPTIONS] {}FILE{} {}COMMAND{} [ARGS...]\n",
        s.bold, s.reset, s.cmd, s.reset, s.arg, s.reset, s.cmd, s.reset
    ));
    out.push_str(&format!(
        "           {}pkb-excalidraw{} [OPTIONS] {}COMMAND{} {}FILE{} [ARGS...]\n",
        s.cmd, s.reset, s.cmd, s.reset, s.arg, s.reset
    ));
    out.push_str(&format!(
        "           {}pkb-excalidraw{} {}help{} [COMMAND]\n",
        s.cmd, s.reset, s.arg, s.reset
    ));
    out.push_str(&format!(
        "           {}pkb-excalidraw{} {}--help{} [COMMAND]\n\n",
        s.cmd, s.reset, s.flag, s.reset
    ));

    out.push_str(
        "Token-cheap projections, structural diffs, and mutations for .excalidraw files.\n\n",
    );
    out.push_str(&format!("{}Commands:{}\n", s.bold, s.reset));
    out.push_str(
        "  Projections:     summary, map, nodes, edges, inspect, get, describe, style, query\n",
    );
    out.push_str("  Validation:      check, reindex, overlap, arrows-check\n");
    out.push_str("  Diffing:         diff, struct-diff\n");
    out.push_str(
        "  Mutations:       add-node, update-node, add-text, connect, set-text, fit, move-elem,\n",
    );
    out.push_str("                   delete-elem, update, apply, batch, clear\n");
    out.push_str(
        "  Arrangement:     arrange (align, distribute, group, ungroup, lock, unlock, duplicate)\n",
    );
    out.push_str("  Library:         lib, item\n");
    out.push_str("  Snapshots:       snapshot (save, list, restore)\n");
    out.push_str("  Import/Export:   export, import, screenshot\n");
    out.push_str("  Theme:           theme (export, apply)\n\n");
    out.push_str("Run 'pkb-excalidraw --help' for the complete manual, or 'pkb-excalidraw help <command>' for command details.\n");
    out
}

pub const USAGE: &str = r#"Usage: pkb-excalidraw [OPTIONS] FILE COMMAND [ARGS...]
       pkb-excalidraw [OPTIONS] COMMAND FILE [ARGS...]
       pkb-excalidraw help [COMMAND]
       pkb-excalidraw --help [COMMAND]

Token-cheap projections, structural diffs, and mutations for .excalidraw files.

Commands:
  Projections:     summary, map, nodes, edges, inspect, get, describe, style, query
  Validation:      check, reindex, overlap, arrows-check
  Diffing:         diff, struct-diff
  Mutations:       add-node, update-node, add-text, connect, set-text, fit, move-elem,
                   delete-elem, update, apply, batch, clear
  Arrangement:     arrange (align, distribute, group, ungroup, lock, unlock, duplicate)
  Library:         lib, item
  Snapshots:       snapshot (save, list, restore)
  Import/Export:   export, import, screenshot
  Theme:           theme (export, apply)

Run 'pkb-excalidraw --help' for the complete manual, or 'pkb-excalidraw help <command>' for command details.
"#;

// ============================================================================
// Core Helper Functions & Projections
// ============================================================================

pub fn live(doc: &Value) -> Vec<&Value> {
    doc.get("elements")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|e| {
                    !e.get("isDeleted")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn element_text(e: &Value) -> &str {
    if let Some(orig) = e.get("originalText").and_then(|v| v.as_str()) {
        if !orig.is_empty() {
            return orig;
        }
    }
    if let Some(text) = e.get("text").and_then(|v| v.as_str()) {
        if !text.is_empty() {
            return text;
        }
    }
    ""
}

pub fn label_of(e: &Value, texts: &HashMap<&str, &Value>) -> String {
    if let Some(bound_arr) = e.get("boundElements").and_then(|v| v.as_array()) {
        for b in bound_arr {
            if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                if let Some(id) = b.get("id").and_then(|v| v.as_str()) {
                    if let Some(text_el) = texts.get(id) {
                        return element_text(text_el).replace('\n', " / ");
                    }
                }
            }
        }
    }
    String::new()
}

pub fn extent(els: &[&Value]) -> (f64, f64, f64, f64) {
    if els.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for e in els {
        let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let w = e.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let h = e.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);

        min_x = min_x.min(x).min(x + w);
        max_x = max_x.max(x).max(x + w);
        min_y = min_y.min(y).min(y + h);
        max_y = max_y.max(y).max(y + h);
    }

    if min_x.is_infinite() {
        (0.0, 0.0, 0.0, 0.0)
    } else {
        (min_x, min_y, max_x - min_x, max_y - min_y)
    }
}

pub fn truncate_safe(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

/// Quotes element text for diagnostic output, marking truncation with ellipsis
/// and total character length when `s` exceeds `max_chars`.
pub fn quote_text_for_report(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        format!("{s:?}")
    } else {
        let short = truncate_safe(s, max_chars);
        format!("{short:?}... (truncated, {total} chars total)")
    }
}

/// Normalizes Excalidraw's soft line-wrapping into whitespace-split words,
/// rejoining intra-word hyphen wraps (`"well-\nknown"` -> `"well-known"`) while
/// preserving spaced dashes across line wraps (`"this -\nthat"` -> `["this", "-", "that"]`).
pub fn normalize_wrapped_text(s: &str) -> Vec<String> {
    let normalized_newlines = s.replace("\r\n", "\n");
    let chars: Vec<char> = normalized_newlines.chars().collect();
    let mut rejoined = String::with_capacity(normalized_newlines.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '-' && i + 1 < chars.len() && chars[i + 1] == '\n' {
            let prev_is_word = i > 0 && !chars[i - 1].is_whitespace();
            let next_is_word = i + 2 < chars.len() && !chars[i + 2].is_whitespace();
            if prev_is_word && next_is_word {
                rejoined.push('-');
                i += 2;
                continue;
            }
        }
        rejoined.push(chars[i]);
        i += 1;
    }
    rejoined.split_whitespace().map(str::to_string).collect()
}

fn format_str_list(items: &[&str]) -> String {
    let inner: Vec<String> = items.iter().map(|s| format!("'{s}'")).collect();
    format!("[{}]", inner.join(", "))
}

fn format_str_counter(counts: &[(&str, usize)]) -> String {
    let inner: Vec<String> = counts.iter().map(|(k, v)| format!("'{k}': {v}")).collect();
    format!("{{{}}}", inner.join(", "))
}

fn format_modal_val(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => (if *b { "True" } else { "False" }).to_string(),
        Value::Null => "None".to_string(),
        _ => val.to_string(),
    }
}

fn format_val_counter(counts: &[(&Value, usize)]) -> String {
    let inner: Vec<String> = counts
        .iter()
        .map(|(k, v)| {
            let k_str = match k {
                Value::String(s) => format!("'{s}'"),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => (if *b { "True" } else { "False" }).to_string(),
                Value::Null => "None".to_string(),
                _ => k.to_string(),
            };
            format!("{k_str}: {v}")
        })
        .collect();
    format!("{{{}}}", inner.join(", "))
}

pub fn new_id() -> String {
    let mut rng = rand::rng();
    (0..21)
        .map(|_| {
            let idx = rng.random_range(0..ID_ALPHABET.len());
            ID_ALPHABET[idx] as char
        })
        .collect()
}

// ============================================================================
// Fractional Indices
// ============================================================================
//
// Port of `fractional-indexing` 3.2.0 (the version Excalidraw pins) over the
// base-62 alphabet. A key is an integer part — a head character plus digits,
// where heads `a`..`z` give lengths 2..27 and `Z`..`A` give 2..27 — followed by
// an optional fraction that never ends in the zero digit.

fn order_integer_length(head: u8) -> Result<usize, String> {
    match head {
        b'a'..=b'z' => Ok((head - b'a') as usize + 2),
        b'A'..=b'Z' => Ok((b'Z' - head) as usize + 2),
        _ => Err(format!("invalid order key head: {}", head as char)),
    }
}

fn order_integer_part(key: &str) -> Result<&str, String> {
    let head = *key.as_bytes().first().ok_or("empty order key")?;
    let len = order_integer_length(head)?;
    if !key.is_ascii() || len > key.len() {
        return Err(format!("invalid order key: {key}"));
    }
    Ok(&key[..len])
}

fn smallest_order_integer(digits: &[u8]) -> String {
    let mut s = String::from("A");
    s.extend(std::iter::repeat_n(digits[0] as char, 26));
    s
}

fn validate_order_key_in(key: &str, digits: &[u8]) -> Result<(), String> {
    if key == smallest_order_integer(digits) {
        return Err(format!("invalid order key: {key}"));
    }
    let int_part = order_integer_part(key)?;
    let rest = &key.as_bytes()[1..];
    if !rest.iter().all(|c| digits.contains(c)) {
        return Err(format!("invalid order key: {key}"));
    }
    if key.len() > int_part.len() && key.as_bytes().last() == Some(&digits[0]) {
        return Err(format!("invalid order key: {key}"));
    }
    Ok(())
}

/// Validates an Excalidraw fractional index key (base-62).
pub fn validate_order_key(key: &str) -> Result<(), String> {
    validate_order_key_in(key, INDEX_ALPHABET)
}

fn order_digit(digits: &[u8], c: u8) -> Result<usize, String> {
    digits
        .iter()
        .position(|&d| d == c)
        .ok_or_else(|| format!("invalid order key digit: {}", c as char))
}

fn order_midpoint(a: &[u8], b: Option<&[u8]>, digits: &[u8]) -> Result<Vec<u8>, String> {
    let zero = digits[0];
    if let Some(b) = b {
        if a >= b {
            return Err(format!(
                "{} >= {}",
                String::from_utf8_lossy(a),
                String::from_utf8_lossy(b)
            ));
        }
    }
    if a.last() == Some(&zero) || b.and_then(|b| b.last()) == Some(&zero) {
        return Err("trailing zero".to_string());
    }
    if let Some(b) = b {
        // Strip the longest common prefix, padding `a` with zeros.
        let mut n = 0;
        while n < b.len() && a.get(n).copied().unwrap_or(zero) == b[n] {
            n += 1;
        }
        if n > 0 {
            let mut out = b[..n].to_vec();
            let a_rest: &[u8] = if n < a.len() { &a[n..] } else { &[] };
            out.extend(order_midpoint(a_rest, Some(&b[n..]), digits)?);
            return Ok(out);
        }
    }
    let digit_a = match a.first() {
        Some(&c) => order_digit(digits, c)?,
        None => 0,
    };
    let digit_b = match b {
        Some(b) => order_digit(digits, *b.first().ok_or("empty upper bound")?)?,
        None => digits.len(),
    };
    if digit_b > digit_a + 1 {
        Ok(vec![digits[(digit_a + digit_b).div_ceil(2)]])
    } else if let Some(b) = b.filter(|b| b.len() > 1) {
        Ok(vec![b[0]])
    } else {
        let a_rest: &[u8] = if a.is_empty() { &[] } else { &a[1..] };
        let mut out = vec![digits[digit_a]];
        out.extend(order_midpoint(a_rest, None, digits)?);
        Ok(out)
    }
}

fn validate_order_integer(int: &str) -> Result<(), String> {
    let head = *int.as_bytes().first().ok_or("empty integer part")?;
    if int.len() != order_integer_length(head)? {
        return Err(format!("invalid integer part of order key: {int}"));
    }
    Ok(())
}

fn increment_order_integer(x: &str, digits: &[u8]) -> Result<Option<String>, String> {
    validate_order_integer(x)?;
    let head = x.as_bytes()[0];
    let mut digs = x.as_bytes()[1..].to_vec();
    let mut carry = true;
    for d in digs.iter_mut().rev() {
        let next = order_digit(digits, *d)? + 1;
        if next == digits.len() {
            *d = digits[0];
        } else {
            *d = digits[next];
            carry = false;
            break;
        }
    }
    if !carry {
        let mut out = vec![head];
        out.extend(digs);
        return Ok(Some(String::from_utf8_lossy(&out).into_owned()));
    }
    if head == b'Z' {
        return Ok(Some(format!("a{}", digits[0] as char)));
    }
    if head == b'z' {
        return Ok(None);
    }
    let h = head + 1;
    if h > b'a' {
        digs.push(digits[0]);
    } else {
        digs.pop();
    }
    let mut out = vec![h];
    out.extend(digs);
    Ok(Some(String::from_utf8_lossy(&out).into_owned()))
}

fn decrement_order_integer(x: &str, digits: &[u8]) -> Result<Option<String>, String> {
    validate_order_integer(x)?;
    let head = x.as_bytes()[0];
    let last = *digits.last().unwrap();
    let mut digs = x.as_bytes()[1..].to_vec();
    let mut borrow = true;
    for d in digs.iter_mut().rev() {
        let pos = order_digit(digits, *d)?;
        if pos == 0 {
            *d = last;
        } else {
            *d = digits[pos - 1];
            borrow = false;
            break;
        }
    }
    if !borrow {
        let mut out = vec![head];
        out.extend(digs);
        return Ok(Some(String::from_utf8_lossy(&out).into_owned()));
    }
    if head == b'a' {
        return Ok(Some(format!("Z{}", last as char)));
    }
    if head == b'A' {
        return Ok(None);
    }
    let h = head - 1;
    if h < b'Z' {
        digs.push(last);
    } else {
        digs.pop();
    }
    let mut out = vec![h];
    out.extend(digs);
    Ok(Some(String::from_utf8_lossy(&out).into_owned()))
}

fn generate_key_between_in(
    a: Option<&str>,
    b: Option<&str>,
    digits: &[u8],
) -> Result<String, String> {
    if let Some(a) = a {
        validate_order_key_in(a, digits)?;
    }
    if let Some(b) = b {
        validate_order_key_in(b, digits)?;
    }
    let concat = |int: &str, frac: Vec<u8>| format!("{int}{}", String::from_utf8_lossy(&frac));
    match (a, b) {
        (Some(a), Some(b)) if a >= b => Err(format!("{a} >= {b}")),
        (None, None) => Ok(format!("a{}", digits[0] as char)),
        (None, Some(b)) => {
            let ib = order_integer_part(b)?;
            let fb = &b.as_bytes()[ib.len()..];
            if ib == smallest_order_integer(digits) {
                return Ok(concat(ib, order_midpoint(&[], Some(fb), digits)?));
            }
            if ib < b {
                return Ok(ib.to_string());
            }
            decrement_order_integer(ib, digits)?
                .ok_or_else(|| "cannot decrement any more".to_string())
        }
        (Some(a), None) => {
            let ia = order_integer_part(a)?;
            let fa = &a.as_bytes()[ia.len()..];
            match increment_order_integer(ia, digits)? {
                Some(i) => Ok(i),
                None => Ok(concat(ia, order_midpoint(fa, None, digits)?)),
            }
        }
        (Some(a), Some(b)) => {
            let ia = order_integer_part(a)?;
            let fa = &a.as_bytes()[ia.len()..];
            let ib = order_integer_part(b)?;
            let fb = &b.as_bytes()[ib.len()..];
            if ia == ib {
                return Ok(concat(ia, order_midpoint(fa, Some(fb), digits)?));
            }
            let i = increment_order_integer(ia, digits)?
                .ok_or_else(|| "cannot increment any more".to_string())?;
            if i.as_str() < b {
                Ok(i)
            } else {
                Ok(concat(ia, order_midpoint(fa, None, digits)?))
            }
        }
    }
}

fn generate_n_keys_between_in(
    a: Option<&str>,
    b: Option<&str>,
    n: usize,
    digits: &[u8],
) -> Result<Vec<String>, String> {
    match n {
        0 => return Ok(Vec::new()),
        1 => return Ok(vec![generate_key_between_in(a, b, digits)?]),
        _ => {}
    }
    if b.is_none() {
        let mut c = generate_key_between_in(a, b, digits)?;
        let mut out = Vec::with_capacity(n);
        for _ in 1..n {
            let next = generate_key_between_in(Some(&c), b, digits)?;
            out.push(std::mem::replace(&mut c, next));
        }
        out.push(c);
        return Ok(out);
    }
    if a.is_none() {
        let mut c = generate_key_between_in(a, b, digits)?;
        let mut out = Vec::with_capacity(n);
        for _ in 1..n {
            let next = generate_key_between_in(a, Some(&c), digits)?;
            out.push(std::mem::replace(&mut c, next));
        }
        out.push(c);
        out.reverse();
        return Ok(out);
    }
    let mid = n / 2;
    let c = generate_key_between_in(a, b, digits)?;
    let mut out = generate_n_keys_between_in(a, Some(&c), mid, digits)?;
    let upper = generate_n_keys_between_in(Some(&c), b, n - mid - 1, digits)?;
    out.push(c);
    out.extend(upper);
    Ok(out)
}

/// Excalidraw-compatible `generateKeyBetween` over the base-62 alphabet.
pub fn generate_key_between(a: Option<&str>, b: Option<&str>) -> Result<String, String> {
    generate_key_between_in(a, b, INDEX_ALPHABET)
}

/// Excalidraw-compatible `generateNKeysBetween` over the base-62 alphabet.
pub fn generate_n_keys_between(
    a: Option<&str>,
    b: Option<&str>,
    n: usize,
) -> Result<Vec<String>, String> {
    generate_n_keys_between_in(a, b, n, INDEX_ALPHABET)
}

/// Mints `count` strictly increasing keys after `after` (empty: from the start).
/// A malformed `after` is stepped past via its integer part, which still sorts
/// above it; an `after` with no readable integer part is an error.
pub fn mint_indices(after: &str, count: usize) -> Result<Vec<String>, String> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let first = if after.is_empty() {
        generate_key_between(None, None)?
    } else if validate_order_key(after).is_ok() {
        generate_key_between(Some(after), None)?
    } else {
        let int_part = order_integer_part(after)
            .map_err(|e| format!("cannot mint indices after {after:?}: {e}"))?;
        increment_order_integer(int_part, INDEX_ALPHABET)?
            .ok_or_else(|| format!("cannot mint indices after {after:?}: index space exhausted"))?
    };
    let mut res = vec![first];
    res.extend(generate_n_keys_between(Some(&res[0]), None, count - 1)?);
    Ok(res)
}

/// Highest index key in the scene, deleted elements included: Excalidraw keeps
/// them in the same ordering, so new keys must sort above them too.
pub fn max_index_of(doc: &Value) -> String {
    doc.get("elements")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("index").and_then(|v| v.as_str()))
        .filter(|s| !s.is_empty())
        .max()
        .unwrap_or("a0")
        .to_string()
}

/// Re-keys elements whose index is malformed, missing, duplicate, or out of order,
/// preserving array order: each non-monotonic or invalid run gets fresh keys between
/// its enclosing monotonic well-formed neighbours. Returns the number re-keyed.
pub fn repair_malformed_indices(elements: &mut [Value]) -> Result<usize, String> {
    let keys: Vec<Option<String>> = elements
        .iter()
        .map(|e| e.get("index").and_then(|v| v.as_str()).map(str::to_string))
        .collect();
    let mut keep = vec![false; keys.len()];
    let mut prev_valid: Option<&str> = None;
    for (i, k_opt) in keys.iter().enumerate() {
        if let Some(k) = k_opt.as_deref() {
            if !k.is_empty()
                && validate_order_key(k).is_ok()
                && prev_valid.map(|p| p < k).unwrap_or(true)
            {
                keep[i] = true;
                prev_valid = Some(k);
            }
        }
    }

    let mut repaired = 0;
    let mut i = 0;
    while i < keys.len() {
        if keep[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < keys.len() && !keep[i] {
            i += 1;
        }
        let lower = (0..start)
            .rev()
            .find(|&idx| keep[idx])
            .and_then(|idx| keys[idx].as_deref());
        let upper = (i..keys.len())
            .find(|&idx| keep[idx])
            .and_then(|idx| keys[idx].as_deref());
        let fresh = generate_n_keys_between(lower, upper, i - start)
            .map_err(|e| format!("cannot re-key malformed indices: {e}"))?;
        for (e, k) in elements[start..i].iter_mut().zip(fresh) {
            e["index"] = Value::String(k);
        }
        repaired += i - start;
    }
    Ok(repaired)
}

/// Repairs malformed or out-of-order fractional index keys in `doc["elements"]`.
pub fn cmd_reindex(doc: &mut Value) -> Result<usize, String> {
    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;
    repair_malformed_indices(elements)
}

// ============================================================================
// Font Metrics & Geometry
// ============================================================================

pub fn compute_text_dimensions(text: &str, font_size: f64) -> (f64, f64) {
    let lines: Vec<&str> = text.split('\n').collect();
    let max_chars = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    // Virgil font metric: char width ~ 0.56 * font_size
    let width = (max_chars as f64 * font_size * 0.56).max(20.0);
    // Line height 1.25
    let line_height = font_size * 1.25;
    let height = (lines.len() as f64 * line_height).max(line_height);
    (width, height)
}

/// Excalidraw's `FIXED_BINDING_DISTANCE`: clearance between a bound arrow's
/// endpoint and the outline of the shape it is bound to.
pub const ARROW_BINDING_GAP: f64 = 5.0;

/// Distance from the centre of `elem` along the unit direction `(ux, uy)` to its
/// outline grown by `gap` — the outline Excalidraw intersects when it places a
/// bound arrow endpoint (`intersectElementWithLineSegment(element, line, gap)`).
/// Ellipses and diamonds grow each semi-axis by `gap`; anything else is treated
/// as its rectangle. Honours the element's rotation.
pub fn center_to_outline(elem: &Value, ux: f64, uy: f64, gap: f64) -> f64 {
    let num = |k: &str| elem.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let a = num("width").abs() / 2.0 + gap;
    let b = num("height").abs() / 2.0 + gap;
    let (sin, cos) = (-num("angle")).sin_cos();
    let lx = (ux * cos - uy * sin).abs();
    let ly = (ux * sin + uy * cos).abs();
    match elem.get("type").and_then(|v| v.as_str()) {
        Some("ellipse") => 1.0 / ((lx / a).powi(2) + (ly / b).powi(2)).sqrt(),
        Some("diamond") => 1.0 / (lx / a + ly / b),
        _ => {
            let tx = if lx > 0.0 { a / lx } else { f64::INFINITY };
            let ty = if ly > 0.0 { b / ly } else { f64::INFINITY };
            tx.min(ty)
        }
    }
}

/// Endpoints of a straight arrow from `from` to `to` along the centre line,
/// each trimmed to its shape's outline plus [`ARROW_BINDING_GAP`]. Returns
/// `(start, end, gap)`. When the grown outlines meet or overlap there is no
/// segment between them, so the endpoints fall back to the centres with gap 0,
/// which is how Excalidraw reads a binding that points straight at its focus.
pub fn trimmed_arrow_endpoints(from: &Value, to: &Value) -> ((f64, f64), (f64, f64), f64) {
    let center = |e: &Value| {
        let num = |k: &str| e.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
        (
            num("x") + num("width") / 2.0,
            num("y") + num("height") / 2.0,
        )
    };
    let c1 = center(from);
    let c2 = center(to);
    let (dx, dy) = (c2.0 - c1.0, c2.1 - c1.1);
    let dist = dx.hypot(dy);
    if dist > 0.0 {
        let (ux, uy) = (dx / dist, dy / dist);
        let t1 = center_to_outline(from, ux, uy, ARROW_BINDING_GAP);
        let t2 = center_to_outline(to, -ux, -uy, ARROW_BINDING_GAP);
        if t1 + t2 < dist {
            let start = (c1.0 + ux * t1, c1.1 + uy * t1);
            let end = (c2.0 - ux * t2, c2.1 - uy * t2);
            return (start, end, ARROW_BINDING_GAP);
        }
    }
    (c1, c2, 0.0)
}

/// Computes `(width, height)` as the bounding-box extent of a `points` array
/// containing at least two `[x, y]` points (as Excalidraw defines linear element bounds).
pub fn points_bounding_box(points: &[Value]) -> Option<(f64, f64)> {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut count = 0usize;
    for p in points {
        let (px, py) = if let Some(arr) = p.as_array() {
            if arr.len() < 2 {
                continue;
            }
            (arr[0].as_f64()?, arr[1].as_f64()?)
        } else if let Some(obj) = p.as_object() {
            (
                obj.get("x").and_then(|v| v.as_f64())?,
                obj.get("y").and_then(|v| v.as_f64())?,
            )
        } else {
            continue;
        };
        min_x = min_x.min(px);
        max_x = max_x.max(px);
        min_y = min_y.min(py);
        max_y = max_y.max(py);
        count += 1;
    }
    if count >= 2 {
        Some((max_x - min_x, max_y - min_y))
    } else {
        None
    }
}

/// Updates an element's `width` and `height` from its `points` bounding box when present.
pub fn recompute_points_dimensions(el: &mut Value) {
    if let Some((w, h)) = el
        .get("points")
        .and_then(|v| v.as_array())
        .and_then(|pts| points_bounding_box(pts))
    {
        el["width"] = json!(w);
        el["height"] = json!(h);
    }
}

/// Repairs stale `width`/`height` on live `arrow`/`line` elements whose dimensions
/// disagree with their `points` bounding box by more than 1.0 px.
pub fn repair_points_dimensions(doc: &mut Value) -> usize {
    let Some(elements) = doc.get_mut("elements").and_then(|v| v.as_array_mut()) else {
        return 0;
    };
    let mut repaired = 0usize;
    for el in elements.iter_mut() {
        if el
            .get("isDeleted")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            continue;
        }
        let e_type = el.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if e_type != "arrow" && e_type != "line" {
            continue;
        }
        let Some((bw, bh)) = el
            .get("points")
            .and_then(|v| v.as_array())
            .and_then(|pts| points_bounding_box(pts))
        else {
            continue;
        };
        let w = el.get("width").and_then(|v| v.as_f64()).unwrap_or(f64::NAN);
        let h = el
            .get("height")
            .and_then(|v| v.as_f64())
            .unwrap_or(f64::NAN);
        if !w.is_finite() || !h.is_finite() || (w - bw).abs() > 1.0 || (h - bh).abs() > 1.0 {
            el["width"] = json!(bw);
            el["height"] = json!(bh);
            repaired += 1;
        }
    }
    repaired
}

pub fn ccw(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> f64 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

pub fn segments_intersect(p1: (f64, f64), p2: (f64, f64), p3: (f64, f64), p4: (f64, f64)) -> bool {
    let d1 = ccw(p3, p4, p1);
    let d2 = ccw(p3, p4, p2);
    let d3 = ccw(p1, p2, p3);
    let d4 = ccw(p1, p2, p4);

    ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
}

pub fn point_in_rect(p: (f64, f64), r: (f64, f64, f64, f64)) -> bool {
    p.0 >= r.0 && p.0 <= r.0 + r.2 && p.1 >= r.1 && p.1 <= r.1 + r.3
}

pub fn segment_intersects_rect(p1: (f64, f64), p2: (f64, f64), r: (f64, f64, f64, f64)) -> bool {
    let (rx, ry, rw, rh) = r;
    if rw <= 0.0 || rh <= 0.0 {
        return false;
    }

    // Midpoint check if segment is fully inside
    let mid = ((p1.0 + p2.0) / 2.0, (p1.1 + p2.1) / 2.0);
    if point_in_rect(mid, r) {
        return true;
    }

    let top_l = (rx, ry);
    let top_r = (rx + rw, ry);
    let bot_l = (rx, ry + rh);
    let bot_r = (rx + rw, ry + rh);

    segments_intersect(p1, p2, top_l, top_r)
        || segments_intersect(p1, p2, top_r, bot_r)
        || segments_intersect(p1, p2, bot_r, bot_l)
        || segments_intersect(p1, p2, bot_l, top_l)
}

pub fn rects_overlap(r1: (f64, f64, f64, f64), r2: (f64, f64, f64, f64)) -> bool {
    let (x1, y1, w1, h1) = r1;
    let (x2, y2, w2, h2) = r2;
    x1 < x2 + w2 && x1 + w1 > x2 && y1 < y2 + h2 && y1 + h1 > y2
}

pub fn rect_contains(outer: (f64, f64, f64, f64), inner: (f64, f64, f64, f64)) -> bool {
    outer.0 <= inner.0
        && outer.1 <= inner.1
        && outer.0 + outer.2 >= inner.0 + inner.2
        && outer.1 + outer.3 >= inner.1 + inner.3
}

// ============================================================================
// Theme Definition
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Theme {
    pub name: String,
    pub font_family: i64,
    pub roughness: i64,
    pub fill_style: String,
    pub stroke_color: String,
    pub text_color: String,
    pub roles: HashMap<String, String>,
}

impl Theme {
    pub fn default_retro() -> Self {
        let mut roles = HashMap::new();
        roles.insert("emphasis".to_string(), "#c9b458".to_string());
        roles.insert("success".to_string(), "#8fbc8f".to_string());
        roles.insert("info".to_string(), "#7a9fbf".to_string());
        roles.insert("warning".to_string(), "#ffa500".to_string());
        roles.insert("error".to_string(), "#ff6666".to_string());
        roles.insert("surface".to_string(), "#252525".to_string());
        roles.insert("muted".to_string(), "#888888".to_string());

        Theme {
            name: "retro-terminal".to_string(),
            font_family: 1,
            roughness: 2,
            fill_style: "hachure".to_string(),
            stroke_color: "#404040".to_string(),
            text_color: "#1a1a1a".to_string(),
            roles,
        }
    }

    pub fn color_for_role(&self, role: &str) -> Option<String> {
        self.roles.get(role).cloned()
    }
}

// ============================================================================
// Logical Nodes & Edges
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct LogicalNode {
    pub id: String,
    pub elem_type: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub angle: f64,
    pub label: String,
    pub role: String,
    pub text_id: Option<String>,
}

fn rotated_rect_contains(outer: &LogicalNode, inner: &LogicalNode) -> bool {
    let (outer_cx, outer_cy) = (outer.x + outer.width / 2.0, outer.y + outer.height / 2.0);
    let (inner_cx, inner_cy) = (inner.x + inner.width / 2.0, inner.y + inner.height / 2.0);
    let (outer_sin, outer_cos) = outer.angle.sin_cos();
    let (inner_sin, inner_cos) = inner.angle.sin_cos();
    let tolerance = f64::EPSILON
        * 16.0
        * outer
            .width
            .abs()
            .max(outer.height.abs())
            .max(inner.width.abs())
            .max(inner.height.abs())
            .max(1.0);

    [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)]
        .iter()
        .all(|&(sx, sy)| {
            let corner_x =
                inner_cx + sx * inner.width / 2.0 * inner_cos - sy * inner.height / 2.0 * inner_sin;
            let corner_y =
                inner_cy + sx * inner.width / 2.0 * inner_sin + sy * inner.height / 2.0 * inner_cos;
            let dx = corner_x - outer_cx;
            let dy = corner_y - outer_cy;
            let local_x = dx * outer_cos + dy * outer_sin;
            let local_y = -dx * outer_sin + dy * outer_cos;

            local_x.abs() <= outer.width / 2.0 + tolerance
                && local_y.abs() <= outer.height / 2.0 + tolerance
        })
}

fn has_arrowhead(e: &Value, field: &str) -> bool {
    matches!(
        e.get(field).and_then(|v| v.as_str()),
        Some(s) if !s.is_empty() && s != "none"
    )
}

/// Derive logical edge endpoints and bidirectionality from `startArrowhead`/`endArrowhead`.
/// Arrowheads, not bindings, determine direction:
/// - both arrowheads -> `(start, end, true)` (bidirectional)
/// - start-only arrowhead -> `(end, start, false)` (points at binding source)
/// - end-only or neither -> `(start, end, false)`
fn arrow_direction<'a>(e: &'a Value, start: &'a str, end: &'a str) -> (&'a str, &'a str, bool) {
    let has_start = has_arrowhead(e, "startArrowhead");
    let has_end = has_arrowhead(e, "endArrowhead");
    match (has_start, has_end) {
        (true, true) => (start, end, true),
        (true, false) => (end, start, false),
        (false, true) | (false, false) => (start, end, false),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogicalEdge {
    pub id: String,
    pub from_id: String,
    pub to_id: String,
    pub bidirectional: bool,
    pub label: String,
    pub text_id: Option<String>,
}

impl LogicalEdge {
    pub fn arrow_op(&self) -> &'static str {
        if self.bidirectional {
            "<->"
        } else {
            "->"
        }
    }
}

pub fn get_logical_nodes_and_edges(doc: &Value) -> (Vec<LogicalNode>, Vec<LogicalEdge>) {
    let els = live(doc);
    let mut texts: HashMap<&str, &Value> = HashMap::new();
    for e in &els {
        if e.get("type").and_then(|v| v.as_str()) == Some("text") {
            if let Some(id) = e.get("id").and_then(|v| v.as_str()) {
                texts.insert(id, e);
            }
        }
    }

    let mut nodes = Vec::new();
    let mut edges = Vec::new();

    for e in &els {
        let e_type = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let id = e
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let container_id = e.get("containerId").and_then(|v| v.as_str()).unwrap_or("");

        if e_type == "text" && !container_id.is_empty() {
            // Container-bound text is folded into container node or arrow edge
            continue;
        }

        if e_type == "arrow" {
            let s = e
                .get("startBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("-")
                .to_string();
            let t = e
                .get("endBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("-")
                .to_string();

            let mut label = String::new();
            let mut text_id = None;
            if let Some(bound_arr) = e.get("boundElements").and_then(|v| v.as_array()) {
                for b in bound_arr {
                    if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                        if let Some(bid) = b.get("id").and_then(|v| v.as_str()) {
                            if let Some(text_el) = texts.get(bid) {
                                label = element_text(text_el).to_string();
                                text_id = Some(bid.to_string());
                                break;
                            }
                        }
                    }
                }
            }

            let (from_id, to_id, bidirectional) = arrow_direction(e, &s, &t);

            edges.push(LogicalEdge {
                id,
                from_id: from_id.to_string(),
                to_id: to_id.to_string(),
                bidirectional,
                label,
                text_id,
            });
        } else {
            let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let width = e.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let height = e.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let angle = e.get("angle").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let role = e
                .get("customData")
                .and_then(|v| v.get("role"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            let mut label = String::new();
            let mut text_id = None;

            if e_type == "text" {
                label = element_text(e).to_string();
            } else if let Some(bound_arr) = e.get("boundElements").and_then(|v| v.as_array()) {
                for b in bound_arr {
                    if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                        if let Some(bid) = b.get("id").and_then(|v| v.as_str()) {
                            if let Some(text_el) = texts.get(bid) {
                                label = element_text(text_el).to_string();
                                text_id = Some(bid.to_string());
                                break;
                            }
                        }
                    }
                }
            }

            nodes.push(LogicalNode {
                id,
                elem_type: e_type.to_string(),
                x,
                y,
                width,
                height,
                angle,
                label,
                role,
                text_id,
            });
        }
    }

    (nodes, edges)
}

// ============================================================================
// Atomic File Safety & Check Verification
// ============================================================================

pub fn is_obsidian_excalidraw_md(content: &str) -> bool {
    let trimmed = content.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return false;
    }
    content.contains("# Excalidraw Data") || content.contains("excalidraw-plugin:")
}

pub fn extract_scene_json_from_obsidian_md(md: &str) -> Result<String, String> {
    if let Some(drawing_idx) = md.find("## Drawing").or_else(|| md.find("# Drawing")) {
        let after_drawing = &md[drawing_idx..];
        if let Some(fence_start) = after_drawing.find("```") {
            let after_fence = &after_drawing[fence_start + 3..];
            if let Some(newline_pos) = after_fence.find('\n') {
                let json_content = &after_fence[newline_pos + 1..];
                if let Some(end_fence) = json_content
                    .find("\n```")
                    .or_else(|| json_content.find("\r\n```"))
                {
                    let raw_json = json_content[..end_fence].trim();
                    return Ok(raw_json.to_string());
                }
            }
        }
    }
    Err("No Drawing code block found in Obsidian Excalidraw file".to_string())
}

pub fn wrap_scene_as_obsidian_md(scene: &Value) -> Result<String, String> {
    let elements = scene
        .get("elements")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Not an Excalidraw scene: missing elements array".to_string())?;

    let mut text_entries = Vec::new();
    for el in elements {
        let is_deleted = el
            .get("isDeleted")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if is_deleted {
            continue;
        }
        let elem_type = el.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if elem_type == "text" {
            let id = el.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let raw_text = el
                .get("originalText")
                .or_else(|| el.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !raw_text.is_empty() && !id.is_empty() {
                text_entries.push(format!("{} ^{}", raw_text, id));
            }
        }
    }

    let text_section = if text_entries.is_empty() {
        String::new()
    } else {
        format!("{}\n", text_entries.join("\n\n"))
    };

    let json_str = serde_json::to_string_pretty(scene).map_err(|e| e.to_string())?;

    Ok(format!(
        "---\n\nexcalidraw-plugin: parsed\ntags: [excalidraw]\n\n---\n==⚠  Switch to EXCALIDRAW VIEW in the MORE OPTIONS menu of this document. ⚠==\n\n\n# Excalidraw Data\n## Text Elements\n{}%%\n## Drawing\n```json\n{}\n```\n%%\n",
        text_section, json_str
    ))
}

pub fn atomic_save(file_path: &str, doc: &mut Value) -> Result<(), String> {
    atomic_save_ex(file_path, doc, false)
}

pub fn atomic_save_ex(
    file_path: &str,
    doc: &mut Value,
    force_obsidian: bool,
) -> Result<(), String> {
    // 1. Maintain array sort order: elements.sort_by_key(|e| e.index)
    if let Some(arr) = doc.get_mut("elements").and_then(|v| v.as_array_mut()) {
        arr.sort_by(|a, b| {
            let idx_a = a.get("index").and_then(|v| v.as_str()).unwrap_or("");
            let idx_b = b.get("index").and_then(|v| v.as_str()).unwrap_or("");
            idx_a.cmp(idx_b)
        });
    }

    // 2. Validate structural integrity
    if let Err(fails) = cmd_check(doc) {
        return Err(format!(
            "Validation failed before save:\n  {}",
            fails.join("\n  ")
        ));
    }

    // 3. Write to temporary file in same directory (.tmp.<pid>.<rand>)
    let path = std::path::Path::new(file_path);
    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let mut rng = rand::rng();
    let rand_val: u64 = rng.random();
    let pid = std::process::id();
    let temp_name = format!(".tmp.{}.{}", pid, rand_val);
    let temp_path = parent.join(temp_name);

    let is_obsidian = force_obsidian || file_path.ends_with(".md");
    let content = if is_obsidian {
        wrap_scene_as_obsidian_md(doc)?
    } else {
        serde_json::to_string_pretty(doc).map_err(|e| e.to_string())?
    };

    fs::write(&temp_path, content)
        .map_err(|e| format!("failed to write temp file {:?}: {}", temp_path, e))?;

    // 4. Atomically rename
    fs::rename(&temp_path, path).map_err(|e| {
        let _ = fs::remove_file(&temp_path);
        format!(
            "failed to atomically rename {:?} to {:?}: {}",
            temp_path, path, e
        )
    })?;

    Ok(())
}

// ============================================================================
// CRUD Mutations
// ============================================================================

pub const STROKE_STYLES: [&str; 3] = ["solid", "dashed", "dotted"];

pub fn validate_stroke_style(style: &str) -> Result<(), String> {
    if STROKE_STYLES.contains(&style) {
        Ok(())
    } else {
        Err(format!(
            "invalid stroke style {style:?}; expected one of: {}",
            STROKE_STYLES.join(", ")
        ))
    }
}

pub fn mutate_set_stroke_style(
    doc: &mut Value,
    target_id: &str,
    stroke_style: &str,
) -> Result<(), String> {
    validate_stroke_style(stroke_style)?;
    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or("no elements array")?;
    let elem = elements
        .iter_mut()
        .find(|e| {
            e.get("id").and_then(|v| v.as_str()) == Some(target_id)
                && !e
                    .get("isDeleted")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
        })
        .ok_or_else(|| format!("element {target_id} not found"))?;
    elem["strokeStyle"] = json!(stroke_style);
    Ok(())
}

pub fn mutate_update_node(
    doc: &mut Value,
    target_id: &str,
    angle: Option<f64>,
    roughness: Option<f64>,
    fill_style: Option<&str>,
    stroke_style: Option<&str>,
    preset: Option<&str>,
) -> Result<(), String> {
    if let Some(ss) = stroke_style {
        validate_stroke_style(ss)?;
    }
    let mut style = None;
    if let Some(p) = preset {
        style = Some(mem::excalidraw::schema::node_preset_style(p));
    }

    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or("no elements array")?;

    let mut found = false;
    for elem in elements.iter_mut() {
        if elem.get("id").and_then(|v| v.as_str()) == Some(target_id) {
            found = true;

            // Apply preset properties FIRST
            if let Some(s) = &style {
                elem["strokeColor"] = serde_json::json!(s.stroke_color);
                elem["backgroundColor"] = serde_json::json!(s.bg_color);
                elem["fillStyle"] = serde_json::json!(s.fill_style);
                elem["strokeStyle"] = serde_json::json!(s.stroke_style);
                elem["opacity"] = serde_json::json!(s.opacity);
                elem["roundness"] = serde_json::json!({ "type": 3 });
                if preset == Some("zone") {
                    elem["roughness"] = serde_json::json!(1.0);
                } else {
                    elem["roughness"] = serde_json::json!(2.0);
                }
            }

            // Apply explicit arguments SECOND (overriding presets if passed)
            if let Some(a) = angle {
                elem["angle"] = serde_json::json!(a);
            }
            if let Some(r) = roughness {
                elem["roughness"] = serde_json::json!(r);
            }
            if let Some(fs) = fill_style {
                elem["fillStyle"] = serde_json::json!(fs);
            }
            if let Some(ss) = stroke_style {
                elem["strokeStyle"] = serde_json::json!(ss);
            }

            break;
        }
    }

    if !found {
        return Err(format!("node {} not found", target_id));
    }

    Ok(())
}

pub fn mutate_add_node(
    doc: &mut Value,
    elem_type: &str,
    text: &str,
    at: Option<(f64, f64)>,
    size: Option<(f64, f64)>,
    role: Option<&str>,
    color: Option<&str>,
    theme: Option<&Theme>,
    custom_id: Option<&str>,
    angle: Option<f64>,
    roughness: Option<f64>,
    fill_style: Option<&str>,
    stroke_style: Option<&str>,
    preset: Option<&str>,
) -> Result<(String, String), String> {
    if let Some(ss) = stroke_style {
        validate_stroke_style(ss)?;
    }
    let max_idx = max_index_of(doc);
    let minted = mint_indices(&max_idx, 2)?;
    let shape_index = &minted[0];
    let text_index = &minted[1];

    let shape_id = if let Some(cid) = custom_id {
        if live(doc)
            .iter()
            .any(|e| e.get("id").and_then(|v| v.as_str()) == Some(cid))
        {
            return Err(format!("element with id {cid:?} already exists"));
        }
        cid.to_string()
    } else {
        new_id()
    };
    let text_id = new_id();

    let font_size = 20.0;
    let (tw, th) = compute_text_dimensions(text, font_size);

    let pad_x = 40.0;
    let pad_y = 30.0;

    let (bw, bh) = match size {
        Some((w, h)) => (w.max(tw + 10.0), h.max(th + 10.0)),
        None => ((tw + pad_x).max(100.0), (th + pad_y).max(50.0)),
    };

    let (x, y) = at.unwrap_or((100.0, 100.0));
    let tx = x + (bw - tw) / 2.0;
    let ty = y + (bh - th) / 2.0;

    let default_theme = Theme::default_retro();
    let th_ref = theme.unwrap_or(&default_theme);

    let mut bg_color = "transparent".to_string();
    let mut applied_stroke_color = th_ref.stroke_color.clone();
    let mut applied_fill_style = th_ref.fill_style.clone();
    let mut applied_roughness = th_ref.roughness as f64;

    if let Some(p) = preset {
        let style = mem::excalidraw::schema::node_preset_style(p);
        bg_color = style.bg_color.to_string();
        applied_stroke_color = style.stroke_color.to_string();
        applied_fill_style = style.fill_style.to_string();
        if p == "sticky" {
            applied_roughness = 2.0;
        }
    } else if let Some(c) = color {
        bg_color = c.to_string();
    } else if let Some(r) = role {
        bg_color = th_ref
            .color_for_role(r)
            .unwrap_or_else(|| "transparent".to_string());
    }

    if let Some(fs) = fill_style {
        applied_fill_style = fs.to_string();
    }
    if let Some(r) = roughness {
        applied_roughness = r;
    }
    let applied_angle = angle.unwrap_or(0.0);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    let mut rng = rand::rng();
    let seed1: i32 = rng.random_range(1..=i32::MAX);
    let nonce1: i32 = rng.random_range(1..=i32::MAX);
    let seed2: i32 = rng.random_range(1..=i32::MAX);
    let nonce2: i32 = rng.random_range(1..=i32::MAX);

    let mut shape_json = json!({
        "id": shape_id,
        "type": elem_type,
        "x": x,
        "y": y,
        "width": bw,
        "height": bh,
        "angle": applied_angle,
        "strokeColor": applied_stroke_color,
        "backgroundColor": bg_color,
        "fillStyle": applied_fill_style,
        "strokeWidth": 2,
        "strokeStyle": stroke_style.unwrap_or("solid"),
        "roughness": applied_roughness,
        "opacity": 100,
        "groupIds": [],
        "frameId": null,
        "index": shape_index,
        "roundness": if elem_type == "rectangle" { json!({ "type": 3 }) } else { json!(null) },
        "seed": seed1,
        "version": 1,
        "versionNonce": nonce1,
        "isDeleted": false,
        "boundElements": [
            { "id": text_id, "type": "text" }
        ],
        "updated": stamp,
        "link": null,
        "locked": false
    });

    if let Some(r) = role {
        shape_json["customData"] = json!({ "role": r });
    }

    let text_json = json!({
        "id": text_id,
        "type": "text",
        "x": tx,
        "y": ty,
        "width": tw,
        "height": th,
        "angle": 0,
        "strokeColor": th_ref.text_color,
        "backgroundColor": "transparent",
        "fillStyle": th_ref.fill_style,
        "strokeWidth": 1,
        "strokeStyle": "solid",
        "roughness": 1,
        "opacity": 100,
        "groupIds": [],
        "frameId": null,
        "index": text_index,
        "roundness": null,
        "seed": seed2,
        "version": 1,
        "versionNonce": nonce2,
        "isDeleted": false,
        "boundElements": null,
        "updated": stamp,
        "link": null,
        "locked": false,
        "text": text,
        "originalText": text,
        "fontSize": font_size,
        "fontFamily": th_ref.font_family,
        "textAlign": "center",
        "verticalAlign": "middle",
        "containerId": shape_id,
        "lineHeight": 1.25
    });

    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;

    elements.push(shape_json);
    elements.push(text_json);

    Ok((shape_id, text_id))
}

pub fn mutate_add_text(
    doc: &mut Value,
    text: &str,
    at: (f64, f64),
    font_size_opt: Option<f64>,
    color: Option<&str>,
) -> Result<String, String> {
    let max_idx = max_index_of(doc);
    let minted = mint_indices(&max_idx, 1)?;
    let text_index = &minted[0];
    let text_id = new_id();

    let font_size = font_size_opt.unwrap_or(20.0);
    let (tw, th) = compute_text_dimensions(text, font_size);

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    let mut rng = rand::rng();
    let seed: i32 = rng.random_range(1..=i32::MAX);
    let nonce: i32 = rng.random_range(1..=i32::MAX);

    let text_json = json!({
        "id": text_id,
        "type": "text",
        "x": at.0,
        "y": at.1,
        "width": tw,
        "height": th,
        "angle": 0,
        "strokeColor": color.unwrap_or("#1a1a1a"),
        "backgroundColor": "transparent",
        "fillStyle": "hachure",
        "strokeWidth": 1,
        "strokeStyle": "solid",
        "roughness": 1,
        "opacity": 100,
        "groupIds": [],
        "frameId": null,
        "index": text_index,
        "roundness": null,
        "seed": seed,
        "version": 1,
        "versionNonce": nonce,
        "isDeleted": false,
        "boundElements": null,
        "updated": stamp,
        "link": null,
        "locked": false,
        "text": text,
        "originalText": text,
        "fontSize": font_size,
        "fontFamily": 1,
        "textAlign": "left",
        "verticalAlign": "top",
        "containerId": null,
        "lineHeight": 1.25
    });

    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;

    elements.push(text_json);

    Ok(text_id)
}

pub fn mutate_connect(
    doc: &mut Value,
    from_id: &str,
    to_id: &str,
    label_opt: Option<&str>,
    color: Option<&str>,
    curved: Option<bool>,
    stroke_style: Option<&str>,
) -> Result<String, String> {
    let els = live(doc);
    let from_elem = els
        .iter()
        .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(from_id))
        .copied()
        .ok_or_else(|| format!("from element {from_id:?} not found"))?;
    let to_elem = els
        .iter()
        .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(to_id))
        .copied()
        .ok_or_else(|| format!("to element {to_id:?} not found"))?;

    let ((start_x, start_y), (end_x, end_y), gap) = trimmed_arrow_endpoints(from_elem, to_elem);
    let dx = end_x - start_x;
    let dy = end_y - start_y;
    let is_curved = curved.unwrap_or(false);
    let (points_vec, mid_dx, mid_dy): (Vec<[f64; 2]>, f64, f64) = if is_curved {
        let dist = dx.hypot(dy);
        let (nx, ny) = if dist > 1e-6 {
            (-dy / dist, dx / dist)
        } else {
            (0.0, 0.0)
        };
        let bow = if dist > 1e-6 {
            (dist * 0.2).clamp(15.0, 80.0).min(dist * 0.4)
        } else {
            0.0
        };
        let mid_x = dx / 2.0 + nx * bow;
        let mid_y = dy / 2.0 + ny * bow;
        (vec![[0.0, 0.0], [mid_x, mid_y], [dx, dy]], mid_x, mid_y)
    } else {
        (vec![[0.0, 0.0], [dx, dy]], dx / 2.0, dy / 2.0)
    };
    let points_val = json!(points_vec);
    let (arrow_w, arrow_h) = points_val
        .as_array()
        .and_then(|pts| points_bounding_box(pts))
        .unwrap_or((dx.abs(), dy.abs()));

    let arrow_id = new_id();
    let max_idx = max_index_of(doc);

    let has_label = label_opt.map(|l| !l.trim().is_empty()).unwrap_or(false);
    let minted = mint_indices(&max_idx, if has_label { 2 } else { 1 })?;
    let arrow_index = &minted[0];

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    let mut rng = rand::rng();
    let seed1: i32 = rng.random_range(1..=i32::MAX);
    let nonce1: i32 = rng.random_range(1..=i32::MAX);

    let mut arrow_bound = Vec::new();
    let mut label_element = None;

    if has_label {
        let label_text = label_opt.unwrap();
        let label_id = new_id();
        let label_index = &minted[1];
        let font_size = 16.0;
        let (ltw, lth) = compute_text_dimensions(label_text, font_size);
        let lx = start_x + mid_dx - ltw / 2.0;
        let ly = start_y + mid_dy - lth / 2.0;

        let seed2: i32 = rng.random_range(1..=i32::MAX);
        let nonce2: i32 = rng.random_range(1..=i32::MAX);

        arrow_bound.push(json!({ "id": label_id, "type": "text" }));

        label_element = Some(json!({
            "id": label_id,
            "type": "text",
            "x": lx,
            "y": ly,
            "width": ltw,
            "height": lth,
            "angle": 0,
            "strokeColor": color.unwrap_or("#1a1a1a"),
            "backgroundColor": "transparent",
            "fillStyle": "hachure",
            "strokeWidth": 1,
            "strokeStyle": "solid",
            "roughness": 1,
            "opacity": 100,
            "groupIds": [],
            "frameId": null,
            "index": label_index,
            "roundness": null,
            "seed": seed2,
            "version": 1,
            "versionNonce": nonce2,
            "isDeleted": false,
            "boundElements": null,
            "updated": stamp,
            "link": null,
            "locked": false,
            "text": label_text,
            "originalText": label_text,
            "fontSize": font_size,
            "fontFamily": 1,
            "textAlign": "center",
            "verticalAlign": "middle",
            "containerId": arrow_id,
            "lineHeight": 1.25
        }));
    }

    let arrow_json = json!({
        "id": arrow_id,
        "type": "arrow",
        "x": start_x,
        "y": start_y,
        "width": arrow_w,
        "height": arrow_h,
        "angle": 0,
        "strokeColor": color.unwrap_or("#1a1a1a"),
        "backgroundColor": "transparent",
        "fillStyle": "hachure",
        "strokeWidth": 2,
        "strokeStyle": stroke_style.unwrap_or("solid"),
        "roughness": 2,
        "opacity": 100,
        "groupIds": [],
        "frameId": null,
        "index": arrow_index,
        "roundness": if is_curved { serde_json::json!({ "type": 3 }) } else { serde_json::json!({ "type": 2 }) },
        "seed": seed1,
        "version": 1,
        "versionNonce": nonce1,
        "isDeleted": false,
        "boundElements": if arrow_bound.is_empty() { Value::Null } else { Value::Array(arrow_bound) },
        "updated": stamp,
        "link": null,
        "locked": false,
        "points": points_val,
        "lastCommittedPoint": null,
        "startBinding": {
            "elementId": from_id,
            "focus": 0.0,
            "gap": gap
        },
        "endBinding": {
            "elementId": to_id,
            "focus": 0.0,
            "gap": gap
        },
        "startArrowhead": null,
        "endArrowhead": "arrow"
    });

    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;

    // Add arrow to from_elem's and to_elem's boundElements
    for e in elements.iter_mut() {
        let e_id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if e_id == from_id || e_id == to_id {
            if e.get("boundElements").is_none() || e["boundElements"].is_null() {
                e["boundElements"] = json!([]);
            }
            if let Some(barr) = e["boundElements"].as_array_mut() {
                barr.push(json!({ "id": arrow_id, "type": "arrow" }));
            }
        }
    }

    elements.push(arrow_json);
    if let Some(lbl) = label_element {
        elements.push(lbl);
    }

    Ok(arrow_id)
}

fn get_arrow_midpoint(arrow_elem: &Value) -> (f64, f64) {
    let ax = arrow_elem.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let ay = arrow_elem.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if let Some(pts) = arrow_elem.get("points").and_then(|v| v.as_array()) {
        if pts.len() >= 3 {
            if let Some(pmid) = pts.get(pts.len() / 2).and_then(|v| v.as_array()) {
                let mx = pmid.first().and_then(|v| v.as_f64()).unwrap_or(0.0);
                let my = pmid.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0);
                return (ax + mx, ay + my);
            }
        }
        if pts.len() >= 2 {
            let p0 = pts.first().and_then(|v| v.as_array());
            let pend = pts.last().and_then(|v| v.as_array());
            if let (Some(p0), Some(pend)) = (p0, pend) {
                let p0_x = p0.first().and_then(|v| v.as_f64()).unwrap_or(0.0);
                let p0_y = p0.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let pend_x = pend.first().and_then(|v| v.as_f64()).unwrap_or(0.0);
                let pend_y = pend.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0);
                return (ax + (p0_x + pend_x) / 2.0, ay + (p0_y + pend_y) / 2.0);
            }
        }
    }
    let aw = arrow_elem
        .get("width")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let ah = arrow_elem
        .get("height")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    (ax + aw / 2.0, ay + ah / 2.0)
}

pub fn mutate_set_text(doc: &mut Value, id: &str, new_text: &str) -> Result<(), String> {
    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;

    // Check if `id` is a shape container, bound text, arrow, or free text
    let target_idx = elements
        .iter()
        .position(|e| e.get("id").and_then(|v| v.as_str()) == Some(id))
        .ok_or_else(|| format!("element {id:?} not found"))?;

    let e_type = elements[target_idx]
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let pad_x = 40.0;
    let pad_y = 30.0;

    if e_type == "text" {
        let container_id = elements[target_idx]
            .get("containerId")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let font_size = elements[target_idx]
            .get("fontSize")
            .and_then(|v| v.as_f64())
            .unwrap_or(20.0);
        let (tw, th) = compute_text_dimensions(new_text, font_size);

        elements[target_idx]["text"] = json!(new_text);
        elements[target_idx]["originalText"] = json!(new_text);
        elements[target_idx]["width"] = json!(tw);
        elements[target_idx]["height"] = json!(th);

        if let Some(cid) = container_id {
            if let Some(cidx) = elements
                .iter()
                .position(|e| e.get("id").and_then(|v| v.as_str()) == Some(&cid))
            {
                let ctype = elements[cidx]
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if ctype == "arrow" {
                    let (mid_x, mid_y) = get_arrow_midpoint(&elements[cidx]);
                    elements[target_idx]["x"] = json!(mid_x - tw / 2.0);
                    elements[target_idx]["y"] = json!(mid_y - th / 2.0);
                } else {
                    let cw = elements[cidx]
                        .get("width")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    let ch = elements[cidx]
                        .get("height")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    let cx = elements[cidx]
                        .get("x")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    let cy = elements[cidx]
                        .get("y")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);

                    let old_mid_x = cx + cw / 2.0;
                    let old_mid_y = cy + ch / 2.0;

                    let new_cw = cw.max(tw + pad_x);
                    let new_ch = ch.max(th + pad_y);
                    let new_cx = old_mid_x - new_cw / 2.0;
                    let new_cy = old_mid_y - new_ch / 2.0;

                    elements[cidx]["x"] = json!(new_cx);
                    elements[cidx]["y"] = json!(new_cy);
                    elements[cidx]["width"] = json!(new_cw);
                    elements[cidx]["height"] = json!(new_ch);

                    elements[target_idx]["x"] = json!(new_cx + (new_cw - tw) / 2.0);
                    elements[target_idx]["y"] = json!(new_cy + (new_ch - th) / 2.0);
                }
            }
        }
    } else {
        // Shape or arrow container
        let bound_text_id = elements[target_idx]
            .get("boundElements")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter()
                    .find(|b| b.get("type").and_then(|v| v.as_str()) == Some("text"))
                    .and_then(|b| b.get("id").and_then(|v| v.as_str()))
                    .map(|s| s.to_string())
            });

        if let Some(tid) = bound_text_id {
            if let Some(tidx) = elements
                .iter()
                .position(|e| e.get("id").and_then(|v| v.as_str()) == Some(&tid))
            {
                let font_size = elements[tidx]
                    .get("fontSize")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(20.0);
                let (tw, th) = compute_text_dimensions(new_text, font_size);

                elements[tidx]["text"] = json!(new_text);
                elements[tidx]["originalText"] = json!(new_text);
                elements[tidx]["width"] = json!(tw);
                elements[tidx]["height"] = json!(th);

                if e_type == "arrow" {
                    let (mid_x, mid_y) = get_arrow_midpoint(&elements[target_idx]);
                    elements[tidx]["x"] = json!(mid_x - tw / 2.0);
                    elements[tidx]["y"] = json!(mid_y - th / 2.0);
                } else {
                    let cw = elements[target_idx]
                        .get("width")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    let ch = elements[target_idx]
                        .get("height")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    let cx = elements[target_idx]
                        .get("x")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    let cy = elements[target_idx]
                        .get("y")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);

                    let old_mid_x = cx + cw / 2.0;
                    let old_mid_y = cy + ch / 2.0;

                    let new_cw = cw.max(tw + pad_x);
                    let new_ch = ch.max(th + pad_y);
                    let new_cx = old_mid_x - new_cw / 2.0;
                    let new_cy = old_mid_y - new_ch / 2.0;

                    elements[target_idx]["x"] = json!(new_cx);
                    elements[target_idx]["y"] = json!(new_cy);
                    elements[target_idx]["width"] = json!(new_cw);
                    elements[target_idx]["height"] = json!(new_ch);

                    elements[tidx]["x"] = json!(new_cx + (new_cw - tw) / 2.0);
                    elements[tidx]["y"] = json!(new_cy + (new_ch - th) / 2.0);
                }
            }
        } else {
            // Direct text attribute fallback
            elements[target_idx]["text"] = json!(new_text);
            elements[target_idx]["originalText"] = json!(new_text);
        }
    }

    Ok(())
}

pub fn mutate_move_elem(
    doc: &mut Value,
    id: &str,
    to: Option<(f64, f64)>,
    by: Option<(f64, f64)>,
) -> Result<(), String> {
    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;

    let target_idx = elements
        .iter()
        .position(|e| e.get("id").and_then(|v| v.as_str()) == Some(id))
        .ok_or_else(|| format!("element {id:?} not found"))?;

    let curr_x = elements[target_idx]
        .get("x")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let curr_y = elements[target_idx]
        .get("y")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);

    let (dx, dy) = if let Some((tx, ty)) = to {
        (tx - curr_x, ty - curr_y)
    } else if let Some((bx, by)) = by {
        (bx, by)
    } else {
        (0.0, 0.0)
    };

    // Find all elements to move: target + bound texts (or container if target is bound text)
    let mut moved_ids = HashSet::new();
    moved_ids.insert(id.to_string());

    if let Some(cid) = elements[target_idx]
        .get("containerId")
        .and_then(|v| v.as_str())
    {
        moved_ids.insert(cid.to_string());
    }

    if let Some(bound_arr) = elements[target_idx]
        .get("boundElements")
        .and_then(|v| v.as_array())
    {
        for b in bound_arr {
            if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                if let Some(bid) = b.get("id").and_then(|v| v.as_str()) {
                    moved_ids.insert(bid.to_string());
                }
            }
        }
    }

    // Shift positions
    for e in elements.iter_mut() {
        let eid = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if moved_ids.contains(eid) {
            let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            e["x"] = json!(x + dx);
            e["y"] = json!(y + dy);
        }
    }

    // Adjust connected arrows and compute label translations
    let mut arrow_shifts: HashMap<String, (f64, f64)> = HashMap::new();
    let mut bound_text_shifts: HashMap<String, (f64, f64)> = HashMap::new();

    for e in elements.iter_mut() {
        if e.get("type").and_then(|v| v.as_str()) == Some("arrow") {
            let s_id = e
                .get("startBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let e_id = e
                .get("endBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str())
                .unwrap_or("");

            let s_moved = moved_ids.contains(s_id);
            let e_moved = moved_ids.contains(e_id);

            let (label_dx, label_dy) = if s_moved && e_moved {
                let ax = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let ay = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                e["x"] = json!(ax + dx);
                e["y"] = json!(ay + dy);
                (dx, dy)
            } else if s_moved {
                let ax = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let ay = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                e["x"] = json!(ax + dx);
                e["y"] = json!(ay + dy);
                if let Some(pts) = e.get_mut("points").and_then(|v| v.as_array_mut()) {
                    if let Some(last_pt) = pts.last_mut().and_then(|v| v.as_array_mut()) {
                        if last_pt.len() >= 2 {
                            let px = last_pt[0].as_f64().unwrap_or(0.0);
                            let py = last_pt[1].as_f64().unwrap_or(0.0);
                            last_pt[0] = json!(px - dx);
                            last_pt[1] = json!(py - dy);
                        }
                    }
                }
                recompute_points_dimensions(e);
                (dx / 2.0, dy / 2.0)
            } else if e_moved {
                if let Some(pts) = e.get_mut("points").and_then(|v| v.as_array_mut()) {
                    if let Some(last_pt) = pts.last_mut().and_then(|v| v.as_array_mut()) {
                        if last_pt.len() >= 2 {
                            let px = last_pt[0].as_f64().unwrap_or(0.0);
                            let py = last_pt[1].as_f64().unwrap_or(0.0);
                            last_pt[0] = json!(px + dx);
                            last_pt[1] = json!(py + dy);
                        }
                    }
                }
                recompute_points_dimensions(e);
                (dx / 2.0, dy / 2.0)
            } else {
                (0.0, 0.0)
            };

            if label_dx != 0.0 || label_dy != 0.0 {
                let aid = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
                arrow_shifts.insert(aid.to_string(), (label_dx, label_dy));
                if let Some(barr) = e.get("boundElements").and_then(|v| v.as_array()) {
                    for b in barr {
                        if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                            if let Some(bid) = b.get("id").and_then(|v| v.as_str()) {
                                bound_text_shifts.insert(bid.to_string(), (label_dx, label_dy));
                            }
                        }
                    }
                }
            }
        }
    }

    // Shift bound arrow label texts
    if !arrow_shifts.is_empty() || !bound_text_shifts.is_empty() {
        for e in elements.iter_mut() {
            if e.get("type").and_then(|v| v.as_str()) != Some("text") {
                continue;
            }
            let eid = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if moved_ids.contains(eid) {
                continue;
            }
            let shift = bound_text_shifts.get(eid).copied().or_else(|| {
                let cid = e.get("containerId").and_then(|v| v.as_str()).unwrap_or("");
                arrow_shifts.get(cid).copied()
            });
            if let Some((ldx, ldy)) = shift {
                let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                e["x"] = json!(x + ldx);
                e["y"] = json!(y + ldy);
            }
        }
    }

    Ok(())
}

pub fn mutate_delete_elem(doc: &mut Value, id: &str, cascade_arrows: bool) -> Result<(), String> {
    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;

    let mut del_ids = HashSet::new();
    del_ids.insert(id.to_string());

    // Recursively expand del_ids for paired containers and bound texts
    let mut changed = true;
    while changed {
        changed = false;
        for e in elements.iter() {
            let eid = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if del_ids.contains(eid) {
                if let Some(cid) = e.get("containerId").and_then(|v| v.as_str()) {
                    if !del_ids.contains(cid) {
                        del_ids.insert(cid.to_string());
                        changed = true;
                    }
                }
                if let Some(barr) = e.get("boundElements").and_then(|v| v.as_array()) {
                    for b in barr {
                        if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                            if let Some(bid) = b.get("id").and_then(|v| v.as_str()) {
                                if !del_ids.contains(bid) {
                                    del_ids.insert(bid.to_string());
                                    changed = true;
                                }
                            }
                        }
                    }
                }
            } else if let Some(cid) = e.get("containerId").and_then(|v| v.as_str()) {
                if del_ids.contains(cid) {
                    del_ids.insert(eid.to_string());
                    changed = true;
                }
            }
        }
    }

    // Connected arrows
    let mut unlinked_arrow_ids = HashSet::new();
    let mut arrow_ids_to_delete = Vec::new();

    for e in elements.iter_mut() {
        if e.get("type").and_then(|v| v.as_str()) == Some("arrow") {
            let s_id = e
                .get("startBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let e_id = e
                .get("endBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str())
                .unwrap_or("");

            if (!s_id.is_empty() && del_ids.contains(s_id))
                || (!e_id.is_empty() && del_ids.contains(e_id))
            {
                let aid = e
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if cascade_arrows {
                    arrow_ids_to_delete.push(aid);
                } else {
                    // Unbind both ends to preserve 0-bound arrow invariant
                    e["startBinding"] = json!(null);
                    e["endBinding"] = json!(null);
                    unlinked_arrow_ids.insert(aid);
                }
            }
        }
    }

    if cascade_arrows {
        for aid in arrow_ids_to_delete {
            del_ids.insert(aid);
        }

        // Recursively include bound text elements attached to cascaded arrows
        let mut changed = true;
        while changed {
            changed = false;
            for e in elements.iter() {
                let eid = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
                if del_ids.contains(eid) {
                    if let Some(barr) = e.get("boundElements").and_then(|v| v.as_array()) {
                        for b in barr {
                            if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                                if let Some(bid) = b.get("id").and_then(|v| v.as_str()) {
                                    if !del_ids.contains(bid) {
                                        del_ids.insert(bid.to_string());
                                        changed = true;
                                    }
                                }
                            }
                        }
                    }
                } else if let Some(cid) = e.get("containerId").and_then(|v| v.as_str()) {
                    if del_ids.contains(cid) {
                        del_ids.insert(eid.to_string());
                        changed = true;
                    }
                }
            }
        }
    }

    // Clean up boundElements across all remaining elements:
    // Strip deleted element IDs and unlinked arrow IDs
    let mut ids_to_strip = del_ids.clone();
    for uaid in unlinked_arrow_ids {
        ids_to_strip.insert(uaid);
    }

    for e in elements.iter_mut() {
        if let Some(barr) = e.get_mut("boundElements").and_then(|v| v.as_array_mut()) {
            barr.retain(|b| {
                let bid = b.get("id").and_then(|v| v.as_str()).unwrap_or("");
                !ids_to_strip.contains(bid)
            });
            if barr.is_empty() {
                e["boundElements"] = json!(null);
            }
        }
    }

    // Delete elements
    elements.retain(|e| {
        let eid = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
        !del_ids.contains(eid)
    });

    Ok(())
}

pub fn mutate_theme_apply(
    doc: &mut Value,
    theme: &Theme,
    target_id: Option<&str>,
    all: bool,
) -> Result<usize, String> {
    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;

    let mut target_ids = HashSet::new();
    if let Some(tid) = target_id {
        target_ids.insert(tid.to_string());
        // Cascade to paired container or bound text elements
        let mut changed = true;
        while changed {
            changed = false;
            for e in elements.iter() {
                let eid = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
                if target_ids.contains(eid) {
                    if let Some(cid) = e.get("containerId").and_then(|v| v.as_str()) {
                        if !target_ids.contains(cid) {
                            target_ids.insert(cid.to_string());
                            changed = true;
                        }
                    }
                    if let Some(barr) = e.get("boundElements").and_then(|v| v.as_array()) {
                        for b in barr {
                            if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                                if let Some(bid) = b.get("id").and_then(|v| v.as_str()) {
                                    if !target_ids.contains(bid) {
                                        target_ids.insert(bid.to_string());
                                        changed = true;
                                    }
                                }
                            }
                        }
                    }
                } else if let Some(cid) = e.get("containerId").and_then(|v| v.as_str()) {
                    if target_ids.contains(cid) {
                        target_ids.insert(eid.to_string());
                        changed = true;
                    }
                }
            }
        }
    }

    let mut applied_count = 0;

    for e in elements.iter_mut() {
        let eid = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let matches_id = target_ids.contains(eid);

        if all || target_id.is_none() || matches_id {
            let e_type = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if e_type == "text" {
                e["fontFamily"] = json!(theme.font_family);
                e["strokeColor"] = json!(theme.text_color);
                applied_count += 1;
            } else if e_type == "arrow" {
                e["strokeColor"] = json!(theme.stroke_color);
                e["roughness"] = json!(theme.roughness);
                applied_count += 1;
            } else {
                e["fillStyle"] = json!(theme.fill_style);
                e["roughness"] = json!(theme.roughness);
                e["strokeColor"] = json!(theme.stroke_color);

                if let Some(role) = e
                    .get("customData")
                    .and_then(|v| v.get("role"))
                    .and_then(|v| v.as_str())
                {
                    if let Some(bg) = theme.color_for_role(role) {
                        e["backgroundColor"] = json!(bg);
                    }
                }
                applied_count += 1;
            }
        }
    }

    Ok(applied_count)
}

pub fn mutate_align(doc: &mut Value, ids: &[String], alignment: &str) -> Result<usize, String> {
    if ids.len() < 2 {
        return Err("Need at least 2 elements to align".to_string());
    }

    let elements = doc
        .get("elements")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "document missing elements array".to_string())?;

    struct TargetElem {
        id: String,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    }

    let mut targets = Vec::new();
    for id in ids {
        if let Some(e) = elements
            .iter()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(id))
        {
            targets.push(TargetElem {
                id: id.clone(),
                x: e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                y: e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
                width: e.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0),
                height: e.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0),
            });
        }
    }

    if targets.len() < 2 {
        return Err("Need at least 2 matching elements to align".to_string());
    }

    let mut moves: Vec<(String, f64, f64)> = Vec::new();

    match alignment {
        "left" => {
            let min_x = targets.iter().map(|t| t.x).fold(f64::INFINITY, f64::min);
            for t in &targets {
                moves.push((t.id.clone(), min_x - t.x, 0.0));
            }
        }
        "right" => {
            let max_right = targets
                .iter()
                .map(|t| t.x + t.width)
                .fold(f64::NEG_INFINITY, f64::max);
            for t in &targets {
                moves.push((t.id.clone(), max_right - (t.x + t.width), 0.0));
            }
        }
        "center" => {
            let centers: Vec<f64> = targets.iter().map(|t| t.x + t.width / 2.0).collect();
            let avg_center = centers.iter().sum::<f64>() / centers.len() as f64;
            for t in &targets {
                let target_x = avg_center - t.width / 2.0;
                moves.push((t.id.clone(), target_x - t.x, 0.0));
            }
        }
        "top" => {
            let min_y = targets.iter().map(|t| t.y).fold(f64::INFINITY, f64::min);
            for t in &targets {
                moves.push((t.id.clone(), 0.0, min_y - t.y));
            }
        }
        "bottom" => {
            let max_bottom = targets
                .iter()
                .map(|t| t.y + t.height)
                .fold(f64::NEG_INFINITY, f64::max);
            for t in &targets {
                moves.push((t.id.clone(), 0.0, max_bottom - (t.y + t.height)));
            }
        }
        "middle" => {
            let middles: Vec<f64> = targets.iter().map(|t| t.y + t.height / 2.0).collect();
            let avg_middle = middles.iter().sum::<f64>() / middles.len() as f64;
            for t in &targets {
                let target_y = avg_middle - t.height / 2.0;
                moves.push((t.id.clone(), 0.0, target_y - t.y));
            }
        }
        other => {
            return Err(format!(
                "Unknown alignment {other:?}; expected left|center|right|top|middle|bottom"
            ))
        }
    }

    let mut moved_count = 0;
    let mut moved_ids = HashSet::new();

    for (id, dx, dy) in moves {
        if moved_ids.contains(&id) {
            continue;
        }
        if dx.abs() > 0.0001 || dy.abs() > 0.0001 {
            mutate_move_elem(doc, &id, None, Some((dx, dy)))?;
        }
        moved_ids.insert(id);
        moved_count += 1;
    }

    Ok(moved_count)
}

pub fn mutate_distribute(
    doc: &mut Value,
    ids: &[String],
    direction: &str,
) -> Result<usize, String> {
    if ids.len() < 3 {
        return Err("Need at least 3 elements to distribute".to_string());
    }

    let elements = doc
        .get("elements")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "document missing elements array".to_string())?;

    struct DistElem {
        id: String,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    }

    let mut targets = Vec::new();
    for id in ids {
        if let Some(e) = elements
            .iter()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(id))
        {
            targets.push(DistElem {
                id: id.clone(),
                x: e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                y: e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
                width: e.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0),
                height: e.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0),
            });
        }
    }

    if targets.len() < 3 {
        return Err("Need at least 3 matching elements to distribute".to_string());
    }

    let mut moves: Vec<(String, f64, f64)> = Vec::new();

    if direction == "horizontal" {
        targets.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let first = &targets[0];
        let last = &targets[targets.len() - 1];
        let total_span = (last.x + last.width) - first.x;
        let total_elem_w: f64 = targets.iter().map(|t| t.width).sum();
        let gap = (total_span - total_elem_w) / (targets.len() - 1) as f64;

        let mut curr_x = first.x;
        for t in &targets {
            moves.push((t.id.clone(), curr_x - t.x, 0.0));
            curr_x += t.width + gap;
        }
    } else if direction == "vertical" {
        targets.sort_by(|a, b| a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal));
        let first = &targets[0];
        let last = &targets[targets.len() - 1];
        let total_span = (last.y + last.height) - first.y;
        let total_elem_h: f64 = targets.iter().map(|t| t.height).sum();
        let gap = (total_span - total_elem_h) / (targets.len() - 1) as f64;

        let mut curr_y = first.y;
        for t in &targets {
            moves.push((t.id.clone(), 0.0, curr_y - t.y));
            curr_y += t.height + gap;
        }
    } else {
        return Err(format!(
            "Unknown direction {direction:?}; expected horizontal|vertical"
        ));
    }

    let mut moved_count = 0;
    for (id, dx, dy) in moves {
        if dx.abs() > 0.0001 || dy.abs() > 0.0001 {
            mutate_move_elem(doc, &id, None, Some((dx, dy)))?;
        }
        moved_count += 1;
    }

    Ok(moved_count)
}

pub fn mutate_group(doc: &mut Value, ids: &[String]) -> Result<String, String> {
    if ids.is_empty() {
        return Err("group requires at least one element ID".to_string());
    }

    let group_id = format!("grp_{}", new_id());
    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;

    let mut count = 0;
    for el in elements.iter_mut() {
        if let Some(id) = el.get("id").and_then(|v| v.as_str()) {
            if ids.contains(&id.to_string()) {
                if let Some(obj) = el.as_object_mut() {
                    let groups = obj.entry("groupIds").or_insert_with(|| json!([]));
                    if let Some(arr) = groups.as_array_mut() {
                        arr.push(json!(group_id));
                        count += 1;
                    }
                }
            }
        }
    }

    if count == 0 {
        return Err("No matching elements found to group".to_string());
    }

    Ok(group_id)
}

pub fn mutate_ungroup(
    doc: &mut Value,
    group_id: Option<&str>,
    ids: Option<&[String]>,
) -> Result<usize, String> {
    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;

    let mut ungrouped_count = 0;

    for el in elements.iter_mut() {
        let el_id = el
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if let Some(target_ids) = ids {
            if !target_ids.contains(&el_id) {
                continue;
            }
        }

        if let Some(arr) = el.get_mut("groupIds").and_then(|v| v.as_array_mut()) {
            if let Some(gid) = group_id {
                let before = arr.len();
                arr.retain(|g| g.as_str() != Some(gid));
                if arr.len() < before {
                    ungrouped_count += 1;
                }
            } else if ids.is_some() && !arr.is_empty() {
                arr.clear();
                ungrouped_count += 1;
            }
        }
    }

    Ok(ungrouped_count)
}

pub fn mutate_lock(doc: &mut Value, ids: &[String], locked: bool) -> Result<usize, String> {
    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;

    let mut target_set: HashSet<String> = ids.iter().cloned().collect();

    // Include bound text elements of targeted containers
    for el in elements.iter() {
        if let Some(id) = el.get("id").and_then(|v| v.as_str()) {
            if target_set.contains(id) {
                if let Some(bounds) = el.get("boundElements").and_then(|v| v.as_array()) {
                    for b in bounds {
                        if let Some(bid) = b.get("id").and_then(|v| v.as_str()) {
                            target_set.insert(bid.to_string());
                        }
                    }
                }
            }
        }
    }

    let mut count = 0;
    for el in elements.iter_mut() {
        if let Some(id) = el.get("id").and_then(|v| v.as_str()) {
            if target_set.contains(id) {
                el["locked"] = json!(locked);
                count += 1;
            }
        }
    }

    Ok(count)
}

pub fn mutate_duplicate(
    doc: &mut Value,
    ids: &[String],
    offset: (f64, f64),
) -> Result<Vec<String>, String> {
    if ids.is_empty() {
        return Err("duplicate requires at least one element ID".to_string());
    }

    let elements = doc
        .get("elements")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "document missing elements array".to_string())?;

    // Gather all target elements and auto-include bound text elements
    let mut all_to_dup = Vec::new();
    for id in ids {
        if !all_to_dup.contains(id) {
            all_to_dup.push(id.clone());
        }
        if let Some(el) = elements
            .iter()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(id))
        {
            if let Some(bounds) = el.get("boundElements").and_then(|v| v.as_array()) {
                for b in bounds {
                    if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                        if let Some(bid) = b.get("id").and_then(|v| v.as_str()) {
                            if !all_to_dup.contains(&bid.to_string()) {
                                all_to_dup.push(bid.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    let mut id_map = HashMap::new();
    for id in &all_to_dup {
        id_map.insert(id.clone(), new_id());
    }

    let max_idx = max_index_of(doc);
    let new_indices = mint_indices(&max_idx, all_to_dup.len())?;

    let mut cloned_elements = Vec::new();
    for (i, old_id) in all_to_dup.iter().enumerate() {
        if let Some(el) = elements
            .iter()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(old_id))
        {
            let mut clone = el.clone();
            let new_elem_id = &id_map[old_id];
            clone["id"] = json!(new_elem_id);
            clone["index"] = json!(new_indices[i]);

            let curr_x = clone.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let curr_y = clone.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            clone["x"] = json!(curr_x + offset.0);
            clone["y"] = json!(curr_y + offset.1);

            // Remap containerId
            if let Some(cid) = clone.get("containerId").and_then(|v| v.as_str()) {
                if let Some(new_cid) = id_map.get(cid) {
                    clone["containerId"] = json!(new_cid);
                }
            }

            // Remap boundElements
            if let Some(bounds) = clone
                .get_mut("boundElements")
                .and_then(|v| v.as_array_mut())
            {
                for b in bounds.iter_mut() {
                    if let Some(bid) = b.get("id").and_then(|v| v.as_str()) {
                        if let Some(new_bid) = id_map.get(bid) {
                            b["id"] = json!(new_bid);
                        }
                    }
                }
            }

            // Remap arrow startBinding / endBinding
            if let Some(sb) = clone
                .get_mut("startBinding")
                .and_then(|v| v.as_object_mut())
            {
                if let Some(eid) = sb.get("elementId").and_then(|v| v.as_str()) {
                    if let Some(new_eid) = id_map.get(eid) {
                        sb.insert("elementId".to_string(), json!(new_eid));
                    }
                }
            }
            if let Some(eb) = clone.get_mut("endBinding").and_then(|v| v.as_object_mut()) {
                if let Some(eid) = eb.get("elementId").and_then(|v| v.as_str()) {
                    if let Some(new_eid) = id_map.get(eid) {
                        eb.insert("elementId".to_string(), json!(new_eid));
                    }
                }
            }

            cloned_elements.push(clone);
        }
    }

    let elements_mut = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .unwrap();

    let created_ids: Vec<String> = ids
        .iter()
        .filter_map(|id| id_map.get(id).cloned())
        .collect();
    for cl in cloned_elements {
        elements_mut.push(cl);
    }

    Ok(created_ids)
}

pub fn mutate_update_elem(doc: &mut Value, target_id: &str, updates: &Value) -> Result<(), String> {
    let updates_obj = updates
        .as_object()
        .ok_or_else(|| "updates must be a JSON object".to_string())?;

    // Handle text update if provided
    if let Some(new_text) = updates_obj.get("text").and_then(|v| v.as_str()) {
        mutate_set_text(doc, target_id, new_text)?;
    }

    // Handle position update if provided
    let to_x = updates_obj.get("x").and_then(|v| v.as_f64());
    let to_y = updates_obj.get("y").and_then(|v| v.as_f64());
    if to_x.is_some() || to_y.is_some() {
        let elements = doc
            .get("elements")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "document missing elements array".to_string())?;
        let el = elements
            .iter()
            .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(target_id))
            .ok_or_else(|| format!("element {target_id:?} not found"))?;
        let curr_x = el.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let curr_y = el.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let tx = to_x.unwrap_or(curr_x);
        let ty = to_y.unwrap_or(curr_y);
        mutate_move_elem(doc, target_id, Some((tx, ty)), None)?;
    }

    // Handle other styling / geometry attributes directly
    let elements_mut = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;

    let el = elements_mut
        .iter_mut()
        .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(target_id))
        .ok_or_else(|| format!("element {target_id:?} not found"))?;

    let updated_points = updates_obj.contains_key("points");
    for (k, v) in updates_obj {
        if k == "text" || k == "x" || k == "y" || k == "id" {
            continue;
        }
        el[k] = v.clone();
    }
    if updated_points {
        recompute_points_dimensions(el);
    }

    Ok(())
}

pub fn mutate_clear(doc: &mut Value) -> Result<usize, String> {
    let elements = doc
        .get_mut("elements")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| "document missing elements array".to_string())?;
    let count = elements.len();
    elements.clear();
    Ok(count)
}

// ============================================================================
// Commands Implementation
// ============================================================================

pub fn cmd_summary(doc: &Value) {
    let els = live(doc);
    let mut type_counts: Vec<(&str, usize)> = Vec::new();
    for e in &els {
        let t = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if let Some(pos) = type_counts.iter().position(|(k, _)| *k == t) {
            type_counts[pos].1 += 1;
        } else {
            type_counts.push((t, 1));
        }
    }
    println!(
        "elements: {}  types: {}",
        els.len(),
        format_str_counter(&type_counts)
    );

    if els.is_empty() {
        println!("extents: x [0, 0]  y [0, 0]");
    } else {
        let (min_x, min_y, w, h) = extent(&els);
        let max_x = min_x + w;
        let max_y = min_y + h;
        println!("extents: x [{min_x:.0}, {max_x:.0}]  y [{min_y:.0}, {max_y:.0}]");
    }

    let idx: Vec<Option<&str>> = els
        .iter()
        .map(|e| e.get("index").and_then(|v| v.as_str()))
        .collect();
    let non_empty_idx: Vec<&str> = idx
        .iter()
        .filter_map(|&opt| opt.filter(|s| !s.is_empty()))
        .collect();
    let max_idx = non_empty_idx.iter().max().copied().unwrap_or("");
    println!("max index: {max_idx}");

    let all_present = idx
        .iter()
        .all(|opt| opt.is_some() && !opt.unwrap().is_empty());
    let is_sorted = idx.windows(2).all(|w| w[0] <= w[1]);
    let ok = all_present && is_sorted;
    println!(
        "array order == index order: {}",
        if ok { "True" } else { "False" }
    );
}

pub fn cmd_map(doc: &Value) {
    let els = live(doc);
    let mut texts: HashMap<&str, &Value> = HashMap::new();
    for e in &els {
        if e.get("type").and_then(|v| v.as_str()) == Some("text") {
            if let Some(id) = e.get("id").and_then(|v| v.as_str()) {
                texts.insert(id, e);
            }
        }
    }

    for e in &els {
        let e_type = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let container_id = e.get("containerId").and_then(|v| v.as_str()).unwrap_or("");

        if e_type == "text" && !container_id.is_empty() {
            continue;
        }

        if e_type == "arrow" {
            println!("{}", format_map_arrow_line(e, &texts));
        } else if e_type == "text" {
            let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let body = element_text(e).replace('\n', " / ");
            println!("{id}\ttext\t{x:.0},{y:.0}\t{body}");
        } else {
            let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let w = e.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let h = e.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let geo = format!("{x:.0},{y:.0}\t{w:.0}x{h:.0}");
            let bg = match e.get("backgroundColor") {
                Some(Value::String(s)) => s.as_str(),
                Some(Value::Null) | None => "null",
                Some(other) => other.as_str().unwrap_or("null"),
            };
            let lbl = label_of(e, &texts);
            println!("{id}\t{e_type}\t{geo}\t{bg}\t{lbl}");
        }
    }
}

pub fn cmd_nodes(doc: &Value) {
    let (nodes, _) = get_logical_nodes_and_edges(doc);
    for n in nodes {
        let lbl = n.label.replace('\n', " / ");
        println!(
            "{}\t{}\t{:.0},{:.0}\t{:.0}x{:.0}\t{}\t{}",
            n.id, n.elem_type, n.x, n.y, n.width, n.height, n.role, lbl
        );
    }
}

/// Prints logical nodes as an indented containment tree of `id<TAB>label` lines.
/// A node's parent is the smallest other node whose bounding box encloses it;
/// identical boxes nest in document order so the parent relation stays acyclic.
pub fn cmd_nodes_label_only(doc: &Value) {
    let (nodes, _) = get_logical_nodes_and_edges(doc);
    let area = |n: &LogicalNode| n.width * n.height;

    let parents: Vec<Option<usize>> = (0..nodes.len())
        .map(|i| {
            let n = &nodes[i];
            (0..nodes.len())
                .filter(|&j| j != i)
                .filter(|&j| rotated_rect_contains(&nodes[j], n))
                .filter(|&j| area(&nodes[j]) > area(n) || (area(&nodes[j]) == area(n) && j < i))
                .min_by(|&a, &b| {
                    area(&nodes[a])
                        .partial_cmp(&area(&nodes[b]))
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(b.cmp(&a))
                })
        })
        .collect();

    fn emit(i: usize, depth: usize, nodes: &[LogicalNode], parents: &[Option<usize>]) {
        let lbl = nodes[i].label.replace('\n', " / ");
        let indent = "  ".repeat(depth);
        if lbl.is_empty() {
            println!("{indent}{}", nodes[i].id);
        } else {
            println!("{indent}{}\t{lbl}", nodes[i].id);
        }
        for c in (0..nodes.len()).filter(|&c| parents[c] == Some(i)) {
            emit(c, depth + 1, nodes, parents);
        }
    }

    for i in (0..nodes.len()).filter(|&i| parents[i].is_none()) {
        emit(i, 0, &nodes, &parents);
    }
}

fn format_map_arrow_line(e: &Value, texts: &HashMap<&str, &Value>) -> String {
    let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let s = e
        .get("startBinding")
        .and_then(|v| v.get("elementId"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("-");
    let t = e
        .get("endBinding")
        .and_then(|v| v.get("elementId"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("-");
    let (from_id, to_id, bidirectional) = arrow_direction(e, s, t);
    let op = if bidirectional { "<->" } else { "->" };
    let lbl = label_of(e, texts);
    if !lbl.is_empty() {
        format!("{id}\tarrow\t{from_id} {op} {to_id}\t{lbl}")
    } else {
        format!("{id}\tarrow\t{from_id} {op} {to_id}")
    }
}

fn format_edge_line(e: &LogicalEdge) -> String {
    let lbl = e.label.replace('\n', " / ");
    let op = e.arrow_op();
    if !lbl.is_empty() {
        format!("{}\t{} {} {}\t{}", e.id, e.from_id, op, e.to_id, lbl)
    } else {
        format!("{}\t{} {} {}", e.id, e.from_id, op, e.to_id)
    }
}

pub fn cmd_edges(doc: &Value) {
    let (_, edges) = get_logical_nodes_and_edges(doc);
    for e in edges {
        println!("{}", format_edge_line(&e));
    }
}

pub fn cmd_inspect(doc: &Value, id: &str) {
    let els = live(doc);
    let elem = els
        .iter()
        .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(id));
    if elem.is_none() {
        eprintln!("element {id:?} not found");
        process::exit(1);
    }
    let e = elem.unwrap();
    let e_type = e.get("type").and_then(|v| v.as_str()).unwrap_or("");

    let (nodes, edges) = get_logical_nodes_and_edges(doc);

    if let Some(n) = nodes.iter().find(|n| n.id == id) {
        let inbound: Vec<&str> = edges
            .iter()
            .filter(|e| e.to_id == id || (e.bidirectional && e.from_id == id))
            .map(|e| e.id.as_str())
            .collect();
        let outbound: Vec<&str> = edges
            .iter()
            .filter(|e| e.from_id == id || (e.bidirectional && e.to_id == id))
            .map(|e| e.id.as_str())
            .collect();

        println!("id: {}", n.id);
        println!("type: {}", n.elem_type);
        println!(
            "bounds: {:.0},{:.0} {:.0}x{:.0}",
            n.x, n.y, n.width, n.height
        );
        println!("label: {}", n.label);
        println!("role: {}", n.role);
        println!("inbound: [{}]", inbound.join(", "));
        println!("outbound: [{}]", outbound.join(", "));
    } else if let Some(edge) = edges.iter().find(|edge| edge.id == id) {
        println!("id: {}", edge.id);
        println!("type: arrow");
        println!("from: {}", edge.from_id);
        println!("to: {}", edge.to_id);
        if edge.bidirectional {
            println!("bidirectional: true");
        }
        println!("label: {}", edge.label);
    } else {
        let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let w = e.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let h = e.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let text = element_text(e);
        let cid = e.get("containerId").and_then(|v| v.as_str()).unwrap_or("");
        println!("id: {id}");
        println!("type: {e_type}");
        if !cid.is_empty() {
            println!("container: {cid}");
        }
        println!("bounds: {x:.0},{y:.0} {w:.0}x{h:.0}");
        println!("label: {text}");
    }
}

pub fn cmd_get(doc: &Value, id: &str) {
    let els = live(doc);
    let elem = els
        .iter()
        .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(id));
    if let Some(e) = elem {
        println!("{}", serde_json::to_string_pretty(e).unwrap());
    } else {
        eprintln!("element {id:?} not found");
        process::exit(1);
    }
}

pub fn cmd_style(doc: &Value) {
    let els = live(doc);
    let keys = [
        "roughness",
        "fillStyle",
        "strokeStyle",
        "strokeWidth",
        "fontFamily",
        "fontSize",
        "opacity",
    ];

    for key in keys {
        let mut counts: Vec<(&Value, usize)> = Vec::new();
        for e in &els {
            if let Some(v) = e.get(key) {
                if !v.is_null() {
                    if let Some(pos) = counts.iter().position(|(k, _)| *k == v) {
                        counts[pos].1 += 1;
                    } else {
                        counts.push((v, 1));
                    }
                }
            }
        }
        if !counts.is_empty() {
            let modal_val = counts
                .iter()
                .max_by_key(|(_, c)| *c)
                .map(|(v, _)| *v)
                .unwrap();
            let modal_str = format_modal_val(modal_val);
            let all_str = format_val_counter(&counts);
            println!("{key}: modal={modal_str}  all={all_str}");
        }
    }

    let mut rd_counts: Vec<(String, usize)> = Vec::new();
    for e in &els {
        if e.get("type").and_then(|v| v.as_str()) == Some("rectangle") {
            let rd_json = match e.get("roundness") {
                Some(v) if !v.is_null() => {
                    serde_json::to_string(v).unwrap_or_else(|_| "null".to_string())
                }
                _ => "null".to_string(),
            };
            if let Some(pos) = rd_counts.iter().position(|(k, _)| k == &rd_json) {
                rd_counts[pos].1 += 1;
            } else {
                rd_counts.push((rd_json, 1));
            }
        }
    }
    if !rd_counts.is_empty() {
        let modal = rd_counts
            .iter()
            .max_by_key(|(_, c)| *c)
            .map(|(k, _)| k)
            .unwrap();
        println!("roundness (rectangles): modal={modal}");
    }
}

pub fn cmd_check(doc: &Value) -> Result<String, Vec<String>> {
    let els = live(doc);
    let ids: Vec<&str> = els
        .iter()
        .filter_map(|e| e.get("id").and_then(|v| v.as_str()))
        .collect();
    let mut by_id: HashMap<&str, &Value> = HashMap::new();
    for e in &els {
        if let Some(id) = e.get("id").and_then(|v| v.as_str()) {
            by_id.insert(id, e);
        }
    }

    let mut fails: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // 1. Duplicate IDs
    let mut id_counts: Vec<(&str, usize)> = Vec::new();
    for &id in &ids {
        if let Some(pos) = id_counts.iter().position(|(k, _)| *k == id) {
            id_counts[pos].1 += 1;
        } else {
            id_counts.push((id, 1));
        }
    }
    let dup_ids: Vec<&str> = id_counts
        .iter()
        .filter(|(_, c)| *c > 1)
        .map(|(k, _)| *k)
        .collect();
    if !dup_ids.is_empty() {
        fails.push(format!("duplicate ids: {}", format_str_list(&dup_ids)));
    }

    // 2. Elements missing index
    let mut missing_index_ids: Vec<&str> = Vec::new();
    for e in &els {
        let idx = e.get("index").and_then(|v| v.as_str());
        if idx.is_none() || idx.unwrap().is_empty() {
            missing_index_ids.push(e.get("id").and_then(|v| v.as_str()).unwrap_or(""));
        }
    }
    if !missing_index_ids.is_empty() {
        fails.push(format!(
            "elements missing index: {}",
            format_str_list(&missing_index_ids)
        ));
    } else {
        // 3. Elements array not sorted by index
        let idx_list: Vec<&str> = els
            .iter()
            .map(|e| e.get("index").and_then(|v| v.as_str()).unwrap())
            .collect();
        let is_sorted = idx_list.windows(2).all(|w| w[0] <= w[1]);
        if !is_sorted {
            fails.push("elements array is not sorted by index — file will not open".to_string());
        }
    }

    // 3b. Malformed fractional index keys
    let malformed: Vec<String> = els
        .iter()
        .filter_map(|e| {
            let idx = e
                .get("index")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())?;
            validate_order_key(idx).err()?;
            let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
            Some(format!("{id}={idx}"))
        })
        .collect();
    if !malformed.is_empty() {
        let refs: Vec<&str> = malformed.iter().map(String::as_str).collect();
        fails.push(format!(
            "invalid fractional index keys (id=index): {}",
            format_str_list(&refs)
        ));
    }

    // 4. Duplicate indices
    let mut index_counts: Vec<(&str, usize)> = Vec::new();
    for e in &els {
        if let Some(idx) = e
            .get("index")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            if let Some(pos) = index_counts.iter().position(|(k, _)| *k == idx) {
                index_counts[pos].1 += 1;
            } else {
                index_counts.push((idx, 1));
            }
        }
    }
    let dup_indices: Vec<&str> = index_counts
        .iter()
        .filter(|(_, c)| *c > 1)
        .map(|(k, _)| *k)
        .collect();
    if !dup_indices.is_empty() {
        fails.push(format!(
            "duplicate indices: {}",
            format_str_list(&dup_indices)
        ));
    }

    // 5. Half-bound arrows
    for e in &els {
        if e.get("type").and_then(|v| v.as_str()) == Some("arrow") {
            let s_id = e
                .get("startBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let e_id = e
                .get("endBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            if (s_id.is_some() && e_id.is_none()) || (s_id.is_none() && e_id.is_some()) {
                let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let s_ref = s_id.unwrap_or("none");
                let e_ref = e_id.unwrap_or("none");
                fails.push(format!(
                    "arrow {id} is half-bound: startBinding={s_ref}, endBinding={e_ref}"
                ));
            }
            if has_arrowhead(e, "startArrowhead") && !has_arrowhead(e, "endArrowhead") {
                let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let sa = e
                    .get("startArrowhead")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let s_ref = s_id.unwrap_or("none");
                let e_ref = e_id.unwrap_or("none");
                warnings.push(format!(
                    "WARN: arrow {id} arrowhead/binding disagreement: startArrowhead={sa}, endArrowhead=none — points at startBinding ({s_ref}) opposite binding order ({s_ref} -> {e_ref})"
                ));
            }
        }
    }

    // 5b. Arrow / line width & height match points bounding box
    for e in &els {
        let e_type = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if e_type == "arrow" || e_type == "line" {
            if let Some(pts) = e.get("points").and_then(|v| v.as_array()) {
                if let Some((bw, bh)) = points_bounding_box(pts) {
                    let w = e.get("width").and_then(|v| v.as_f64());
                    let h = e.get("height").and_then(|v| v.as_f64());
                    if let (Some(w), Some(h)) = (w, h) {
                        if (w - bw).abs() > 1.0 || (h - bh).abs() > 1.0 {
                            let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            fails.push(format!(
                                "{e_type} {id} width/height ({w:.2}x{h:.2}) disagrees with points bounding box ({bw:.2}x{bh:.2})"
                            ));
                        }
                    }
                }
            }
        }
    }

    // 6. Dangling bindings, containers, boundElements, text mismatches
    for e in &els {
        let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");

        for side in ["startBinding", "endBinding"] {
            if let Some(ref_id) = e
                .get(side)
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                if !by_id.contains_key(ref_id) {
                    fails.push(format!("{id}.{side} -> missing element {ref_id}"));
                }
            }
        }

        if let Some(cid) = e
            .get("containerId")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            if let Some(container) = by_id.get(cid) {
                let bound_ids: Vec<&str> = container
                    .get("boundElements")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|b| b.get("id").and_then(|v| v.as_str()))
                            .collect()
                    })
                    .unwrap_or_default();
                if !bound_ids.contains(&id) {
                    fails.push(format!(
                        "container {cid} lacks boundElements backref to text {id}"
                    ));
                }
            } else {
                fails.push(format!("text {id} bound to missing container {cid}"));
            }
        }

        if let Some(bound_arr) = e.get("boundElements").and_then(|v| v.as_array()) {
            for b in bound_arr {
                if let Some(b_id) = b
                    .get("id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    if !by_id.contains_key(b_id) {
                        fails.push(format!("{id}.boundElements -> missing element {b_id}"));
                    }
                }
            }
        }

        let t = e.get("text").and_then(|v| v.as_str());
        let o = e.get("originalText").and_then(|v| v.as_str());
        if let (Some(t_str), Some(o_str)) = (t, o) {
            let t_words = normalize_wrapped_text(t_str);
            let o_words = normalize_wrapped_text(o_str);
            if t_words != o_words {
                let t_quoted = quote_text_for_report(t_str, 60);
                let o_quoted = quote_text_for_report(o_str, 60);
                fails.push(format!(
                    "{id}: text and originalText disagree in content, not just wrapping — one layer is invisible and will be overwritten by the other on next layout (text={t_quoted} originalText={o_quoted})"
                ));
            }
        }
    }

    if !fails.is_empty() {
        Err(fails)
    } else if warnings.is_empty() {
        Ok(format!(
            "OK: {} elements, ids unique, index-sorted, all bindings resolve",
            els.len()
        ))
    } else {
        Ok(format!(
            "OK: {} elements, ids unique, index-sorted, all bindings resolve ({} warning(s))\n  {}",
            els.len(),
            warnings.len(),
            warnings.join("\n  ")
        ))
    }
}

fn bg_repr(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => "None".to_string(),
        Some(other) => other.to_string(),
    }
}

pub fn cmd_diff(doc1: &Value, doc2: &Value) {
    let els1 = live(doc1);
    let els2 = live(doc2);

    let mut by_id1: HashMap<&str, &Value> = HashMap::new();
    for e in &els1 {
        if let Some(id) = e.get("id").and_then(|v| v.as_str()) {
            by_id1.insert(id, e);
        }
    }
    let mut by_id2: HashMap<&str, &Value> = HashMap::new();
    for e in &els2 {
        if let Some(id) = e.get("id").and_then(|v| v.as_str()) {
            by_id2.insert(id, e);
        }
    }

    let mut texts1: HashMap<&str, &Value> = HashMap::new();
    for e in &els1 {
        if e.get("type").and_then(|v| v.as_str()) == Some("text") {
            if let Some(id) = e.get("id").and_then(|v| v.as_str()) {
                texts1.insert(id, e);
            }
        }
    }
    let mut texts2: HashMap<&str, &Value> = HashMap::new();
    for e in &els2 {
        if e.get("type").and_then(|v| v.as_str()) == Some("text") {
            if let Some(id) = e.get("id").and_then(|v| v.as_str()) {
                texts2.insert(id, e);
            }
        }
    }

    let ids1: BTreeSet<&str> = by_id1.keys().copied().collect();
    let ids2: BTreeSet<&str> = by_id2.keys().copied().collect();

    let removed_ids: BTreeSet<&str> = ids1.difference(&ids2).copied().collect();
    let added_ids: BTreeSet<&str> = ids2.difference(&ids1).copied().collect();
    let common_ids: BTreeSet<&str> = ids1.intersection(&ids2).copied().collect();

    let delta = els2.len() as isize - els1.len() as isize;
    println!(
        "Summary Diff: {} elements -> {} elements (delta: {:+})",
        els1.len(),
        els2.len(),
        delta
    );

    // Type histogram diff
    let mut t1: HashMap<&str, usize> = HashMap::new();
    for e in &els1 {
        let t = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        *t1.entry(t).or_insert(0) += 1;
    }
    let mut t2: HashMap<&str, usize> = HashMap::new();
    for e in &els2 {
        let t = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        *t2.entry(t).or_insert(0) += 1;
    }
    let mut all_types: BTreeSet<&str> = t1.keys().copied().collect();
    all_types.extend(t2.keys().copied());

    let mut type_diffs: Vec<String> = Vec::new();
    for t in all_types {
        let c1 = t1.get(t).copied().unwrap_or(0);
        let c2 = t2.get(t).copied().unwrap_or(0);
        if c1 != c2 {
            type_diffs.push(format!(
                "  {t}: {c1} -> {c2} ({:+})",
                c2 as isize - c1 as isize
            ));
        }
    }
    if !type_diffs.is_empty() {
        println!("Type histogram changes:");
        for td in type_diffs {
            println!("{td}");
        }
    }

    // Color histogram diff
    let mut bg1: HashMap<&str, usize> = HashMap::new();
    for e in &els1 {
        if let Some(bg) = e
            .get("backgroundColor")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            *bg1.entry(bg).or_insert(0) += 1;
        }
    }
    let mut bg2: HashMap<&str, usize> = HashMap::new();
    for e in &els2 {
        if let Some(bg) = e
            .get("backgroundColor")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            *bg2.entry(bg).or_insert(0) += 1;
        }
    }
    let mut all_bgs: BTreeSet<&str> = bg1.keys().copied().collect();
    all_bgs.extend(bg2.keys().copied());

    let mut bg_diffs: Vec<String> = Vec::new();
    for bg in all_bgs {
        let c1 = bg1.get(bg).copied().unwrap_or(0);
        let c2 = bg2.get(bg).copied().unwrap_or(0);
        if c1 != c2 {
            bg_diffs.push(format!(
                "  {bg}: {c1} -> {c2} ({:+})",
                c2 as isize - c1 as isize
            ));
        }
    }
    if !bg_diffs.is_empty() {
        println!("Color histogram changes:");
        for bd in bg_diffs {
            println!("{bd}");
        }
    }

    // Disappeared elements
    if !removed_ids.is_empty() {
        println!("\nDisappeared elements ({}):", removed_ids.len());
        for rid in &removed_ids {
            let e = by_id1[rid];
            let mut lbl = label_of(e, &texts1);
            if lbl.is_empty() {
                lbl = element_text(e).replace('\n', " / ");
            }
            let lbl_str = if !lbl.is_empty() {
                format!(" label={lbl:?}")
            } else {
                String::new()
            };
            let e_type = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            println!("  - [{e_type} {rid}]{lbl_str} pos=({x:.0},{y:.0})");
        }
    }

    // Added elements
    if !added_ids.is_empty() {
        println!("\nAdded elements ({}):", added_ids.len());
        for aid in &added_ids {
            let e = by_id2[aid];
            let mut lbl = label_of(e, &texts2);
            if lbl.is_empty() {
                lbl = element_text(e).replace('\n', " / ");
            }
            let lbl_str = if !lbl.is_empty() {
                format!(" label={lbl:?}")
            } else {
                String::new()
            };
            let e_type = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            println!("  - [{e_type} {aid}]{lbl_str} pos=({x:.0},{y:.0})");
        }
    }

    // Modified elements
    let mut mods: Vec<String> = Vec::new();
    for cid in &common_ids {
        let e1 = by_id1[cid];
        let e2 = by_id2[cid];
        let mut changes: Vec<String> = Vec::new();

        let t1 = element_text(e1);
        let t2 = element_text(e2);
        if t1 != t2 {
            changes.push(format!("text: {t1:?} -> {t2:?}"));
        }

        let x1 = e1.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y1 = e1.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let x2 = e2.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y2 = e2.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let dx = (x1 - x2).abs();
        let dy = (y1 - y2).abs();
        if dx > 1.0 || dy > 1.0 {
            changes.push(format!(
                "position shifted by ({:+.0},{:+.0})",
                x2 - x1,
                y2 - y1
            ));
        }

        let w1 = e1.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let h1 = e1.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let w2 = e2.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let h2 = e2.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let dw = (w1 - w2).abs();
        let dh = (h1 - h2).abs();
        if dw > 1.0 || dh > 1.0 {
            changes.push(format!("size: {w1:.0}x{h1:.0} -> {w2:.0}x{h2:.0}"));
        }

        let bg1_val = e1.get("backgroundColor");
        let bg2_val = e2.get("backgroundColor");
        if bg1_val != bg2_val {
            let bg1_str = bg_repr(bg1_val);
            let bg2_str = bg_repr(bg2_val);
            changes.push(format!("bg: {bg1_str} -> {bg2_str}"));
        }

        if !changes.is_empty() {
            let mut lbl = label_of(e1, &texts1);
            if lbl.is_empty() {
                lbl = element_text(e1).replace('\n', " / ");
            }
            if lbl.is_empty() {
                lbl = cid.to_string();
            }
            let e_type = e1.get("type").and_then(|v| v.as_str()).unwrap_or("");
            mods.push(format!(
                "  - [{e_type} {cid}] ({lbl:?}): {}",
                changes.join("; ")
            ));
        }
    }
    if !mods.is_empty() {
        println!("\nModified elements ({}):", mods.len());
        for m in mods {
            println!("{m}");
        }
    }

    // Topology / Arrow binding changes
    let mut topology_changes: Vec<String> = Vec::new();
    for cid in &common_ids {
        let e1 = by_id1[cid];
        let e2 = by_id2[cid];
        if e1.get("type").and_then(|v| v.as_str()) == Some("arrow") {
            let sb1 = e1
                .get("startBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str());
            let sb2 = e2
                .get("startBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str());
            let eb1 = e1
                .get("endBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str());
            let eb2 = e2
                .get("endBinding")
                .and_then(|v| v.get("elementId"))
                .and_then(|v| v.as_str());
            if sb1 != sb2 || eb1 != eb2 {
                let sb1_str = sb1.unwrap_or("None");
                let sb2_str = sb2.unwrap_or("None");
                let eb1_str = eb1.unwrap_or("None");
                let eb2_str = eb2.unwrap_or("None");
                topology_changes.push(format!(
                    "  - [arrow {cid}] start: {sb1_str} -> {sb2_str}, end: {eb1_str} -> {eb2_str}"
                ));
            }
        }
    }
    if !topology_changes.is_empty() {
        println!(
            "\nTopology / Arrow binding changes ({}):",
            topology_changes.len()
        );
        for tc in topology_changes {
            println!("{tc}");
        }
    }
}

pub fn cmd_struct_diff(doc1: &Value, doc2: &Value) -> Vec<String> {
    let (nodes1, edges1) = get_logical_nodes_and_edges(doc1);
    let (nodes2, edges2) = get_logical_nodes_and_edges(doc2);

    let mut n1_map: HashMap<&str, &LogicalNode> = HashMap::new();
    for n in &nodes1 {
        n1_map.insert(&n.id, n);
    }
    let mut n2_map: HashMap<&str, &LogicalNode> = HashMap::new();
    for n in &nodes2 {
        n2_map.insert(&n.id, n);
    }

    let mut e1_map: HashMap<&str, &LogicalEdge> = HashMap::new();
    for e in &edges1 {
        e1_map.insert(&e.id, e);
    }
    let mut e2_map: HashMap<&str, &LogicalEdge> = HashMap::new();
    for e in &edges2 {
        e2_map.insert(&e.id, e);
    }

    let mut diffs = Vec::new();

    // Added nodes
    for n2 in &nodes2 {
        if !n1_map.contains_key(n2.id.as_str()) {
            let role_str = if !n2.role.is_empty() {
                format!(" role=\"{}\"", n2.role)
            } else {
                String::new()
            };
            diffs.push(format!(
                "+ node [{}] type=\"{}\" label=\"{}\"{}",
                n2.id, n2.elem_type, n2.label, role_str
            ));
        }
    }

    // Removed nodes
    for n1 in &nodes1 {
        if !n2_map.contains_key(n1.id.as_str()) {
            diffs.push(format!(
                "- node [{}] type=\"{}\" label=\"{}\"",
                n1.id, n1.elem_type, n1.label
            ));
        }
    }

    // Modified nodes
    for n1 in &nodes1 {
        if let Some(n2) = n2_map.get(n1.id.as_str()) {
            if n1.label != n2.label {
                diffs.push(format!(
                    "~ node [{}] relabeled: \"{}\" -> \"{}\"",
                    n1.id, n1.label, n2.label
                ));
            }
            if n1.role != n2.role {
                diffs.push(format!(
                    "~ node [{}] role: \"{}\" -> \"{}\"",
                    n1.id, n1.role, n2.role
                ));
            }
        }
    }

    // Added edges
    for e2 in &edges2 {
        if !e1_map.contains_key(e2.id.as_str()) {
            let lbl_str = if !e2.label.is_empty() {
                format!(" (label=\"{}\")", e2.label)
            } else {
                String::new()
            };
            diffs.push(format!(
                "+ edge [{}] {} {} {}{}",
                e2.id,
                e2.from_id,
                e2.arrow_op(),
                e2.to_id,
                lbl_str
            ));
        }
    }

    // Removed edges
    for e1 in &edges1 {
        if !e2_map.contains_key(e1.id.as_str()) {
            let lbl_str = if !e1.label.is_empty() {
                format!(" (label=\"{}\")", e1.label)
            } else {
                String::new()
            };
            diffs.push(format!(
                "- edge [{}] {} {} {}{}",
                e1.id,
                e1.from_id,
                e1.arrow_op(),
                e1.to_id,
                lbl_str
            ));
        }
    }

    // Modified edges
    for e1 in &edges1 {
        if let Some(e2) = e2_map.get(e1.id.as_str()) {
            if e1.from_id != e2.from_id
                || e1.to_id != e2.to_id
                || e1.bidirectional != e2.bidirectional
            {
                diffs.push(format!(
                    "~ edge [{}] retargeted: {}{}{} -> {}{}{}",
                    e1.id,
                    e1.from_id,
                    e1.arrow_op(),
                    e1.to_id,
                    e2.from_id,
                    e2.arrow_op(),
                    e2.to_id
                ));
            }
            if e1.label != e2.label {
                diffs.push(format!(
                    "~ edge [{}] relabeled: \"{}\" -> \"{}\"",
                    e1.id, e1.label, e2.label
                ));
            }
        }
    }

    diffs
}

pub fn cmd_overlap(doc: &Value) -> Result<(), Vec<String>> {
    let els = live(doc);
    let mut texts: HashMap<&str, &Value> = HashMap::new();
    for e in &els {
        if e.get("type").and_then(|v| v.as_str()) == Some("text") {
            if let Some(id) = e.get("id").and_then(|v| v.as_str()) {
                texts.insert(id, e);
            }
        }
    }

    struct BoxItem<'a> {
        id: &'a str,
        label: String,
        rect: (f64, f64, f64, f64),
    }

    let mut boxes = Vec::new();

    for e in &els {
        let e_type = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let container_id = e.get("containerId").and_then(|v| v.as_str()).unwrap_or("");

        if e_type == "arrow" || (e_type == "text" && !container_id.is_empty()) {
            continue;
        }

        let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let w = e.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let h = e.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);

        let mut lbl = label_of(e, &texts);
        if lbl.is_empty() {
            lbl = element_text(e).to_string();
        }

        boxes.push(BoxItem {
            id,
            label: lbl,
            rect: (x, y, w, h),
        });
    }

    let mut collisions = Vec::new();

    for i in 0..boxes.len() {
        for j in (i + 1)..boxes.len() {
            let b1 = &boxes[i];
            let b2 = &boxes[j];

            // Ignore nested boxes (e.g. parent container surrounding children)
            if rect_contains(b1.rect, b2.rect) || rect_contains(b2.rect, b1.rect) {
                continue;
            }

            if rects_overlap(b1.rect, b2.rect) {
                collisions.push(format!(
                    "{} ({}) overlaps with {} ({}) [{:.0},{:.0} {:.0}x{:.0} vs {:.0},{:.0} {:.0}x{:.0}]",
                    b1.id, b1.label, b2.id, b2.label,
                    b1.rect.0, b1.rect.1, b1.rect.2, b1.rect.3,
                    b2.rect.0, b2.rect.1, b2.rect.2, b2.rect.3
                ));
            }
        }
    }

    if collisions.is_empty() {
        Ok(())
    } else {
        Err(collisions)
    }
}

pub fn cmd_arrows_check(doc: &Value) -> Result<(), Vec<String>> {
    let els = live(doc);
    let mut texts: HashMap<&str, &Value> = HashMap::new();
    for e in &els {
        if e.get("type").and_then(|v| v.as_str()) == Some("text") {
            if let Some(id) = e.get("id").and_then(|v| v.as_str()) {
                texts.insert(id, e);
            }
        }
    }

    struct ShapeItem<'a> {
        id: &'a str,
        label: String,
        rect: (f64, f64, f64, f64),
    }

    let mut shapes = Vec::new();
    let mut arrows = Vec::new();

    for e in &els {
        let e_type = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let container_id = e.get("containerId").and_then(|v| v.as_str()).unwrap_or("");

        if e_type == "arrow" {
            arrows.push(e);
        } else if e_type != "text" || container_id.is_empty() {
            let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let w = e.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let h = e.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);

            let mut lbl = label_of(e, &texts);
            if lbl.is_empty() {
                lbl = element_text(e).to_string();
            }

            shapes.push(ShapeItem {
                id,
                label: lbl,
                rect: (x, y, w, h),
            });
        }
    }

    // Background zones: shapes containing >= 3 other shapes are ignored
    let mut bg_zone_ids = HashSet::new();
    for s1 in &shapes {
        let mut contained_count = 0;
        for s2 in &shapes {
            if s1.id != s2.id && rect_contains(s1.rect, s2.rect) {
                contained_count += 1;
            }
        }
        if contained_count >= 3 {
            bg_zone_ids.insert(s1.id);
        }
    }

    let mut collisions = Vec::new();

    for arrow in &arrows {
        let aid = arrow.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let s_id = arrow
            .get("startBinding")
            .and_then(|v| v.get("elementId"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let e_id = arrow
            .get("endBinding")
            .and_then(|v| v.get("elementId"))
            .and_then(|v| v.as_str())
            .unwrap_or("");

        let ax = arrow.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let ay = arrow.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);

        let points = arrow.get("points").and_then(|v| v.as_array());
        if points.is_none() {
            continue;
        }
        let pts = points.unwrap();
        if pts.len() < 2 {
            continue;
        }

        let first = pts[0].as_array();
        let last = pts.last().and_then(|v| v.as_array());
        if first.is_none() || last.is_none() {
            continue;
        }
        let (p1x, p1y) = (
            ax + first.unwrap()[0].as_f64().unwrap_or(0.0),
            ay + first.unwrap()[1].as_f64().unwrap_or(0.0),
        );
        let (p2x, p2y) = (
            ax + last.unwrap()[0].as_f64().unwrap_or(0.0),
            ay + last.unwrap()[1].as_f64().unwrap_or(0.0),
        );

        for shape in &shapes {
            if shape.id == s_id || shape.id == e_id || bg_zone_ids.contains(shape.id) {
                continue;
            }

            // Margin of 1.0 to avoid boundary grazing
            let test_rect = (
                shape.rect.0 + 1.0,
                shape.rect.1 + 1.0,
                (shape.rect.2 - 2.0).max(0.1),
                (shape.rect.3 - 2.0).max(0.1),
            );

            if segment_intersects_rect((p1x, p1y), (p2x, p2y), test_rect) {
                collisions.push(format!(
                    "arrow {aid} cuts through box {} ({})",
                    shape.id, shape.label
                ));
            }
        }
    }

    if collisions.is_empty() {
        Ok(())
    } else {
        Err(collisions)
    }
}

pub fn lib_items(doc: &Value) -> Vec<(String, Vec<Value>)> {
    if let Some(items) = doc.get("libraryItems").and_then(|v| v.as_array()) {
        items
            .iter()
            .enumerate()
            .map(|(n, it)| {
                let name = it
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("(unnamed {n})"));
                let elements = it
                    .get("elements")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                (name, elements)
            })
            .collect()
    } else if let Some(lib) = doc.get("library").and_then(|v| v.as_array()) {
        lib.iter()
            .map(|els| {
                let elements = els.as_array().cloned().unwrap_or_default();
                ("(unnamed)".to_string(), elements)
            })
            .collect()
    } else {
        Vec::new()
    }
}

pub fn cmd_lib(doc: &Value) {
    let items = lib_items(doc);
    let version = doc
        .get("version")
        .map(|v| v.to_string())
        .unwrap_or_else(|| "?".to_string());
    let source = doc.get("source").and_then(|v| v.as_str()).unwrap_or("?");
    println!(
        "{} items  (format v{version}, source {source})",
        items.len()
    );
    for (n, (name, els)) in items.iter().enumerate() {
        let val_refs: Vec<&Value> = els.iter().collect();
        let (_, _, w, h) = if els.is_empty() {
            (0.0, 0.0, 0.0, 0.0)
        } else {
            extent(&val_refs)
        };
        let mut type_set: BTreeSet<&str> = BTreeSet::new();
        for e in els {
            if let Some(t) = e.get("type").and_then(|v| v.as_str()) {
                type_set.insert(t);
            }
        }
        let types = type_set.into_iter().collect::<Vec<_>>().join("+");
        println!("#{n}\t{name}\t{} els\t{w:.0}x{h:.0}\t{types}", els.len());
    }
}

pub fn cmd_item(doc: &Value, selector: &str, after: &str, at: Option<(f64, f64)>) {
    let items = lib_items(doc);
    let picked: Vec<(String, Vec<Value>)> = if let Some(num_str) = selector.strip_prefix('#') {
        if let Ok(idx) = num_str.parse::<usize>() {
            if idx < items.len() {
                vec![items[idx].clone()]
            } else {
                vec![]
            }
        } else {
            vec![]
        }
    } else {
        items
            .iter()
            .filter(|(name, _)| name.to_lowercase().contains(&selector.to_lowercase()))
            .cloned()
            .collect()
    };

    if picked.len() != 1 {
        let names = items
            .iter()
            .enumerate()
            .map(|(n, (name, _))| format!("#{n} {name}"))
            .collect::<Vec<_>>()
            .join(", ");
        eprintln!(
            "selector {selector:?} matched {} items; choose one of: {names}",
            picked.len()
        );
        process::exit(1);
    }

    let mut els = picked[0].1.clone();
    if els.is_empty() {
        eprintln!("library item {selector:?} has no elements");
        process::exit(1);
    }

    let mut ids: HashMap<String, String> = HashMap::new();
    for e in &els {
        if let Some(id) = e.get("id").and_then(|v| v.as_str()) {
            ids.insert(id.to_string(), new_id());
        }
    }

    let mut groups: HashMap<String, String> = HashMap::new();
    for e in &els {
        if let Some(group_ids) = e.get("groupIds").and_then(|v| v.as_array()) {
            for g in group_ids {
                if let Some(g_str) = g.as_str() {
                    groups.entry(g_str.to_string()).or_insert_with(new_id);
                }
            }
        }
    }

    let mut dx = 0.0;
    let mut dy = 0.0;
    if let Some((at_x, at_y)) = at {
        let val_refs: Vec<&Value> = els.iter().collect();
        let (x0, y0, _, _) = extent(&val_refs);
        dx = at_x - x0;
        dy = at_y - y0;
    }

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    let minted = match mint_indices(after, els.len()) {
        Ok(m) => m,
        Err(err) => {
            eprintln!("{err}");
            process::exit(1);
        }
    };

    let mut rng = rand::rng();

    for (e, index) in els.iter_mut().zip(minted.iter()) {
        if let Some(old_id) = e.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()) {
            if let Some(new_id) = ids.get(&old_id) {
                e["id"] = Value::String(new_id.clone());
            }
        }

        let curr_x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let curr_y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        e["x"] = json!(curr_x + dx);
        e["y"] = json!(curr_y + dy);

        e["index"] = Value::String(index.clone());

        let seed: i32 = rng.random_range(1..=i32::MAX);
        let version_nonce: i32 = rng.random_range(1..=i32::MAX);
        e["seed"] = json!(seed);
        e["versionNonce"] = json!(version_nonce);
        e["version"] = json!(1);
        e["updated"] = json!(stamp);
        e["isDeleted"] = json!(false);

        if let Some(g_arr) = e.get("groupIds").and_then(|v| v.as_array()) {
            let new_g_arr: Vec<Value> = g_arr
                .iter()
                .filter_map(|g| g.as_str())
                .filter_map(|g_str| groups.get(g_str))
                .map(|g_id| Value::String(g_id.clone()))
                .collect();
            e["groupIds"] = Value::Array(new_g_arr);
        }

        for key in ["containerId", "frameId"] {
            if let Some(val_str) = e.get(key).and_then(|v| v.as_str()) {
                if let Some(mapped) = ids.get(val_str) {
                    e[key] = Value::String(mapped.clone());
                }
            }
        }

        if let Some(bound_arr) = e.get_mut("boundElements").and_then(|v| v.as_array_mut()) {
            for b in bound_arr {
                if let Some(b_id) = b.get("id").and_then(|v| v.as_str()) {
                    if let Some(mapped) = ids.get(b_id) {
                        b["id"] = Value::String(mapped.clone());
                    }
                }
            }
        }

        for side in ["startBinding", "endBinding"] {
            if let Some(side_obj) = e.get_mut(side).and_then(|v| v.as_object_mut()) {
                if let Some(ref_id) = side_obj.get("elementId").and_then(|v| v.as_str()) {
                    if let Some(mapped) = ids.get(ref_id) {
                        side_obj.insert("elementId".to_string(), Value::String(mapped.clone()));
                    }
                }
            }
        }
    }

    match serde_json::to_string_pretty(&els) {
        Ok(json_str) => println!("{json_str}"),
        Err(err) => {
            eprintln!("failed to serialize item JSON: {err}");
            process::exit(1);
        }
    }
}

pub fn cmd_describe(doc: &Value) {
    let elements = live(doc);
    if elements.is_empty() {
        println!("The canvas is empty. No elements to describe.");
        return;
    }

    let mut type_counts: HashMap<&str, usize> = HashMap::new();
    for e in &elements {
        let t = e.get("type").and_then(|v| v.as_str()).unwrap_or("unknown");
        *type_counts.entry(t).or_insert(0) += 1;
    }
    let mut sorted_types: Vec<_> = type_counts.into_iter().collect();
    sorted_types.sort_by_key(|&(t, _)| t);
    let types_summary = sorted_types
        .iter()
        .map(|(t, c)| format!("{}({})", t, c))
        .collect::<Vec<_>>()
        .join(", ");

    let (min_x, min_y, w, h) = extent(&elements);
    let max_x = min_x + w;
    let max_y = min_y + h;

    let texts: HashMap<&str, &Value> = elements
        .iter()
        .filter(|e| e.get("type").and_then(|v| v.as_str()) == Some("text"))
        .filter_map(|e| e.get("id").and_then(|v| v.as_str()).map(|id| (id, *e)))
        .collect();

    let mut sorted_elements = elements.clone();
    sorted_elements.sort_by(|a, b| {
        let ya = a.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let yb = b.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let row_a = (ya / 50.0).floor() as i64;
        let row_b = (yb / 50.0).floor() as i64;
        if row_a != row_b {
            row_a.cmp(&row_b)
        } else {
            let xa = a.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let xb = b.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            xa.partial_cmp(&xb).unwrap_or(std::cmp::Ordering::Equal)
        }
    });

    let mut elem_descs = Vec::new();
    for e in sorted_elements {
        let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let elem_type = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0).round() as i64;
        let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0).round() as i64;
        let width = e
            .get("width")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
            .round() as i64;
        let height = e
            .get("height")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
            .round() as i64;

        let mut parts = Vec::new();
        parts.push(format!("[{}] {}", id, elem_type));
        parts.push(format!("at ({}, {})", x, y));
        if width > 0 || height > 0 {
            parts.push(format!("size {}x{}", width, height));
        }

        let text = element_text(e);
        if !text.is_empty() {
            parts.push(format!("text: {:?}", text.replace('\n', " / ")));
        } else {
            let lbl = label_of(e, &texts);
            if !lbl.is_empty() {
                parts.push(format!("label: {:?}", lbl));
            }
        }

        if let Some(role) = e
            .get("customData")
            .and_then(|cd| cd.get("role"))
            .and_then(|v| v.as_str())
        {
            parts.push(format!("role: {}", role));
        }
        if let Some(bg) = e.get("backgroundColor").and_then(|v| v.as_str()) {
            if bg != "transparent" && !bg.is_empty() {
                parts.push(format!("bg: {}", bg));
            }
        }
        if let Some(stroke) = e.get("strokeColor").and_then(|v| v.as_str()) {
            if stroke != "#000000" && stroke != "#1e1e1e" && !stroke.is_empty() {
                parts.push(format!("stroke: {}", stroke));
            }
        }
        if e.get("locked").and_then(|v| v.as_bool()).unwrap_or(false) {
            parts.push("(locked)".to_string());
        }
        if let Some(gids) = e.get("groupIds").and_then(|v| v.as_array()) {
            let gid_strs: Vec<_> = gids.iter().filter_map(|g| g.as_str()).collect();
            if !gid_strs.is_empty() {
                parts.push(format!("groups: [{}]", gid_strs.join(", ")));
            }
        }

        elem_descs.push(format!("  {}", parts.join(" | ")));
    }

    let mut connection_descs = Vec::new();
    for e in &elements {
        if e.get("type").and_then(|v| v.as_str()) == Some("arrow") {
            let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let s = e
                .get("startBinding")
                .and_then(|b| b.get("elementId"))
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let t = e
                .get("endBinding")
                .and_then(|b| b.get("elementId"))
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let (from, to, bidirectional) = arrow_direction(e, s, t);
            let op = if bidirectional { "<-->" } else { "-->" };
            let label = label_of(e, &texts);
            if label.is_empty() {
                connection_descs.push(format!("  {} {} {} (arrow: {})", from, op, to, id));
            } else {
                connection_descs.push(format!(
                    "  {} {} {} (arrow: {}, label: {:?})",
                    from, op, to, id, label
                ));
            }
        }
    }

    let mut group_map: HashMap<String, Vec<String>> = HashMap::new();
    for e in &elements {
        let id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if let Some(gids) = e.get("groupIds").and_then(|v| v.as_array()) {
            for gid in gids.iter().filter_map(|g| g.as_str()) {
                group_map
                    .entry(gid.to_string())
                    .or_default()
                    .push(id.to_string());
            }
        }
    }
    let mut sorted_groups: Vec<_> = group_map.into_iter().collect();
    sorted_groups.sort_by(|a, b| a.0.cmp(&b.0));

    println!("## Canvas Description");
    println!("Total elements: {}", elements.len());
    println!("Types: {}", types_summary);
    println!(
        "Bounding box: ({:.0}, {:.0}) to ({:.0}, {:.0}) = {:.0}x{:.0}",
        min_x, min_y, max_x, max_y, w, h
    );
    println!();
    println!("### Elements (top-to-bottom, left-to-right):");
    for line in elem_descs {
        println!("{}", line);
    }

    if !connection_descs.is_empty() {
        println!();
        println!("### Connections:");
        for line in connection_descs {
            println!("{}", line);
        }
    }

    if !sorted_groups.is_empty() {
        println!();
        println!("### Groups:");
        for (gid, ids) in sorted_groups {
            println!("  Group {}: [{}]", gid, ids.join(", "));
        }
    }
}

pub fn lookup_json_path<'a>(val: &'a Value, path: &str) -> Option<&'a Value> {
    let mut curr = val;
    for part in path.split('.') {
        curr = curr.get(part)?;
    }
    Some(curr)
}

pub fn coerce_filter_match(actual: &Value, expected: &str) -> bool {
    match actual {
        Value::Bool(b) => {
            if expected == "true" {
                *b
            } else if expected == "false" {
                !*b
            } else {
                false
            }
        }
        Value::Number(n) => {
            if let Some(num) = n.as_f64() {
                if let Ok(exp_num) = expected.parse::<f64>() {
                    (num - exp_num).abs() < 0.0001
                } else {
                    false
                }
            } else {
                false
            }
        }
        Value::String(s) => s == expected,
        Value::Array(arr) => arr.iter().any(|item| coerce_filter_match(item, expected)),
        Value::Null => expected == "null",
        _ => false,
    }
}

pub fn cmd_query(
    doc: &Value,
    elem_type: Option<&str>,
    bbox: Option<(f64, f64, f64, f64)>,
    filters: &[(&str, &str)],
    filter_json: Option<&Value>,
) {
    let elements = live(doc);
    let mut results = Vec::new();

    for e in elements {
        if let Some(t) = elem_type {
            if e.get("type").and_then(|v| v.as_str()) != Some(t) {
                continue;
            }
        }

        if let Some((x0, y0, x1, y1)) = bbox {
            let ex = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let ey = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let ew = e.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let eh = e.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);

            if !(ex < x1 && ex + ew > x0 && ey < y1 && ey + eh > y0) {
                continue;
            }
        }

        let mut matches_all_filters = true;
        for &(k, v) in filters {
            if let Some(actual) = lookup_json_path(e, k) {
                if !coerce_filter_match(actual, v) {
                    matches_all_filters = false;
                    break;
                }
            } else {
                matches_all_filters = false;
                break;
            }
        }
        if !matches_all_filters {
            continue;
        }

        if let Some(fj) = filter_json {
            if let Some(obj) = fj.as_object() {
                let mut matches_json = true;
                for (k, expected_v) in obj {
                    if let Some(actual) = lookup_json_path(e, k) {
                        if actual != expected_v {
                            matches_json = false;
                            break;
                        }
                    } else {
                        matches_json = false;
                        break;
                    }
                }
                if !matches_json {
                    continue;
                }
            }
        }

        results.push(e.clone());
    }

    let json_str = serde_json::to_string_pretty(&results).unwrap_or_else(|_| "[]".to_string());
    println!("{json_str}");
}

pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn wrap_text_to_width(
    text: &str,
    max_width: f64,
    font_size: f64,
    font_family_code: i64,
) -> Vec<String> {
    let char_width = match font_family_code {
        2 => font_size * 0.54, // Helvetica / sans-serif
        3 => font_size * 0.60, // Cascadia / monospace
        _ => font_size * 0.56, // Virgil / cursive
    };
    let max_chars = ((max_width / char_width).floor() as usize).max(1);

    let mut result = Vec::new();
    for paragraph in text.split('\n') {
        if paragraph.is_empty() {
            result.push(String::new());
            continue;
        }

        if paragraph.chars().count() <= max_chars {
            result.push(paragraph.to_string());
            continue;
        }

        let words: Vec<&str> = paragraph.split(' ').collect();
        let mut current_line = String::new();
        let mut current_len = 0;

        for word in words {
            if word.is_empty() {
                if !current_line.is_empty() {
                    current_line.push(' ');
                    current_len += 1;
                }
                continue;
            }

            let word_len = word.chars().count();
            if current_line.is_empty() {
                if word_len > max_chars {
                    let chars: Vec<char> = word.chars().collect();
                    let chunks: Vec<_> = chars.chunks(max_chars).collect();
                    for (i, chunk) in chunks.iter().enumerate() {
                        if i + 1 == chunks.len() {
                            current_line = chunk.iter().collect();
                            current_len = current_line.chars().count();
                        } else {
                            result.push(chunk.iter().collect());
                        }
                    }
                } else {
                    current_line.push_str(word);
                    current_len = word_len;
                }
            } else if current_len + 1 + word_len <= max_chars {
                current_line.push(' ');
                current_line.push_str(word);
                current_len += 1 + word_len;
            } else {
                result.push(std::mem::take(&mut current_line));
                if word_len > max_chars {
                    let chars: Vec<char> = word.chars().collect();
                    let chunks: Vec<_> = chars.chunks(max_chars).collect();
                    for (i, chunk) in chunks.iter().enumerate() {
                        if i + 1 == chunks.len() {
                            current_line = chunk.iter().collect();
                            current_len = current_line.chars().count();
                        } else {
                            result.push(chunk.iter().collect());
                        }
                    }
                } else {
                    current_line = word.to_string();
                    current_len = word_len;
                }
            }
        }
        if !current_line.is_empty() {
            result.push(current_line);
        }
    }

    if result.is_empty() {
        vec![String::new()]
    } else {
        result
    }
}

pub fn render_svg(doc: &Value, include_background: bool) -> Result<String, String> {
    let elements = live(doc);
    let (min_x, min_y, w, h) = if elements.is_empty() {
        (0.0, 0.0, 800.0, 600.0)
    } else {
        extent(&elements)
    };

    let pad = 40.0;
    let view_x = min_x - pad;
    let view_y = min_y - pad;
    let view_w = (w + 2.0 * pad).max(100.0);
    let view_h = (h + 2.0 * pad).max(100.0);

    let bg_color = doc
        .get("appState")
        .and_then(|a| a.get("viewBackgroundColor"))
        .and_then(|v| v.as_str())
        .unwrap_or("#ffffff");

    let by_id: HashMap<&str, &Value> = elements
        .iter()
        .filter_map(|e| e.get("id").and_then(|v| v.as_str()).map(|id| (id, *e)))
        .collect();

    let mut container_by_text_id: HashMap<&str, &Value> = HashMap::new();
    for elem in &elements {
        if let Some(bound_arr) = elem.get("boundElements").and_then(|v| v.as_array()) {
            for b in bound_arr {
                if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                    if let Some(tid) = b.get("id").and_then(|v| v.as_str()) {
                        container_by_text_id.insert(tid, *elem);
                    }
                }
            }
        }
    }

    let mut svg = String::new();
    svg.push_str(&format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{:.1} {:.1} {:.1} {:.1}" width="{:.1}" height="{:.1}">"#,
        view_x, view_y, view_w, view_h, view_w, view_h
    ));
    svg.push('\n');

    svg.push_str(r##"  <defs>
    <marker id="arrowhead" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
      <path d="M 0 1 L 10 5 L 0 9 z" fill="#404040"/>
    </marker>
  </defs>
  <style>
    text { font-family: Virgil, Segoe UI Emoji, sans-serif; }
  </style>
"##);

    if include_background {
        svg.push_str(&format!(
            r#"  <rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" fill="{}" />"#,
            view_x, view_y, view_w, view_h, bg_color
        ));
        svg.push('\n');
    }

    for e in &elements {
        let elem_type = e.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let x = e.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let y = e.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let width = e.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let height = e.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let stroke_color = e
            .get("strokeColor")
            .and_then(|v| v.as_str())
            .unwrap_or("#1e1e1e");
        let stroke_width = e.get("strokeWidth").and_then(|v| v.as_f64()).unwrap_or(2.0);
        let stroke_style = e
            .get("strokeStyle")
            .and_then(|v| v.as_str())
            .unwrap_or("solid");
        let dash_attr = match stroke_style {
            "dashed" => " stroke-dasharray=\"6,6\"",
            "dotted" => " stroke-dasharray=\"2,4\"",
            _ => "",
        };
        let opacity = e.get("opacity").and_then(|v| v.as_f64()).unwrap_or(100.0);
        let opacity_attr = if opacity < 100.0 {
            format!(" opacity=\"{:.2}\"", opacity / 100.0)
        } else {
            "".to_string()
        };
        let bg = e
            .get("backgroundColor")
            .and_then(|v| v.as_str())
            .unwrap_or("transparent");
        let fill = if bg == "transparent" || bg.is_empty() {
            "none"
        } else {
            bg
        };

        match elem_type {
            "rectangle" => {
                let rx_attr =
                    if e.get("roundness").is_some() && !e.get("roundness").unwrap().is_null() {
                        " rx=\"8\" ry=\"8\""
                    } else {
                        ""
                    };
                svg.push_str(&format!(
                    r#"  <rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" fill="{}" stroke="{}" stroke-width="{:.1}"{}{}{} />"#,
                    x, y, width, height, fill, stroke_color, stroke_width, rx_attr, dash_attr, opacity_attr
                ));
                svg.push('\n');
            }
            "ellipse" => {
                let cx = x + width / 2.0;
                let cy = y + height / 2.0;
                let rx = width / 2.0;
                let ry = height / 2.0;
                svg.push_str(&format!(
                    r#"  <ellipse cx="{:.1}" cy="{:.1}" rx="{:.1}" ry="{:.1}" fill="{}" stroke="{}" stroke-width="{:.1}"{}{} />"#,
                    cx, cy, rx, ry, fill, stroke_color, stroke_width, dash_attr, opacity_attr
                ));
                svg.push('\n');
            }
            "diamond" => {
                let cx = x + width / 2.0;
                let cy = y + height / 2.0;
                svg.push_str(&format!(
                    r#"  <polygon points="{:.1},{:.1} {:.1},{:.1} {:.1},{:.1} {:.1},{:.1}" fill="{}" stroke="{}" stroke-width="{:.1}"{}{} />"#,
                    cx, y, x + width, cy, cx, y + height, x, cy, fill, stroke_color, stroke_width, dash_attr, opacity_attr
                ));
                svg.push('\n');
            }
            "line" | "arrow" => {
                let is_arrow = elem_type == "arrow";
                let marker_attr = if is_arrow {
                    " marker-end=\"url(#arrowhead)\""
                } else {
                    ""
                };
                if let Some(pts) = e.get("points").and_then(|v| v.as_array()) {
                    let mut pts_tuples: Vec<(f64, f64)> = Vec::new();
                    for p in pts {
                        if let Some(arr) = p.as_array() {
                            if arr.len() == 2 {
                                pts_tuples.push((
                                    x + arr[0].as_f64().unwrap_or(0.0),
                                    y + arr[1].as_f64().unwrap_or(0.0),
                                ));
                            }
                        } else if let Some(obj) = p.as_object() {
                            pts_tuples.push((
                                x + obj.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0),
                                y + obj.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0),
                            ));
                        }
                    }

                    let has_roundness = e.get("roundness").map(|v| !v.is_null()).unwrap_or(false);
                    if pts_tuples.len() == 2 {
                        svg.push_str(&format!(
                            r#"  <line x1="{:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="{}" stroke-width="{:.1}"{}{}{} />"#,
                            pts_tuples[0].0, pts_tuples[0].1, pts_tuples[1].0, pts_tuples[1].1,
                            stroke_color, stroke_width, dash_attr, opacity_attr, marker_attr
                        ));
                        svg.push('\n');
                    } else if pts_tuples.len() == 3 && has_roundness {
                        // Quadratic Bezier passing through pts_tuples[1] as the curve midpoint
                        let (x0, y0) = pts_tuples[0];
                        let (x1, y1) = pts_tuples[1];
                        let (x2, y2) = pts_tuples[2];
                        let cx = 2.0 * x1 - 0.5 * (x0 + x2);
                        let cy = 2.0 * y1 - 0.5 * (y0 + y2);
                        svg.push_str(&format!(
                            r#"  <path d="M {:.1},{:.1} Q {:.1},{:.1} {:.1},{:.1}" fill="none" stroke="{}" stroke-width="{:.1}"{}{}{} />"#,
                            x0, y0, cx, cy, x2, y2,
                            stroke_color, stroke_width, dash_attr, opacity_attr, marker_attr
                        ));
                        svg.push('\n');
                    } else if pts_tuples.len() > 2 {
                        let pts_str = pts_tuples
                            .iter()
                            .map(|(px, py)| format!("{:.1},{:.1}", px, py))
                            .collect::<Vec<_>>()
                            .join(" ");
                        svg.push_str(&format!(
                            r#"  <polyline points="{}" fill="none" stroke="{}" stroke-width="{:.1}"{}{}{} />"#,
                            pts_str, stroke_color, stroke_width, dash_attr, opacity_attr, marker_attr
                        ));
                        svg.push('\n');
                    }
                }
            }
            "text" => {
                let font_size = e.get("fontSize").and_then(|v| v.as_f64()).unwrap_or(20.0);
                let font_family_code = e.get("fontFamily").and_then(|v| v.as_i64()).unwrap_or(1);
                let font_family_str = match font_family_code {
                    2 => "Helvetica Neue, Arial, sans-serif",
                    3 => "Cascadia Code, monospace",
                    _ => "Virgil, Segoe UI Emoji, cursive, sans-serif",
                };

                let text_prop = e.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let orig_prop = e.get("originalText").and_then(|v| v.as_str()).unwrap_or("");
                let raw_text = if !text_prop.is_empty() {
                    if !text_prop.contains('\n') && orig_prop.contains('\n') {
                        orig_prop
                    } else {
                        text_prop
                    }
                } else {
                    orig_prop
                };

                let clean_text = raw_text.replace("\r\n", "\n").replace('\r', "\n");
                if clean_text.is_empty() {
                    continue;
                }

                let container_opt = e
                    .get("containerId")
                    .and_then(|v| v.as_str())
                    .and_then(|cid| by_id.get(cid))
                    .or_else(|| {
                        let text_id = e.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        container_by_text_id.get(text_id)
                    });

                let line_height = font_size * 1.25;

                let (lines, text_x, text_anchor, first_line_y) = if let Some(cont) = container_opt {
                    let cont_type = cont.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    if cont_type == "arrow" || cont_type == "line" {
                        let text_align = e
                            .get("textAlign")
                            .and_then(|v| v.as_str())
                            .unwrap_or("center");
                        let text_anchor = match text_align {
                            "center" => "middle",
                            "right" => "end",
                            _ => "start",
                        };

                        let lines: Vec<String> =
                            clean_text.split('\n').map(|s| s.to_string()).collect();
                        let total_h = (lines.len() as f64) * line_height;

                        let (tx, fy) = if x.abs() > 0.001 || y.abs() > 0.001 {
                            let tx = match text_align {
                                "center" => x + width / 2.0,
                                "right" => x + width,
                                _ => x,
                            };
                            let fy = y + font_size * 0.85;
                            (tx, fy)
                        } else {
                            let (mid_x, mid_y) = get_arrow_midpoint(cont);
                            let fy = mid_y - (total_h / 2.0) + font_size * 0.85;
                            (mid_x, fy)
                        };
                        (lines, tx, text_anchor, fy)
                    } else {
                        let cx = cont.get("x").and_then(|v| v.as_f64()).unwrap_or(x);
                        let cy = cont.get("y").and_then(|v| v.as_f64()).unwrap_or(y);
                        let cw = cont.get("width").and_then(|v| v.as_f64()).unwrap_or(width);
                        let ch = cont
                            .get("height")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(height);

                        let pad = 10.0;
                        let usable_w = match cont_type {
                            "ellipse" => (cw * 0.75 - 2.0 * pad).max(20.0),
                            "diamond" => (cw * 0.65 - 2.0 * pad).max(20.0),
                            _ => (cw - 2.0 * pad).max(20.0),
                        };

                        let lines =
                            wrap_text_to_width(&clean_text, usable_w, font_size, font_family_code);
                        let total_h = (lines.len() as f64) * line_height;

                        let text_align = e
                            .get("textAlign")
                            .and_then(|v| v.as_str())
                            .unwrap_or("center");
                        let (tx, text_anchor) = match text_align {
                            "left" => (cx + pad, "start"),
                            "right" => (cx + cw - pad, "end"),
                            _ => (cx + cw / 2.0, "middle"),
                        };

                        let vert_align = e
                            .get("verticalAlign")
                            .and_then(|v| v.as_str())
                            .unwrap_or("middle");
                        let start_y = match vert_align {
                            "top" => cy + pad,
                            "bottom" => cy + ch - pad - total_h,
                            _ => cy + (ch - total_h) / 2.0,
                        };
                        let fy = start_y + font_size * 0.85;

                        (lines, tx, text_anchor, fy)
                    }
                } else {
                    let text_align = e
                        .get("textAlign")
                        .and_then(|v| v.as_str())
                        .unwrap_or("left");
                    let text_anchor = match text_align {
                        "center" => "middle",
                        "right" => "end",
                        _ => "start",
                    };
                    let tx = match text_align {
                        "center" => x + width / 2.0,
                        "right" => x + width,
                        _ => x,
                    };

                    let lines: Vec<String> =
                        clean_text.split('\n').map(|s| s.to_string()).collect();
                    let total_h = (lines.len() as f64) * line_height;

                    let vert_align = e
                        .get("verticalAlign")
                        .and_then(|v| v.as_str())
                        .unwrap_or("top");
                    let start_y = match vert_align {
                        "middle" => y + (height - total_h) / 2.0,
                        "bottom" => y + height - total_h,
                        _ => y,
                    };
                    let fy = start_y + font_size * 0.85;

                    (lines, tx, text_anchor, fy)
                };

                svg.push_str(&format!(
                    r#"  <text x="{:.1}" y="{:.1}" font-size="{:.1}" font-family="{}" fill="{}" text-anchor="{}"{}>"#,
                    text_x, first_line_y, font_size, font_family_str, stroke_color, text_anchor, opacity_attr
                ));
                svg.push('\n');
                for (i, line) in lines.iter().enumerate() {
                    let line_y = first_line_y + (i as f64) * line_height;
                    svg.push_str(&format!(
                        r#"    <tspan x="{:.1}" y="{:.1}">{}</tspan>"#,
                        text_x,
                        line_y,
                        xml_escape(line)
                    ));
                    svg.push('\n');
                }
                svg.push_str("  </text>\n");
            }
            _ => {}
        }
    }

    svg.push_str("</svg>\n");
    Ok(svg)
}

pub fn cmd_screenshot(
    doc: &Value,
    out_path: Option<&str>,
    format: Option<&str>,
    no_background: bool,
) {
    let fmt = format.unwrap_or_else(|| {
        if let Some(p) = out_path {
            if p.ends_with(".png") {
                "png"
            } else {
                "svg"
            }
        } else {
            "svg"
        }
    });

    let svg_content = match render_svg(doc, !no_background) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to render SVG: {e}");
            process::exit(1);
        }
    };

    if fmt == "svg" {
        if let Some(p) = out_path {
            if let Err(e) = fs::write(p, &svg_content) {
                eprintln!("failed to write SVG to {p:?}: {e}");
                process::exit(1);
            }
            let res = json!({
                "success": true,
                "file": p,
                "format": "svg"
            });
            println!("{}", serde_json::to_string_pretty(&res).unwrap());
        } else {
            print!("{svg_content}");
        }
        return;
    }

    if fmt == "png" {
        let target_png = match out_path {
            Some(p) => p.to_string(),
            None => {
                eprintln!("--format png requires --out <path.png>");
                process::exit(1);
            }
        };

        let temp_svg = format!("{}.tmp.svg", target_png);
        if let Err(e) = fs::write(&temp_svg, &svg_content) {
            eprintln!("failed to write temporary SVG: {e}");
            process::exit(1);
        }

        let mut rasterized = false;
        let tools = [
            ("resvg", vec![temp_svg.as_str(), target_png.as_str()]),
            (
                "rsvg-convert",
                vec!["-f", "png", "-o", target_png.as_str(), temp_svg.as_str()],
            ),
            ("magick", vec![temp_svg.as_str(), target_png.as_str()]),
            ("convert", vec![temp_svg.as_str(), target_png.as_str()]),
        ];

        for (cmd, args) in &tools {
            if let Ok(status) = process::Command::new(cmd).args(args).status() {
                if status.success() {
                    rasterized = true;
                    break;
                }
            }
        }

        let _ = fs::remove_file(&temp_svg);

        if rasterized {
            let res = json!({
                "success": true,
                "file": target_png,
                "format": "png"
            });
            println!("{}", serde_json::to_string_pretty(&res).unwrap());
        } else {
            let fallback_svg = format!("{}.svg", target_png.trim_end_matches(".png"));
            let _ = fs::write(&fallback_svg, &svg_content);
            eprintln!(
                "Notice: PNG rasterizer not found on PATH (resvg, rsvg-convert, or ImageMagick required). Saved vector SVG to {:?} instead.",
                fallback_svg
            );
            let res = json!({
                "success": true,
                "file": fallback_svg,
                "format": "svg",
                "note": "Rasterizer unavailable; saved SVG fallback"
            });
            println!("{}", serde_json::to_string_pretty(&res).unwrap());
        }
    }
}

pub fn cmd_apply(doc: &mut Value, patch_val: &Value) -> Result<(usize, usize, usize), String> {
    let mut created_count = 0;
    let mut updated_count = 0;
    let mut deleted_count = 0;

    let (creates, updates, deletes) = if let Some(arr) = patch_val.as_array() {
        (Some(arr.as_slice()), None, None)
    } else if let Some(obj) = patch_val.as_object() {
        let c = obj
            .get("create")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice());
        let u = obj
            .get("update")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice());
        let d = obj
            .get("delete")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice());
        (c, u, d)
    } else {
        return Err(
            "apply patch must be a JSON array or object with create/update/delete".to_string(),
        );
    };

    if let Some(create_items) = creates {
        for item in create_items {
            let elem_type = item
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("rectangle");
            let text = item.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let at = item.get("at").and_then(|v| v.as_array()).and_then(|a| {
                if a.len() == 2 {
                    Some((a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0)))
                } else {
                    None
                }
            });
            let custom_id = item.get("id").and_then(|v| v.as_str());

            if elem_type == "arrow" {
                let from = item
                    .get("startElementId")
                    .or_else(|| item.get("from"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let to = item
                    .get("endElementId")
                    .or_else(|| item.get("to"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let label = item
                    .get("label")
                    .or_else(|| item.get("text"))
                    .and_then(|v| v.as_str());
                let color = item
                    .get("color")
                    .or_else(|| item.get("strokeColor"))
                    .and_then(|v| v.as_str());
                let curved = item.get("curved").and_then(|v| v.as_bool());
                let stroke_style = item
                    .get("strokeStyle")
                    .or_else(|| item.get("stroke_style"))
                    .and_then(|v| v.as_str());
                mutate_connect(doc, from, to, label, color, curved, stroke_style)?;
            } else if elem_type == "text" {
                let at_pos = at.unwrap_or((100.0, 100.0));
                let font_size = item.get("fontSize").and_then(|v| v.as_f64());
                let color = item
                    .get("color")
                    .or_else(|| item.get("strokeColor"))
                    .and_then(|v| v.as_str());
                mutate_add_text(doc, text, at_pos, font_size, color)?;
            } else {
                let size = item.get("size").and_then(|v| v.as_array()).and_then(|a| {
                    if a.len() == 2 {
                        Some((a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0)))
                    } else {
                        None
                    }
                });
                let role = item.get("role").and_then(|v| v.as_str());
                let color = item
                    .get("color")
                    .or_else(|| item.get("backgroundColor"))
                    .and_then(|v| v.as_str());
                let angle = item.get("angle").and_then(|v| v.as_f64());
                let roughness = item.get("roughness").and_then(|v| v.as_f64());
                let fill_style = item
                    .get("fillStyle")
                    .or_else(|| item.get("fill_style"))
                    .and_then(|v| v.as_str());
                let stroke_style = item
                    .get("strokeStyle")
                    .or_else(|| item.get("stroke_style"))
                    .and_then(|v| v.as_str());
                let preset = item.get("preset").and_then(|v| v.as_str());
                mutate_add_node(
                    doc,
                    elem_type,
                    text,
                    at,
                    size,
                    role,
                    color,
                    None,
                    custom_id,
                    angle,
                    roughness,
                    fill_style,
                    stroke_style,
                    preset,
                )?;
            }
            created_count += 1;
        }
    }

    if let Some(update_items) = updates {
        for item in update_items {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "update item missing 'id'".to_string())?;
            let updates_map = if let Some(set_obj) = item.get("set") {
                set_obj
            } else {
                item
            };
            mutate_update_elem(doc, id, updates_map)?;
            updated_count += 1;
        }
    }

    if let Some(delete_items) = deletes {
        for item in delete_items {
            if let Some(id) = item.as_str() {
                mutate_delete_elem(doc, id, true)?;
                deleted_count += 1;
            }
        }
    }

    Ok((created_count, updated_count, deleted_count))
}

pub fn cmd_snapshot_save(file_path: &str, doc: &Value, name: &str) -> Result<(), String> {
    let path = std::path::Path::new(file_path);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("canvas");
    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let snap_dir = parent.join(format!(".snapshots_{}", stem));
    fs::create_dir_all(&snap_dir).map_err(|e| format!("failed to create snapshot dir: {e}"))?;

    let snap_file = snap_dir.join(format!("{}.json", name));
    let elements = live(doc);
    let snap_obj = json!({
        "name": name,
        "createdAt": chrono::Utc::now().to_rfc3339(),
        "elementCount": elements.len(),
        "elements": elements
    });

    let content = serde_json::to_string_pretty(&snap_obj).map_err(|e| e.to_string())?;
    fs::write(&snap_file, content).map_err(|e| format!("failed to write snapshot file: {e}"))?;
    println!("OK: saved snapshot '{name}' ({} elements)", elements.len());
    Ok(())
}

pub fn cmd_snapshot_list(file_path: &str) -> Result<(), String> {
    let path = std::path::Path::new(file_path);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("canvas");
    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let snap_dir = parent.join(format!(".snapshots_{}", stem));

    if !snap_dir.exists() {
        println!("[]");
        return Ok(());
    }

    let mut list = Vec::new();
    if let Ok(entries) = fs::read_dir(&snap_dir) {
        for entry in entries.flatten() {
            if let Ok(content) = fs::read_to_string(entry.path()) {
                if let Ok(val) = serde_json::from_str::<Value>(&content) {
                    list.push(json!({
                        "name": val.get("name").unwrap_or(&Value::Null),
                        "createdAt": val.get("createdAt").unwrap_or(&Value::Null),
                        "elementCount": val.get("elementCount").unwrap_or(&Value::Null),
                    }));
                }
            }
        }
    }

    let json_str = serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?;
    println!("{json_str}");
    Ok(())
}

pub fn cmd_snapshot_restore(file_path: &str, doc: &mut Value, name: &str) -> Result<(), String> {
    let path = std::path::Path::new(file_path);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("canvas");
    let parent = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let snap_file = parent
        .join(format!(".snapshots_{}", stem))
        .join(format!("{}.json", name));

    if !snap_file.exists() {
        return Err(format!("Snapshot '{name}' not found at {:?}", snap_file));
    }

    let content =
        fs::read_to_string(&snap_file).map_err(|e| format!("failed to read snapshot: {e}"))?;
    let snap_obj: Value =
        serde_json::from_str(&content).map_err(|e| format!("invalid snapshot JSON: {e}"))?;

    let snap_elements = snap_obj
        .get("elements")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "snapshot missing elements array".to_string())?;

    doc["elements"] = json!(snap_elements);
    let is_obsidian = is_obsidian_excalidraw_md(&fs::read_to_string(file_path).unwrap_or_default());
    atomic_save_ex(file_path, doc, is_obsidian)?;
    println!(
        "OK: restored snapshot '{name}' ({} elements)",
        snap_elements.len()
    );
    Ok(())
}

// ============================================================================
// Main CLI Dispatch
// ============================================================================

fn main() {
    let raw_args: Vec<String> = std::env::args().collect();
    if raw_args.is_empty() {
        process::exit(1);
    }

    let mut color_choice = ColorChoice::Auto;
    let mut args: Vec<String> = Vec::with_capacity(raw_args.len());

    for a in raw_args {
        if a == "--no-color" {
            color_choice = ColorChoice::Never;
        } else if a == "--color=always" || a == "--color=true" {
            color_choice = ColorChoice::Always;
        } else if a == "--color=never" || a == "--color=false" {
            color_choice = ColorChoice::Never;
        } else if a == "--color=auto" {
            color_choice = ColorChoice::Auto;
        } else {
            args.push(a);
        }
    }

    if args.len() < 2 {
        let styler = Styler::new(should_color(color_choice, false));
        eprintln!("{}", render_brief_usage(&styler));
        process::exit(1);
    }

    // Check for help flags
    let is_help_arg = |s: &str| s == "--help" || s == "-h" || s == "help";
    let has_help = args.iter().skip(1).any(|a| is_help_arg(a));

    if has_help {
        let styler = Styler::new(should_color(color_choice, true));
        let non_help_args: Vec<&str> = args
            .iter()
            .skip(1)
            .filter(|a| !is_help_arg(a))
            .map(|s| s.as_str())
            .collect();

        if non_help_args.is_empty() {
            print!("{}", render_full_man_page(&styler));
            process::exit(0);
        }

        // Check if one of the non-help args is a known command
        let target_cmd = non_help_args.iter().find(|&&a| is_known_subcommand(a));
        if let Some(&cmd) = target_cmd {
            if let Some(help_text) = render_subcommand_help(cmd, &styler) {
                print!("{help_text}");
                process::exit(0);
            }
        }

        // If invoked as `pkb-excalidraw help <subcmd>` or `pkb-excalidraw --help <subcmd>`
        if args[1] == "help" || args[1] == "--help" || args[1] == "-h" {
            let req = non_help_args[0];
            if let Some(help_text) = render_subcommand_help(req, &styler) {
                print!("{help_text}");
                process::exit(0);
            } else {
                eprintln!("{}Unknown subcommand: {req}{}", styler.bold, styler.reset);
                eprintln!(
                    "\nRun 'pkb-excalidraw --help' for the complete list of available commands."
                );
                process::exit(1);
            }
        }

        // Otherwise (e.g. `pkb-excalidraw FILE --help` where FILE is not a command)
        print!("{}", render_full_man_page(&styler));
        process::exit(0);
    }

    // Normalize command positioning:
    // Support both `pkb-excalidraw FILE COMMAND [args]` and `pkb-excalidraw COMMAND FILE [args]`
    let known_modes = [
        "summary",
        "map",
        "style",
        "check",
        "reindex",
        "diff",
        "struct-diff",
        "lib",
        "item",
        "nodes",
        "edges",
        "arrows",
        "inspect",
        "get",
        "add-node",
        "update-node",
        "add-text",
        "connect",
        "set-text",
        "fit",
        "set-stroke-style",
        "move-elem",
        "delete-elem",
        "batch",
        "theme",
        "overlap",
        "arrows-check",
        "describe",
        "screenshot",
        "arrange",
        "align",
        "distribute",
        "group",
        "ungroup",
        "lock",
        "unlock",
        "duplicate",
        "update",
        "query",
        "apply",
        "export",
        "import",
        "snapshot",
        "clear",
    ];

    let (file_path, mode, extra_args) = if known_modes.contains(&args[1].as_str()) && args.len() > 2
    {
        let m = args[1].as_str();
        let f = &args[2];
        let extra = &args[3..];
        (f, m, extra)
    } else {
        let f = &args[1];
        let m = if args.len() > 2 {
            args[2].as_str()
        } else {
            "summary"
        };
        let extra = if args.len() > 3 {
            &args[3..]
        } else {
            &[] as &[String]
        };
        (f, m, extra)
    };

    let file_content = match fs::read_to_string(file_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("failed to read {file_path:?}: {e}");
            process::exit(1);
        }
    };

    let (json_str, is_obsidian) = if is_obsidian_excalidraw_md(&file_content) {
        match extract_scene_json_from_obsidian_md(&file_content) {
            Ok(j) => (j, true),
            Err(e) => {
                eprintln!(
                    "failed to extract JSON from Obsidian Excalidraw file {file_path:?}: {e}"
                );
                process::exit(1);
            }
        }
    } else {
        (file_content.clone(), false)
    };

    let mut doc: Value = match serde_json::from_str(&json_str) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("failed to parse JSON from {file_path:?}: {e}");
            process::exit(1);
        }
    };

    match mode {
        "summary" => cmd_summary(&doc),
        "map" => cmd_map(&doc),
        "nodes" => {
            if extra_args.iter().any(|a| a == "--label-only") {
                cmd_nodes_label_only(&doc);
            } else {
                cmd_nodes(&doc);
            }
        }
        "edges" | "arrows" => cmd_edges(&doc),
        "inspect" => {
            if extra_args.is_empty() {
                eprintln!("inspect mode requires an element id: pkb-excalidraw FILE inspect <id>");
                process::exit(1);
            }
            cmd_inspect(&doc, &extra_args[0]);
        }
        "get" => {
            if extra_args.is_empty() {
                eprintln!("get mode requires an element id: pkb-excalidraw FILE get <id>");
                process::exit(1);
            }
            cmd_get(&doc, &extra_args[0]);
        }
        "style" => cmd_style(&doc),
        "check" => {
            let fix = extra_args.iter().any(|a| a == "--fix");
            if fix {
                let repaired_indices = match cmd_reindex(&mut doc) {
                    Ok(n) => n,
                    Err(e) => {
                        eprintln!("error repairing indices: {e}");
                        process::exit(1);
                    }
                };
                let repaired_dims = repair_points_dimensions(&mut doc);
                if repaired_indices > 0 || repaired_dims > 0 {
                    if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                        eprintln!("error saving repaired file: {e}");
                        process::exit(1);
                    }
                    match cmd_check(&doc) {
                        Ok(msg) => {
                            if repaired_dims > 0 {
                                println!(
                                    "OK: repaired {repaired_indices} index key(s) and {repaired_dims} linear dimension(s); {msg}"
                                );
                            } else {
                                println!("OK: repaired {repaired_indices} index key(s); {msg}");
                            }
                            process::exit(0);
                        }
                        Err(fails) => {
                            println!("FAIL");
                            for f in fails {
                                println!("  {f}");
                            }
                            process::exit(1);
                        }
                    }
                }
            }
            match cmd_check(&doc) {
                Ok(msg) => {
                    println!("{msg}");
                    process::exit(0);
                }
                Err(fails) => {
                    println!("FAIL");
                    for f in fails {
                        println!("  {f}");
                    }
                    process::exit(1);
                }
            }
        }
        "reindex" => match cmd_reindex(&mut doc) {
            Ok(repaired) => {
                let total = doc
                    .get("elements")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                if repaired > 0 {
                    if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                        eprintln!("error saving reindexed file: {e}");
                        process::exit(1);
                    }
                } else if let Err(fails) = cmd_check(&doc) {
                    println!("FAIL");
                    for f in fails {
                        println!("  {f}");
                    }
                    process::exit(1);
                }
                println!("OK: reindexed {repaired} elements ({total} total)");
            }
            Err(e) => {
                eprintln!("error reindexing elements: {e}");
                process::exit(1);
            }
        },
        "overlap" => match cmd_overlap(&doc) {
            Ok(_) => {
                println!("OK: No overlapping elements detected.");
                process::exit(0);
            }
            Err(collisions) => {
                println!("OVERLAP DETECTED ({} collisions):", collisions.len());
                for c in collisions {
                    println!("  {c}");
                }
                process::exit(1);
            }
        },
        "arrows-check" => match cmd_arrows_check(&doc) {
            Ok(_) => {
                println!("OK: No arrow collisions detected.");
                process::exit(0);
            }
            Err(collisions) => {
                println!(
                    "ARROW INTERSECTION DETECTED ({} collisions):",
                    collisions.len()
                );
                for c in collisions {
                    println!("  {c}");
                }
                process::exit(1);
            }
        },
        "diff" => {
            if extra_args.is_empty() {
                eprintln!("diff mode requires a second file: pkb-excalidraw FILE1 diff FILE2");
                process::exit(1);
            }
            let file2_path = &extra_args[0];
            let file2_content = match fs::read_to_string(file2_path) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("failed to read second file {file2_path:?}: {e}");
                    process::exit(1);
                }
            };
            let doc2: Value = match serde_json::from_str(&file2_content) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("failed to parse JSON from {file2_path:?}: {e}");
                    process::exit(1);
                }
            };
            cmd_diff(&doc, &doc2);
        }
        "struct-diff" => {
            if extra_args.is_empty() {
                eprintln!("struct-diff mode requires a second file: pkb-excalidraw FILE1 struct-diff FILE2");
                process::exit(1);
            }
            let file2_path = &extra_args[0];
            let file2_content = match fs::read_to_string(file2_path) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("failed to read second file {file2_path:?}: {e}");
                    process::exit(1);
                }
            };
            let doc2: Value = match serde_json::from_str(&file2_content) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("failed to parse JSON from {file2_path:?}: {e}");
                    process::exit(1);
                }
            };
            let diffs = cmd_struct_diff(&doc, &doc2);
            for d in diffs {
                println!("{d}");
            }
        }
        "lib" => {
            cmd_lib(&doc);
        }
        "item" => {
            if extra_args.is_empty() {
                eprintln!("item mode needs a SELECTOR (a name substring or #N from `lib`)");
                process::exit(1);
            }
            let selector = &extra_args[0];
            let mut opts = &extra_args[1..];
            let mut after: Option<String> = None;
            let mut at: Option<(f64, f64)> = None;

            while !opts.is_empty() {
                let flag = &opts[0];
                opts = &opts[1..];
                if flag == "--after" && !opts.is_empty() {
                    after = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--at" && !opts.is_empty() {
                    let parts: Vec<&str> = opts[0].split(',').collect();
                    opts = &opts[1..];
                    if parts.len() == 2 {
                        let x = parts[0].parse::<f64>().unwrap_or(0.0);
                        let y = parts[1].parse::<f64>().unwrap_or(0.0);
                        at = Some((x, y));
                    } else {
                        eprintln!("invalid coordinates for --at: expected X,Y");
                        process::exit(1);
                    }
                } else {
                    eprintln!("unrecognised argument: {flag}");
                    process::exit(1);
                }
            }

            let after = match after {
                Some(a) => a,
                None => {
                    eprintln!("item mode needs --after INDEX — the target file's max index, from `summary`");
                    process::exit(1);
                }
            };

            cmd_item(&doc, selector, &after, at);
        }

        "update-node" => {
            let mut opts = extra_args;
            let mut target_id = "".to_string();
            let mut angle: Option<f64> = None;
            let mut roughness: Option<f64> = None;
            let mut fill_style: Option<String> = None;
            let mut stroke_style: Option<String> = None;
            let mut preset: Option<String> = None;

            while !opts.is_empty() {
                let flag = &opts[0];
                opts = &opts[1..];
                if flag == "--id" && !opts.is_empty() {
                    target_id = opts[0].clone();
                    opts = &opts[1..];
                } else if flag == "--angle" && !opts.is_empty() {
                    angle = opts[0].parse::<f64>().ok();
                    opts = &opts[1..];
                } else if flag == "--roughness" && !opts.is_empty() {
                    roughness = opts[0].parse::<f64>().ok();
                    opts = &opts[1..];
                } else if flag == "--fill-style" && !opts.is_empty() {
                    fill_style = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--stroke-style" && !opts.is_empty() {
                    stroke_style = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--preset" && !opts.is_empty() {
                    preset = Some(opts[0].clone());
                    opts = &opts[1..];
                } else {
                    eprintln!("unrecognised argument: {flag}");
                    std::process::exit(1);
                }
            }

            if target_id.is_empty() {
                eprintln!("--id is required for update-node");
                std::process::exit(1);
            }

            if let Err(e) = mutate_update_node(
                &mut doc,
                &target_id,
                angle,
                roughness,
                fill_style.as_deref(),
                stroke_style.as_deref(),
                preset.as_deref(),
            ) {
                eprintln!("error updating node: {e}");
                std::process::exit(1);
            }
            if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                eprintln!("error saving: {e}");
                std::process::exit(1);
            }
            println!("OK: updated node {}", target_id);
        }

        "add-node" => {
            let mut opts = extra_args;
            let mut elem_type = "rectangle".to_string();
            let mut text = "".to_string();
            let mut at: Option<(f64, f64)> = None;
            let mut size: Option<(f64, f64)> = None;
            let mut role: Option<String> = None;
            let mut color: Option<String> = None;
            let mut custom_id: Option<String> = None;
            let mut angle: Option<f64> = None;
            let mut roughness: Option<f64> = None;
            let mut fill_style: Option<String> = None;
            let mut stroke_style: Option<String> = None;
            let mut preset: Option<String> = None;

            while !opts.is_empty() {
                let flag = &opts[0];
                opts = &opts[1..];
                if flag == "--type" && !opts.is_empty() {
                    elem_type = opts[0].clone();
                    opts = &opts[1..];
                } else if flag == "--text" && !opts.is_empty() {
                    text = opts[0].clone();
                    opts = &opts[1..];
                } else if flag == "--at" && !opts.is_empty() {
                    let parts: Vec<&str> = opts[0].split(',').collect();
                    opts = &opts[1..];
                    if parts.len() == 2 {
                        let x = parts[0].parse::<f64>().unwrap_or(0.0);
                        let y = parts[1].parse::<f64>().unwrap_or(0.0);
                        at = Some((x, y));
                    }
                } else if flag == "--size" && !opts.is_empty() {
                    let parts: Vec<&str> = opts[0].split(',').collect();
                    opts = &opts[1..];
                    if parts.len() == 2 {
                        let w = parts[0].parse::<f64>().unwrap_or(100.0);
                        let h = parts[1].parse::<f64>().unwrap_or(50.0);
                        size = Some((w, h));
                    }
                } else if flag == "--role" && !opts.is_empty() {
                    role = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--color" && !opts.is_empty() {
                    color = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--id" && !opts.is_empty() {
                    custom_id = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--angle" && !opts.is_empty() {
                    angle = opts[0].parse().ok();
                    opts = &opts[1..];
                } else if flag == "--roughness" && !opts.is_empty() {
                    roughness = opts[0].parse().ok();
                    opts = &opts[1..];
                } else if flag == "--fill-style" && !opts.is_empty() {
                    fill_style = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--stroke-style" {
                    if opts.is_empty() {
                        eprintln!("missing value for --stroke-style");
                        std::process::exit(1);
                    }
                    stroke_style = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--preset" && !opts.is_empty() {
                    preset = Some(opts[0].clone());
                    opts = &opts[1..];
                }
            }

            match mutate_add_node(
                &mut doc,
                &elem_type,
                &text,
                at,
                size,
                role.as_deref(),
                color.as_deref(),
                None,
                custom_id.as_deref(),
                angle,
                roughness,
                fill_style.as_deref(),
                stroke_style.as_deref(),
                preset.as_deref(),
            ) {
                Ok((sid, tid)) => {
                    if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                        eprintln!("error saving file: {e}");
                        process::exit(1);
                    }
                    println!("OK: created node {sid} (text {tid})");
                }
                Err(e) => {
                    eprintln!("error creating node: {e}");
                    process::exit(1);
                }
            }
        }
        "add-text" => {
            let mut opts = extra_args;
            let mut text = "".to_string();
            let mut at: Option<(f64, f64)> = None;
            let mut font_size: Option<f64> = None;
            let mut color: Option<String> = None;

            while !opts.is_empty() {
                let flag = &opts[0];
                opts = &opts[1..];
                if flag == "--text" && !opts.is_empty() {
                    text = opts[0].clone();
                    opts = &opts[1..];
                } else if flag == "--at" && !opts.is_empty() {
                    let parts: Vec<&str> = opts[0].split(',').collect();
                    opts = &opts[1..];
                    if parts.len() == 2 {
                        let x = parts[0].parse::<f64>().unwrap_or(0.0);
                        let y = parts[1].parse::<f64>().unwrap_or(0.0);
                        at = Some((x, y));
                    }
                } else if flag == "--font-size" && !opts.is_empty() {
                    font_size = opts[0].parse::<f64>().ok();
                    opts = &opts[1..];
                } else if flag == "--color" && !opts.is_empty() {
                    color = Some(opts[0].clone());
                    opts = &opts[1..];
                }
            }

            let at_coords = at.unwrap_or((100.0, 100.0));
            match mutate_add_text(&mut doc, &text, at_coords, font_size, color.as_deref()) {
                Ok(tid) => {
                    if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                        eprintln!("error saving file: {e}");
                        process::exit(1);
                    }
                    println!("OK: created text {tid}");
                }
                Err(e) => {
                    eprintln!("error creating text: {e}");
                    process::exit(1);
                }
            }
        }
        "connect" => {
            let mut opts = extra_args;
            let mut from_id = "".to_string();
            let mut to_id = "".to_string();
            let mut label: Option<String> = None;
            let mut color: Option<String> = None;
            let mut curved: Option<bool> = None;
            let mut stroke_style: Option<String> = None;

            while !opts.is_empty() {
                let flag = &opts[0];
                opts = &opts[1..];
                if flag == "--from" && !opts.is_empty() {
                    from_id = opts[0].clone();
                    opts = &opts[1..];
                } else if flag == "--to" && !opts.is_empty() {
                    to_id = opts[0].clone();
                    opts = &opts[1..];
                } else if flag == "--label" && !opts.is_empty() {
                    label = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--color" && !opts.is_empty() {
                    color = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--curved" {
                    curved = Some(true);
                } else if flag == "--stroke-style" && !opts.is_empty() {
                    stroke_style = Some(opts[0].clone());
                    opts = &opts[1..];
                }
            }

            if from_id.is_empty() || to_id.is_empty() {
                eprintln!("connect requires --from <id1> and --to <id2>");
                process::exit(1);
            }

            match mutate_connect(
                &mut doc,
                &from_id,
                &to_id,
                label.as_deref(),
                color.as_deref(),
                curved,
                stroke_style.as_deref(),
            ) {
                Ok(aid) => {
                    if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                        eprintln!("error saving file: {e}");
                        process::exit(1);
                    }
                    println!("OK: connected {from_id} -> {to_id} with arrow {aid}");
                }
                Err(e) => {
                    eprintln!("error connecting: {e}");
                    process::exit(1);
                }
            }
        }
        "set-text" | "fit" => {
            if extra_args.len() < 2 {
                eprintln!("set-text requires <id> and \"<new_text>\"");
                process::exit(1);
            }
            let target_id = &extra_args[0];
            let new_text = &extra_args[1];

            match mutate_set_text(&mut doc, target_id, new_text) {
                Ok(_) => {
                    if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                        eprintln!("error saving file: {e}");
                        process::exit(1);
                    }
                    println!("OK: updated text for {target_id}");
                }
                Err(e) => {
                    eprintln!("error setting text: {e}");
                    process::exit(1);
                }
            }
        }
        "set-stroke-style" => {
            if extra_args.len() < 2 {
                eprintln!("set-stroke-style requires <id> and <style> (solid, dashed, dotted)");
                process::exit(1);
            }
            let target_id = &extra_args[0];
            let stroke_style = &extra_args[1];

            match mutate_set_stroke_style(&mut doc, target_id, stroke_style) {
                Ok(_) => {
                    if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                        eprintln!("error saving file: {e}");
                        process::exit(1);
                    }
                    println!("OK: set strokeStyle of {target_id} to {stroke_style}");
                }
                Err(e) => {
                    eprintln!("error setting stroke style: {e}");
                    process::exit(1);
                }
            }
        }
        "move-elem" => {
            if extra_args.is_empty() {
                eprintln!("move-elem requires <id> [--to X,Y | --by DX,DY]");
                process::exit(1);
            }
            let target_id = &extra_args[0];
            let mut opts = &extra_args[1..];
            let mut to: Option<(f64, f64)> = None;
            let mut by: Option<(f64, f64)> = None;

            while !opts.is_empty() {
                let flag = &opts[0];
                opts = &opts[1..];
                if flag == "--to" && !opts.is_empty() {
                    let parts: Vec<&str> = opts[0].split(',').collect();
                    opts = &opts[1..];
                    if parts.len() == 2 {
                        let x = parts[0].parse::<f64>().unwrap_or(0.0);
                        let y = parts[1].parse::<f64>().unwrap_or(0.0);
                        to = Some((x, y));
                    }
                } else if flag == "--by" && !opts.is_empty() {
                    let parts: Vec<&str> = opts[0].split(',').collect();
                    opts = &opts[1..];
                    if parts.len() == 2 {
                        let dx = parts[0].parse::<f64>().unwrap_or(0.0);
                        let dy = parts[1].parse::<f64>().unwrap_or(0.0);
                        by = Some((dx, dy));
                    }
                }
            }

            match mutate_move_elem(&mut doc, target_id, to, by) {
                Ok(_) => {
                    if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                        eprintln!("error saving file: {e}");
                        process::exit(1);
                    }
                    println!("OK: moved element {target_id}");
                }
                Err(e) => {
                    eprintln!("error moving element: {e}");
                    process::exit(1);
                }
            }
        }
        "delete-elem" => {
            if extra_args.is_empty() {
                eprintln!("delete-elem requires <id> [--cascade-arrows]");
                process::exit(1);
            }
            let target_id = &extra_args[0];
            let cascade_arrows = extra_args.iter().any(|arg| arg == "--cascade-arrows");

            match mutate_delete_elem(&mut doc, target_id, cascade_arrows) {
                Ok(_) => {
                    if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                        eprintln!("error saving file: {e}");
                        process::exit(1);
                    }
                    println!("OK: deleted element {target_id}");
                }
                Err(e) => {
                    eprintln!("error deleting element: {e}");
                    process::exit(1);
                }
            }
        }
        "batch" => {
            if extra_args.is_empty() {
                eprintln!("batch requires a JSON file or '-' for stdin: pkb-excalidraw FILE batch <changes.json | ->");
                process::exit(1);
            }
            let batch_input = if extra_args[0] == "-" {
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .unwrap_or_default();
                buf
            } else {
                fs::read_to_string(&extra_args[0]).unwrap_or_default()
            };

            let changes: Value = match serde_json::from_str(&batch_input) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("failed to parse batch JSON: {e}");
                    process::exit(1);
                }
            };

            let changes_arr = match changes.as_array() {
                Some(arr) => arr,
                None => {
                    eprintln!("batch JSON must be an array of mutation objects");
                    process::exit(1);
                }
            };

            for (idx, mut_obj) in changes_arr.iter().enumerate() {
                let action = mut_obj.get("action").and_then(|v| v.as_str()).unwrap_or("");
                match action {
                    "update-node" | "update_node" => {
                        let target_id = mut_obj.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let angle = mut_obj.get("angle").and_then(|v| v.as_f64());
                        let roughness = mut_obj.get("roughness").and_then(|v| v.as_f64());
                        let fill_style = mut_obj
                            .get("fill_style")
                            .or_else(|| mut_obj.get("fillStyle"))
                            .and_then(|v| v.as_str());
                        let stroke_style = mut_obj
                            .get("stroke_style")
                            .or_else(|| mut_obj.get("strokeStyle"))
                            .and_then(|v| v.as_str());
                        let preset = mut_obj.get("preset").and_then(|v| v.as_str());

                        if let Err(e) = mutate_update_node(
                            &mut doc,
                            target_id,
                            angle,
                            roughness,
                            fill_style,
                            stroke_style,
                            preset,
                        ) {
                            eprintln!("batch mutation #{idx} (update-node) failed: {e}");
                            std::process::exit(1);
                        }
                    }

                    "add-node" | "add_node" => {
                        let elem_type = mut_obj
                            .get("type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("rectangle");
                        let text = mut_obj.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        let at = mut_obj.get("at").and_then(|v| v.as_array()).and_then(|a| {
                            if a.len() == 2 {
                                Some((a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0)))
                            } else {
                                None
                            }
                        });
                        let size = mut_obj
                            .get("size")
                            .and_then(|v| v.as_array())
                            .and_then(|a| {
                                if a.len() == 2 {
                                    Some((
                                        a[0].as_f64().unwrap_or(0.0),
                                        a[1].as_f64().unwrap_or(0.0),
                                    ))
                                } else {
                                    None
                                }
                            });
                        let role = mut_obj.get("role").and_then(|v| v.as_str());
                        let color = mut_obj.get("color").and_then(|v| v.as_str());
                        let custom_id = mut_obj.get("id").and_then(|v| v.as_str());
                        let angle = mut_obj.get("angle").and_then(|v| v.as_f64());
                        let roughness = mut_obj.get("roughness").and_then(|v| v.as_f64());
                        let fill_style = mut_obj
                            .get("fill_style")
                            .or_else(|| mut_obj.get("fillStyle"))
                            .and_then(|v| v.as_str());
                        let stroke_style = mut_obj
                            .get("stroke_style")
                            .or_else(|| mut_obj.get("strokeStyle"))
                            .and_then(|v| v.as_str());
                        let preset = mut_obj.get("preset").and_then(|v| v.as_str());

                        if let Err(e) = mutate_add_node(
                            &mut doc,
                            elem_type,
                            text,
                            at,
                            size,
                            role,
                            color,
                            None,
                            custom_id,
                            angle,
                            roughness,
                            fill_style,
                            stroke_style,
                            preset,
                        ) {
                            eprintln!("batch mutation #{idx} (add-node) failed: {e}");
                            process::exit(1);
                        }
                    }
                    "add-text" | "add_text" => {
                        let text = mut_obj.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        let at = mut_obj
                            .get("at")
                            .and_then(|v| v.as_array())
                            .and_then(|a| {
                                if a.len() == 2 {
                                    Some((
                                        a[0].as_f64().unwrap_or(0.0),
                                        a[1].as_f64().unwrap_or(0.0),
                                    ))
                                } else {
                                    None
                                }
                            })
                            .unwrap_or((100.0, 100.0));
                        let font_size = mut_obj
                            .get("fontSize")
                            .or_else(|| mut_obj.get("font_size"))
                            .and_then(|v| v.as_f64());
                        let color = mut_obj.get("color").and_then(|v| v.as_str());

                        if let Err(e) = mutate_add_text(&mut doc, text, at, font_size, color) {
                            eprintln!("batch mutation #{idx} (add-text) failed: {e}");
                            process::exit(1);
                        }
                    }
                    "connect" => {
                        let from_id = mut_obj.get("from").and_then(|v| v.as_str()).unwrap_or("");
                        let to_id = mut_obj.get("to").and_then(|v| v.as_str()).unwrap_or("");
                        let label = mut_obj.get("label").and_then(|v| v.as_str());
                        let color = mut_obj.get("color").and_then(|v| v.as_str());
                        let curved = mut_obj.get("curved").and_then(|v| v.as_bool());
                        let stroke_style = mut_obj
                            .get("stroke_style")
                            .or_else(|| mut_obj.get("strokeStyle"))
                            .and_then(|v| v.as_str());

                        if let Err(e) = mutate_connect(
                            &mut doc,
                            from_id,
                            to_id,
                            label,
                            color,
                            curved,
                            stroke_style,
                        ) {
                            eprintln!("batch mutation #{idx} (connect) failed: {e}");
                            process::exit(1);
                        }
                    }
                    "set-text" | "set_text" | "fit" => {
                        let target_id = mut_obj.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let new_text = mut_obj.get("text").and_then(|v| v.as_str()).unwrap_or("");

                        if let Err(e) = mutate_set_text(&mut doc, target_id, new_text) {
                            eprintln!("batch mutation #{idx} (set-text) failed: {e}");
                            process::exit(1);
                        }
                    }
                    "move" | "move-elem" | "move_elem" => {
                        let target_id = mut_obj.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let to = mut_obj.get("to").and_then(|v| v.as_array()).and_then(|a| {
                            if a.len() == 2 {
                                Some((a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0)))
                            } else {
                                None
                            }
                        });
                        let by = mut_obj.get("by").and_then(|v| v.as_array()).and_then(|a| {
                            if a.len() == 2 {
                                Some((a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0)))
                            } else {
                                None
                            }
                        });

                        if let Err(e) = mutate_move_elem(&mut doc, target_id, to, by) {
                            eprintln!("batch mutation #{idx} (move) failed: {e}");
                            process::exit(1);
                        }
                    }
                    "delete" | "delete-elem" | "delete_elem" => {
                        let target_id = mut_obj.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let cascade_arrows = mut_obj
                            .get("cascade_arrows")
                            .or_else(|| mut_obj.get("cascadeArrows"))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);

                        if let Err(e) = mutate_delete_elem(&mut doc, target_id, cascade_arrows) {
                            eprintln!("batch mutation #{idx} (delete) failed: {e}");
                            process::exit(1);
                        }
                    }
                    "theme-apply" | "apply-theme" | "apply_theme" => {
                        let default_theme = Theme::default_retro();
                        if let Err(e) = mutate_theme_apply(&mut doc, &default_theme, None, true) {
                            eprintln!("batch mutation #{idx} (apply-theme) failed: {e}");
                            process::exit(1);
                        }
                    }
                    "align" | "arrange-align" => {
                        let ids_arr = mut_obj.get("ids").and_then(|v| v.as_array());
                        let to = mut_obj.get("to").and_then(|v| v.as_str()).unwrap_or("left");
                        if let Some(arr) = ids_arr {
                            let ids_vec: Vec<String> = arr
                                .iter()
                                .filter_map(|s| s.as_str().map(|v| v.to_string()))
                                .collect();
                            if let Err(e) = mutate_align(&mut doc, &ids_vec, to) {
                                eprintln!("batch mutation #{idx} (align) failed: {e}");
                                process::exit(1);
                            }
                        }
                    }
                    "distribute" | "arrange-distribute" => {
                        let ids_arr = mut_obj.get("ids").and_then(|v| v.as_array());
                        let to = mut_obj
                            .get("to")
                            .and_then(|v| v.as_str())
                            .unwrap_or("horizontal");
                        if let Some(arr) = ids_arr {
                            let ids_vec: Vec<String> = arr
                                .iter()
                                .filter_map(|s| s.as_str().map(|v| v.to_string()))
                                .collect();
                            if let Err(e) = mutate_distribute(&mut doc, &ids_vec, to) {
                                eprintln!("batch mutation #{idx} (distribute) failed: {e}");
                                process::exit(1);
                            }
                        }
                    }
                    "group" | "arrange-group" => {
                        let ids_arr = mut_obj.get("ids").and_then(|v| v.as_array());
                        if let Some(arr) = ids_arr {
                            let ids_vec: Vec<String> = arr
                                .iter()
                                .filter_map(|s| s.as_str().map(|v| v.to_string()))
                                .collect();
                            if let Err(e) = mutate_group(&mut doc, &ids_vec) {
                                eprintln!("batch mutation #{idx} (group) failed: {e}");
                                process::exit(1);
                            }
                        }
                    }
                    "ungroup" | "arrange-ungroup" => {
                        let group_id = mut_obj.get("group").and_then(|v| v.as_str());
                        let ids_arr = mut_obj.get("ids").and_then(|v| v.as_array());
                        let ids_vec: Option<Vec<String>> = ids_arr.map(|a| {
                            a.iter()
                                .filter_map(|s| s.as_str().map(|v| v.to_string()))
                                .collect()
                        });
                        if let Err(e) = mutate_ungroup(&mut doc, group_id, ids_vec.as_deref()) {
                            eprintln!("batch mutation #{idx} (ungroup) failed: {e}");
                            process::exit(1);
                        }
                    }
                    "lock" | "arrange-lock" => {
                        let ids_arr = mut_obj.get("ids").and_then(|v| v.as_array());
                        if let Some(arr) = ids_arr {
                            let ids_vec: Vec<String> = arr
                                .iter()
                                .filter_map(|s| s.as_str().map(|v| v.to_string()))
                                .collect();
                            if let Err(e) = mutate_lock(&mut doc, &ids_vec, true) {
                                eprintln!("batch mutation #{idx} (lock) failed: {e}");
                                process::exit(1);
                            }
                        }
                    }
                    "unlock" | "arrange-unlock" => {
                        let ids_arr = mut_obj.get("ids").and_then(|v| v.as_array());
                        if let Some(arr) = ids_arr {
                            let ids_vec: Vec<String> = arr
                                .iter()
                                .filter_map(|s| s.as_str().map(|v| v.to_string()))
                                .collect();
                            if let Err(e) = mutate_lock(&mut doc, &ids_vec, false) {
                                eprintln!("batch mutation #{idx} (unlock) failed: {e}");
                                process::exit(1);
                            }
                        }
                    }
                    "duplicate" | "arrange-duplicate" => {
                        let ids_arr = mut_obj.get("ids").and_then(|v| v.as_array());
                        let offset = mut_obj
                            .get("offset")
                            .and_then(|v| v.as_array())
                            .and_then(|a| {
                                if a.len() == 2 {
                                    Some((
                                        a[0].as_f64().unwrap_or(20.0),
                                        a[1].as_f64().unwrap_or(20.0),
                                    ))
                                } else {
                                    None
                                }
                            })
                            .unwrap_or((20.0, 20.0));
                        if let Some(arr) = ids_arr {
                            let ids_vec: Vec<String> = arr
                                .iter()
                                .filter_map(|s| s.as_str().map(|v| v.to_string()))
                                .collect();
                            if let Err(e) = mutate_duplicate(&mut doc, &ids_vec, offset) {
                                eprintln!("batch mutation #{idx} (duplicate) failed: {e}");
                                process::exit(1);
                            }
                        }
                    }
                    "update" | "update-elem" | "update_elem" => {
                        let target_id = mut_obj.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let updates_map = if let Some(set_obj) = mut_obj.get("set") {
                            set_obj
                        } else {
                            mut_obj
                        };
                        if let Err(e) = mutate_update_elem(&mut doc, target_id, updates_map) {
                            eprintln!("batch mutation #{idx} (update) failed: {e}");
                            process::exit(1);
                        }
                    }
                    "reindex" => {
                        if let Err(e) = cmd_reindex(&mut doc) {
                            eprintln!("batch mutation #{idx} (reindex) failed: {e}");
                            process::exit(1);
                        }
                    }
                    "clear" => {
                        let _ = mutate_clear(&mut doc);
                    }
                    other => {
                        eprintln!("unknown batch action: {other}");
                        process::exit(1);
                    }
                }
            }

            if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                eprintln!("error saving batch changes: {e}");
                process::exit(1);
            }
            println!(
                "OK: applied {} batch mutations atomically",
                changes_arr.len()
            );
        }
        "theme" => {
            if extra_args.is_empty() {
                eprintln!("theme mode requires a subcommand: 'export' or 'apply'");
                process::exit(1);
            }
            let subcmd = &extra_args[0];
            let sub_opts = &extra_args[1..];

            match subcmd.as_str() {
                "export" => {
                    let theme = Theme::default_retro();
                    let theme_json = serde_json::to_string_pretty(&theme).unwrap();
                    if !sub_opts.is_empty() {
                        let out_file = &sub_opts[0];
                        if let Err(e) = fs::write(out_file, &theme_json) {
                            eprintln!("failed to export theme to {out_file:?}: {e}");
                            process::exit(1);
                        }
                        println!("OK: exported theme to {out_file}");
                    } else {
                        println!("{theme_json}");
                    }
                }
                "apply" => {
                    if sub_opts.is_empty() {
                        eprintln!("theme apply requires <theme.json | default | retro-terminal | aops-default>");
                        process::exit(1);
                    }
                    let theme_name = &sub_opts[0];
                    let theme = if theme_name == "default"
                        || theme_name == "retro-terminal"
                        || theme_name == "aops-default"
                    {
                        Theme::default_retro()
                    } else {
                        let content = match fs::read_to_string(theme_name) {
                            Ok(c) => c,
                            Err(e) => {
                                eprintln!("failed to read theme file {theme_name:?}: {e}");
                                process::exit(1);
                            }
                        };
                        match serde_json::from_str(&content) {
                            Ok(t) => t,
                            Err(e) => {
                                eprintln!("failed to parse theme JSON: {e}");
                                process::exit(1);
                            }
                        }
                    };

                    let mut apply_opts = &sub_opts[1..];
                    let mut all = true;
                    let mut target_id: Option<String> = None;

                    while !apply_opts.is_empty() {
                        let flag = &apply_opts[0];
                        apply_opts = &apply_opts[1..];
                        if flag == "--all" {
                            all = true;
                        } else if flag == "--id" && !apply_opts.is_empty() {
                            target_id = Some(apply_opts[0].clone());
                            apply_opts = &apply_opts[1..];
                            all = false;
                        }
                    }

                    match mutate_theme_apply(&mut doc, &theme, target_id.as_deref(), all) {
                        Ok(count) => {
                            if let Err(e) = atomic_save_ex(file_path, &mut doc, is_obsidian) {
                                eprintln!("error saving file: {e}");
                                process::exit(1);
                            }
                            println!("OK: applied theme '{}' to {count} elements", theme.name);
                        }
                        Err(e) => {
                            eprintln!("error applying theme: {e}");
                            process::exit(1);
                        }
                    }
                }
                other => {
                    eprintln!("unknown theme subcommand {other:?}; expected 'export' or 'apply'");
                    process::exit(1);
                }
            }
        }
        "describe" => {
            cmd_describe(&doc);
        }
        "screenshot" => {
            let mut opts = extra_args;
            let mut out_path: Option<String> = None;
            let mut format: Option<String> = None;
            let mut no_background = false;

            while !opts.is_empty() {
                let flag = &opts[0];
                opts = &opts[1..];
                if flag == "--out" && !opts.is_empty() {
                    out_path = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--format" && !opts.is_empty() {
                    format = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--no-background" {
                    no_background = true;
                }
            }

            cmd_screenshot(&doc, out_path.as_deref(), format.as_deref(), no_background);
        }
        "arrange" | "align" | "distribute" | "group" | "ungroup" | "lock" | "unlock"
        | "duplicate" => {
            let (op, opts) = if mode == "arrange" {
                if extra_args.is_empty() {
                    eprintln!("arrange requires a subcommand: align|distribute|group|ungroup|lock|unlock|duplicate");
                    process::exit(1);
                }
                (extra_args[0].as_str(), &extra_args[1..])
            } else {
                (mode, extra_args)
            };

            let mut ids: Vec<String> = Vec::new();
            let mut to: Option<String> = None;
            let mut group_id: Option<String> = None;
            let mut offset: (f64, f64) = (20.0, 20.0);

            let mut cur_opts = opts;
            while !cur_opts.is_empty() {
                let flag = &cur_opts[0];
                cur_opts = &cur_opts[1..];
                if flag == "--ids" && !cur_opts.is_empty() {
                    ids = cur_opts[0]
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    cur_opts = &cur_opts[1..];
                } else if flag == "--to" && !cur_opts.is_empty() {
                    to = Some(cur_opts[0].clone());
                    cur_opts = &cur_opts[1..];
                } else if flag == "--group" && !cur_opts.is_empty() {
                    group_id = Some(cur_opts[0].clone());
                    cur_opts = &cur_opts[1..];
                } else if flag == "--offset" && !cur_opts.is_empty() {
                    let parts: Vec<&str> = cur_opts[0].split(',').collect();
                    if parts.len() == 2 {
                        let dx = parts[0].trim().parse::<f64>().unwrap_or(20.0);
                        let dy = parts[1].trim().parse::<f64>().unwrap_or(20.0);
                        offset = (dx, dy);
                    }
                    cur_opts = &cur_opts[1..];
                }
            }

            match op {
                "align" => {
                    let to_dir = match to {
                        Some(d) => d,
                        None => {
                            eprintln!(
                                "arrange align requires --to left|center|right|top|middle|bottom"
                            );
                            process::exit(1);
                        }
                    };
                    match mutate_align(&mut doc, &ids, &to_dir) {
                        Ok(cnt) => {
                            atomic_save_ex(file_path, &mut doc, is_obsidian).unwrap_or_else(|e| {
                                eprintln!("error saving: {e}");
                                process::exit(1);
                            });
                            println!("OK: aligned {cnt} elements to {to_dir}");
                        }
                        Err(e) => {
                            eprintln!("error aligning: {e}");
                            process::exit(1);
                        }
                    }
                }
                "distribute" => {
                    let to_dir = match to {
                        Some(d) => d,
                        None => {
                            eprintln!("arrange distribute requires --to horizontal|vertical");
                            process::exit(1);
                        }
                    };
                    match mutate_distribute(&mut doc, &ids, &to_dir) {
                        Ok(cnt) => {
                            atomic_save_ex(file_path, &mut doc, is_obsidian).unwrap_or_else(|e| {
                                eprintln!("error saving: {e}");
                                process::exit(1);
                            });
                            println!("OK: distributed {cnt} elements {to_dir}");
                        }
                        Err(e) => {
                            eprintln!("error distributing: {e}");
                            process::exit(1);
                        }
                    }
                }
                "group" => match mutate_group(&mut doc, &ids) {
                    Ok(gid) => {
                        atomic_save_ex(file_path, &mut doc, is_obsidian).unwrap_or_else(|e| {
                            eprintln!("error saving: {e}");
                            process::exit(1);
                        });
                        println!("OK: grouped {} elements into {gid}", ids.len());
                    }
                    Err(e) => {
                        eprintln!("error grouping: {e}");
                        process::exit(1);
                    }
                },
                "ungroup" => {
                    let ids_opt = if ids.is_empty() {
                        None
                    } else {
                        Some(ids.as_slice())
                    };
                    match mutate_ungroup(&mut doc, group_id.as_deref(), ids_opt) {
                        Ok(cnt) => {
                            atomic_save_ex(file_path, &mut doc, is_obsidian).unwrap_or_else(|e| {
                                eprintln!("error saving: {e}");
                                process::exit(1);
                            });
                            println!("OK: ungrouped {cnt} elements");
                        }
                        Err(e) => {
                            eprintln!("error ungrouping: {e}");
                            process::exit(1);
                        }
                    }
                }
                "lock" => match mutate_lock(&mut doc, &ids, true) {
                    Ok(cnt) => {
                        atomic_save_ex(file_path, &mut doc, is_obsidian).unwrap_or_else(|e| {
                            eprintln!("error saving: {e}");
                            process::exit(1);
                        });
                        println!("OK: locked {cnt} elements");
                    }
                    Err(e) => {
                        eprintln!("error locking: {e}");
                        process::exit(1);
                    }
                },
                "unlock" => match mutate_lock(&mut doc, &ids, false) {
                    Ok(cnt) => {
                        atomic_save_ex(file_path, &mut doc, is_obsidian).unwrap_or_else(|e| {
                            eprintln!("error saving: {e}");
                            process::exit(1);
                        });
                        println!("OK: unlocked {cnt} elements");
                    }
                    Err(e) => {
                        eprintln!("error unlocking: {e}");
                        process::exit(1);
                    }
                },
                "duplicate" => match mutate_duplicate(&mut doc, &ids, offset) {
                    Ok(new_ids) => {
                        atomic_save_ex(file_path, &mut doc, is_obsidian).unwrap_or_else(|e| {
                            eprintln!("error saving: {e}");
                            process::exit(1);
                        });
                        println!(
                            "OK: duplicated {} elements: {}",
                            new_ids.len(),
                            new_ids.join(", ")
                        );
                    }
                    Err(e) => {
                        eprintln!("error duplicating: {e}");
                        process::exit(1);
                    }
                },
                other => {
                    eprintln!("unknown arrange operation {other:?}");
                    process::exit(1);
                }
            }
        }
        "update" => {
            if extra_args.is_empty() {
                eprintln!("update requires <id> --set '<json>'");
                process::exit(1);
            }
            let target_id = &extra_args[0];
            let mut opts = &extra_args[1..];
            let mut set_json: Option<String> = None;

            while !opts.is_empty() {
                let flag = &opts[0];
                opts = &opts[1..];
                if flag == "--set" && !opts.is_empty() {
                    set_json = Some(opts[0].clone());
                    opts = &opts[1..];
                }
            }

            let updates: Value = match set_json {
                Some(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
                    eprintln!("invalid JSON in --set: {e}");
                    process::exit(1);
                }),
                None => {
                    eprintln!("update requires --set '<json>'");
                    process::exit(1);
                }
            };

            match mutate_update_elem(&mut doc, target_id, &updates) {
                Ok(_) => {
                    atomic_save_ex(file_path, &mut doc, is_obsidian).unwrap_or_else(|e| {
                        eprintln!("error saving: {e}");
                        process::exit(1);
                    });
                    println!("OK: updated element {target_id}");
                }
                Err(e) => {
                    eprintln!("error updating element: {e}");
                    process::exit(1);
                }
            }
        }
        "query" => {
            let mut opts = extra_args;
            let mut elem_type: Option<String> = None;
            let mut bbox: Option<(f64, f64, f64, f64)> = None;
            let mut filter_strings: Vec<String> = Vec::new();
            let mut filter_json: Option<Value> = None;

            while !opts.is_empty() {
                let flag = &opts[0];
                opts = &opts[1..];
                if flag == "--type" && !opts.is_empty() {
                    elem_type = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--bbox" && !opts.is_empty() {
                    let parts: Vec<&str> = opts[0].split(',').collect();
                    if parts.len() == 4 {
                        let x0 = parts[0].trim().parse::<f64>().unwrap_or(0.0);
                        let y0 = parts[1].trim().parse::<f64>().unwrap_or(0.0);
                        let x1 = parts[2].trim().parse::<f64>().unwrap_or(0.0);
                        let y1 = parts[3].trim().parse::<f64>().unwrap_or(0.0);
                        bbox = Some((x0, y0, x1, y1));
                    }
                    opts = &opts[1..];
                } else if flag == "--filter" && !opts.is_empty() {
                    filter_strings.push(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--filter-json" && !opts.is_empty() {
                    filter_json = serde_json::from_str(&opts[0]).ok();
                    opts = &opts[1..];
                }
            }

            let mut filters: Vec<(&str, &str)> = Vec::new();
            for s in &filter_strings {
                if let Some(eq) = s.find('=') {
                    filters.push((&s[..eq], &s[eq + 1..]));
                }
            }

            cmd_query(
                &doc,
                elem_type.as_deref(),
                bbox,
                &filters,
                filter_json.as_ref(),
            );
        }
        "apply" => {
            let input_raw = if extra_args.is_empty() || extra_args[0] == "-" {
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .unwrap_or_default();
                buf
            } else {
                fs::read_to_string(&extra_args[0]).unwrap_or_default()
            };

            let patch: Value = match serde_json::from_str(&input_raw) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("failed to parse apply JSON patch: {e}");
                    process::exit(1);
                }
            };

            match cmd_apply(&mut doc, &patch) {
                Ok((c, u, d)) => {
                    atomic_save_ex(file_path, &mut doc, is_obsidian).unwrap_or_else(|e| {
                        eprintln!("error saving file: {e}");
                        process::exit(1);
                    });
                    println!("OK: applied patch (created: {c}, updated: {u}, deleted: {d})");
                }
                Err(e) => {
                    eprintln!("error applying patch: {e}");
                    process::exit(1);
                }
            }
        }
        "export" => {
            let mut opts = extra_args;
            let mut out_path: Option<String> = None;
            let mut format: Option<String> = None;

            while !opts.is_empty() {
                let flag = &opts[0];
                opts = &opts[1..];
                if flag == "--out" && !opts.is_empty() {
                    out_path = Some(opts[0].clone());
                    opts = &opts[1..];
                } else if flag == "--format" && !opts.is_empty() {
                    format = Some(opts[0].clone());
                    opts = &opts[1..];
                }
            }

            let is_obs = match format.as_deref() {
                Some("obsidian") => true,
                Some("json") => false,
                _ => out_path
                    .as_deref()
                    .map(|p| p.ends_with(".md"))
                    .unwrap_or(false),
            };

            let output = if is_obs {
                wrap_scene_as_obsidian_md(&doc).unwrap_or_else(|e| {
                    eprintln!("failed to wrap Obsidian markdown: {e}");
                    process::exit(1);
                })
            } else {
                serde_json::to_string_pretty(&doc).unwrap()
            };

            if let Some(p) = out_path {
                if let Err(e) = fs::write(&p, output) {
                    eprintln!("failed to write export to {p:?}: {e}");
                    process::exit(1);
                }
                let res = json!({
                    "success": true,
                    "file": p,
                    "elements": live(&doc).len(),
                    "format": if is_obs { "obsidian" } else { "json" }
                });
                println!("{}", serde_json::to_string_pretty(&res).unwrap());
            } else {
                println!("{output}");
            }
        }
        "import" => {
            if extra_args.is_empty() {
                eprintln!("import requires a file or '-' for stdin: pkb-excalidraw FILE import <file | -> [--replace]");
                process::exit(1);
            }
            let src_file = &extra_args[0];
            let replace = extra_args.iter().any(|arg| arg == "--replace");

            let input_raw = if src_file == "-" {
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .unwrap_or_default();
                buf
            } else {
                fs::read_to_string(src_file).unwrap_or_else(|e| {
                    eprintln!("failed to read import file {src_file:?}: {e}");
                    process::exit(1);
                })
            };

            let src_json_str = if is_obsidian_excalidraw_md(&input_raw) {
                extract_scene_json_from_obsidian_md(&input_raw).unwrap_or_else(|e| {
                    eprintln!("failed to extract JSON from import file: {e}");
                    process::exit(1);
                })
            } else {
                input_raw
            };

            let src_doc: Value = serde_json::from_str(&src_json_str).unwrap_or_else(|e| {
                eprintln!("failed to parse import JSON: {e}");
                process::exit(1);
            });

            let src_elements = src_doc
                .get("elements")
                .and_then(|v| v.as_array())
                .unwrap_or_else(|| {
                    eprintln!("import document missing elements array");
                    process::exit(1);
                });

            if replace {
                doc["elements"] = json!(src_elements);
            } else {
                let max_idx = max_index_of(&doc);
                let new_indices = mint_indices(&max_idx, src_elements.len()).unwrap_or_else(|e| {
                    eprintln!("failed to mint indices: {e}");
                    process::exit(1);
                });
                let elements_mut = doc
                    .get_mut("elements")
                    .and_then(|v| v.as_array_mut())
                    .unwrap();
                for (i, el) in src_elements.iter().enumerate() {
                    let mut clone = el.clone();
                    clone["index"] = json!(new_indices[i]);
                    elements_mut.push(clone);
                }
            }

            atomic_save_ex(file_path, &mut doc, is_obsidian).unwrap_or_else(|e| {
                eprintln!("error saving file: {e}");
                process::exit(1);
            });
            println!(
                "OK: imported {} elements ({})",
                src_elements.len(),
                if replace { "replace" } else { "merge" }
            );
        }
        "snapshot" => {
            if extra_args.is_empty() {
                eprintln!("snapshot requires subcommand: save <name> | list | restore <name>");
                process::exit(1);
            }
            let sub = &extra_args[0];
            match sub.as_str() {
                "save" => {
                    if extra_args.len() < 2 {
                        eprintln!("snapshot save requires a name");
                        process::exit(1);
                    }
                    cmd_snapshot_save(file_path, &doc, &extra_args[1]).unwrap_or_else(|e| {
                        eprintln!("error saving snapshot: {e}");
                        process::exit(1);
                    });
                }
                "list" => {
                    cmd_snapshot_list(file_path).unwrap_or_else(|e| {
                        eprintln!("error listing snapshots: {e}");
                        process::exit(1);
                    });
                }
                "restore" => {
                    if extra_args.len() < 2 {
                        eprintln!("snapshot restore requires a name");
                        process::exit(1);
                    }
                    cmd_snapshot_restore(file_path, &mut doc, &extra_args[1]).unwrap_or_else(|e| {
                        eprintln!("error restoring snapshot: {e}");
                        process::exit(1);
                    });
                }
                other => {
                    eprintln!("unknown snapshot subcommand {other:?}");
                    process::exit(1);
                }
            }
        }
        "clear" => {
            let yes = extra_args.iter().any(|a| a == "--yes");
            if !yes {
                eprintln!("clear wipes the entire canvas; pass --yes to confirm");
                process::exit(1);
            }
            match mutate_clear(&mut doc) {
                Ok(cnt) => {
                    atomic_save_ex(file_path, &mut doc, is_obsidian).unwrap_or_else(|e| {
                        eprintln!("error saving file: {e}");
                        process::exit(1);
                    });
                    println!("OK: cleared canvas ({cnt} elements removed)");
                }
                Err(e) => {
                    eprintln!("error clearing canvas: {e}");
                    process::exit(1);
                }
            }
        }
        _ => {
            let modes = [
                "summary",
                "map",
                "style",
                "check",
                "reindex",
                "diff",
                "struct-diff",
                "lib",
                "item",
                "nodes",
                "edges",
                "arrows",
                "inspect",
                "get",
                "add-node",
                "update-node",
                "add-text",
                "connect",
                "set-text",
                "fit",
                "set-stroke-style",
                "move-elem",
                "delete-elem",
                "batch",
                "theme",
                "overlap",
                "arrows-check",
                "describe",
                "screenshot",
                "arrange",
                "align",
                "distribute",
                "group",
                "ungroup",
                "lock",
                "unlock",
                "duplicate",
                "update",
                "query",
                "apply",
                "export",
                "import",
                "snapshot",
                "clear",
            ];
            eprintln!(
                "unknown mode {mode:?}; expected one of: {}",
                modes.join(", ")
            );
            process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_live_and_element_text() {
        let doc = json!({
            "elements": [
                { "id": "1", "type": "rectangle", "isDeleted": false, "text": "foo" },
                { "id": "2", "type": "text", "isDeleted": true, "text": "deleted" },
                { "id": "3", "type": "text", "text": "wrapped\ntext", "originalText": "original text" }
            ]
        });
        let els = live(&doc);
        assert_eq!(els.len(), 2);
        assert_eq!(element_text(els[0]), "foo");
        assert_eq!(element_text(els[1]), "original text");
    }

    #[test]
    fn test_label_of() {
        let t1 = json!({ "id": "t1", "type": "text", "text": "Line1\nLine2" });
        let mut texts = HashMap::new();
        texts.insert("t1", &t1);

        let rect = json!({
            "id": "r1",
            "type": "rectangle",
            "boundElements": [
                { "id": "t1", "type": "text" }
            ]
        });
        assert_eq!(label_of(&rect, &texts), "Line1 / Line2");
    }

    #[test]
    fn test_map_arrow_label_bug() {
        let t1 = json!({ "id": "t1", "type": "text", "text": "Flow Step", "containerId": "a1" });
        let mut texts = HashMap::new();
        texts.insert("t1", &t1);

        let arrow = json!({
            "id": "a1",
            "type": "arrow",
            "startBinding": { "elementId": "r1" },
            "endBinding": { "elementId": "r2" },
            "boundElements": [
                { "id": "t1", "type": "text" }
            ]
        });
        let lbl = label_of(&arrow, &texts);
        assert_eq!(lbl, "Flow Step");
    }

    #[test]
    fn test_check_half_bound_arrow_bug() {
        let doc_half_start = json!({
            "elements": [
                { "id": "r1", "type": "rectangle", "index": "a0" },
                { "id": "a1", "type": "arrow", "index": "a1", "startBinding": { "elementId": "r1" } }
            ]
        });
        let res = cmd_check(&doc_half_start);
        assert!(res.is_err());
        let fails = res.unwrap_err();
        assert!(fails
            .iter()
            .any(|f| f.contains("arrow a1 is half-bound: startBinding=r1, endBinding=none")));

        let doc_half_end = json!({
            "elements": [
                { "id": "r2", "type": "rectangle", "index": "a0" },
                { "id": "a1", "type": "arrow", "index": "a1", "endBinding": { "elementId": "r2" } }
            ]
        });
        let res = cmd_check(&doc_half_end);
        assert!(res.is_err());
        let fails = res.unwrap_err();
        assert!(fails
            .iter()
            .any(|f| f.contains("arrow a1 is half-bound: startBinding=none, endBinding=r2")));

        let doc_unbound = json!({
            "elements": [
                { "id": "a1", "type": "arrow", "index": "a0" }
            ]
        });
        assert!(cmd_check(&doc_unbound).is_ok());

        let doc_both_bound = json!({
            "elements": [
                { "id": "r1", "type": "rectangle", "index": "a0" },
                { "id": "r2", "type": "rectangle", "index": "a1" },
                { "id": "a1", "type": "arrow", "index": "a2", "startBinding": { "elementId": "r1" }, "endBinding": { "elementId": "r2" } }
            ]
        });
        assert!(cmd_check(&doc_both_bound).is_ok());
    }

    #[test]
    fn test_mint_indices() {
        let indices = mint_indices("a0", 3).unwrap();
        assert_eq!(indices, vec!["a1", "a2", "a3"]);
        assert_eq!(mint_indices("", 2).unwrap(), vec!["a0", "a1"]);
        assert_eq!(mint_indices("az", 2).unwrap(), vec!["b00", "b01"]);
        // Malformed keys from the old minter are stepped past via their integer part.
        assert_eq!(mint_indices("a00100", 2).unwrap(), vec!["a1", "a2"]);
        assert!(mint_indices("b0", 1).is_err());
        assert!(mint_indices("0", 1).is_err());

        // Repeated single mints stay compact and valid.
        let mut max = "a0".to_string();
        let mut all = Vec::new();
        for _ in 0..200 {
            let k = mint_indices(&max, 1).unwrap().remove(0);
            assert!(validate_order_key(&k).is_ok(), "{k}");
            assert!(k > max, "{k} > {max}");
            assert!(k.len() <= 3, "{k}");
            max = k.clone();
            all.push(k);
        }
    }

    /// Test vectors from fractional-indexing 3.2.0 `src/test.js`.
    #[test]
    fn test_generate_key_between_matches_fractional_indexing() {
        let cases: &[(Option<&str>, Option<&str>, &str)] = &[
            (None, None, "a0"),
            (None, Some("a0"), "Zz"),
            (None, Some("Zz"), "Zy"),
            (Some("a0"), None, "a1"),
            (Some("a1"), None, "a2"),
            (Some("a0"), Some("a1"), "a0V"),
            (Some("a1"), Some("a2"), "a1V"),
            (Some("a0V"), Some("a1"), "a0l"),
            (Some("Zz"), Some("a0"), "ZzV"),
            (Some("Zz"), Some("a1"), "a0"),
            (None, Some("Y00"), "Xzzz"),
            (Some("bzz"), None, "c000"),
            (Some("a0"), Some("a0V"), "a0G"),
            (Some("a0"), Some("a0G"), "a08"),
            (Some("b125"), Some("b129"), "b127"),
            (Some("a0"), Some("a1V"), "a1"),
            (Some("Zz"), Some("a01"), "a0"),
            (None, Some("a0V"), "a0"),
            (None, Some("b999"), "b99"),
            (
                None,
                Some("A000000000000000000000000001"),
                "A000000000000000000000000000V",
            ),
            (
                Some("zzzzzzzzzzzzzzzzzzzzzzzzzzy"),
                None,
                "zzzzzzzzzzzzzzzzzzzzzzzzzzz",
            ),
            (
                Some("zzzzzzzzzzzzzzzzzzzzzzzzzzz"),
                None,
                "zzzzzzzzzzzzzzzzzzzzzzzzzzzV",
            ),
        ];
        for (a, b, exp) in cases {
            assert_eq!(
                generate_key_between(*a, *b).as_deref(),
                Ok(*exp),
                "between {a:?} {b:?}"
            );
        }
        let errors: &[(Option<&str>, Option<&str>, &str)] = &[
            (
                None,
                Some("A00000000000000000000000000"),
                "invalid order key: A00000000000000000000000000",
            ),
            (Some("a00"), None, "invalid order key: a00"),
            (Some("a00"), Some("a1"), "invalid order key: a00"),
            (Some("0"), Some("1"), "invalid order key head: 0"),
            (Some("a1"), Some("a0"), "a1 >= a0"),
        ];
        for (a, b, exp) in errors {
            assert_eq!(
                generate_key_between(*a, *b),
                Err(exp.to_string()),
                "between {a:?} {b:?}"
            );
        }

        let base10 = b"0123456789";
        let n = |a, b, n| {
            generate_n_keys_between_in(a, b, n, base10)
                .unwrap()
                .join(" ")
        };
        assert_eq!(n(None, None, 5), "a0 a1 a2 a3 a4");
        assert_eq!(
            n(Some("a4"), None, 10),
            "a5 a6 a7 a8 a9 b00 b01 b02 b03 b04"
        );
        assert_eq!(n(None, Some("a0"), 5), "Z5 Z6 Z7 Z8 Z9");
        assert_eq!(
            n(Some("a0"), Some("a2"), 20),
            "a01 a02 a03 a035 a04 a05 a06 a07 a08 a09 a1 a11 a12 a13 a14 a15 a16 a17 a18 a19"
        );
    }

    #[test]
    fn test_repair_malformed_indices_keeps_order() {
        let mut els = vec![
            json!({ "id": "a", "index": "a0" }),
            json!({ "id": "b", "index": "a000" }),
            json!({ "id": "c", "index": "a00100" }),
            json!({ "id": "d", "index": "a1" }),
            json!({ "id": "e", "index": "a10" }),
        ];
        assert_eq!(repair_malformed_indices(&mut els).unwrap(), 3);
        let keys: Vec<&str> = els.iter().map(|e| e["index"].as_str().unwrap()).collect();
        assert_eq!(keys, vec!["a0", "a0G", "a0V", "a1", "a2"]);
        assert!(keys.iter().all(|k| validate_order_key(k).is_ok()));
    }

    #[test]
    fn test_trimmed_arrow_endpoints() {
        let r1 = json!({ "type": "rectangle", "x": 0.0, "y": 0.0, "width": 100.0, "height": 50.0 });
        let r2 =
            json!({ "type": "rectangle", "x": 300.0, "y": 0.0, "width": 100.0, "height": 50.0 });
        let (s, e, gap) = trimmed_arrow_endpoints(&r1, &r2);
        assert_eq!(
            (s, e, gap),
            ((105.0, 25.0), (295.0, 25.0), ARROW_BINDING_GAP)
        );

        // A shape rotated 90 degrees presents its height along the x axis.
        let rot = json!({ "type": "rectangle", "x": 300.0, "y": 0.0, "width": 100.0, "height": 50.0,
                          "angle": std::f64::consts::FRAC_PI_2 });
        let (_, e, _) = trimmed_arrow_endpoints(&r1, &rot);
        assert!(
            (e.0 - (350.0 - 25.0 - ARROW_BINDING_GAP)).abs() < 1e-9,
            "{e:?}"
        );

        // Overlapping shapes have no segment between their outlines: centres, gap 0.
        let near =
            json!({ "type": "rectangle", "x": 50.0, "y": 0.0, "width": 100.0, "height": 50.0 });
        assert_eq!(
            trimmed_arrow_endpoints(&r1, &near),
            ((50.0, 25.0), (100.0, 25.0), 0.0)
        );
    }

    #[test]
    fn test_compute_text_dimensions() {
        let (w, h) = compute_text_dimensions("Hello\nWorld", 20.0);
        assert!(w > 0.0);
        assert_eq!(h, 2.0 * 20.0 * 1.25);
    }

    #[test]
    fn test_geometry_overlap_and_segment_intersection() {
        let r1 = (100.0, 100.0, 100.0, 50.0);
        let r2 = (150.0, 120.0, 100.0, 50.0);
        let r3 = (300.0, 300.0, 50.0, 50.0);

        assert!(rects_overlap(r1, r2));
        assert!(!rects_overlap(r1, r3));

        // Line passing straight through r1
        let p1 = (50.0, 125.0);
        let p2 = (250.0, 125.0);
        assert!(segment_intersects_rect(p1, p2, r1));

        // Line missing r1
        let p3 = (50.0, 200.0);
        let p4 = (250.0, 200.0);
        assert!(!segment_intersects_rect(p3, p4, r1));
    }

    #[test]
    fn test_mutate_delete_elem_cascade_arrows_and_labels() {
        let mut doc = json!({
            "elements": [
                { "id": "n1", "type": "rectangle", "boundElements": [{ "id": "arr1", "type": "arrow" }] },
                { "id": "arr1", "type": "arrow", "startBinding": { "elementId": "n1" }, "endBinding": { "elementId": "n2" }, "boundElements": [{ "id": "lbl1", "type": "text" }] },
                { "id": "lbl1", "type": "text", "containerId": "arr1", "text": "Label" },
                { "id": "n2", "type": "rectangle", "boundElements": [{ "id": "arr1", "type": "arrow" }] }
            ]
        });
        mutate_delete_elem(&mut doc, "n1", true).unwrap();
        let els = doc["elements"].as_array().unwrap();
        assert_eq!(els.len(), 1);
        assert_eq!(els[0]["id"], "n2");
        assert!(els[0]["boundElements"].is_null());
    }

    #[test]
    fn test_mutate_delete_elem_non_cascading_strips_survivor_bound_elements() {
        let mut doc = json!({
            "elements": [
                { "id": "n1", "type": "rectangle", "boundElements": [{ "id": "arr1", "type": "arrow" }] },
                { "id": "arr1", "type": "arrow", "startBinding": { "elementId": "n1" }, "endBinding": { "elementId": "n2" }, "boundElements": [{ "id": "lbl1", "type": "text" }] },
                { "id": "lbl1", "type": "text", "containerId": "arr1", "text": "Label" },
                { "id": "n2", "type": "rectangle", "boundElements": [{ "id": "arr1", "type": "arrow" }] }
            ]
        });
        mutate_delete_elem(&mut doc, "n1", false).unwrap();
        let els = doc["elements"].as_array().unwrap();
        assert_eq!(els.len(), 3);
        let n2 = els.iter().find(|e| e["id"] == "n2").unwrap();
        assert!(n2["boundElements"].is_null());
        let arr1 = els.iter().find(|e| e["id"] == "arr1").unwrap();
        assert!(arr1["startBinding"].is_null());
        assert!(arr1["endBinding"].is_null());
    }

    #[test]
    fn test_mutate_set_text_arrow_preserves_arrow_geometry() {
        let mut doc = json!({
            "elements": [
                {
                    "id": "arr1",
                    "type": "arrow",
                    "x": 100.0,
                    "y": 100.0,
                    "width": 200.0,
                    "height": 0.0,
                    "points": [[0.0, 0.0], [200.0, 0.0]],
                    "boundElements": [{ "id": "lbl1", "type": "text" }]
                },
                {
                    "id": "lbl1",
                    "type": "text",
                    "containerId": "arr1",
                    "x": 180.0,
                    "y": 90.0,
                    "width": 40.0,
                    "height": 20.0,
                    "text": "Old",
                    "originalText": "Old"
                }
            ]
        });
        mutate_set_text(&mut doc, "lbl1", "New Long Text").unwrap();
        let arr = &doc["elements"][0];
        let lbl = &doc["elements"][1];
        assert_eq!(arr["x"], 100.0);
        assert_eq!(arr["y"], 100.0);
        assert_eq!(arr["width"], 200.0);
        assert_eq!(arr["height"], 0.0);
        assert_eq!(lbl["text"], "New Long Text");
    }

    #[test]
    fn test_mutate_move_elem_translates_arrow_labels() {
        let mut doc = json!({
            "elements": [
                { "id": "n1", "type": "rectangle", "x": 100.0, "y": 100.0, "width": 100.0, "height": 50.0 },
                { "id": "n2", "type": "rectangle", "x": 300.0, "y": 100.0, "width": 100.0, "height": 50.0 },
                {
                    "id": "arr1",
                    "type": "arrow",
                    "x": 150.0,
                    "y": 125.0,
                    "width": 150.0,
                    "height": 0.0,
                    "points": [[0.0, 0.0], [150.0, 0.0]],
                    "startBinding": { "elementId": "n1" },
                    "endBinding": { "elementId": "n2" },
                    "boundElements": [{ "id": "lbl1", "type": "text" }]
                },
                {
                    "id": "lbl1",
                    "type": "text",
                    "containerId": "arr1",
                    "x": 205.0,
                    "y": 115.0,
                    "width": 40.0,
                    "height": 20.0,
                    "text": "Label"
                }
            ]
        });
        mutate_move_elem(&mut doc, "n1", None, Some((40.0, 20.0))).unwrap();
        let lbl = &doc["elements"][3];
        assert_eq!(lbl["x"], 225.0);
        assert_eq!(lbl["y"], 125.0);
    }

    #[test]
    fn test_mutate_theme_apply_cascades_container_and_text() {
        let mut doc = json!({
            "elements": [
                {
                    "id": "box1",
                    "type": "rectangle",
                    "strokeColor": "#000000",
                    "customData": { "role": "warning" },
                    "boundElements": [{ "id": "txt1", "type": "text" }]
                },
                {
                    "id": "txt1",
                    "type": "text",
                    "containerId": "box1",
                    "fontFamily": 3,
                    "strokeColor": "#000000"
                }
            ]
        });
        let theme = Theme::default_retro();
        let count = mutate_theme_apply(&mut doc, &theme, Some("box1"), false).unwrap();
        assert_eq!(count, 2);
        assert_eq!(doc["elements"][0]["backgroundColor"], "#ffa500");
        assert_eq!(doc["elements"][1]["fontFamily"], 1);
        assert_eq!(doc["elements"][1]["strokeColor"], "#1a1a1a");
    }

    #[test]
    fn test_wrap_text_to_width() {
        // max_width 100.0 with Virgil (char_width = 20 * 0.56 = 11.2) -> max_chars = 8
        let wrapped = wrap_text_to_width("Alpha Beta Gamma", 100.0, 20.0, 1);
        assert_eq!(wrapped, vec!["Alpha", "Beta", "Gamma"]);

        // Preserves explicit newlines
        let wrapped2 = wrap_text_to_width("First\nSecond Line Here", 100.0, 20.0, 1);
        assert_eq!(wrapped2, vec!["First", "Second", "Line", "Here"]);

        // Breaks single word exceeding max_chars
        let wrapped3 = wrap_text_to_width("Supercalifragilistic", 100.0, 20.0, 1);
        assert_eq!(wrapped3, vec!["Supercal", "ifragili", "stic"]);
    }

    #[test]
    fn test_render_svg_multiline_container_text() {
        let doc = json!({
            "elements": [
                {
                    "id": "box1",
                    "type": "rectangle",
                    "x": 100.0,
                    "y": 100.0,
                    "width": 200.0,
                    "height": 80.0,
                    "strokeColor": "#1e1e1e",
                    "boundElements": [{ "id": "t1", "type": "text" }]
                },
                {
                    "id": "t1",
                    "type": "text",
                    "containerId": "box1",
                    "x": 110.0,
                    "y": 120.0,
                    "width": 100.0,
                    "height": 40.0,
                    "text": "First Line\nSecond Line",
                    "originalText": "First Line Second Line",
                    "fontSize": 20.0,
                    "fontFamily": 1,
                    "textAlign": "center",
                    "verticalAlign": "middle",
                    "strokeColor": "#1e1e1e"
                },
                {
                    "id": "headline",
                    "type": "text",
                    "x": 50.0,
                    "y": 20.0,
                    "width": 300.0,
                    "height": 50.0,
                    "text": "System Architecture\nHigh-Level Overview",
                    "originalText": "System Architecture\nHigh-Level Overview",
                    "fontSize": 24.0,
                    "fontFamily": 2,
                    "textAlign": "left",
                    "verticalAlign": "top",
                    "strokeColor": "#000000"
                }
            ]
        });

        let svg = render_svg(&doc, false).unwrap();

        // 1. Verify bound text uses <tspan> rows with distinct y baselines
        assert!(svg.contains("<tspan x=\"200.0\" y="), "svg: {svg}");
        assert!(svg.contains("First Line</tspan>"));
        assert!(svg.contains("Second Line</tspan>"));

        // 2. Verify headline preserves multiline with <tspan>
        assert!(svg.contains("System Architecture</tspan>"));
        assert!(svg.contains("High-Level Overview</tspan>"));

        // 3. Verify container wrapping when text is longer than container
        let doc_long = json!({
            "elements": [
                {
                    "id": "b2",
                    "type": "rectangle",
                    "x": 50.0,
                    "y": 50.0,
                    "width": 100.0,
                    "height": 80.0,
                    "boundElements": [{ "id": "t2", "type": "text" }]
                },
                {
                    "id": "t2",
                    "type": "text",
                    "containerId": "b2",
                    "text": "Very long description that must wrap into multiple rows inside the box",
                    "fontSize": 20.0,
                    "fontFamily": 1
                }
            ]
        });
        let svg_long = render_svg(&doc_long, false).unwrap();
        // The text should wrap into at least 4 lines
        let tspan_count = svg_long.matches("<tspan").count();
        assert!(
            tspan_count >= 4,
            "Expected >= 4 tspans, found {tspan_count} in {svg_long}"
        );
    }

    #[test]
    fn test_map_and_edges_arrowhead_direction() {
        let doc = json!({
            "elements": [
                { "id": "r1", "type": "rectangle", "index": "a0" },
                { "id": "r2", "type": "rectangle", "index": "a1" },
                {
                    "id": "a_bi",
                    "type": "arrow",
                    "index": "a2",
                    "startBinding": { "elementId": "r1" },
                    "endBinding": { "elementId": "r2" },
                    "startArrowhead": "arrow",
                    "endArrowhead": "arrow"
                },
                {
                    "id": "a_start",
                    "type": "arrow",
                    "index": "a3",
                    "startBinding": { "elementId": "r1" },
                    "endBinding": { "elementId": "r2" },
                    "startArrowhead": "arrow",
                    "endArrowhead": null
                },
                {
                    "id": "a_end",
                    "type": "arrow",
                    "index": "a4",
                    "startBinding": { "elementId": "r1" },
                    "endBinding": { "elementId": "r2" },
                    "startArrowhead": null,
                    "endArrowhead": "arrow"
                }
            ]
        });

        let texts = HashMap::new();
        let els = live(&doc);
        let map_lines: Vec<String> = els
            .iter()
            .filter(|e| e.get("type").and_then(|v| v.as_str()) == Some("arrow"))
            .map(|e| format_map_arrow_line(e, &texts))
            .collect();
        assert_eq!(map_lines[0], "a_bi\tarrow\tr1 <-> r2");
        assert_eq!(map_lines[1], "a_start\tarrow\tr2 -> r1");
        assert_eq!(map_lines[2], "a_end\tarrow\tr1 -> r2");

        let (_, edges) = get_logical_nodes_and_edges(&doc);
        let edge_lines: Vec<String> = edges.iter().map(format_edge_line).collect();
        assert_eq!(edge_lines[0], "a_bi\tr1 <-> r2");
        assert_eq!(edge_lines[1], "a_start\tr2 -> r1");
        assert_eq!(edge_lines[2], "a_end\tr1 -> r2");
    }

    #[test]
    fn test_check_reports_arrowhead_binding_disagreement() {
        let doc = json!({
            "elements": [
                { "id": "r1", "type": "rectangle", "index": "a0" },
                { "id": "r2", "type": "rectangle", "index": "a1" },
                {
                    "id": "a_start",
                    "type": "arrow",
                    "index": "a2",
                    "startBinding": { "elementId": "r1" },
                    "endBinding": { "elementId": "r2" },
                    "startArrowhead": "arrow",
                    "endArrowhead": null
                }
            ]
        });
        let msg = cmd_check(&doc).expect("start-only arrowhead should warn, not fail");
        assert!(
            msg.contains("a_start") && msg.contains("arrowhead/binding disagreement"),
            "unexpected check output: {msg}"
        );
    }
}
