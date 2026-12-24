//! Minimal client for calling a running PKB MCP server over HTTP.
//!
//! The CLI uses this so interactive commands such as `pkb search` reuse the
//! server's already-loaded embedder, reranker and indexes instead of loading
//! them from disk on every invocation.
//!
//! The server speaks stateless MCP 2026-07-28 Streamable HTTP: every request
//! carries `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name` headers plus the
//! protocol metadata in `params._meta`, and caller session attribution travels
//! via `params._meta` (`session_id`) and the `x-session-id` HTTP header.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

/// Environment variable naming the PKB MCP server endpoint.
pub const SERVER_URL_ENV: &str = "PKB_MCP_URL";

/// Environment variable overriding the tool name prefix used for remote MCP calls.
pub const TOOL_PREFIX_ENV: &str = "PKB_MCP_TOOL_PREFIX";

/// Default tool name prefix matching standard PKB MCP gateways.
/// Direct `pkb mcp --http` also accepts this prefix because `canonical_tool_name` strips `pkb_`.
pub const DEFAULT_TOOL_PREFIX: &str = "pkb_";

/// MCP protocol revision the server requires on every request.
pub const PROTOCOL_VERSION: &str = "2026-07-28";

/// Request timeout for a single tool call.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Client identity header value sent on remote CLI calls.
const CLIENT_NAME: &str = "pkb-cli";

/// Maximum UTF-8 byte length included for response body snippets in error messages.
pub(crate) const ERROR_SNIPPET_MAX_BYTES: usize = 500;

const AUTH_HINT_MISSING: &str =
    "hint: set CF_ACCESS_CLIENT_ID and CF_ACCESS_CLIENT_SECRET or check server authentication";
const AUTH_HINT_REJECTED: &str =
    "hint: CF_ACCESS_CLIENT_ID / CF_ACCESS_CLIENT_SECRET may be invalid, expired, or unauthorized";

/// Return an actionable authentication hint tailored to whether CF Access headers were sent.
pub(crate) fn auth_hint(has_cf_headers: bool) -> &'static str {
    if has_cf_headers {
        AUTH_HINT_REJECTED
    } else {
        AUTH_HINT_MISSING
    }
}

/// Format an HTTP `Content-Type` header for diagnostic output.
pub(crate) fn format_content_type(ct: &str) -> &str {
    if ct.is_empty() {
        "unknown"
    } else {
        ct
    }
}

/// Strip userinfo, query string, and fragment from a URL before logging or recording in spans.
pub(crate) fn sanitize_url_for_log(raw: &str) -> String {
    match url::Url::parse(raw.trim()) {
        Ok(mut parsed) if parsed.has_host() => {
            if !parsed.username().is_empty() && parsed.set_username("").is_err() {
                return "<invalid-url>".to_string();
            }
            if parsed.password().is_some() && parsed.set_password(None).is_err() {
                return "<invalid-url>".to_string();
            }
            parsed.set_query(None);
            parsed.set_fragment(None);
            parsed.to_string()
        }
        _ => "<invalid-url>".to_string(),
    }
}

/// Format a `ureq::Transport` error without leaking its embedded raw URL
/// (which may contain userinfo, passwords, tokens, or query strings).
pub(crate) fn format_transport_error(err: &ureq::Transport) -> String {
    use std::error::Error as _;

    let mut out = err.kind().to_string();
    if let Some(msg) = err.message() {
        out.push_str(": ");
        out.push_str(msg);
    }
    if let Some(src) = err.source() {
        out.push_str(": ");
        out.push_str(&src.to_string());
    }
    sanitize_error_text(&out)
}

/// Sanitize a redirect `Location` header for error output.
pub(crate) fn sanitize_location_for_log(location: &str) -> String {
    let trimmed = location.trim();
    if trimmed.is_empty() {
        return "unknown".to_string();
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if parsed.has_host() {
            return sanitize_url_for_log(trimmed);
        }
        return "<invalid-url>".to_string();
    }
    if trimmed.starts_with("//")
        || trimmed.starts_with("/\\")
        || trimmed.starts_with("\\/")
        || trimmed.starts_with("\\\\")
    {
        let normalized = trimmed.replace('\\', "/");
        let sanitized = sanitize_url_for_log(&format!("https:{normalized}"));
        return sanitized
            .strip_prefix("https:")
            .map(str::to_string)
            .unwrap_or(sanitized);
    }
    let stripped = trimmed.split(&['?', '#'][..]).next().unwrap_or(trimmed);
    truncate_error_body(stripped, ERROR_SNIPPET_MAX_BYTES)
}

fn split_trailing_punct(s: &str) -> (&str, &str) {
    let trimmed = s.trim_end_matches([')', ']', ',', '.', ';', '}', '"']);
    (trimmed, &s[trimmed.len()..])
}

