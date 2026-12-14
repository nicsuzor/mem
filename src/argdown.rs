//! Sub-millisecond $O(n)$ technical format compliance gate for Argdown inputs.
//!
//! ## Design Boundary
//!
//! This module checks **only** technical structural well-formedness so truncated, corrupted,
//! empty, or raw non-Argdown chat prose is rejected in microseconds before burning LLM tokens.
//! It enforces **zero** mechanical checks on argumentative substance, premise counts per bar,
//! closed `basis` vocabularies, comma/underscore style, or warrant quality -- all substantive
//! determinations belong exclusively to the qualitative AI adjudication modules.

use std::time::Instant;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default maximum Argdown handback payload size accepted by the Phase 1 format gate (64 KiB).
pub const DEFAULT_MAX_ARGDOWN_BYTES: usize = 65_536;

/// Recognised structural shape of a technically valid Argdown submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgdownShape {
    /// Chained Premise-Conclusion spine containing `(n)` premises, `-- ... --` or `----`
    /// inference bar(s), and concluding `(m)` step(s).
    InferenceSpine,
    /// Explicit Argdown support/attack/undercut graph relations (`+>`, `->`, `_>`, `<_`, `><`, `<+`, `<-`)
    /// linking titled `[Claim]` or `<Argument>` nodes.
    DialecticalRelations,
    /// Single-claim first-hand testimony or simple action report (`[Claim Title]: statement`).
    SingleClaimTestimony,
}

/// Summary returned when an input passes technical format compliance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidatedArgdown {
    /// Extracted Argdown body (unwrapped from optional outer markdown/argdown code fence).
    pub normalized_block: String,
    /// Optional plain-prose lead sentence placed above a fenced Argdown block.
    pub prose_lead: Option<String>,
    /// Structural shape detected by the single-pass scanner.
    pub shape: ArgdownShape,
    /// Count of numbered step lines `(n)` observed.
    pub numbered_steps: usize,
    /// Count of `-- ... --` or `----` inference bars observed.
    pub inference_bars: usize,
    /// Count of `[Title]` or `<Argument>` anchors observed.
    pub titled_nodes: usize,
    /// Wall-clock duration of the technical check in microseconds.
    pub elapsed_us: u64,
}

/// Actionable diagnostic returned when technical format validation rejects malformed input.
#[derive(Debug, Clone, Error, PartialEq, Eq, Serialize, Deserialize)]
#[error("Malformed Argdown at line {line}, column {column}: {code} -- {message}")]
pub struct FormatRejection {
    pub code: &'static str,
    pub line: usize,
    pub column: usize,
    pub message: String,
    pub remediation: String,
    pub elapsed_us: u64,
}

/// Checks transport-level safety (`payload_too_large`, `binary_control_character`, `empty_input`).
pub fn validate_transport_safety(raw_input: &str, max_bytes: usize) -> Result<(), FormatRejection> {
    let started = Instant::now();
    let elapsed_us = || started.elapsed().as_micros().max(1) as u64;
    check_transport_safety(raw_input, max_bytes, &elapsed_us)
}

fn check_transport_safety(
    raw_input: &str,
    max_bytes: usize,
    elapsed_us: &dyn Fn() -> u64,
) -> Result<(), FormatRejection> {
    if raw_input.len() > max_bytes {
        return Err(FormatRejection {
            code: "payload_too_large",
            line: 1,
            column: 1,
            message: format!(
                "Input size ({} bytes) exceeds configured limit ({} bytes).",
                raw_input.len(),
                max_bytes
            ),
            remediation: "Split independent deliverables into separate Argdown exchanges."
                .to_string(),
            elapsed_us: elapsed_us(),
        });
    }

    for (idx, ch) in raw_input.char_indices() {
        if ch.is_control() && ch != '\n' && ch != '\r' && ch != '\t' {
            let line = raw_input[..idx].bytes().filter(|&b| b == b'\n').count() + 1;
            let line_start = raw_input[..idx].rfind('\n').map(|p| p + 1).unwrap_or(0);
            let column = raw_input[line_start..idx].chars().count() + 1;
            return Err(FormatRejection {
                code: "binary_control_character",
                line,
                column,
                message: format!(
                    "Illegal control character U+{:04X} in text stream.",
                    ch as u32
                ),
                remediation: "Submit valid UTF-8 Argdown prose without binary control bytes."
                    .to_string(),
                elapsed_us: elapsed_us(),
            });
        }
    }

    if raw_input.trim().is_empty() {
        return Err(FormatRejection {
            code: "empty_input",
            line: 1,
            column: 1,
            message: "Argdown payload is empty or whitespace-only.".to_string(),
            remediation: "Provide a titled Argdown claim `[Title]: ...` or a `(1)`..`-- Warrant --`..`(2)` block."
                .to_string(),
            elapsed_us: elapsed_us(),
        });
    }

    Ok(())
}

