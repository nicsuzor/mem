//! Release-time verification webhook client for `release_task(status="done")`.
//!
//! When `MEM_VERIFIER_URL` is configured and non-empty, `release_task` posts
//! task context and artifacts to the verifier before writing `status: done` or
//! cascade-closing descendants. `PASS`/`AMENDED` returns an immutable `verdict_id`;
//! `REVISE`/`FAIL` rejects with actionable findings.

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
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifierRequest {
    pub task_id: String,
    pub ask: String,
    pub acceptance: String,
    pub standard_of_proof: String,
    pub summary: String,
    pub artifacts: Vec<String>,
    #[serde(default)]
    pub claims: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_override: Option<String>,
}

/// Parsed verifier verdict outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifierVerdict {
    Pass {
        verdict_id: String,
        findings: Vec<String>,
        latency_ms: Option<u64>,
    },
    Amended {
        verdict_id: String,
        findings: Vec<String>,
        latency_ms: Option<u64>,
    },
    Revise {
        verdict_id: Option<String>,
        findings: Vec<String>,
        latency_ms: Option<u64>,
    },
    Fail {
        verdict_id: Option<String>,
        findings: Vec<String>,
        latency_ms: Option<u64>,
    },
    /// The judge could not run. This is not a finding about the report.
    Unavailable { findings: Vec<String> },
}

/// Error returned when release verification fails or rejects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifierError {
    Rejected {
        verdict: String,
        verdict_id: Option<String>,
        findings: Vec<String>,
    },
    /// The check could not run (judge failure reported by the verifier). Never
    /// accepted as done, even with `MEM_VERIFIER_FAIL_OPEN=true`.
    Unavailable {
        findings: Vec<String>,
    },
    TransportOrParse(String),
}

