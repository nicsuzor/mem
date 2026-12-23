//! Release-time claim-checking client for `release_task(status="done")`.
//!
//! When `MEM_VERIFIER_URL` is configured and non-empty, `release_task` posts
//! `{ claims }` to the external claim checker (`POST /adjudicate`) before
//! writing `status: done` or cascade-closing descendants. A clean check
//! (`clean: true`, `incomplete: false`) stamps the returned `ref_id` into
//! `verdict_id`; objections or input rejections keep or return the task to
//! `in_progress`, and incomplete checks are never accepted even with fail-open.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

const DEFAULT_VERIFIER_TIMEOUT_SECS: u64 = 180;

/// Effective HTTP timeout for release verifier calls (`MEM_VERIFIER_TIMEOUT_SECS`, default 180s).
pub fn verifier_timeout() -> Duration {
    match std::env::var("MEM_VERIFIER_TIMEOUT_SECS") {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Duration::from_secs(DEFAULT_VERIFIER_TIMEOUT_SECS);
            }
            match trimmed.parse::<u64>() {
                Ok(secs) if secs > 0 => Duration::from_secs(secs),
                Ok(_) => {
                    tracing::warn!(
                        value = %raw,
                        default_secs = DEFAULT_VERIFIER_TIMEOUT_SECS,
                        "Invalid MEM_VERIFIER_TIMEOUT_SECS (must be > 0); falling back to default timeout"
                    );
                    Duration::from_secs(DEFAULT_VERIFIER_TIMEOUT_SECS)
                }
                Err(err) => {
                    tracing::warn!(
                        value = %raw,
                        error = %err,
                        default_secs = DEFAULT_VERIFIER_TIMEOUT_SECS,
                        "Invalid MEM_VERIFIER_TIMEOUT_SECS; falling back to default timeout"
                    );
                    Duration::from_secs(DEFAULT_VERIFIER_TIMEOUT_SECS)
                }
            }
        }
        Err(_) => Duration::from_secs(DEFAULT_VERIFIER_TIMEOUT_SECS),
    }
}

/// JSON request payload posted to `MEM_VERIFIER_URL`.
///
/// The claim checker accepts `{ claims }` (and uses its own configured route
/// when `provider_override` is omitted).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifierRequest {
    pub claims: String,
}

/// Parsed outcome returned by the external claim checker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifierOutcome {
    /// Review completed with no gaps or objections; carries the short-TTL reference ID.
    Clean {
        ref_id: String,
        latency_ms: Option<u64>,
    },
    /// Review found Stage 1 gaps, Stage 2 objections, or rejected the submission at input safety.
    Objected {
        ref_id: Option<String>,
        findings: Vec<String>,
        latency_ms: Option<u64>,
    },
    /// Stage 1 or one or more Stage 2 lenses could not complete (timeout or provider error).
    /// This is not a finding about the report.
    Unavailable { findings: Vec<String> },
}

/// Error returned when release verification rejects a report or cannot complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifierError {
    Rejected {
        ref_id: Option<String>,
        findings: Vec<String>,
    },
    /// The check could not complete (judge/lens timeout or provider failure).
    /// Never accepted as done, even with `MEM_VERIFIER_FAIL_OPEN=true`.
    Unavailable {
        findings: Vec<String>,
    },
    TransportOrParse(String),
}

impl std::fmt::Display for VerifierError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected { ref_id, findings } => {
                write!(f, "Release verification found objections")?;
                if let Some(rid) = ref_id {
                    write!(f, " [ref_id={rid}]")?;
                }
                if !findings.is_empty() {
                    write!(f, ": {}", findings.join("; "))?;
                }
                Ok(())
            }
            Self::Unavailable { findings } => {
                write!(f, "The completion check could not run")?;
                if !findings.is_empty() {
                    write!(f, ": {}", findings.join("; "))?;
                }
                Ok(())
            }
            Self::TransportOrParse(msg) => f.write_str(msg),
        }
    }
}