/// Runs the sub-millisecond technical Argdown format gate.
pub fn validate_technical_argdown(
    raw_input: &str,
    max_bytes: usize,
) -> Result<ValidatedArgdown, FormatRejection> {
    let started = Instant::now();
    let elapsed_us = || started.elapsed().as_micros().max(1) as u64;

    check_transport_safety(raw_input, max_bytes, &elapsed_us)?;

    let (prose_lead, body, body_start_line) = extract_fenced_or_unfenced(raw_input, &elapsed_us)?;
    let (content_lines_offset, content_body) =
        strip_optional_frontmatter(body, body_start_line, &elapsed_us)?;

    let mut numbered_steps = 0usize;
    let mut inference_bars = 0usize;
    let mut titled_nodes = 0usize;
    let mut relation_edges = 0usize;

    let mut saw_premise_before_bar = false;
    let mut awaiting_conclusion_after_bar: Option<(usize, usize)> = None;
    let mut in_code_fence: Option<(usize, usize, &str, bool)> = None;

    for (rel_idx, raw_line) in content_body.lines().enumerate() {
        let line_no = content_lines_offset + rel_idx;
        let line = raw_line.trim();
        let col_start = leading_column(raw_line);

        if let Some((_, _, open_ticks, skip_body)) = in_code_fence {
            if line.starts_with(open_ticks) && line[open_ticks.len()..].trim().is_empty() {
                in_code_fence = None;
                continue;
            }
            if skip_body {
                continue;
            }
        } else if line.starts_with("```") {
            let ticks_len = line.bytes().take_while(|&b| b == b'`').count();
            let ticks = &line[..ticks_len];
            let lang = line[ticks_len..].trim().to_ascii_lowercase();
            let skip_body = lang != "argdown";
            in_code_fence = Some((line_no, col_start, ticks, skip_body));
            continue;
        }

        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }

        check_line_delimiters(raw_line, line_no, &elapsed_us)?;

        if is_inference_bar(line) {
            if !saw_premise_before_bar {
                return Err(FormatRejection {
                    code: "orphan_inference_bar",
                    line: line_no,
                    column: col_start,
                    message: "Inference bar `-- ... --` appears without any preceding numbered premise `(n)`."
                        .to_string(),
                    remediation: "Place at least one numbered premise `(1) [Fact]: ...` above the `-- Warrant --` bar."
                        .to_string(),
                    elapsed_us: elapsed_us(),
                });
            }
            if line.starts_with("--") && !is_pure_dash_bar(line) && !line.ends_with("--") {
                return Err(FormatRejection {
                    code: "unclosed_inference_bar",
                    line: line_no,
                    column: col_start,
                    message: "Warrant inference bar opens with `--` but lacks closing `--`."
                        .to_string(),
                    remediation:
                        "Close warrant bars cleanly on the line: `-- Warrant explanation --`."
                            .to_string(),
                    elapsed_us: elapsed_us(),
                });
            }
            inference_bars += 1;
            awaiting_conclusion_after_bar = Some((line_no, col_start));
            continue;
        }

        if let Some(rest) = strip_numbered_step_prefix(line) {
            if rest.trim().is_empty() {
                return Err(FormatRejection {
                    code: "empty_numbered_step",
                    line: line_no,
                    column: col_start,
                    message: "Numbered step `(n)` carries no statement or claim reference."
                        .to_string(),
                    remediation:
                        "Follow `(n)` with `[Title]: statement` or a defined `[Claim Title]`."
                            .to_string(),
                    elapsed_us: elapsed_us(),
                });
            }
            numbered_steps += 1;
            saw_premise_before_bar = true;
            awaiting_conclusion_after_bar = None;
            if contains_titled_anchor(rest) {
                titled_nodes += 1;
            }
            continue;
        }

        if starts_with_titled_statement(line) || starts_with_argument_heading(line) {
            titled_nodes += 1;
        }

        if has_dialectical_relation(line) {
            relation_edges += 1;
        }
    }

    if let Some((open_line, open_col, _, _)) = in_code_fence {
        return Err(FormatRejection {
            code: "unclosed_code_fence",
            line: open_line,
            column: open_col,
            message: "Code fence ``` opened without a matching closing fence (possible mid-stream truncation)."
                .to_string(),
            remediation: "Ensure the complete Argdown block and closing ``` fence are delivered intact."
                .to_string(),
            elapsed_us: elapsed_us(),
        });
    }

    if let Some((bar_line, bar_col)) = awaiting_conclusion_after_bar {
        return Err(FormatRejection {
            code: "dangling_inference_bar",
            line: bar_line,
            column: bar_col,
            message: "Inference bar has no concluding numbered statement `(n)` below it."
                .to_string(),
            remediation: "Add the derived conclusion line `(n) [Outcome]: ...` immediately after `-- Warrant --`."
                .to_string(),
            elapsed_us: elapsed_us(),
        });
    }

    let shape = if numbered_steps >= 2 && inference_bars >= 1 {
        ArgdownShape::InferenceSpine
    } else if titled_nodes >= 1 && relation_edges >= 1 {
        ArgdownShape::DialecticalRelations
    } else if titled_nodes >= 1 && numbered_steps == 0 && inference_bars == 0 {
        if has_defined_titled_proposition(content_body) {
            ArgdownShape::SingleClaimTestimony
        } else {
            return Err(FormatRejection {
                code: "missing_argdown_structure",
                line: content_lines_offset,
                column: 1,
                message: "Input contains bracketed text without a defined `[Title]: statement` proposition or `(1)`..`--`..`(2)` inference spine."
                    .to_string(),
                remediation: "Format as `[Action]: Concrete first-hand outcome.` or a numbered `(1)`..`-- Warrant --`..`(2)` Argdown block."
                    .to_string(),
                elapsed_us: elapsed_us(),
            });
        }
    } else {
        return Err(FormatRejection {
            code: "missing_argdown_structure",
            line: content_lines_offset,
            column: 1,
            message: "Input is unstructured prose lacking an Argdown `(1)`..`-- Warrant --`..`(2)` spine or `[Title]: proposition` claim."
                .to_string(),
            remediation: "Structure arguments with numbered premises `(1)`, an explicit `-- Warrant --` bar, and conclusion `(2) [Outcome]: ...`."
                .to_string(),
            elapsed_us: elapsed_us(),
        });
    };

    Ok(ValidatedArgdown {
        normalized_block: body.trim().to_string(),
        prose_lead,
        shape,
        numbered_steps,
        inference_bars,
        titled_nodes,
        elapsed_us: elapsed_us(),
    })
}