impl std::fmt::Display for VerifierError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected {
                verdict,
                verdict_id,
                findings,
            } => {
                write!(f, "Release rejected by verifier ({verdict})")?;
                if let Some(vid) = verdict_id {
                    write!(f, " [verdict_id={vid}]")?;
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

/// True when `MEM_VERIFIER_FAIL_OPEN` equals `"true"` (case-insensitive).
pub fn fail_open_enabled() -> bool {
    std::env::var("MEM_VERIFIER_FAIL_OPEN")
        .ok()
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("true"))
}

/// Extract a fence-aware ATX section from markdown body using `document_crud::extract_section_content`.
pub fn extract_section(body: &str, heading: &str) -> Option<String> {
    crate::document_crud::extract_section_content(body, heading)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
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

/// The block written on the task when the check accepts it (PASS or AMENDED):
/// the verdict, its id and the judge's reasons, as returned.
pub fn format_verdict_block(
    timestamp: &str,
    label: &str,
    verdict_id: &str,
    reasons: &[String],
) -> String {
    let mut block =
        format!("\n\n## Verifier Verdict\n\n**{timestamp}** — `{label}` (`{verdict_id}`)\n");
    for r in reasons {
        block.push_str(&format!("\n{}\n", r.trim()));
    }
    block
}

/// Extract `{ ask, acceptance, standard_of_proof }` from task title, body, and frontmatter.
pub fn extract_task_fields(
    title: &str,
    body: &str,
    frontmatter: Option<&Value>,
) -> (String, String, String) {
    // `## Ask` is the requester's own words; `## Goal` is a later paraphrase.
    let ask = extract_section(body, "Ask")
        .or_else(|| extract_section(body, "Goal"))
        .unwrap_or_else(|| {
            let t = title.trim();
            let b = body.trim();
            if b.is_empty() {
                t.to_string()
            } else if t.is_empty() {
                b.to_string()
            } else {
                format!("{t}\n\n{b}")
            }
        });

    let acceptance = extract_section(body, "Acceptance")
        .or_else(|| extract_section(body, "Acceptance Criteria"))
        .unwrap_or_default();

    let standard_of_proof = frontmatter
        .and_then(|fm| fm.get("standard_of_proof"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| extract_section(body, "Standard of Proof"))
        .unwrap_or_else(|| "operational".to_string());

    (ask, acceptance, standard_of_proof)
}

fn push_unique_finding(out: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    let trimmed = raw.trim();
    if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
        out.push(trimmed.to_string());
    }
}

fn extract_finding_item(item: &Value) -> Option<String> {
    match item {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Value::Object(map) => map
            .get("findings_argdown")
            .or_else(|| map.get("message"))
            .or_else(|| map.get("summary"))
            .or_else(|| map.get("description"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| Some(item.to_string())),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

fn extract_findings(val: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    // Hearsay v2 returns `text`: the verdict line and, on a failure, the short
    // Argdown, already written for a person. Use it whole.
    if let Some(text) = val.get("text").and_then(|v| v.as_str()) {
        push_unique_finding(&mut out, &mut seen, text);
        if !out.is_empty() {
            return out;
        }
    }

    for array_key in ["findings", "module_findings", "reasons"] {
        match val.get(array_key) {
            Some(Value::Array(arr)) => {
                for item in arr {
                    if let Some(text) = extract_finding_item(item) {
                        push_unique_finding(&mut out, &mut seen, &text);
                    }
                }
            }
            Some(Value::String(s)) => push_unique_finding(&mut out, &mut seen, s),
            _ => {}
        }
    }

    for text_key in ["consolidated_argdown", "critique", "reason"] {
        if let Some(s) = val.get(text_key).and_then(|v| v.as_str()) {
            push_unique_finding(&mut out, &mut seen, s);
        }
    }

    out
}

/// Parse raw verifier JSON (supporting direct object or JSON-RPC `result` envelope).
pub fn parse_verifier_response(resp_val: &Value) -> Result<VerifierVerdict, String> {
    if let Some(err_obj) = resp_val.get("error").filter(|v| !v.is_null()) {
        if resp_val.get("verdict").is_none() {
            return Err(format!("verifier returned JSON-RPC error: {err_obj}"));
        }
    }

    let payload = match resp_val.get("result") {
        Some(r) if resp_val.get("verdict").is_none() && r.is_object() => r,
        _ => resp_val,
    };

    let verdict_raw = payload
        .get("verdict")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("verifier response missing 'verdict': {resp_val}"))?;

    let unavailable_flag = ["check_unavailable", "unavailable"]
        .iter()
        .any(|k| payload.get(*k).and_then(|v| v.as_bool()).unwrap_or(false));
    let verdict_key = verdict_raw.to_ascii_uppercase().replace([' ', '-'], "_");
    if unavailable_flag || matches!(verdict_key.as_str(), "UNAVAILABLE" | "CHECK_UNAVAILABLE") {
        return Ok(VerifierVerdict::Unavailable {
            findings: extract_findings(payload),
        });
    }

    let verdict_id = payload
        .get("verdict_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let findings = extract_findings(payload);
    let latency_ms = payload.get("latency_ms").and_then(|v| v.as_u64());

    match verdict_raw.to_ascii_uppercase().as_str() {
        "PASS" => {
            let vid = verdict_id.ok_or_else(|| {
                format!("verifier PASS response missing non-empty 'verdict_id': {resp_val}")
            })?;
            Ok(VerifierVerdict::Pass {
                verdict_id: vid,
                findings,
                latency_ms,
            })
        }
        "AMENDED" => {
            let vid = verdict_id.ok_or_else(|| {
                format!("verifier AMENDED response missing non-empty 'verdict_id': {resp_val}")
            })?;
            Ok(VerifierVerdict::Amended {
                verdict_id: vid,
                findings,
                latency_ms,
            })
        }
        "REVISE" => Ok(VerifierVerdict::Revise {
            verdict_id,
            findings,
            latency_ms,
        }),
        "FAIL" => Ok(VerifierVerdict::Fail {
            verdict_id,
            findings,
            latency_ms,
        }),
        other => Err(format!(
            "unrecognized verifier verdict '{other}': {resp_val}"
        )),
    }
}

/// Synchronously POST a verification request to `url` and return the parsed verdict outcome.
///
/// Returns `Ok(Some(verdict))` for `PASS`/`AMENDED`, `Ok(None)` only when a
/// transport/HTTP/parse error occurs AND `fail_open` is `true`, and `Err` on
/// `REVISE`/`FAIL` (always) or transport/HTTP/parse errors when closed.
pub fn verify_release_with_verdict(
    url: &str,
    request: &VerifierRequest,
    fail_open: bool,
) -> Result<Option<VerifierVerdict>, VerifierError> {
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
            // Hearsay v2 answers 503 with an UNAVAILABLE verdict when its judge
            // fails. That is never a pass, whatever FAIL_OPEN says.
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                if let Ok(VerifierVerdict::Unavailable { findings }) = parse_verifier_response(&v) {
                    return Err(VerifierError::Unavailable { findings });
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
        Ok(verdict @ VerifierVerdict::Pass { .. })
        | Ok(verdict @ VerifierVerdict::Amended { .. }) => {
            let verdict_id = match &verdict {
                VerifierVerdict::Pass { verdict_id, .. }
                | VerifierVerdict::Amended { verdict_id, .. } => verdict_id,
                _ => unreachable!(),
            };
            tracing::debug!(
                task_id = %request.task_id,
                verdict_id = %verdict_id,
                "release_task verifier accepted"
            );
            Ok(Some(verdict))
        }
        Ok(VerifierVerdict::Revise {
            verdict_id,
            findings,
            ..
        }) => Err(VerifierError::Rejected {
            verdict: "REVISE".to_string(),
            verdict_id,
            findings,
        }),
        Ok(VerifierVerdict::Fail {
            verdict_id,
            findings,
            ..
        }) => Err(VerifierError::Rejected {
            verdict: "FAIL".to_string(),
            verdict_id,
            findings,
        }),
        // A judge failure is never a pass, whatever FAIL_OPEN says.
        Ok(VerifierVerdict::Unavailable { findings }) => {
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

/// Synchronously POST a verification request to `url` and evaluate the verdict.
///
/// Returns `Ok(Some(verdict_id))` for `PASS`/`AMENDED`, `Ok(None)` only when a
/// transport/HTTP/parse error occurs AND `fail_open` is `true`, and `Err` on
/// `REVISE`/`FAIL` (always) or transport/HTTP/parse errors when closed.
pub fn verify_release(
    url: &str,
    request: &VerifierRequest,
    fail_open: bool,
) -> Result<Option<String>, VerifierError> {
    match verify_release_with_verdict(url, request, fail_open)? {
        Some(VerifierVerdict::Pass { verdict_id, .. })
        | Some(VerifierVerdict::Amended { verdict_id, .. }) => Ok(Some(verdict_id)),
        Some(
            VerifierVerdict::Revise { .. }
            | VerifierVerdict::Fail { .. }
            | VerifierVerdict::Unavailable { .. },
        ) => {
            unreachable!("verify_release_with_verdict maps Revise/Fail/Unavailable to Err")
        }
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_extract_task_fields_fence_aware_and_fallbacks() {
        let body_with_goal = "\
```markdown
## Goal
Not this fenced heading
```

## Goal
Deliver clean feature.

## Acceptance
- [x] Unit tests pass
";
        let fm = json!({ "standard_of_proof": "cargo test green" });
        let (ask, acceptance, sop) = extract_task_fields("My Task", body_with_goal, Some(&fm));
        assert_eq!(ask, "Deliver clean feature.");
        assert_eq!(acceptance, "- [x] Unit tests pass");
        assert_eq!(sop, "cargo test green");

        let body_no_goal = "Plain details without goal heading.";
        let (ask2, acceptance2, sop2) = extract_task_fields("Fallback Title", body_no_goal, None);
        assert_eq!(
            ask2,
            "Fallback Title\n\nPlain details without goal heading."
        );
        assert_eq!(acceptance2, "");
        assert_eq!(sop2, "operational");
    }

    #[test]
    fn test_ask_is_preferred_over_goal() {
        let body = "## Goal\nParaphrase.\n\n## Ask\nOriginal words.\n";
        let (ask, _, _) = extract_task_fields("T", body, None);
        assert_eq!(ask, "Original words.");
    }

    #[test]
    fn test_unavailable_verdict_is_parsed_and_never_failed_open() {
        for raw in ["UNAVAILABLE", "check unavailable", "Check-Unavailable"] {
            let v = parse_verifier_response(&json!({ "verdict": raw, "findings": ["judge down"] }))
                .unwrap();
            assert_eq!(
                v,
                VerifierVerdict::Unavailable {
                    findings: vec!["judge down".to_string()]
                }
            );
        }
        let flagged =
            parse_verifier_response(&json!({ "verdict": "FAIL", "check_unavailable": true }))
                .unwrap();
        assert!(matches!(flagged, VerifierVerdict::Unavailable { .. }));
    }

    #[test]
    fn test_hearsay_v2_text_is_the_reason_written_on_the_task() {
        let v = parse_verifier_response(&json!({
            "verdict": "FAIL",
            "verdict_id": "verdict-1",
            "reason": "r",
            "findings": ["[A] gap: x Cure: y"],
            "argdown": "```argdown\n[A]\n```",
            "text": "FAIL: r\n\n```argdown\n[A]\n```"
        }))
        .unwrap();
        match v {
            VerifierVerdict::Fail { findings, .. } => {
                assert_eq!(
                    findings,
                    vec!["FAIL: r\n\n```argdown\n[A]\n```".to_string()]
                )
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn test_http_503_unavailable_is_never_failed_open() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/adjudicate", listener.local_addr().unwrap());
        let t = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = conn.read(&mut buf);
            let body = r#"{"verdict":"UNAVAILABLE","reason":"judge timed out","text":"Check unavailable: judge timed out"}"#;
            let _ = write!(
                conn,
                "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        });
        let req = VerifierRequest {
            task_id: "t".into(),
            ask: "a".into(),
            acceptance: String::new(),
            standard_of_proof: "operational".into(),
            summary: "s".into(),
            artifacts: vec![],
            claims: "c".into(),
            provider_override: None,
        };
        // fail_open = true must still refuse.
        let res = verify_release_with_verdict(&url, &req, true);
        t.join().unwrap();
        assert_eq!(
            res,
            Err(VerifierError::Unavailable {
                findings: vec!["Check unavailable: judge timed out".to_string()]
            })
        );
    }

    #[test]
    fn test_verdict_block_carries_label_id_and_reasons() {
        let b = format_verdict_block("T0", "PASS", "verdict-1", &["[A]: ok".to_string()]);
        assert!(
            b.contains("## Verifier Verdict")
                && b.contains("`PASS` (`verdict-1`)")
                && b.contains("[A]: ok")
        );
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
    fn test_parse_verifier_response_direct_and_jsonrpc() {
        let direct = json!({
            "verdict": "PASS",
            "verdict_id": "v-1",
            "findings": [],
            "latency_ms": 12
        });
        assert!(matches!(
            parse_verifier_response(&direct),
            Ok(VerifierVerdict::Pass { ref verdict_id, latency_ms: Some(12), .. }) if verdict_id == "v-1"
        ));

        let wrapped = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "verdict": "AMENDED",
                "verdict_id": "v-2",
                "findings": ["Qualified claim"]
            }
        });
        assert!(matches!(
            parse_verifier_response(&wrapped),
            Ok(VerifierVerdict::Amended { ref verdict_id, ref findings, .. })
                if verdict_id == "v-2" && findings == &vec!["Qualified claim".to_string()]
        ));

        let missing_vid = json!({ "verdict": "PASS", "findings": [] });
        assert!(parse_verifier_response(&missing_vid).is_err());

        let revise = json!({
            "verdict": "REVISE",
            "verdict_id": "v-3",
            "findings": ["Missing assertion"]
        });
        assert!(matches!(
            parse_verifier_response(&revise),
            Ok(VerifierVerdict::Revise { ref findings, .. }) if findings == &vec!["Missing assertion".to_string()]
        ));
    }

    #[test]
    fn test_verifier_request_serializes_claims_and_provider_override() {
        let req = VerifierRequest {
            task_id: "alpha_1".to_string(),
            ask: "Implement check".to_string(),
            acceptance: "- [x] Verified".to_string(),
            standard_of_proof: "cargo test passes".to_string(),
            summary: "Completed feature".to_string(),
            artifacts: vec!["https://example.com/pr/1".to_string()],
            claims: "(1) [Done]: Passed.\n-- Warrant --\n(2) [Ready]".to_string(),
            provider_override: Some("headless_cli".to_string()),
        };
        let serialized = serde_json::to_value(&req).expect("serialize VerifierRequest");
        assert_eq!(serialized["task_id"], "alpha_1");
        assert_eq!(serialized["ask"], "Implement check");
        assert_eq!(serialized["acceptance"], "- [x] Verified");
        assert_eq!(serialized["standard_of_proof"], "cargo test passes");
        assert_eq!(serialized["summary"], "Completed feature");
        assert_eq!(serialized["artifacts"], json!(["https://example.com/pr/1"]));
        assert_eq!(
            serialized["claims"],
            "(1) [Done]: Passed.\n-- Warrant --\n(2) [Ready]"
        );
        assert_eq!(serialized["provider_override"], "headless_cli");
    }

    #[test]
    fn test_extract_findings_handles_module_findings_argdown_and_critique() {
        let from_findings_obj = json!({
            "findings": [
                { "module": "substance", "findings_argdown": "[Gap]: Missing edge proof." }
            ]
        });
        assert_eq!(
            extract_findings(&from_findings_obj),
            vec!["[Gap]: Missing edge proof.".to_string()]
        );

        let from_module_findings = json!({
            "module_findings": [
                { "module": "completeness", "findings_argdown": "[Unverified]: Check empty case." }
            ],
            "consolidated_argdown": "(1) [Defect]: Unverified case.\n-- Needs test --\n(2) [Revise]",
            "critique": "Add unit test for empty case."
        });
        let extracted = extract_findings(&from_module_findings);
        assert!(
            extracted
                .iter()
                .any(|f| f.contains("[Unverified]: Check empty case.")),
            "expected module_findings.findings_argdown in extracted findings: {extracted:?}"
        );
        assert!(
            extracted
                .iter()
                .any(|f| f.contains("[Defect]: Unverified case.")),
            "expected consolidated_argdown in extracted findings: {extracted:?}"
        );
        assert!(
            extracted
                .iter()
                .any(|f| f.contains("Add unit test for empty case.")),
            "expected critique in extracted findings: {extracted:?}"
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
}