/// Redact URLs with userinfo/queries/fragments, protocol-relative redirects,
/// echoed query strings on paths, echoed auth/CF headers, and schemeless userinfo.
pub(crate) fn sanitize_error_text(text: &str) -> String {
    use regex::Regex;
    use std::sync::LazyLock;

    static FULL_URL_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"https?://[^\s"'<>]+"#).unwrap());
    static PROTO_REL_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?P<lead>^|[\s"'=(])(?P<url>(?://|/\\|\\/|\\\\)[^\s"'<>]+)"#).unwrap()
    });
    static SLASH_QUERY_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?P<path>/[A-Za-z0-9._~/%@:+-]*)\?[^\s"'<>#\)\]}]+"#).unwrap()
    });
    static KV_QUERY_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?P<path>[A-Za-z0-9._~/%@:+-]+)\?[A-Za-z0-9._~%!$&'()*+,;:@/-]+=[^\s"'<>#\)\]}]*"#,
        )
        .unwrap()
    });
    static CF_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b(cf-access-client-(?:id|secret)\s*:\s*)[^\r\n,;]+"#).unwrap()
    });
    static AUTH_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b(authorization\s*:\s*(?:bearer|basic)\s+)[^\s"',;]+"#).unwrap()
    });
    static USERINFO_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?P<lead>^|[\s"'=(])[^\s:/@"'<>]+:[^\s/@"'<>]+@(?P<host>[^\s"'<>/?#]+)"#)
            .unwrap()
    });

    let step1 = FULL_URL_RE.replace_all(text, |caps: &regex::Captures| {
        let (url_part, tail) = split_trailing_punct(&caps[0]);
        format!("{}{tail}", sanitize_url_for_log(url_part))
    });
    let step2 = PROTO_REL_RE.replace_all(&step1, |caps: &regex::Captures| {
        let lead = &caps["lead"];
        let (url_part, tail) = split_trailing_punct(&caps["url"]);
        format!("{lead}{}{tail}", sanitize_location_for_log(url_part))
    });
    let step3 = SLASH_QUERY_RE.replace_all(&step2, "$path");
    let step4 = KV_QUERY_RE.replace_all(&step3, "$path");
    let step5 = CF_HEADER_RE.replace_all(&step4, "${1}<redacted>");
    let step6 = AUTH_HEADER_RE.replace_all(&step5, "${1}<redacted>");
    USERINFO_RE.replace_all(&step6, "$lead$host").into_owned()
}

fn scrub_sensitive_values(mut msg: String, secrets: &[String]) -> String {
    for secret in secrets {
        if secret.len() >= 4 && msg.contains(secret.as_str()) {
            msg = msg.replace(secret.as_str(), "<redacted>");
        }
    }
    msg
}

/// Resolve the remote tool name from `base` and an optional `PKB_MCP_TOOL_PREFIX` value.
///
/// - `None` (env var unset): uses [`DEFAULT_TOOL_PREFIX`] (`"pkb_"`).
/// - `Some("")` or whitespace-only: sends `base` unprefixed.
/// - `Some(prefix)`: prepends trimmed `prefix` unless `base` already starts with it.
pub fn resolve_tool_name(base: &str, prefix: Option<&str>) -> String {
    let effective = match prefix {
        None => DEFAULT_TOOL_PREFIX,
        Some(p) => p.trim(),
    };
    if effective.is_empty() || base.starts_with(effective) {
        base.to_string()
    } else {
        format!("{effective}{base}")
    }
}

/// Safely sanitize and truncate a response body snippet for error output on a UTF-8 char boundary.
pub(crate) fn truncate_error_body(body: &str, max_bytes: usize) -> String {
    let trimmed = body.trim();
    let total_len = trimmed.len();
    let scan_limit = max_bytes.saturating_mul(8).max(4096);
    let prefix = if total_len > scan_limit {
        let end = trimmed.floor_char_boundary(scan_limit);
        &trimmed[..end]
    } else {
        trimmed
    };
    let sanitized = sanitize_error_text(prefix);
    if sanitized.len() <= max_bytes && total_len <= scan_limit {
        return sanitized;
    }
    let end = sanitized.floor_char_boundary(max_bytes);
    format!(
        "{}... [truncated, {} bytes total]",
        &sanitized[..end],
        total_len
    )
}

struct MapInjector<'a>(&'a mut std::collections::HashMap<String, String>);

impl opentelemetry::propagation::Injector for MapInjector<'_> {
    fn set(&mut self, key: &str, value: String) {
        self.0.insert(key.to_ascii_lowercase(), value);
    }
}

fn has_valid_traceparent(value: &str) -> bool {
    use opentelemetry::propagation::TextMapPropagator;
    use opentelemetry::trace::TraceContextExt;

    let mut probe = std::collections::HashMap::new();
    probe.insert("traceparent".to_string(), value.to_string());
    let cx = opentelemetry_sdk::propagation::TraceContextPropagator::new().extract(&probe);
    cx.span().span_context().is_valid()
}

fn collect_trace_context() -> std::collections::HashMap<String, String> {
    use opentelemetry::propagation::TextMapPropagator;
    use tracing_opentelemetry::OpenTelemetrySpanExt;

    let mut carrier = std::collections::HashMap::new();
    let cx = tracing::Span::current().context();
    opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.inject_context(&cx, &mut MapInjector(&mut carrier));
    });
    if !carrier
        .get("traceparent")
        .is_some_and(|tp| has_valid_traceparent(tp))
    {
        opentelemetry_sdk::propagation::TraceContextPropagator::new()
            .inject_context(&cx, &mut MapInjector(&mut carrier));
    }
    if !carrier
        .get("traceparent")
        .is_some_and(|tp| has_valid_traceparent(tp))
    {
        if let Ok(tp) = std::env::var("TRACEPARENT") {
            let trimmed = tp.trim();
            if has_valid_traceparent(trimmed) {
                carrier.insert("traceparent".to_string(), trimmed.to_string());
            }
        }
    }
    carrier
}

fn format_rpc_error(err: &Value) -> String {
    match err {
        Value::Object(map) => {
            let code = map.get("code");
            let message = map.get("message").map(|m| match m {
                Value::String(s) => truncate_error_body(s, ERROR_SNIPPET_MAX_BYTES),
                other => truncate_error_body(&other.to_string(), ERROR_SNIPPET_MAX_BYTES),
            });
            let data = map.get("data").map(|d| match d {
                Value::String(s) => truncate_error_body(s, ERROR_SNIPPET_MAX_BYTES),
                other => truncate_error_body(&other.to_string(), ERROR_SNIPPET_MAX_BYTES),
            });
            let mut out = match (code, message) {
                (Some(c), Some(m)) => format!("(code {c}): {m}"),
                (Some(c), None) => format!("(code {c})"),
                (None, Some(m)) => m,
                (None, None) => {
                    return truncate_error_body(&err.to_string(), ERROR_SNIPPET_MAX_BYTES);
                }
            };
            if let Some(d) = data {
                out.push_str(&format!("; data: {d}"));
            }
            out
        }
        Value::String(s) => truncate_error_body(s, ERROR_SNIPPET_MAX_BYTES),
        other => truncate_error_body(&other.to_string(), ERROR_SNIPPET_MAX_BYTES),
    }
}