/// Read configured `MEM_VERIFIER_URL` if set and non-empty.
pub fn verifier_url() -> Option<String> {
    std::env::var("MEM_VERIFIER_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Default trusted client names for deterministic (non-agent, mechanical) callers.
pub const DEFAULT_DETERMINISTIC_CLIENTS: &[&str] =
    &["overwhelm-dashboard", "pkb-cli", "pkb-vscode"];

/// Parse `MEM_VERIFIER_DETERMINISTIC_CLIENTS` (comma-separated, case-insensitive).
///
/// When unset, returns [`DEFAULT_DETERMINISTIC_CLIENTS`]. When explicitly set to
/// an empty string, returns an empty list (disabling client-name bypass matching).
pub fn deterministic_clients() -> Vec<String> {
    match std::env::var("MEM_VERIFIER_DETERMINISTIC_CLIENTS") {
        Ok(raw) => raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .collect(),
        Err(_) => DEFAULT_DETERMINISTIC_CLIENTS
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

/// Return true when `ctx` represents a deterministic (non-agent, mechanical) caller
/// allowed to bypass the external claim checker.
///
/// Agent indicators always take precedence over deterministic hints.
pub fn is_deterministic_caller_with_clients(
    ctx: &crate::otel::client_context::ClientContext,
    allowed_clients: &[String],
) -> bool {
    if ctx
        .caller_kind
        .as_deref()
        .is_some_and(|k| k.eq_ignore_ascii_case("agent"))
    {
        return false;
    }
    if ctx.agent_id.is_some()
        || ctx.prompt_id.is_some()
        || ctx.antigravity_conversation_id.is_some()
        || ctx.antigravity_root_conversation_id.is_some()
    {
        return false;
    }
    if ctx
        .caller_kind
        .as_deref()
        .is_some_and(|k| k.eq_ignore_ascii_case("deterministic"))
    {
        return true;
    }
    if let Some(name) = ctx.client_name.as_deref() {
        if allowed_clients
            .iter()
            .any(|c| c.eq_ignore_ascii_case(name))
        {
            return true;
        }
    }
    false
}

/// Return true when `ctx` represents a deterministic caller using the configured
/// `MEM_VERIFIER_DETERMINISTIC_CLIENTS` allowlist.
pub fn is_deterministic_caller(ctx: &crate::otel::client_context::ClientContext) -> bool {
    is_deterministic_caller_with_clients(ctx, &deterministic_clients())
}

/// True when `MEM_VERIFIER_FAIL_OPEN` equals `"true"` (case-insensitive).
pub fn fail_open_enabled() -> bool {
    std::env::var("MEM_VERIFIER_FAIL_OPEN")
        .ok()
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("true"))
}

/// Collect and deduplicate non-empty artifacts (`pr_url`, `branch`, `issue_url`)
/// from call arguments and existing task frontmatter.
pub fn collect_artifacts(
    arg_pr_url: Option<&str>,
    arg_branch: Option<&str>,
    arg_issue_url: Option<&str>,
    frontmatter: Option<&Value>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |raw: Option<&str>| {
        if let Some(val) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            if seen.insert(val.to_string()) {
                out.push(val.to_string());
            }
        }
    };

    push(arg_pr_url);
    push(arg_branch);
    push(arg_issue_url);
    if let Some(fm) = frontmatter {
        for key in ["pr_url", "branch", "issue_url"] {
            push(fm.get(key).and_then(|v| v.as_str()));
        }
    }
    out
}

fn push_unique_finding(out: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
        out.push(trimmed.to_string());
    }
}

/// Extract Stage 1 `// restate gaps` content from `restated_argdown` or `argdown`.
fn extract_restate_gaps(text: &str) -> Option<String> {
    let mut in_gaps = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !in_gaps {
            if trimmed == "// restate gaps" {
                in_gaps = true;
            }
        } else if trimmed.starts_with("// ") {
            break;
        } else {
            lines.push(line);
        }
    }
    let joined = lines.join("\n");
    let trimmed = joined.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn module_entries(payload: &Value) -> Option<&[Value]> {
    for key in ["module_findings", "findings"] {
        if let Some(arr) = payload.get(key).and_then(Value::as_array) {
            if !arr.is_empty() {
                return Some(arr.as_slice());
            }
        }
    }
    None
}

fn any_module_incomplete(payload: &Value) -> bool {
    module_entries(payload).is_some_and(|entries| {
        entries.iter().any(|item| {
            item.as_object()
                .and_then(|m| m.get("status"))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().eq_ignore_ascii_case("COMPLETED"))
        })
    })
}