fn leading_column(raw_line: &str) -> usize {
    raw_line
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .count()
        + 1
}

struct ClosedFence {
    open_line_start: usize,
    body_start: usize,
    body_end: usize,
    close_end: usize,
    body_line: usize,
    is_argdown_lang: bool,
}

fn is_argdown_fence_lang(lang: &str) -> bool {
    lang.is_empty() || lang == "argdown" || lang == "markdown" || lang == "md"
}

fn has_argdown_lines(slice: &str) -> bool {
    for raw_line in slice.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        if is_inference_bar(line)
            || strip_numbered_step_prefix(line).is_some()
            || starts_with_titled_statement(line)
            || starts_with_argument_heading(line)
            || has_dialectical_relation(line)
        {
            return true;
        }
    }
    false
}

fn extract_fenced_or_unfenced<'a>(
    raw: &'a str,
    elapsed_us: &dyn Fn() -> u64,
) -> Result<(Option<String>, &'a str, usize), FormatRejection> {
    let mut fence_open: Option<(usize, usize, usize, usize, &'a str, bool)> = None;
    let mut fences: Vec<ClosedFence> = Vec::new();

    let mut offset = 0usize;
    for (idx, raw_line) in raw.split_inclusive('\n').enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        let line_start = offset;
        offset += raw_line.len();

        if let Some((_, _, _, _, open_ticks, _)) = fence_open {
            if trimmed.starts_with(open_ticks) && trimmed[open_ticks.len()..].trim().is_empty() {
                let (open_line_start, body_start, body_line, _, _, is_argdown_lang) =
                    fence_open.take().unwrap();
                fences.push(ClosedFence {
                    open_line_start,
                    body_start,
                    body_end: line_start,
                    close_end: offset,
                    body_line,
                    is_argdown_lang,
                });
            }
        } else if trimmed.starts_with("```") {
            let ticks_len = trimmed.bytes().take_while(|&b| b == b'`').count();
            let ticks = &trimmed[..ticks_len];
            let lang = trimmed[ticks_len..].trim().to_ascii_lowercase();
            let col = leading_column(raw_line);
            fence_open = Some((
                line_start,
                offset,
                line_no + 1,
                col,
                ticks,
                is_argdown_fence_lang(&lang),
            ));
        }
    }

    if let Some((_, _, open_line, open_col, _, _)) = fence_open {
        return Err(FormatRejection {
            code: "unclosed_code_fence",
            line: open_line.saturating_sub(1).max(1),
            column: open_col,
            message: "Code fence ``` opened without a matching closing fence (possible mid-stream truncation)."
                .to_string(),
            remediation: "Ensure the complete Argdown block and closing ``` fence are delivered intact."
                .to_string(),
            elapsed_us: elapsed_us(),
        });
    }

    if fences.is_empty() {
        return Ok((None, raw, 1));
    }

    let mut argdown_containers = fences.iter().filter(|f| f.is_argdown_lang);
    let Some(container) = argdown_containers.next() else {
        return Ok((None, raw, 1));
    };
    if argdown_containers.next().is_some() || container.open_line_start != fences[0].open_line_start
    {
        return Ok((None, raw, 1));
    }

    let mut pos = 0usize;
    for fence in &fences {
        if has_argdown_lines(&raw[pos..fence.open_line_start]) {
            return Ok((None, raw, 1));
        }
        pos = fence.close_end;
    }
    if has_argdown_lines(&raw[pos..]) {
        return Ok((None, raw, 1));
    }

    if !raw[container.close_end..].trim().is_empty()
        && !has_argdown_lines(&raw[container.body_start..container.body_end])
    {
        return Ok((None, raw, 1));
    }

    let lead_raw = raw[..container.open_line_start].trim();
    let lead = if lead_raw.is_empty() {
        None
    } else {
        Some(lead_raw.to_string())
    };
    Ok((
        lead,
        &raw[container.body_start..container.body_end],
        container.body_line,
    ))
}