fn format_prefixed_rpc_error(err: &Value) -> String {
    let detail = format_rpc_error(err);
    if detail.starts_with('(') {
        format!("PKB server error {detail}")
    } else {
        format!("PKB server error: {detail}")
    }
}

/// Resolve the server URL: an explicit URL wins, otherwise `PKB_MCP_URL`.
/// There is no default — if neither is given this is an error.
pub fn resolve_server_url(explicit: Option<&str>) -> Result<String> {
    if let Some(url) = explicit.map(str::trim).filter(|u| !u.is_empty()) {
        return Ok(url.to_string());
    }
    match std::env::var(SERVER_URL_ENV) {
        Ok(url) if !url.trim().is_empty() => Ok(url.trim().to_string()),
        _ => bail!(
            "no PKB server URL: pass --server <URL> or set {SERVER_URL_ENV} \
             (or use --local to search the local index in-process)"
        ),
    }
}

/// The `session_id` sent with each call: the caller's agent session when one
/// is present in the environment, otherwise a fixed CLI client identifier.
pub fn client_session_id() -> String {
    ["CLAUDE_CODE_SESSION_ID", "ANTIGRAVITY_CONVERSATION_ID"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "pkb-cli".to_string())
}

fn tool_call_body_with_trace(
    tool: &str,
    arguments: Value,
    session_id: &str,
    trace_ctx: &std::collections::HashMap<String, String>,
) -> Value {
    let mut meta = serde_json::Map::new();
    meta.insert(
        "io.modelcontextprotocol/protocolVersion".to_string(),
        Value::String(PROTOCOL_VERSION.to_string()),
    );
    meta.insert(
        "io.modelcontextprotocol/clientCapabilities".to_string(),
        json!({}),
    );
    if !session_id.trim().is_empty() {
        meta.insert(
            "session_id".to_string(),
            Value::String(session_id.to_string()),
        );
    }
    for key in ["traceparent", "tracestate", "baggage"] {
        if let Some(val) = trace_ctx.get(key) {
            meta.insert(key.to_string(), Value::String(val.clone()));
        }
    }
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": tool,
            "_meta": Value::Object(meta),
            "arguments": arguments,
        }
    })
}

/// Build the JSON-RPC body for a `tools/call` request.
pub fn tool_call_body(tool: &str, arguments: Value, session_id: &str) -> Value {
    tool_call_body_with_trace(tool, arguments, session_id, &collect_trace_context())
}

/// Parse a response body, accepting plain JSON or single/multi-event SSE streams.
fn parse_response_body(body: &str) -> Result<Value> {
    let trimmed = body.trim_start();
    if trimmed.starts_with('{') {
        return serde_json::from_str(trimmed).map_err(|e| {
            anyhow!(
                "invalid JSON from PKB server: {e}\nResponse snippet: {}",
                truncate_error_body(trimmed, ERROR_SNIPPET_MAX_BYTES)
            )
        });
    }

    let mut data_lines: Vec<&str> = Vec::new();
    let mut response_event: Option<Value> = None;
    let mut last_json_event: Option<Value> = None;
    let mut last_parse_err: Option<serde_json::Error> = None;

    let mut flush_event = |lines: &mut Vec<&str>| {
        if lines.is_empty() {
            return;
        }
        let joined = lines.join("\n");
        lines.clear();
        if joined.trim().is_empty() {
            return;
        }
        match serde_json::from_str::<Value>(&joined) {
            Ok(v) => {
                if v.get("result").is_some()
                    || v.get("error").is_some()
                    || v.get("id").is_some_and(|id| !id.is_null())
                {
                    response_event = Some(v.clone());
                }
                last_json_event = Some(v);
            }
            Err(e) => {
                last_parse_err = Some(e);
            }
        }
    };

    for line in body.lines() {
        if line.is_empty() {
            flush_event(&mut data_lines);
        } else if line.starts_with(':') {
            continue;
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim());
        }
    }
    flush_event(&mut data_lines);

    if let Some(v) = response_event.or(last_json_event) {
        return Ok(v);
    }
    if let Some(e) = last_parse_err {
        return Err(anyhow!(
            "invalid JSON in PKB server event stream: {e}\nResponse snippet: {}",
            truncate_error_body(body, ERROR_SNIPPET_MAX_BYTES)
        ));
    }
    bail!(
        "unrecognised response from PKB server: {}",
        truncate_error_body(body, ERROR_SNIPPET_MAX_BYTES)
    );
}

/// Extract the tool result from a JSON-RPC response, turning protocol errors
/// and `isError` tool results into `Err`.
pub fn extract_tool_result(response: Value) -> Result<Value> {
    if let Some(err) = response.get("error") {
        bail!("{}", format_prefixed_rpc_error(err));
    }
    let result = response.get("result").cloned().ok_or_else(|| {
        anyhow!(
            "PKB server response has no result: {}",
            truncate_error_body(&response.to_string(), ERROR_SNIPPET_MAX_BYTES)
        )
    })?;
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .and_then(|c| c.iter().find_map(|p| p.get("text").and_then(Value::as_str)))
            .unwrap_or("tool reported an error");
        bail!("PKB server tool error: {}", sanitize_error_text(text));
    }
    Ok(result)
}

