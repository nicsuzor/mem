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

const VERIFIER_TIMEOUT: Duration = Duration::from_secs(30);

/// JSON request payload posted to `MEM_VERIFIER_URL`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifierRequest {
    pub task_id: String,
    pub ask: String,
    pub acceptance: String,
    pub standard_of_proof: String,
    pub summary: String,
    pub artifacts: Vec<String>,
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
}

/// Error returned when release verification fails or rejects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifierError {
    Rejected {
        verdict: String,
        verdict_id: Option<String>,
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

/// Extract `{ ask, acceptance, standard_of_proof }` from task title, body, and frontmatter.
pub fn extract_task_fields(
    title: &str,
    body: &str,
    frontmatter: Option<&Value>,
) -> (String, String, String) {
    let ask = extract_section(body, "Goal").unwrap_or_else(|| {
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
        .unwrap_or("operational")
        .to_string();

    (ask, acceptance, standard_of_proof)
}

fn extract_findings(val: &Value) -> Vec<String> {
    match val.get("findings") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| match item {
                Value::String(s) => {
                    let t = s.trim();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    }
                }
                Value::Object(map) => map
                    .get("message")
                    .or_else(|| map.get("summary"))
                    .or_else(|| map.get("description"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .or_else(|| Some(item.to_string())),
                Value::Null => None,
                other => Some(other.to_string()),
            })
            .collect(),
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        _ => Vec::new(),
    }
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
    let payload = serde_json::to_value(request).map_err(|e| {
        VerifierError::TransportOrParse(format!("failed to serialize verifier request: {e}"))
    })?;

    let post_res = ureq::post(url)
        .timeout(VERIFIER_TIMEOUT)
        .send_json(payload);

    let resp_val: Value = match post_res {
        Ok(resp) => match resp.into_json::<Value>() {
            Ok(v) => v,
            Err(e) => {
                let msg = format!("verifier at {url} returned invalid JSON: {e}");
                if fail_open {
                    tracing::warn!("{msg}; MEM_VERIFIER_FAIL_OPEN=true proceeding without verdict_id");
                    return Ok(None);
                }
                return Err(VerifierError::TransportOrParse(msg));
            }
        },
        Err(ureq::Error::Status(status, resp)) => {
            let body = resp.into_string().unwrap_or_default();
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
        Ok(VerifierVerdict::Pass {
            verdict_id,
            latency_ms,
            ..
        })
        | Ok(VerifierVerdict::Amended {
            verdict_id,
            latency_ms,
            ..
        }) => {
            tracing::debug!(
                task_id = %request.task_id,
                verdict_id = %verdict_id,
                latency_ms = ?latency_ms,
                "release_task verifier accepted"
            );
            Ok(Some(verdict_id))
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
        assert_eq!(ask2, "Fallback Title\n\nPlain details without goal heading.");
        assert_eq!(acceptance2, "");
        assert_eq!(sop2, "operational");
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
}