fn extract_objection_findings(payload: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if let Some(gaps) = payload
        .get("restated_argdown")
        .and_then(Value::as_str)
        .and_then(extract_restate_gaps)
        .or_else(|| {
            payload
                .get("argdown")
                .and_then(Value::as_str)
                .and_then(extract_restate_gaps)
        })
    {
        push_unique_finding(&mut out, &mut seen, &gaps);
    }

    if let Some(entries) = module_entries(payload) {
        for item in entries {
            match item {
                Value::String(s) => push_unique_finding(&mut out, &mut seen, s),
                Value::Object(map) => {
                    if let Some(obj) = map
                        .get("objections_argdown")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        push_unique_finding(&mut out, &mut seen, obj);
                    }
                }
                _ => {}
            }
        }
    }

    if out.is_empty() {
        if let Some(argdown) = payload.get("argdown").and_then(Value::as_str) {
            push_unique_finding(&mut out, &mut seen, argdown);
        }
    }

    out
}

fn extract_unavailable_findings(payload: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if let Some(entries) = module_entries(payload) {
        for item in entries {
            if let Some(map) = item.as_object() {
                let status = map
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if status.is_some_and(|s| !s.eq_ignore_ascii_case("COMPLETED")) {
                    let mod_id = map
                        .get("module_id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let detail = map
                        .get("error_detail")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let msg = match (mod_id, status, detail) {
                        (Some(m), Some(st), Some(d)) => format!("{m} ({st}): {d}"),
                        (Some(m), Some(st), None) => format!("{m} ({st})"),
                        (None, Some(st), Some(d)) => format!("{st}: {d}"),
                        (_, _, Some(d)) => d.to_string(),
                        (_, Some(st), None) => st.to_string(),
                        _ => continue,
                    };
                    push_unique_finding(&mut out, &mut seen, &msg);
                }
            }
        }
    }

    if out.is_empty() {
        for key in ["argdown", "error", "reason"] {
            if let Some(s) = payload.get(key).and_then(Value::as_str) {
                push_unique_finding(&mut out, &mut seen, s);
            }
        }
    }

    out
}

/// Parse raw claim-checker JSON (supporting direct object or JSON-RPC `result` envelope).
pub fn parse_verifier_response(resp_val: &Value) -> Result<VerifierOutcome, String> {
    if let Some(err_obj) = resp_val.get("error").filter(|v| !v.is_null()) {
        if resp_val.get("clean").is_none() {
            return Err(format!("verifier returned JSON-RPC error: {err_obj}"));
        }
    }

    let payload = match resp_val.get("result") {
        Some(r) if resp_val.get("clean").is_none() && r.is_object() => r,
        _ => resp_val,
    };

    let clean = payload
        .get("clean")
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("verifier response missing boolean 'clean': {resp_val}"))?;

    let format_valid = payload.get("format_valid").and_then(Value::as_bool);
    let incomplete = payload
        .get("incomplete")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || any_module_incomplete(payload);

    let ref_id = payload
        .get("ref_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let latency_ms = payload
        .get("latency_ms")
        .or_else(|| payload.get("total_duration_ms"))
        .and_then(|v| {
            v.as_u64().or_else(|| {
                v.as_f64()
                    .filter(|f| f.is_finite() && *f >= 0.0)
                    .map(|f| f.round() as u64)
            })
        });

    if format_valid == Some(false) {
        let mut findings = extract_objection_findings(payload);
        if findings.is_empty() {
            findings.push(
                "The submission was rejected before review ran (empty, oversized, or contains binary control characters)."
                    .to_string(),
            );
        }
        return Ok(VerifierOutcome::Objected {
            ref_id,
            findings,
            latency_ms,
        });
    }

    if incomplete {
        return Ok(VerifierOutcome::Unavailable {
            findings: extract_unavailable_findings(payload),
        });
    }

    if clean {
        let rid = ref_id.ok_or_else(|| {
            format!("verifier clean response missing non-empty 'ref_id': {resp_val}")
        })?;
        return Ok(VerifierOutcome::Clean {
            ref_id: rid,
            latency_ms,
        });
    }

    let findings = extract_objection_findings(payload);
    Ok(VerifierOutcome::Objected {
        ref_id,
        findings,
        latency_ms,
    })
}

/// Synchronously POST a verification request to `url` and return the parsed outcome.
///
/// Returns `Ok(Some(VerifierOutcome::Clean { .. }))` for a clean check,
/// `Ok(None)` only when a transport/HTTP/parse error occurs AND `fail_open` is
/// `true`, and `Err` on objections/input-rejection (always), incomplete checks
/// (always), or transport/HTTP/parse errors when closed.
pub fn verify_release_with_outcome(
    url: &str,
    request: &VerifierRequest,
    fail_open: bool,
) -> Result<Option<VerifierOutcome>, VerifierError> {
    let payload = serde_json::to_value(request).map_err(|e| {
        VerifierError::TransportOrParse(format!("failed to serialize verifier request: {e}"))
    })?;

    let post_res = ureq::post(url)
        .timeout(verifier_timeout())
        .send_json(payload);

    let resp_val: Value = match post_res {
        Ok(resp) => match resp.into_json::<Value>() {
            Ok(v) => v,
            Err(e) => {
                let msg = format!("verifier at {url} returned invalid JSON: {e}");
                if fail_open {
                    tracing::warn!(
                        "{msg}; MEM_VERIFIER_FAIL_OPEN=true proceeding without verdict_id"
                    );
                    return Ok(None);
                }
                return Err(VerifierError::TransportOrParse(msg));
            }
        },
        Err(ureq::Error::Status(status, resp)) => {
            let body = resp.into_string().unwrap_or_default();
            // An incomplete-check or objection/input-rejection payload on non-2xx is never a pass,
            // whatever FAIL_OPEN says.
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                match parse_verifier_response(&v) {
                    Ok(VerifierOutcome::Unavailable { findings }) => {
                        return Err(VerifierError::Unavailable { findings });
                    }
                    Ok(VerifierOutcome::Objected {
                        ref_id, findings, ..
                    }) => {
                        return Err(VerifierError::Rejected { ref_id, findings });
                    }
                    _ => {}
                }
            }
            let msg = format!("verifier at {url} returned HTTP {status}: {body}");
            if fail_open {
                tracing::warn!("{msg}; MEM_VERIFIER_FAIL_OPEN=true proceeding without verdict_id");
                return Ok(None);
            }
            return Err(VerifierError::TransportOrParse(msg));
        }
        Err(e) => {
            let msg = format!("verifier request to {url} failed: {e}");
            if fail_open {
                tracing::warn!("{msg}; MEM_VERIFIER_FAIL_OPEN=true proceeding without verdict_id");
                return Ok(None);
            }
            return Err(VerifierError::TransportOrParse(msg));
        }
    };

    match parse_verifier_response(&resp_val) {
        Ok(outcome @ VerifierOutcome::Clean { .. }) => {
            if let VerifierOutcome::Clean { ref ref_id, .. } = outcome {
                tracing::debug!(ref_id = %ref_id, "release_task verifier accepted clean check");
            }
            Ok(Some(outcome))
        }
        Ok(VerifierOutcome::Objected {
            ref_id, findings, ..
        }) => Err(VerifierError::Rejected { ref_id, findings }),
        // An incomplete check is never a pass, whatever FAIL_OPEN says.
        Ok(VerifierOutcome::Unavailable { findings }) => {
            Err(VerifierError::Unavailable { findings })
        }
        Err(msg) => {
            if fail_open {
                tracing::warn!("{msg}; MEM_VERIFIER_FAIL_OPEN=true proceeding without verdict_id");
                Ok(None)
            } else {
                Err(VerifierError::TransportOrParse(msg))
            }
        }
    }
}