fn header_param_value(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Call `tool` on the PKB MCP server at `url` and return the tool result
/// (`content`, `structuredContent`, ...).
pub fn call_tool(url: &str, tool: &str, arguments: Value) -> Result<Value> {
    // Resolve CF Access credentials (scoped to HTTPS) before opening any HTTP connection.
    let cf_headers = crate::cf_access::cf_access_headers_for_url(url)?;
    call_tool_with_headers(url, tool, arguments, cf_headers)
}

fn call_tool_with_headers(
    url: &str,
    tool: &str,
    arguments: Value,
    cf_headers: Option<[(&'static str, String); 2]>,
) -> Result<Value> {
    let has_cf_headers = cf_headers.is_some();
    let sensitive_values: Vec<String> = cf_headers
        .as_ref()
        .map(|h| h.iter().map(|(_, v)| v.clone()).collect())
        .unwrap_or_default();
    let scrub =
        |err: anyhow::Error| anyhow!(scrub_sensitive_values(err.to_string(), &sensitive_values));
    let display_url = sanitize_url_for_log(url);

    let resolved_tool = resolve_tool_name(tool, std::env::var(TOOL_PREFIX_ENV).ok().as_deref());
    let span =
        tracing::info_span!("pkb.remote.call_tool", tool = %resolved_tool, url = %display_url);
    let _enter = span.enter();

    let project_param = arguments.get("project").and_then(header_param_value);
    let id_param = arguments.get("id").and_then(header_param_value);
    let session_id = client_session_id();
    let trace_ctx = collect_trace_context();
    let body = tool_call_body_with_trace(&resolved_tool, arguments, &session_id, &trace_ctx);
    let agent = ureq::AgentBuilder::new()
        .timeout(TIMEOUT)
        .redirects(0)
        .build();
    let mut req = agent
        .post(url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json, text/event-stream")
        .set("MCP-Protocol-Version", PROTOCOL_VERSION)
        .set("Mcp-Method", "tools/call")
        .set("Mcp-Name", &resolved_tool)
        .set("x-session-id", &session_id)
        .set("x-client-name", CLIENT_NAME);
    if let Some(headers) = cf_headers {
        for (name, value) in headers {
            req = req.set(name, &value);
        }
    }
    for key in ["traceparent", "tracestate", "baggage"] {
        if let Some(val) = trace_ctx.get(key) {
            req = req.set(key, val);
        }
    }
    if let Some(ref project) = project_param {
        req = req.set("Mcp-Param-Project", project);
    }
    if let Some(ref id) = id_param {
        req = req.set("Mcp-Param-Id", id);
    }
    let resp = req.send_json(body);
    let text = match resp {
        Ok(r) => {
            let status = r.status();
            if (300..=399).contains(&status) {
                let location = r
                    .header("location")
                    .map(sanitize_location_for_log)
                    .unwrap_or_else(|| "unknown".to_string());
                return Err(scrub(anyhow!(
                    "PKB server at {display_url} returned HTTP {status} redirect -> {location} (redirects are not followed; {})",
                    auth_hint(has_cf_headers)
                )));
            }
            let content_type = r.content_type().to_string();
            let text = r
                .into_string()
                .context("failed to read PKB server response")
                .map_err(&scrub)?;
            let is_html = content_type.to_ascii_lowercase().contains("html")
                || text.trim_start().starts_with('<');
            if is_html {
                let ct_display = format_content_type(&content_type);
                let snippet = truncate_error_body(&text, ERROR_SNIPPET_MAX_BYTES);
                return Err(scrub(anyhow!(
                    "PKB server at {display_url} returned unexpected HTML response (HTTP {status}, Content-Type: {ct_display}; {})\nResponse snippet: {snippet}",
                    auth_hint(has_cf_headers)
                )));
            }
            text
        }
        Err(ureq::Error::Status(code, r)) => {
            if (300..=399).contains(&code) {
                let location = r
                    .header("location")
                    .map(sanitize_location_for_log)
                    .unwrap_or_else(|| "unknown".to_string());
                return Err(scrub(anyhow!(
                    "PKB server at {display_url} returned HTTP {code} redirect -> {location} (redirects are not followed; {})",
                    auth_hint(has_cf_headers)
                )));
            }
            let content_type = r.content_type().to_string();
            let text = r
                .into_string()
                .unwrap_or_else(|e| format!("(failed to read response body: {e})"));
            let hint = if matches!(code, 401 | 403) {
                format!("; {}", auth_hint(has_cf_headers))
            } else {
                String::new()
            };
            if let Ok(v) = parse_response_body(&text) {
                if let Some(err) = v.get("error") {
                    return Err(scrub(anyhow!(
                        "PKB server at {display_url} returned HTTP {code}{hint}: {}",
                        format_rpc_error(err)
                    )));
                }
            }
            let ct_display = format_content_type(&content_type);
            let snippet = truncate_error_body(&text, ERROR_SNIPPET_MAX_BYTES);
            if snippet.is_empty() {
                return Err(scrub(anyhow!(
                    "PKB server at {display_url} returned HTTP {code} (Content-Type: {ct_display}{hint})"
                )));
            }
            return Err(scrub(anyhow!(
                "PKB server at {display_url} returned HTTP {code} (Content-Type: {ct_display}{hint})\nResponse snippet: {snippet}"
            )));
        }
        Err(ureq::Error::Transport(t)) => {
            return Err(scrub(anyhow!(
                "cannot reach PKB server at {display_url}: {}",
                format_transport_error(&t)
            )));
        }
    };
    let response = parse_response_body(&text)
        .map_err(|e| scrub(anyhow!("PKB server at {display_url}: {e}")))?;
    extract_tool_result(response).map_err(|e| scrub(anyhow!("PKB server at {display_url}: {e}")))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::cf_access::{EnvGuard, ENV_TEST_LOCK};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut tmp).unwrap_or(0);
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
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    fn spawn_one_response(
        status_line: &str,
        content_type: &str,
        body: String,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let status = status_line.to_string();
        let ct = content_type.to_string();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let req = read_http_request(&mut stream);
            let resp = format!(
                "{status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();
            req
        });
        (format!("http://{addr}/mcp"), handle)
    }

    fn request_body_json(raw_req: &str) -> Value {
        let (_, body) = raw_req
            .split_once("\r\n\r\n")
            .expect("HTTP header/body split");
        serde_json::from_str(body).expect("valid JSON request body")
    }

    #[test]
    fn explicit_url_wins_and_blank_is_ignored() {
        assert_eq!(
            resolve_server_url(Some(" http://a:1/mcp ")).unwrap(),
            "http://a:1/mcp"
        );
    }

    #[test]
    fn resolve_server_url_trims_env_var() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&[SERVER_URL_ENV]);
        std::env::set_var(SERVER_URL_ENV, "  http://127.0.0.1:9999/mcp \n");
        assert_eq!(
            resolve_server_url(None).unwrap(),
            "http://127.0.0.1:9999/mcp"
        );
    }

    #[test]
    fn resolve_tool_name_handles_unset_empty_custom_and_existing_prefix() {
        assert_eq!(resolve_tool_name("search", None), "pkb_search");
        assert_eq!(resolve_tool_name("pkb_search", None), "pkb_search");
        assert_eq!(resolve_tool_name("search", Some("")), "search");
        assert_eq!(resolve_tool_name("search", Some("   ")), "search");
        assert_eq!(
            resolve_tool_name("search", Some("custom_")),
            "custom_search"
        );
        assert_eq!(
            resolve_tool_name("custom_search", Some("custom_")),
            "custom_search"
        );
    }

    #[test]
    fn body_carries_session_and_protocol_meta() {
        let b = tool_call_body("search", json!({"query": "x"}), "sid");
        assert_eq!(b["params"]["name"], "search");
        assert!(b["params"]["arguments"].get("session_id").is_none());
        assert_eq!(b["params"]["_meta"]["session_id"], "sid");
        assert_eq!(
            b["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"],
            PROTOCOL_VERSION
        );
    }

    #[test]
    fn parses_json_and_sse_bodies() {
        let v = parse_response_body(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).unwrap();
        assert!(v.get("result").is_some());
        let v =
            parse_response_body("event: message\ndata: {\"jsonrpc\":\"2.0\",\"result\":{}}\n\n")
                .unwrap();
        assert!(v.get("result").is_some());
    }

    #[test]
    fn parses_multi_event_sse_with_priming_comment() {
        let sse = ": stream priming\r\n\r\n\
                   event: priming\r\n\
                   data:\r\n\r\n\
                   event: progress\r\n\
                   data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{\"progress\":50}}\r\n\r\n\
                   event: message\r\n\
                   data: {\"jsonrpc\":\"2.0\",\"id\":1,\r\n\
                   data: \"result\":{\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]}}\r\n\r\n";
        let v = parse_response_body(sse).expect("multi-event SSE should parse");
        assert_eq!(v["id"], 1);
        assert_eq!(v["result"]["content"][0]["text"], "ok");
    }

    #[test]
    fn errors_are_surfaced() {
        let e = extract_tool_result(
            json!({"error": {"code": -32602, "message": "bad", "data": {"field": "query"}}}),
        )
        .unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("-32602"), "expected code in error: {msg}");
        assert!(msg.contains("bad"), "expected message in error: {msg}");
        assert!(msg.contains("query"), "expected data in error: {msg}");

        let e = extract_tool_result(json!({"error": "invalid_token"})).unwrap_err();
        let msg = e.to_string();
        assert!(
            msg.contains("invalid_token"),
            "string error must not collapse to unknown error: {msg}"
        );

        let e = extract_tool_result(json!({"result": {"isError": true,
            "content": [{"type": "text", "text": "boom"}]}}))
        .unwrap_err();
        assert!(e.to_string().contains("boom"));
        assert!(extract_tool_result(json!({"result": {"content": []}})).is_ok());
    }

    #[test]
    fn remote_omits_session_id_and_emits_mcp_param_headers() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&[
            "CF_ACCESS_CLIENT_ID",
            "CF_ACCESS_CLIENT_SECRET",
            "PKB_MCP_TOOL_PREFIX",
            "TRACEPARENT",
        ]);
        std::env::remove_var("CF_ACCESS_CLIENT_ID");
        std::env::remove_var("CF_ACCESS_CLIENT_SECRET");
        std::env::remove_var("PKB_MCP_TOOL_PREFIX");
        std::env::remove_var("TRACEPARENT");

        let body = tool_call_body(
            "get_task",
            json!({"id": "task-123", "project": "proj-x"}),
            "sid",
        );
        assert!(
            body["params"]["arguments"].get("session_id").is_none(),
            "tool_call_body must NOT inject deprecated session_id into arguments: {body}"
        );

        let (url, handle) = spawn_one_response(
            "HTTP/1.1 200 OK",
            "application/json",
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[]}}"#.to_string(),
        );
        let _ = call_tool(
            &url,
            "get_task",
            json!({"id": "task-123", "project": "proj-x"}),
        );
        let raw_req = handle.join().unwrap();
        let lower = raw_req.to_ascii_lowercase();
        assert!(
            lower.contains("mcp-param-project: proj-x"),
            "call_tool must emit Mcp-Param-Project header, got:\n{raw_req}"
        );
        assert!(
            lower.contains("mcp-param-id: task-123"),
            "call_tool must emit Mcp-Param-Id header, got:\n{raw_req}"
        );
    }

    #[test]
    fn call_tool_sends_cf_access_headers_and_fails_fast_when_partial() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&["CF_ACCESS_CLIENT_ID", "CF_ACCESS_CLIENT_SECRET"]);

        // 1. Both set on plaintext http:// -> NEVER sent on the wire
        std::env::set_var("CF_ACCESS_CLIENT_ID", "test-client-id");
        std::env::set_var("CF_ACCESS_CLIENT_SECRET", "test-client-secret");
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 200 OK",
            "application/json",
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[]}}"#.to_string(),
        );
        call_tool(&url, "search", json!({"query": "hi"}))
            .expect("plaintext http call should succeed without CF headers");
        let raw_req = handle.join().unwrap();
        let lower = raw_req.to_ascii_lowercase();
        assert!(
            !lower.contains("cf-access-client-id:"),
            "CF-Access-Client-Id must NOT be sent over plaintext HTTP, got:\n{raw_req}"
        );
        assert!(
            !lower.contains("cf-access-client-secret:"),
            "CF-Access-Client-Secret must NOT be sent over plaintext HTTP, got:\n{raw_req}"
        );

        // 1b. Explicit headers via test helper ARE transmitted on the wire
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 200 OK",
            "application/json",
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[]}}"#.to_string(),
        );
        call_tool_with_headers(
            &url,
            "search",
            json!({"query": "hi"}),
            Some([
                ("CF-Access-Client-Id", "wire-client-id".to_string()),
                ("CF-Access-Client-Secret", "wire-client-secret".to_string()),
            ]),
        )
        .expect("call_tool_with_headers should succeed");
        let raw_req = handle.join().unwrap();
        let lower = raw_req.to_ascii_lowercase();
        assert!(
            lower.contains("cf-access-client-id: wire-client-id"),
            "expected CF-Access-Client-Id header on wire, got:\n{raw_req}"
        );
        assert!(
            lower.contains("cf-access-client-secret: wire-client-secret"),
            "expected CF-Access-Client-Secret header on wire, got:\n{raw_req}"
        );

        // 2. Both unset -> succeeds without CF headers
        std::env::remove_var("CF_ACCESS_CLIENT_ID");
        std::env::remove_var("CF_ACCESS_CLIENT_SECRET");
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 200 OK",
            "application/json",
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[]}}"#.to_string(),
        );
        call_tool(&url, "search", json!({"query": "hi"}))
            .expect("should succeed without CF headers");
        let raw_req = handle.join().unwrap();
        let lower = raw_req.to_ascii_lowercase();
        assert!(!lower.contains("cf-access-client-id:"));
        assert!(!lower.contains("cf-access-client-secret:"));

        // 2b. Partial CF env on plaintext http:// does NOT fail local calls
        std::env::set_var("CF_ACCESS_CLIENT_SECRET", "local-ignored-secret");
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 200 OK",
            "application/json",
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[]}}"#.to_string(),
        );
        call_tool(&url, "search", json!({"query": "hi"}))
            .expect("plaintext http call must not fail on partial CF env");
        let raw_req = handle.join().unwrap();
        assert!(!raw_req
            .to_ascii_lowercase()
            .contains("cf-access-client-secret:"));

        // 3. Only secret set on https:// -> fails BEFORE any HTTP request and never leaks secret
        std::env::set_var("CF_ACCESS_CLIENT_SECRET", "do-not-leak-secret");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("https://{}/mcp", listener.local_addr().unwrap());
        let err = call_tool(&url, "search", json!({"query": "hi"}))
            .expect_err("partial CF env must fail fast on https");
        let msg = err.to_string();
        assert!(msg.contains("CF_ACCESS_CLIENT_ID"), "got: {msg}");
        assert!(!msg.contains("do-not-leak-secret"), "secret leaked: {msg}");
        assert!(
            matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "must not open an HTTP connection when CF Access env is partial"
        );
    }

    #[test]
    fn call_tool_applies_default_and_override_tool_prefix() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&[
            "CF_ACCESS_CLIENT_ID",
            "CF_ACCESS_CLIENT_SECRET",
            "PKB_MCP_TOOL_PREFIX",
        ]);
        std::env::remove_var("CF_ACCESS_CLIENT_ID");
        std::env::remove_var("CF_ACCESS_CLIENT_SECRET");

        // Unset -> default "pkb_" prefix
        std::env::remove_var("PKB_MCP_TOOL_PREFIX");
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 200 OK",
            "application/json",
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[]}}"#.to_string(),
        );
        call_tool(&url, "search", json!({"query": "x"})).unwrap();
        let raw_req = handle.join().unwrap();
        assert!(
            raw_req
                .to_ascii_lowercase()
                .contains("mcp-name: pkb_search"),
            "expected Mcp-Name: pkb_search, got:\n{raw_req}"
        );
        assert_eq!(request_body_json(&raw_req)["params"]["name"], "pkb_search");

        // Explicitly empty -> unprefixed
        std::env::set_var("PKB_MCP_TOOL_PREFIX", "");
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 200 OK",
            "application/json",
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[]}}"#.to_string(),
        );
        call_tool(&url, "search", json!({"query": "x"})).unwrap();
        let raw_req = handle.join().unwrap();
        assert!(
            raw_req
                .to_ascii_lowercase()
                .contains("mcp-name: search\r\n"),
            "expected unprefixed Mcp-Name: search, got:\n{raw_req}"
        );
        assert_eq!(request_body_json(&raw_req)["params"]["name"], "search");
    }

    #[test]
    fn call_tool_propagates_traceparent_and_client_name() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&[
            "CF_ACCESS_CLIENT_ID",
            "CF_ACCESS_CLIENT_SECRET",
            "TRACEPARENT",
        ]);
        std::env::remove_var("CF_ACCESS_CLIENT_ID");
        std::env::remove_var("CF_ACCESS_CLIENT_SECRET");
        let tp = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        std::env::set_var("TRACEPARENT", tp);

        let (url, handle) = spawn_one_response(
            "HTTP/1.1 200 OK",
            "application/json",
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[]}}"#.to_string(),
        );
        call_tool(&url, "search", json!({"query": "x"})).unwrap();
        let raw_req = handle.join().unwrap();
        let lower = raw_req.to_ascii_lowercase();
        assert!(
            lower.contains("x-client-name: pkb-cli"),
            "expected x-client-name header, got:\n{raw_req}"
        );
        assert!(
            lower.contains(&format!("traceparent: {tp}")),
            "expected traceparent header, got:\n{raw_req}"
        );
        assert_eq!(
            request_body_json(&raw_req)["params"]["_meta"]["traceparent"],
            tp
        );
    }

    #[test]
    fn call_tool_reports_verbose_http_and_html_errors() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&["CF_ACCESS_CLIENT_ID", "CF_ACCESS_CLIENT_SECRET"]);
        std::env::remove_var("CF_ACCESS_CLIENT_ID");
        std::env::remove_var("CF_ACCESS_CLIENT_SECRET");

        // 1. HTTP 401 with string error value must preserve HTTP 401, error string, and auth hint
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 401 Unauthorized",
            "application/json",
            r#"{"error":"invalid_token"}"#.to_string(),
        );
        let msg = call_tool(&url, "search", json!({}))
            .unwrap_err()
            .to_string();
        handle.join().unwrap();
        assert!(msg.contains("401"), "missing HTTP status: {msg}");
        assert!(msg.contains("invalid_token"), "missing error text: {msg}");
        assert!(!msg.contains("unknown error"), "must not collapse: {msg}");
        assert!(
            msg.contains("CF_ACCESS_CLIENT_ID"),
            "missing auth hint: {msg}"
        );

        // 1b. HTTP 401 WITH CF headers shows rejected-credentials hint
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 401 Unauthorized",
            "application/json",
            r#"{"error":"invalid_token"}"#.to_string(),
        );
        let msg = call_tool_with_headers(
            &url,
            "search",
            json!({}),
            Some([
                ("CF-Access-Client-Id", "id".to_string()),
                ("CF-Access-Client-Secret", "secret".to_string()),
            ]),
        )
        .unwrap_err()
        .to_string();
        handle.join().unwrap();
        assert!(msg.contains("401"), "missing HTTP status: {msg}");
        assert!(
            msg.contains("may be invalid, expired, or unauthorized"),
            "missing rejected-creds hint: {msg}"
        );

        // 2. HTTP 500 JSON-RPC error object preserves HTTP 500, code, message, and data
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 500 Internal Server Error",
            "application/json",
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"boom","data":"disk full"}}"#
                .to_string(),
        );
        let msg = call_tool(&url, "search", json!({}))
            .unwrap_err()
            .to_string();
        handle.join().unwrap();
        assert!(msg.contains("500"), "missing HTTP 500: {msg}");
        assert!(msg.contains("-32000"), "missing code: {msg}");
        assert!(msg.contains("boom"), "missing message: {msg}");
        assert!(msg.contains("disk full"), "missing data: {msg}");

        // 3. Huge HTML 502 with multi-byte UTF-8 is truncated safely and reports status
        let huge_html = format!(
            "<html><body><h1>Bad Gateway</h1>{}</body></html>",
            "é".repeat(1200)
        );
        let (url, handle) = spawn_one_response("HTTP/1.1 502 Bad Gateway", "text/html", huge_html);
        let msg = call_tool(&url, "search", json!({}))
            .unwrap_err()
            .to_string();
        handle.join().unwrap();
        assert!(msg.contains("502"), "missing HTTP 502: {msg}");
        assert!(msg.contains("text/html"), "missing Content-Type: {msg}");
        assert!(
            msg.len() < 1000,
            "HTML error must be truncated, got len={}",
            msg.len()
        );

        // 4. 200 OK HTML login page reports text/html + auth hint BEFORE snippet
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 200 OK",
            "text/html; charset=utf-8",
            "<!doctype html><html><body>Sign in</body></html>".to_string(),
        );
        let msg = call_tool(&url, "search", json!({}))
            .unwrap_err()
            .to_string();
        handle.join().unwrap();
        assert!(msg.contains("200"), "missing HTTP 200: {msg}");
        assert!(msg.contains("text/html"), "missing Content-Type: {msg}");
        let hint_pos = msg
            .find("CF_ACCESS_CLIENT_ID")
            .expect("missing auth hint in HTML 200 error");
        let snippet_pos = msg
            .find("Response snippet:")
            .expect("missing snippet marker in HTML 200 error");
        assert!(
            hint_pos < snippet_pos,
            "auth hint must appear before raw HTML snippet: {msg}"
        );

        // 5. 302 redirect is NOT followed (no second request, no leaked CF headers) and reports HTTP 302 + Location + auth hint
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream1, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut stream1);
            let redir = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{addr}/cdn-cgi/access/login?token=secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream1.write_all(redir.as_bytes()).unwrap();
            stream1.flush().unwrap();
            listener.set_nonblocking(true).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            assert!(
                matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
                "3xx redirect must NOT be followed"
            );
        });
        let url = format!("http://{addr}/mcp");
        let msg = call_tool_with_headers(
            &url,
            "search",
            json!({}),
            Some([
                ("CF-Access-Client-Id", "id".to_string()),
                ("CF-Access-Client-Secret", "secret".to_string()),
            ]),
        )
        .unwrap_err()
        .to_string();
        handle.join().unwrap();
        assert!(msg.contains("HTTP 302"), "missing HTTP 302: {msg}");
        assert!(
            msg.contains("/cdn-cgi/access/login"),
            "missing redirect Location: {msg}"
        );
        assert!(
            !msg.contains("token=secret"),
            "redirect query string must be stripped: {msg}"
        );
        assert!(
            msg.contains("may be invalid, expired, or unauthorized"),
            "missing rejected-creds hint on 302: {msg}"
        );

        // 6. Invalid JSON and missing result include URL and bounded response snippet
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 200 OK",
            "application/json",
            "{not-valid-json".to_string(),
        );
        let msg = call_tool(&url, "search", json!({}))
            .unwrap_err()
            .to_string();
        handle.join().unwrap();
        assert!(msg.contains(&url), "missing URL in JSON parse error: {msg}");
        assert!(
            msg.contains("{not-valid-json"),
            "missing body snippet in JSON parse error: {msg}"
        );

        let (url, handle) = spawn_one_response(
            "HTTP/1.1 200 OK",
            "application/json",
            r#"{"jsonrpc":"2.0","id":1}"#.to_string(),
        );
        let msg = call_tool(&url, "search", json!({}))
            .unwrap_err()
            .to_string();
        handle.join().unwrap();
        assert!(
            msg.contains(&url),
            "missing URL in missing-result error: {msg}"
        );
        assert!(msg.contains("no result"), "missing no-result marker: {msg}");
        assert!(
            msg.contains("jsonrpc"),
            "missing body snippet in missing-result error: {msg}"
        );
    }

    #[test]
    fn sanitize_url_for_log_strips_userinfo_query_and_fragment() {
        assert_eq!(
            sanitize_url_for_log("https://user:pass@example.com:8443/mcp?token=abc#frag"),
            "https://example.com:8443/mcp"
        );
        assert_eq!(
            sanitize_url_for_log("http://127.0.0.1:8026/mcp"),
            "http://127.0.0.1:8026/mcp"
        );
        assert_eq!(sanitize_url_for_log("not a url"), "<invalid-url>");
        for hostless in [
            "alice:PASSW@host/mcp",
            "mailto:user@example.com",
            "data:text/plain,secret",
        ] {
            let out = sanitize_url_for_log(hostless);
            assert_eq!(
                out, "<invalid-url>",
                "expected <invalid-url> for {hostless}"
            );
            assert!(
                !out.contains("PASSW"),
                "leaked password for {hostless}: {out}"
            );
        }
    }

    #[test]
    fn call_tool_rejects_invalid_cf_header_chars_before_connecting() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&["CF_ACCESS_CLIENT_ID", "CF_ACCESS_CLIENT_SECRET"]);
        let bad_secret = "bad\nCF-Injected: evil-secret";
        std::env::set_var("CF_ACCESS_CLIENT_ID", "valid-id");
        std::env::set_var("CF_ACCESS_CLIENT_SECRET", bad_secret);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("https://{}/mcp", listener.local_addr().unwrap());

        let msg = call_tool(&url, "search", json!({"query": "x"}))
            .expect_err("invalid CF header chars must fail before connecting")
            .to_string();
        assert!(msg.contains("CF_ACCESS_CLIENT_SECRET"), "got: {msg}");
        assert!(!msg.contains(bad_secret), "leaked secret: {msg}");
        assert!(!msg.contains("evil-secret"), "leaked secret: {msg}");
        assert!(
            matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "must not open HTTP connection when CF headers are invalid"
        );
    }

    #[test]
    fn call_tool_redacts_server_body_and_protocol_relative_redirect() {
        // 1. 500 body echoing request path with ?token=
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 500 Internal Server Error",
            "text/plain",
            "POST /mcp?token=supersecret failed".to_string(),
        );
        let msg = call_tool(&url, "search", json!({}))
            .unwrap_err()
            .to_string();
        handle.join().unwrap();
        assert!(msg.contains("500"), "missing 500: {msg}");
        assert!(msg.contains("/mcp"), "missing /mcp: {msg}");
        assert!(!msg.contains("?token="), "leaked ?token=: {msg}");
        assert!(!msg.contains("supersecret"), "leaked supersecret: {msg}");

        // 2. Protocol-relative 302 redirect strips userinfo, query, and fragment
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 302 Found\r\nLocation: //alice:PASSW@evil.example/login?code=xyz#frag",
            "text/plain",
            String::new(),
        );
        let msg = call_tool(&url, "search", json!({}))
            .unwrap_err()
            .to_string();
        handle.join().unwrap();
        assert!(
            msg.contains("//evil.example/login"),
            "missing sanitized protocol-relative location: {msg}"
        );
        for secret in ["alice", "PASSW", "code", "xyz", "#frag"] {
            assert!(
                !msg.contains(secret),
                "redirect error leaked {secret:?}: {msg}"
            );
        }

        // 3. 500 body echoing full URL with userinfo/query and echoed CF/auth headers
        let (url, handle) = spawn_one_response(
            "HTTP/1.1 500 Internal Server Error",
            "text/plain",
            "upstream https://bob:pw@api.example/v1?api_key=leakme CF-Access-Client-Secret: sec123 Authorization: Bearer tok999"
                .to_string(),
        );
        let msg = call_tool(&url, "search", json!({}))
            .unwrap_err()
            .to_string();
        handle.join().unwrap();
        assert!(msg.contains("https://api.example/v1"), "got: {msg}");
        assert!(msg.contains("<redacted>"), "got: {msg}");
        for secret in ["bob", "pw@", "api_key", "leakme", "sec123", "tok999"] {
            assert!(
                !msg.contains(secret),
                "500 body error leaked {secret:?}: {msg}"
            );
        }
    }

    #[test]
    fn call_tool_connection_error_sanitizes_url_credentials_and_query() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&["CF_ACCESS_CLIENT_ID", "CF_ACCESS_CLIENT_SECRET"]);
        std::env::remove_var("CF_ACCESS_CLIENT_ID");
        std::env::remove_var("CF_ACCESS_CLIENT_SECRET");

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);

        let url =
            format!("http://alice:super-secret-pass@{addr}/mcp?token=secret-query-token#frag");
        let msg = call_tool(&url, "search", json!({"query": "x"}))
            .expect_err("connection to closed port must fail")
            .to_string();

        assert!(
            msg.contains(&format!("http://{addr}/mcp")),
            "expected sanitized URL in error: {msg}"
        );
        assert!(
            msg.contains("Connection Failed"),
            "expected transport error kind in error: {msg}"
        );
        for secret in [
            "alice",
            "super-secret-pass",
            "token=",
            "secret-query-token",
            "#frag",
        ] {
            assert!(
                !msg.contains(secret),
                "connection error leaked {secret:?}: {msg}"
            );
        }
    }
}