fn strip_optional_frontmatter<'a>(
    body: &'a str,
    start_line: usize,
    elapsed_us: &dyn Fn() -> u64,
) -> Result<(usize, &'a str), FormatRejection> {
    let mut offset = 0usize;
    let mut lines = body.split_inclusive('\n').enumerate();

    let mut fm_open: Option<(usize, usize)> = None;
    for (idx, line) in &mut lines {
        offset += line.len();
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t == "===" {
            fm_open = Some((start_line + idx, leading_column(line)));
        }
        break;
    }

    let Some((open_line, open_col)) = fm_open else {
        return Ok((start_line, body));
    };

    for (idx, line) in lines {
        let t = line.trim();
        offset += line.len();
        if t == "===" {
            return Ok((start_line + idx + 1, &body[offset..]));
        }
    }

    Err(FormatRejection {
        code: "unclosed_frontmatter",
        line: open_line,
        column: open_col,
        message: "Argdown frontmatter opened with `===` without a matching closing `===`."
            .to_string(),
        remediation: "Close the Argdown YAML frontmatter block with `===` on its own line."
            .to_string(),
        elapsed_us: elapsed_us(),
    })
}

fn check_line_delimiters(
    raw_line: &str,
    line_no: usize,
    elapsed_us: &dyn Fn() -> u64,
) -> Result<(), FormatRejection> {
    let mut in_double_quote = false;
    let mut first_open_quote_col = 1usize;
    let mut in_backtick = false;
    let mut escaped = false;
    let mut square_depth = 0i32;
    let mut first_open_square_col = 1usize;
    let mut curly_depth = 0i32;
    let mut first_open_curly_col = 1usize;

    for (char_idx, ch) in raw_line.trim_end().chars().enumerate() {
        let col = char_idx + 1;
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_backtick {
            escaped = true;
            continue;
        }
        if ch == '`' && !in_double_quote {
            in_backtick = !in_backtick;
            continue;
        }
        if in_backtick {
            continue;
        }
        if ch == '"' {
            if !in_double_quote {
                first_open_quote_col = col;
            }
            in_double_quote = !in_double_quote;
            continue;
        }
        if in_double_quote {
            continue;
        }
        match ch {
            '[' => {
                if square_depth == 0 {
                    first_open_square_col = col;
                }
                square_depth += 1;
            }
            ']' => {
                square_depth -= 1;
                if square_depth < 0 {
                    return Err(FormatRejection {
                        code: "unbalanced_brackets",
                        line: line_no,
                        column: col,
                        message: "Unexpected closing `]` without matching `[`.".to_string(),
                        remediation: "Balance `[Claim Title]` brackets on each statement line."
                            .to_string(),
                        elapsed_us: elapsed_us(),
                    });
                }
            }
            '{' => {
                if curly_depth == 0 {
                    first_open_curly_col = col;
                }
                curly_depth += 1;
            }
            '}' => {
                curly_depth -= 1;
                if curly_depth < 0 {
                    return Err(FormatRejection {
                        code: "unbalanced_braces",
                        line: line_no,
                        column: col,
                        message: "Unexpected closing `}` without matching `{`.".to_string(),
                        remediation: "Balance `{...}` metadata braces on each line.".to_string(),
                        elapsed_us: elapsed_us(),
                    });
                }
            }
            _ => {}
        }
    }

    if in_double_quote {
        return Err(FormatRejection {
            code: "unclosed_quote",
            line: line_no,
            column: first_open_quote_col,
            message: "Unclosed double quote `\"` on statement or metadata line.".to_string(),
            remediation: "Close quoted strings on the same logical Argdown line.".to_string(),
            elapsed_us: elapsed_us(),
        });
    }
    if square_depth != 0 {
        return Err(FormatRejection {
            code: "unbalanced_brackets",
            line: line_no,
            column: first_open_square_col,
            message: "Unclosed `[` bracket on Argdown line (possible mid-line truncation)."
                .to_string(),
            remediation: "Close `[Claim Title]` brackets on the same line.".to_string(),
            elapsed_us: elapsed_us(),
        });
    }
    if curly_depth != 0 {
        return Err(FormatRejection {
            code: "unbalanced_braces",
            line: line_no,
            column: first_open_curly_col,
            message: "Unclosed `{` metadata brace on Argdown line.".to_string(),
            remediation: "Close `{...}` metadata blocks on the same line.".to_string(),
            elapsed_us: elapsed_us(),
        });
    }
    Ok(())
}