/// Synchronously POST a verification request to `url` and return its reference ID on a clean check.
pub fn verify_release(
    url: &str,
    request: &VerifierRequest,
    fail_open: bool,
) -> Result<Option<String>, VerifierError> {
    match verify_release_with_outcome(url, request, fail_open)? {
        Some(VerifierOutcome::Clean { ref_id, .. }) => Ok(Some(ref_id)),
        Some(VerifierOutcome::Objected { .. } | VerifierOutcome::Unavailable { .. }) => {
            unreachable!("verify_release_with_outcome maps Objected/Unavailable to Err")
        }
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_verifier_request_serializes_claims_only() {
        let req = VerifierRequest {
            claims: "[Done]: Tests passed after fix.".to_string(),
        };
        let serialized = serde_json::to_value(&req).expect("serialize VerifierRequest");
        assert_eq!(
            serialized,
            json!({ "claims": "[Done]: Tests passed after fix." })
        );
    }

    #[test]
    fn test_parse_clean_response_direct_and_jsonrpc() {
        let direct = json!({
            "exchange_id": "ex_01",
            "trace_id": "abc",
            "ref_id": "hearsay-a1b2c3d4",
            "clean": true,
            "conclusion": "[Done]: Verified.",
            "format_valid": true,
            "incomplete": false,
            "modules_run": 3,
            "restated_argdown": "[Done]: Verified.",
            "argdown": "[Done]: Verified.",
            "module_findings": [
                {
                    "module_id": "logic",
                    "status": "COMPLETED",
                    "objections_argdown": null,
                    "error_detail": null
                }
            ],
            "latency_ms": 124.6
        });
        assert_eq!(
            parse_verifier_response(&direct).unwrap(),
            VerifierOutcome::Clean {
                ref_id: "hearsay-a1b2c3d4".to_string(),
                latency_ms: Some(125),
            }
        );

        let wrapped = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "ref_id": "hearsay-deadbeef",
                "clean": true,
                "format_valid": true,
                "incomplete": false,
                "argdown": "[Done]: Verified.",
                "module_findings": [],
                "total_duration_ms": 42
            }
        });
        assert_eq!(
            parse_verifier_response(&wrapped).unwrap(),
            VerifierOutcome::Clean {
                ref_id: "hearsay-deadbeef".to_string(),
                latency_ms: Some(42),
            }
        );

        // Clean response missing ref_id is a parse error
        let missing_ref = json!({ "clean": true, "incomplete": false, "format_valid": true });
        assert!(parse_verifier_response(&missing_ref).is_err());

        // Legacy verdict-only response without boolean clean is a parse error
        let legacy = json!({ "verdict": "PASS", "verdict_id": "verdict-1" });
        assert!(parse_verifier_response(&legacy).is_err());
    }

    #[test]
    fn test_parse_objections_from_stage1_gaps_and_stage2_modules() {
        let stage2_obj = json!({
            "ref_id": "hearsay-11223344",
            "clean": false,
            "format_valid": true,
            "incomplete": false,
            "restated_argdown": "[Main]: Everything is fixed.\n  <+ [Test]: One test passed.",
            "argdown": "[Main]: Everything is fixed.\n  <+ [Test]: One test passed.\n\n// logic objections\n[Scope-Drift]: One test does not prove everything is fixed.\n  -> [Main]",
            "module_findings": [
                {
                    "module_id": "logic",
                    "status": "COMPLETED",
                    "objections_argdown": "[Scope-Drift]: One test does not prove everything is fixed.\n  -> [Main]",
                    "error_detail": null
                },
                {
                    "module_id": "hearsay",
                    "status": "COMPLETED",
                    "objections_argdown": null,
                    "error_detail": null
                }
            ]
        });
        assert_eq!(
            parse_verifier_response(&stage2_obj).unwrap(),
            VerifierOutcome::Objected {
                ref_id: Some("hearsay-11223344".to_string()),
                findings: vec![
                    "[Scope-Drift]: One test does not prove everything is fixed.\n  -> [Main]"
                        .to_string()
                ],
                latency_ms: None,
            }
        );

        let stage1_gaps_only = json!({
            "ref_id": "hearsay-55667788",
            "clean": false,
            "format_valid": true,
            "incomplete": false,
            "restated_argdown": "[Main]: Deployed.\n\n// restate gaps\n[Unsupported: Live]: No live check given.\n  -> [Main]",
            "argdown": "[Main]: Deployed.\n\n// restate gaps\n[Unsupported: Live]: No live check given.\n  -> [Main]",
            "module_findings": [
                {
                    "module_id": "logic",
                    "status": "COMPLETED",
                    "objections_argdown": null,
                    "error_detail": null
                }
            ]
        });
        assert_eq!(
            parse_verifier_response(&stage1_gaps_only).unwrap(),
            VerifierOutcome::Objected {
                ref_id: Some("hearsay-55667788".to_string()),
                findings: vec![
                    "[Unsupported: Live]: No live check given.\n  -> [Main]".to_string()
                ],
                latency_ms: None,
            }
        );

        // Minimal clean=false response with only argdown falls back to argdown
        let minimal = json!({
            "clean": false,
            "incomplete": false,
            "argdown": "[Gap]: Missing source."
        });
        assert_eq!(
            parse_verifier_response(&minimal).unwrap(),
            VerifierOutcome::Objected {
                ref_id: None,
                findings: vec!["[Gap]: Missing source.".to_string()],
                latency_ms: None,
            }
        );
    }

    #[test]
    fn test_parse_input_safety_rejection_is_objected_not_unavailable() {
        let rejected = json!({
            "ref_id": null,
            "clean": false,
            "format_valid": false,
            "incomplete": true,
            "modules_run": 0,
            "restated_argdown": "",
            "argdown": "",
            "module_findings": []
        });
        match parse_verifier_response(&rejected).unwrap() {
            VerifierOutcome::Objected {
                ref_id, findings, ..
            } => {
                assert!(ref_id.is_none());
                assert!(
                    findings.iter().any(|f| f.contains("rejected before review")),
                    "expected input safety message, got {findings:?}"
                );
            }
            other => panic!("expected Objected for format_valid=false, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_incomplete_stage1_and_stage2_are_unavailable() {
        let stage1_fail = json!({
            "ref_id": null,
            "clean": false,
            "format_valid": true,
            "incomplete": true,
            "modules_run": 0,
            "restated_argdown": "",
            "argdown": "[Restate-Failed]: Stage 1 restatement timed out after 50000 ms",
            "module_findings": []
        });
        assert_eq!(
            parse_verifier_response(&stage1_fail).unwrap(),
            VerifierOutcome::Unavailable {
                findings: vec![
                    "[Restate-Failed]: Stage 1 restatement timed out after 50000 ms".to_string()
                ]
            }
        );

        let stage2_timeout = json!({
            "ref_id": "hearsay-99aabbcc",
            "clean": false,
            "format_valid": true,
            "incomplete": true,
            "argdown": "[Main]: ok\n\n[Check-Incomplete-axioms]: The axioms lens could not complete: module timed out after 50000 ms.",
            "module_findings": [
                {
                    "module_id": "logic",
                    "status": "COMPLETED",
                    "objections_argdown": null,
                    "error_detail": null
                },
                {
                    "module_id": "axioms",
                    "status": "TIMEOUT",
                    "objections_argdown": null,
                    "error_detail": "module timed out after 50000 ms"
                }
            ]
        });
        assert_eq!(
            parse_verifier_response(&stage2_timeout).unwrap(),
            VerifierOutcome::Unavailable {
                findings: vec!["axioms (TIMEOUT): module timed out after 50000 ms".to_string()]
            }
        );

        // Even if a buggy server sets clean=true alongside incomplete=true, treat as Unavailable
        let contradictory = json!({
            "ref_id": "hearsay-00112233",
            "clean": true,
            "format_valid": true,
            "incomplete": true,
            "argdown": "[Restate-Failed]: timeout"
        });
        assert!(matches!(
            parse_verifier_response(&contradictory),
            Ok(VerifierOutcome::Unavailable { .. })
        ));
    }

    fn serve_one_http_response(listener: std::net::TcpListener, status_line: String, body: String) {
        use std::io::{Read, Write};
        let (mut conn, _) = listener.accept().unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        let header_end = loop {
            let n = conn.read(&mut tmp).unwrap_or(0);
            if n == 0 {
                break buf.windows(4).position(|w| w == b"\r\n\r\n");
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break Some(pos);
            }
        };
        if let Some(pos) = header_end {
            let head = String::from_utf8_lossy(&buf[..pos]);
            let content_len: usize = head
                .lines()
                .skip(1)
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        v.trim().parse().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            while buf.len() < pos + 4 + content_len {
                let n = conn.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
        }
        let _ = write!(
            conn,
            "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = conn.flush();
    }

    #[test]
    fn test_incomplete_response_is_never_failed_open() {
        for status_line in [
            "HTTP/1.1 200 OK",
            "HTTP/1.1 503 Service Unavailable",
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/adjudicate", listener.local_addr().unwrap());
            let status_owned = status_line.to_string();
            let body = r#"{"ref_id":null,"clean":false,"format_valid":true,"incomplete":true,"argdown":"[Restate-Failed]: judge timed out","module_findings":[]}"#.to_string();
            let t = std::thread::spawn(move || serve_one_http_response(listener, status_owned, body));
            let req = VerifierRequest {
                claims: "c".into(),
            };
            // fail_open = true must still refuse.
            let res = verify_release_with_outcome(&url, &req, true);
            t.join().unwrap();
            assert_eq!(
                res,
                Err(VerifierError::Unavailable {
                    findings: vec!["[Restate-Failed]: judge timed out".to_string()]
                })
            );
        }
    }

    #[test]
    fn test_objections_and_input_rejection_are_never_failed_open() {
        for (status_line, body) in [
            (
                "HTTP/1.1 200 OK",
                r#"{"ref_id":"hearsay-12345678","clean":false,"format_valid":true,"incomplete":false,"argdown":"[Main]: ok\n\n// logic objections\n[Gap]: unsupported","module_findings":[{"module_id":"logic","status":"COMPLETED","objections_argdown":"[Gap]: unsupported","error_detail":null}]}"#,
            ),
            (
                "HTTP/1.1 200 OK",
                r#"{"ref_id":null,"clean":false,"format_valid":false,"incomplete":true,"argdown":"","module_findings":[]}"#,
            ),
            (
                "HTTP/1.1 400 Bad Request",
                r#"{"ref_id":null,"clean":false,"format_valid":false,"incomplete":true,"argdown":"","module_findings":[]}"#,
            ),
            (
                "HTTP/1.1 422 Unprocessable Entity",
                r#"{"ref_id":"hearsay-87654321","clean":false,"format_valid":true,"incomplete":false,"argdown":"[Gap]: unsupported","module_findings":[]}"#,
            ),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/adjudicate", listener.local_addr().unwrap());
            let status_owned = status_line.to_string();
            let body_owned = body.to_string();
            let t = std::thread::spawn(move || {
                serve_one_http_response(listener, status_owned, body_owned)
            });
            let req = VerifierRequest {
                claims: "c".into(),
            };
            // fail_open = true must never bypass objections or input rejections, on 2xx or non-2xx.
            let res = verify_release_with_outcome(&url, &req, true);
            t.join().unwrap();
            assert!(
                matches!(res, Err(VerifierError::Rejected { .. })),
                "expected Rejected even with fail_open=true for {status_line}, got {res:?}"
            );
        }
    }

    #[test]
    fn test_collect_artifacts_deduplicates_preserving_order() {
        let fm = json!({
            "pr_url": "https://example.com/pr/1",
            "branch": "feat/old",
            "issue_url": "https://example.com/issues/9"
        });
        let artifacts = collect_artifacts(
            Some("https://example.com/pr/1"),
            Some("feat/new"),
            None,
            Some(&fm),
        );
        assert_eq!(
            artifacts,
            vec![
                "https://example.com/pr/1",
                "feat/new",
                "feat/old",
                "https://example.com/issues/9"
            ]
        );
    }

    #[test]
    fn test_verifier_timeout_parses_positive_and_falls_back_on_zero_or_invalid() {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        struct TimeoutEnvGuard(Option<std::ffi::OsString>);
        impl Drop for TimeoutEnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("MEM_VERIFIER_TIMEOUT_SECS", v),
                    None => std::env::remove_var("MEM_VERIFIER_TIMEOUT_SECS"),
                }
            }
        }

        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = TimeoutEnvGuard(std::env::var_os("MEM_VERIFIER_TIMEOUT_SECS"));

        std::env::remove_var("MEM_VERIFIER_TIMEOUT_SECS");
        assert_eq!(verifier_timeout(), Duration::from_secs(180));

        std::env::set_var("MEM_VERIFIER_TIMEOUT_SECS", "45");
        assert_eq!(verifier_timeout(), Duration::from_secs(45));

        std::env::set_var("MEM_VERIFIER_TIMEOUT_SECS", "0");
        assert_eq!(verifier_timeout(), Duration::from_secs(180));

        std::env::set_var("MEM_VERIFIER_TIMEOUT_SECS", "not-a-number");
        assert_eq!(verifier_timeout(), Duration::from_secs(180));
    }

    #[test]
    fn test_is_deterministic_caller_classification_and_precedence() {
        use crate::otel::client_context::ClientContext;

        let defaults: Vec<String> = DEFAULT_DETERMINISTIC_CLIENTS
            .iter()
            .map(|s| s.to_string())
            .collect();

        let base_ctx = || ClientContext::extract(None, None, &json!({}));

        // Unknown / unattributed caller -> false
        assert!(!is_deterministic_caller_with_clients(&base_ctx(), &defaults));

        // Known deterministic client names -> true (case-insensitive)
        for name in ["overwhelm-dashboard", "PKB-CLI", "pkb-vscode"] {
            let mut ctx = base_ctx();
            ctx.client_name = Some(name.to_string());
            assert!(
                is_deterministic_caller_with_clients(&ctx, &defaults),
                "expected {name} to be deterministic"
            );
        }

        // Custom / empty allowlist overrides defaults
        let mut dash = base_ctx();
        dash.client_name = Some("overwhelm-dashboard".to_string());
        assert!(!is_deterministic_caller_with_clients(&dash, &[]));
        assert!(!is_deterministic_caller_with_clients(
            &dash,
            &["custom-bot".to_string()]
        ));
        let mut custom = base_ctx();
        custom.client_name = Some("custom-bot".to_string());
        assert!(is_deterministic_caller_with_clients(
            &custom,
            &["custom-bot".to_string()]
        ));

        // Explicit caller_kind = deterministic -> true even for non-allowlisted client
        let mut det = base_ctx();
        det.client_name = Some("github-webhook".to_string());
        det.caller_kind = Some("DETERMINISTIC".to_string());
        assert!(is_deterministic_caller_with_clients(&det, &defaults));

        // Explicit caller_kind = agent overrides allowlisted client_name
        let mut agent_override = base_ctx();
        agent_override.client_name = Some("overwhelm-dashboard".to_string());
        agent_override.caller_kind = Some("agent".to_string());
        assert!(!is_deterministic_caller_with_clients(
            &agent_override,
            &defaults
        ));

        // Agent signals override both caller_kind = deterministic and client_name
        for field in ["agent_id", "prompt_id", "agy_conv", "agy_root"] {
            let mut ctx = base_ctx();
            ctx.client_name = Some("overwhelm-dashboard".to_string());
            ctx.caller_kind = Some("deterministic".to_string());
            match field {
                "agent_id" => ctx.agent_id = Some("agent-1".to_string()),
                "prompt_id" => ctx.prompt_id = Some("prompt-1".to_string()),
                "agy_conv" => ctx.antigravity_conversation_id = Some("conv-1".to_string()),
                "agy_root" => ctx.antigravity_root_conversation_id = Some("root-1".to_string()),
                _ => unreachable!(),
            }
            assert!(
                !is_deterministic_caller_with_clients(&ctx, &defaults),
                "agent signal {field} must override deterministic hints"
            );
        }

        // Env var parsing: empty string disables client-name matching
        static DET_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        struct DetEnvGuard(Option<std::ffi::OsString>);
        impl Drop for DetEnvGuard {
            fn drop(&mut self) {
                match &self.0 {
                    Some(v) => std::env::set_var("MEM_VERIFIER_DETERMINISTIC_CLIENTS", v),
                    None => std::env::remove_var("MEM_VERIFIER_DETERMINISTIC_CLIENTS"),
                }
            }
        }
        let _lock = DET_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = DetEnvGuard(std::env::var_os("MEM_VERIFIER_DETERMINISTIC_CLIENTS"));

        std::env::remove_var("MEM_VERIFIER_DETERMINISTIC_CLIENTS");
        assert_eq!(deterministic_clients(), defaults);

        std::env::set_var("MEM_VERIFIER_DETERMINISTIC_CLIENTS", "  ");
        assert!(deterministic_clients().is_empty());

        std::env::set_var("MEM_VERIFIER_DETERMINISTIC_CLIENTS", " Bot-A, ,bot-b ");
        assert_eq!(deterministic_clients(), vec!["bot-a", "bot-b"]);
    }
}