fn is_pure_dash_bar(line: &str) -> bool {
    line.len() >= 4 && line.bytes().all(|b| b == b'-')
}

fn is_inference_bar(line: &str) -> bool {
    if is_pure_dash_bar(line) {
        return true;
    }
    let Some(rest) = line.strip_prefix("--") else {
        return false;
    };
    if rest.is_empty() || rest.starts_with('-') {
        return false;
    }
    let starts_with_ws = rest.chars().next().is_some_and(char::is_whitespace);
    starts_with_ws || line.ends_with("--")
}

fn strip_numbered_step_prefix(line: &str) -> Option<&str> {
    let candidate = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line)
        .trim_start();
    let after_open = candidate.strip_prefix('(')?;
    let digits_len = after_open
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits_len == 0 {
        return None;
    }
    let after_digits = &after_open[digits_len..];
    after_digits.strip_prefix(')')
}

fn starts_with_titled_statement(line: &str) -> bool {
    let s = line
        .strip_prefix("+ ")
        .or_else(|| line.strip_prefix("- "))
        .unwrap_or(line);
    if let Some(after_open) = s.strip_prefix('[') {
        if let Some(close_idx) = after_open.find(']') {
            return close_idx > 0;
        }
    }
    false
}

fn has_defined_titled_proposition(body: &str) -> bool {
    for raw_line in body.lines() {
        let line = raw_line.trim();
        if let Some(after_open) = line.strip_prefix('[') {
            if let Some(close_idx) = after_open.find("]:") {
                let title = after_open[..close_idx].trim();
                let prop = after_open[close_idx + 2..].trim();
                if !title.is_empty() && !prop.is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

fn starts_with_argument_heading(line: &str) -> bool {
    if let Some(after_open) = line.strip_prefix('<') {
        if after_open.starts_with('_') || after_open.starts_with('-') || after_open.starts_with('+')
        {
            return false;
        }
        if let Some(close_idx) = after_open.find('>') {
            return close_idx > 0;
        }
    }
    false
}

fn contains_titled_anchor(s: &str) -> bool {
    let t = s.trim_start();
    (t.starts_with('[') && t.contains(']')) || (t.starts_with('<') && t.contains('>'))
}

fn has_dialectical_relation(line: &str) -> bool {
    for tok in ["+>", "->", "_>", "<_", "><", "<+", "<-"] {
        if line.starts_with(tok) || line.contains(&format!(" {tok} ")) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_chained_toulmin_argdown_with_prose_lead() {
        let input = r#"All 16 workbook chapters rendered cleanly against smoke-test.

```argdown
===
title: Smoke confirmation
model:
  mode: strict
===

[Smoke-Render-Clean]: All 16 chapters rendered read-only with zero visual clipping.

<Render-Verification>: Confirms test suite and dual-viewport audit.

(1) [Pytest Suite]: `pytest -v` exited 0 (`109 passed`).
(2) [Viewport Audit]: Headless DOM check across `1280px` and `1440px` found `0/41` chart overlaps.
-- Confirmation Warrant: Passing contract tests plus zero dual-viewport collisions satisfies merge criteria --
(3) [Smoke-Render-Clean]
```"#;
        let res = validate_technical_argdown(input, 65536).expect("valid argdown");
        assert_eq!(res.shape, ArgdownShape::InferenceSpine);
        assert_eq!(res.numbered_steps, 3);
        assert_eq!(res.inference_bars, 1);
        assert_eq!(
            res.prose_lead.as_deref(),
            Some("All 16 workbook chapters rendered cleanly against smoke-test.")
        );
        assert!(res.elapsed_us < 5_000);
    }

    #[test]
    fn accepts_unfenced_single_claim_firsthand_testimony_and_dialectical_relations() {
        let single = "[Updated-Task]: I recorded the four-lens REVISE findings on work-item-42.";
        let res_single = validate_technical_argdown(single, 65536).expect("valid 1-line testimony");
        assert_eq!(res_single.shape, ArgdownShape::SingleClaimTestimony);

        let relations = "[Claim-A]: Observed 0 errors in stdout.\n  +> [Claim-B]: Module build succeeded cleanly.";
        let res_rel =
            validate_technical_argdown(relations, 65536).expect("valid dialectical relations");
        assert_eq!(res_rel.shape, ArgdownShape::DialecticalRelations);
    }

    #[test]
    fn rejects_unstructured_chat_prose_delimiters_and_truncation_with_line_column() {
        let chat = "Sure! I checked everything and it looks totally fine to me.";
        let err = validate_technical_argdown(chat, 65536).unwrap_err();
        assert_eq!(err.code, "missing_argdown_structure");
        assert_eq!(err.line, 1);

        let truncated = "```argdown\n(1) [Part 1]: Checked 40 items and [unclosed";
        let err2 = validate_technical_argdown(truncated, 65536).unwrap_err();
        assert_eq!(err2.code, "unclosed_code_fence");

        let unbalanced = "(1) [Premise]: Check `ok` and [unclosed\n-- Warrant --\n(2) [Done]";
        let err_br = validate_technical_argdown(unbalanced, 65536).unwrap_err();
        assert_eq!(err_br.code, "unbalanced_brackets");
        assert_eq!(err_br.line, 1);
        assert_eq!(err_br.column, 31);

        let dangling = "(1) [Premise]: Observed X.\n-- Warrant: X implies Y --\n";
        let err3 = validate_technical_argdown(dangling, 65536).unwrap_err();
        assert_eq!(err3.code, "dangling_inference_bar");
        assert_eq!(err3.line, 2);

        let orphan = "-- Warrant without premise --\n(1) [Outcome]: Done.";
        let err4 = validate_technical_argdown(orphan, 65536).unwrap_err();
        assert_eq!(err4.code, "orphan_inference_bar");

        let unclosed_brace = "[Claim]: Done. {basis: \"observed\"\n";
        let err5 = validate_technical_argdown(unclosed_brace, 65536).unwrap_err();
        assert_eq!(err5.code, "unbalanced_braces");

        let unclosed_quote = "[Claim]: Done. {basis: \"observed}\n";
        let err_q = validate_technical_argdown(unclosed_quote, 65536).unwrap_err();
        assert_eq!(err_q.code, "unclosed_quote");

        let binary = "ok\nhel\x00lo";
        let err_bin = validate_technical_argdown(binary, 65536).unwrap_err();
        assert_eq!(err_bin.code, "binary_control_character");
        assert_eq!(err_bin.line, 2);
        assert_eq!(err_bin.column, 4);
    }

    #[test]
    fn transport_safety_helper_allows_prose_when_gate_disabled_and_rejects_empty() {
        assert!(validate_transport_safety("Plain prose.", 1024).is_ok());
        assert_eq!(
            validate_transport_safety("   \n ", 1024).unwrap_err().code,
            "empty_input"
        );
        assert_eq!(
            validate_transport_safety("abcdef", 3).unwrap_err().code,
            "payload_too_large"
        );
    }

    #[test]
    fn accepts_unfenced_argdown_with_inner_non_argdown_code_fences() {
        let input = r#"[Workflow-Fixed]: Updated container workflow and verified parser behavior.

<Verification-Evidence>

(1) [Workflow-Check]: Inspected CI run command:
```bash
cargo test --all-targets
```
(2) [Parser-Check]: Verified helper function:
```rust
fn sample_items() -> [i32; 2] {
    [
        1,
        2,
    ]
}
```
(3) [Snippet-Output]: Observed bare output block:
```
test result: ok. 12 passed
```
-- Passing workspace test commands confirms behavior without altering scope --
(4) [Workflow-Fixed]"#;

        let res = validate_technical_argdown(input, 65536)
            .expect("unfenced argdown with inner non-argdown fences should pass");
        assert_eq!(res.shape, ArgdownShape::InferenceSpine);
        assert_eq!(res.prose_lead, None);
        assert_eq!(res.numbered_steps, 4);
        assert_eq!(res.inference_bars, 1);
        assert!(res.normalized_block.contains("[Workflow-Fixed]:"));
        assert!(res.normalized_block.contains("```bash"));
        assert!(res.normalized_block.contains("```rust"));
        assert!(res.normalized_block.contains("(4) [Workflow-Fixed]"));

        let standalone_rust = "```rust\nfn main() {\n    let _ = 42;\n}\n```";
        let err = validate_technical_argdown(standalone_rust, 65536).unwrap_err();
        assert_eq!(err.code, "missing_argdown_structure");

        let unclosed_inner = "[Claim]: Done.\n\n```bash\necho ok\n";
        let err_unclosed = validate_technical_argdown(unclosed_inner, 65536).unwrap_err();
        assert_eq!(err_unclosed.code, "unclosed_code_fence");
    }

    #[test]
    fn distinguishes_cli_flag_wrapped_prose_from_unclosed_inference_bar() {
        let wrapped_cli = r#"[Release-Dry-Run]: Command invocation wrapped across lines passes technical gate.

<CLI-Check>

(1) [Command-Line]: Executed `gh release create v1.0.0-alpha.1`
--prerelease --notes "alpha draft"
(2) [Exit-Code]: Command exited 0.
-- Zero exit status confirms release command validity --
(3) [Release-Dry-Run]"#;

        let res = validate_technical_argdown(wrapped_cli, 65536)
            .expect("wrapped --prerelease CLI prose must not be misread as an inference bar");
        assert_eq!(res.shape, ArgdownShape::InferenceSpine);
        assert_eq!(res.inference_bars, 1);
        assert_eq!(res.numbered_steps, 3);

        let pure_dash = "(1) [Premise]: Observed A.\n----\n(2) [Conclusion]: B holds.";
        let res_dash = validate_technical_argdown(pure_dash, 65536)
            .expect("pure four-dash inference bar should remain valid");
        assert_eq!(res_dash.inference_bars, 1);

        let unclosed_warrant =
            "(1) [Premise]: Observed A.\n-- unclosed warrant\n(2) [Conclusion]: B holds.";
        let err = validate_technical_argdown(unclosed_warrant, 65536).unwrap_err();
        assert_eq!(err.code, "unclosed_inference_bar");
        assert_eq!(err.line, 2);
    }
}
