use http::request::Parts;
use opentelemetry::{
    baggage::BaggageExt,
    global,
    propagation::{Extractor, TextMapCompositePropagator, TextMapPropagator},
    trace::TraceContextExt,
    Context,
};
use opentelemetry_sdk::propagation::{BaggagePropagator, TraceContextPropagator};
use std::collections::BTreeMap;

pub struct HeaderExtractor<'a>(pub &'a http::HeaderMap);

impl<'a> Extractor for HeaderExtractor<'a> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(|v| v.to_str().ok())
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|k| k.as_str()).collect()
    }
}

pub struct JsonMapExtractor<'a>(pub &'a serde_json::Map<String, serde_json::Value>);

impl<'a> Extractor for JsonMapExtractor<'a> {
    fn get(&self, key: &str) -> Option<&str> {
        if let Some(v) = self.0.get(key).and_then(|v| v.as_str()) {
            return Some(v);
        }
        for (k, v) in self.0.iter() {
            if k.eq_ignore_ascii_case(key) {
                if let Some(s) = v.as_str() {
                    return Some(s);
                }
            }
        }
        if let Some(nested) = self.0.get("_meta").and_then(|v| v.as_object()) {
            if let Some(v) = nested.get(key).and_then(|v| v.as_str()) {
                return Some(v);
            }
            for (k, v) in nested.iter() {
                if k.eq_ignore_ascii_case(key) {
                    if let Some(s) = v.as_str() {
                        return Some(s);
                    }
                }
            }
        }
        None
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|k| k.as_str()).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSource {
    Header,
    Meta,
    Argument,
    None,
}

impl SessionSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionSource::Header => "header",
            SessionSource::Meta => "meta",
            SessionSource::Argument => "argument",
            SessionSource::None => "none",
        }
    }
}

pub struct ClientContext {
    pub parent_context: Option<Context>,
    pub session_id: Option<String>,
    pub baggage_session_id: Option<String>,
    pub session_source: SessionSource,
    pub task_id: Option<String>,
    pub client_name: Option<String>,
    pub client_version: Option<String>,
    pub forwarded_user_agent: Option<String>,
    pub agent_id: Option<String>,
    pub prompt_id: Option<String>,
    pub caller: Option<String>,
    pub mcp_protocol_version: Option<String>,
    pub tracestate: Option<String>,
    pub antigravity_root_conversation_id: Option<String>,
    pub antigravity_conversation_id: Option<String>,
    pub baggage_entries: Vec<(String, String)>,
    /// Verified caller identity derived strictly from transport headers and
    /// protocol-level `_meta` (never from tool arguments).
    pub verified_actor: Option<String>,
}

fn non_empty_trimmed(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

const ALLOWED_BAGGAGE_PAIRS: &[(&str, &str)] = &[
    ("session.id", "session_id"),
    ("agent.id", "agent_id"),
    ("prompt.id", "prompt_id"),
    ("task.id", "task_id"),
    ("parent.session.id", "parent_session_id"),
];

fn extract_trace_and_baggage(
    extractor: &dyn Extractor,
) -> (Option<Context>, BTreeMap<String, String>) {
    let mut ctx = global::get_text_map_propagator(|prop| prop.extract(extractor));
    if !ctx.span().span_context().is_valid() || ctx.baggage().is_empty() {
        let composite = TextMapCompositePropagator::new(vec![
            Box::new(TraceContextPropagator::new()),
            Box::new(BaggagePropagator::new()),
        ]);
        let fallback_ctx = composite.extract(extractor);
        if !ctx.span().span_context().is_valid() && fallback_ctx.span().span_context().is_valid() {
            ctx = fallback_ctx.clone();
        }
        if ctx.baggage().is_empty() && !fallback_ctx.baggage().is_empty() {
            ctx = ctx.with_baggage(
                fallback_ctx
                    .baggage()
                    .iter()
                    .map(|(k, (v, _))| opentelemetry::KeyValue::new(k.clone(), v.clone())),
            );
        }
    }

    let mut raw_baggage = BTreeMap::new();
    for (k, (v, _)) in ctx.baggage().iter() {
        if let Some(val) = non_empty_trimmed(v.as_str()) {
            raw_baggage.insert(k.as_str().to_string(), val);
        }
    }

    // Filter to allowlisted baggage keys and canonicalize underscore aliases to dotted keys,
    // preferring dotted over underscore when both appear in the same carrier.
    let mut baggage_map = BTreeMap::new();
    for &(dotted, underscore) in ALLOWED_BAGGAGE_PAIRS {
        if let Some(val) = raw_baggage
            .get(dotted)
            .or_else(|| raw_baggage.get(underscore))
        {
            baggage_map.insert(dotted.to_string(), val.clone());
        }
    }

    let valid_ctx = if ctx.span().span_context().is_valid() {
        Some(ctx)
    } else {
        None
    };

    (valid_ctx, baggage_map)
}

#[derive(Default)]
struct MetaMapFields {
    parent_context: Option<Context>,
    baggage: BTreeMap<String, String>,
    baggage_session_id: Option<String>,
    session_id: Option<String>,
    agent_id: Option<String>,
    prompt_id: Option<String>,
    caller: Option<String>,
    client_name: Option<String>,
    client_version: Option<String>,
    mcp_protocol_version: Option<String>,
    tracestate: Option<String>,
    antigravity_root_conversation_id: Option<String>,
    antigravity_conversation_id: Option<String>,
}

fn extract_from_meta_map(
    map: &serde_json::Map<String, serde_json::Value>,
    client_info: Option<&rmcp::model::Implementation>,
) -> MetaMapFields {
    let extractor = JsonMapExtractor(map);
    let (parent_context, baggage) = extract_trace_and_baggage(&extractor);
    let baggage_session_id = baggage.get("session.id").cloned();
    let tracestate = extractor.get("tracestate").and_then(non_empty_trimmed);

    let session_id = map
        .get("session_id")
        .or_else(|| map.get("sessionId"))
        .and_then(|v| v.as_str())
        .and_then(non_empty_trimmed);

    let agent_id = map
        .get("agent_id")
        .or_else(|| map.get("agentId"))
        .and_then(|v| v.as_str())
        .and_then(non_empty_trimmed);

    let prompt_id = map
        .get("prompt_id")
        .or_else(|| map.get("promptId"))
        .and_then(|v| v.as_str())
        .and_then(non_empty_trimmed);

    let caller = map
        .get("caller")
        .and_then(|v| v.as_str())
        .and_then(non_empty_trimmed);

    let mcp_protocol_version = map
        .get("io.modelcontextprotocol/protocolVersion")
        .and_then(|v| v.as_str())
        .and_then(non_empty_trimmed);

    let mut client_name = client_info.and_then(|info| non_empty_trimmed(&info.name));
    let mut client_version = client_info.and_then(|info| non_empty_trimmed(&info.version));
    if client_name.is_none() {
        client_name = map
            .get("io.modelcontextprotocol/clientInfo")
            .and_then(|v| v.get("name"))
            .and_then(|v| v.as_str())
            .and_then(non_empty_trimmed);
    }
    if client_version.is_none() {
        client_version = map
            .get("io.modelcontextprotocol/clientInfo")
            .and_then(|v| v.get("version"))
            .and_then(|v| v.as_str())
            .and_then(non_empty_trimmed);
    }

    // Allowlist antigravity.google/root_conversation_id and conversation_id only (never artifacts_dir)
    let antigravity_root_conversation_id = map
        .get("antigravity.google/root_conversation_id")
        .and_then(|v| v.as_str())
        .and_then(non_empty_trimmed);
    let antigravity_conversation_id = map
        .get("antigravity.google/conversation_id")
        .and_then(|v| v.as_str())
        .and_then(non_empty_trimmed);

    MetaMapFields {
        parent_context,
        baggage,
        baggage_session_id,
        session_id,
        agent_id,
        prompt_id,
        caller,
        client_name,
        client_version,
        mcp_protocol_version,
        tracestate,
        antigravity_root_conversation_id,
        antigravity_conversation_id,
    }
}

impl ClientContext {
    /// Extract client and trace context from HTTP headers alone (for non-MCP HTTP endpoints).
    pub fn extract_headers(headers: &http::HeaderMap) -> Self {
        let mut req = http::Request::builder().body(()).expect("empty request");
        *req.headers_mut() = headers.clone();
        let (parts, _) = req.into_parts();
        Self::extract(Some(&parts), None, &serde_json::Value::Null)
    }

    pub fn extract(
        parts: Option<&Parts>,
        meta: Option<&rmcp::model::RequestMetaObject>,
        args: &serde_json::Value,
    ) -> Self {
        let mut merged_baggage: BTreeMap<String, String> = BTreeMap::new();

        let mut hdr_ctx = None;
        let mut header_session = None;
        let mut header_baggage_session = None;
        let mut header_baggage_agent = None;
        let mut header_agent = None;
        let mut header_prompt = None;
        let mut header_client = None;
        let mut header_tracestate = None;
        let mut header_protocol_version = None;
        let mut forwarded_user_agent = None;

        if let Some(parts) = parts {
            let extractor = HeaderExtractor(&parts.headers);
            let (ctx, hdr_baggage) = extract_trace_and_baggage(&extractor);
            hdr_ctx = ctx;
            header_baggage_session = hdr_baggage.get("session.id").cloned();
            header_baggage_agent = hdr_baggage.get("agent.id").cloned();
            for (k, v) in hdr_baggage {
                merged_baggage.insert(k, v);
            }

            header_tracestate = parts
                .headers
                .get("tracestate")
                .and_then(|v| v.to_str().ok())
                .and_then(non_empty_trimmed);

            header_session = parts
                .headers
                .get("x-session-id")
                .or_else(|| parts.headers.get("session-id"))
                .and_then(|v| v.to_str().ok())
                .and_then(non_empty_trimmed);

            header_agent = parts
                .headers
                .get("x-agent-id")
                .and_then(|v| v.to_str().ok())
                .and_then(non_empty_trimmed);

            header_prompt = parts
                .headers
                .get("x-prompt-id")
                .and_then(|v| v.to_str().ok())
                .and_then(non_empty_trimmed);

            header_client = parts
                .headers
                .get("x-client-name")
                .and_then(|v| v.to_str().ok())
                .and_then(non_empty_trimmed);

            header_protocol_version = parts
                .headers
                .get("mcp-protocol-version")
                .and_then(|v| v.to_str().ok())
                .and_then(non_empty_trimmed);

            forwarded_user_agent = parts
                .headers
                .get("x-forwarded-user-agent")
                .or_else(|| parts.headers.get(http::header::USER_AGENT))
                .and_then(|v| v.to_str().ok())
                .and_then(non_empty_trimmed);
        }

        let args_meta_fields = args
            .get("_meta")
            .and_then(|v| v.as_object())
            .map(|map| extract_from_meta_map(map, None))
            .unwrap_or_default();
        for (k, v) in args_meta_fields.baggage {
            merged_baggage.insert(k, v);
        }

        let meta_fields = meta
            .map(|m| extract_from_meta_map(&m.0 .0, m.client_info().as_ref()))
            .unwrap_or_default();
        let meta_baggage_agent = meta_fields.baggage.get("agent.id").cloned();
        for (k, v) in meta_fields.baggage {
            merged_baggage.insert(k, v);
        }

        let parent_context = meta_fields
            .parent_context
            .or(args_meta_fields.parent_context)
            .or(hdr_ctx);

        let args_session_obj = args.get("_session").and_then(|v| v.as_object());
        let arg_obj_session = args_session_obj
            .and_then(|o| o.get("session_id"))
            .and_then(|v| v.as_str())
            .and_then(non_empty_trimmed);
        let arg_obj_agent = args_session_obj
            .and_then(|o| o.get("agent_id"))
            .and_then(|v| v.as_str())
            .and_then(non_empty_trimmed);
        let arg_obj_prompt = args_session_obj
            .and_then(|o| o.get("prompt_id"))
            .and_then(|v| v.as_str())
            .and_then(non_empty_trimmed);
        let arg_obj_caller = args_session_obj
            .and_then(|o| o.get("caller"))
            .and_then(|v| v.as_str())
            .and_then(non_empty_trimmed);

        let legacy_arg_session = args
            .get("session_id")
            .and_then(|v| v.as_str())
            .and_then(non_empty_trimmed);
        let legacy_arg_caller = args
            .get("caller")
            .and_then(|v| v.as_str())
            .and_then(non_empty_trimmed);

        let baggage_session_id = meta_fields
            .baggage_session_id
            .clone()
            .or_else(|| args_meta_fields.baggage_session_id.clone())
            .or(header_baggage_session.clone());
        let baggage_agent = merged_baggage.get("agent.id").cloned();
        let baggage_prompt = merged_baggage.get("prompt.id").cloned();

        let client_name = meta_fields.client_name.or(header_client);

        let verified_session_id = meta_fields
            .baggage_session_id
            .clone()
            .or_else(|| meta_fields.session_id.clone())
            .or_else(|| header_baggage_session.clone())
            .or_else(|| header_session.clone())
            .or_else(|| meta_fields.antigravity_conversation_id.clone())
            .or_else(|| meta_fields.antigravity_root_conversation_id.clone());

        let verified_actor = meta_fields
            .caller
            .clone()
            .or_else(|| meta_fields.agent_id.clone())
            .or(meta_baggage_agent)
            .or(header_baggage_agent)
            .or_else(|| header_agent.clone())
            .or(verified_session_id)
            .or_else(|| client_name.clone());

        let agent_id = meta_fields
            .agent_id
            .or(args_meta_fields.agent_id)
            .or(baggage_agent)
            .or(header_agent)
            .or(arg_obj_agent);
        let prompt_id = meta_fields
            .prompt_id
            .or(args_meta_fields.prompt_id)
            .or(baggage_prompt)
            .or(header_prompt)
            .or(arg_obj_prompt);
        let caller = meta_fields
            .caller
            .or(args_meta_fields.caller)
            .or(arg_obj_caller)
            .or(legacy_arg_caller);
        let client_version = meta_fields.client_version;
        let mcp_protocol_version = meta_fields
            .mcp_protocol_version
            .or(args_meta_fields.mcp_protocol_version)
            .or(header_protocol_version);
        let tracestate = meta_fields
            .tracestate
            .or(args_meta_fields.tracestate)
            .or(header_tracestate);
        let antigravity_root_conversation_id = meta_fields
            .antigravity_root_conversation_id
            .or(args_meta_fields.antigravity_root_conversation_id);
        let antigravity_conversation_id = meta_fields
            .antigravity_conversation_id
            .or(args_meta_fields.antigravity_conversation_id);

        // Precedence: 1. _meta (baggage["session.id"] or session_id), 2. HTTP header (baggage["session.id"] or x-session-id), 3. args["_meta"], 4. args["_session"] / args["session_id"], 5. allowlisted antigravity conversation_id fallback
        let (session_id, session_source) =
            if let Some(s) = meta_fields.baggage_session_id.or(meta_fields.session_id) {
                (Some(s), SessionSource::Meta)
            } else if let Some(s) = header_baggage_session.or(header_session) {
                (Some(s), SessionSource::Header)
            } else if let Some(s) = args_meta_fields
                .baggage_session_id
                .or(args_meta_fields.session_id)
            {
                (Some(s), SessionSource::Meta)
            } else if let Some(s) = arg_obj_session.or(legacy_arg_session) {
                (Some(s), SessionSource::Argument)
            } else if let Some(s) = antigravity_conversation_id
                .clone()
                .or_else(|| antigravity_root_conversation_id.clone())
            {
                (Some(s), SessionSource::Meta)
            } else {
                (None, SessionSource::None)
            };

        let task_id = merged_baggage.get("task.id").cloned().or_else(|| {
            crate::otel::config::non_empty_env("GENAI_ENGINE_TASK_ID")
                .or_else(|| crate::otel::config::non_empty_env("AOPS_TASK_ID"))
        });

        let baggage_entries = merged_baggage.into_iter().collect();

        Self {
            parent_context,
            session_id,
            baggage_session_id,
            session_source,
            task_id,
            client_name,
            client_version,
            forwarded_user_agent,
            agent_id,
            prompt_id,
            caller,
            mcp_protocol_version,
            tracestate,
            antigravity_root_conversation_id,
            antigravity_conversation_id,
            baggage_entries,
            verified_actor,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Request;
    use serde_json::json;

    #[test]
    fn test_session_id_precedence_and_preservation() {
        // 1. _meta takes precedence over HTTP header and argument
        let req = Request::builder()
            .header("x-session-id", "header-session")
            .body(())
            .unwrap();
        let (parts, _) = req.into_parts();
        let meta = json!({
            "session_id": "meta-session",
            "io.modelcontextprotocol/clientInfo": { "name": "overwhelm-dashboard", "version": "1.0.0" }
        });
        let args = json!({ "session_id": "arg-session" });

        let cx = ClientContext::extract(
            Some(&parts),
            Some(&rmcp::model::RequestMetaObject(rmcp::model::MetaObject(
                meta.as_object().unwrap().clone(),
            ))),
            &args,
        );
        assert_eq!(cx.session_id.as_deref(), Some("meta-session"));
        assert_eq!(cx.session_source, SessionSource::Meta);
        assert_eq!(cx.client_name.as_deref(), Some("overwhelm-dashboard"));
        assert_eq!(
            args.get("session_id").and_then(|v| v.as_str()),
            Some("arg-session")
        );

        // 2. HTTP header takes precedence over argument
        let cx = ClientContext::extract(Some(&parts), None, &args);
        assert_eq!(cx.session_id.as_deref(), Some("header-session"));
        assert_eq!(cx.session_source, SessionSource::Header);

        // 3. Top-level session_id argument
        let cx = ClientContext::extract(None, None, &args);
        assert_eq!(cx.session_id.as_deref(), Some("arg-session"));
        assert_eq!(cx.session_source, SessionSource::Argument);

        // 4. Blank / whitespace-only session_id resolves to None
        let blank_args = json!({ "session_id": "   " });
        let cx = ClientContext::extract(None, None, &blank_args);
        assert_eq!(cx.session_id, None);
        assert_eq!(cx.session_source, SessionSource::None);
    }

    #[test]
    fn test_client_name_extraction_and_header_fallback() {
        let meta = json!({
            "io.modelcontextprotocol/clientInfo": { "name": "overwhelm-dashboard", "version": "1.0.0" }
        });
        let req = Request::builder()
            .header("x-client-name", "other-client")
            .body(())
            .unwrap();
        let (parts, _) = req.into_parts();
        let args = json!({ "session_id": "s1" });

        // _meta clientInfo takes precedence over header fallback
        let cx = ClientContext::extract(
            Some(&parts),
            Some(&rmcp::model::RequestMetaObject(rmcp::model::MetaObject(
                meta.as_object().unwrap().clone(),
            ))),
            &args,
        );
        assert_eq!(cx.client_name.as_deref(), Some("overwhelm-dashboard"));

        // Header fallback when _meta clientInfo is absent
        let cx = ClientContext::extract(Some(&parts), None, &args);
        assert_eq!(cx.client_name.as_deref(), Some("other-client"));
    }

    #[test]
    fn test_traceparent_extraction() {
        opentelemetry::global::set_text_map_propagator(
            opentelemetry_sdk::propagation::TraceContextPropagator::new(),
        );
        let req = Request::builder()
            .header(
                "traceparent",
                "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01",
            )
            .body(())
            .unwrap();
        let (parts, _) = req.into_parts();
        let args = json!({});
        let cx = ClientContext::extract(Some(&parts), None, &args);

        assert!(
            cx.parent_context.is_some(),
            "Context should be successfully extracted"
        );
        let extracted = cx.parent_context.unwrap();
        assert!(extracted.span().span_context().is_valid());
        assert_eq!(
            extracted.span().span_context().trace_id().to_string(),
            "0af7651916cd43dd8448eb211c80319c"
        );
    }

    #[test]
    fn test_meta_takes_precedence_over_headers_and_extracts_baggage_and_antigravity_allowlist() {
        let req = Request::builder()
            .header(
                "traceparent",
                "00-11111111111111111111111111111111-1111111111111111-01",
            )
            .header("tracestate", "vendor=header")
            .header("baggage", "session.id=header-baggage-sess,env=prod")
            .header("x-forwarded-user-agent", "Mozilla/5.0 GeminiWeb/1.0")
            .body(())
            .unwrap();
        let (parts, _) = req.into_parts();

        let meta = json!({
            "traceparent": "00-22222222222222222222222222222222-2222222222222222-01",
            "tracestate": "vendor=meta",
            "baggage": "session.id=meta-baggage-sess,agent.id=test-agent",
            "io.modelcontextprotocol/clientInfo": { "name": "claude-code", "version": "2.1.0" },
            "antigravity.google/root_conversation_id": "root-conv-1",
            "antigravity.google/conversation_id": "conv-2",
            "antigravity.google/artifacts_dir": "/secret/path/should/never/appear"
        });
        let cx = ClientContext::extract(
            Some(&parts),
            Some(&rmcp::model::RequestMetaObject(rmcp::model::MetaObject(
                meta.as_object().unwrap().clone(),
            ))),
            &json!({}),
        );

        let extracted = cx
            .parent_context
            .as_ref()
            .expect("parent_context from _meta");
        assert_eq!(
            extracted.span().span_context().trace_id().to_string(),
            "22222222222222222222222222222222",
            "_meta traceparent must take precedence over HTTP header"
        );
        assert_eq!(cx.session_id.as_deref(), Some("meta-baggage-sess"));
        assert_eq!(cx.baggage_session_id.as_deref(), Some("meta-baggage-sess"));
        assert_eq!(cx.agent_id.as_deref(), Some("test-agent"));
        assert_eq!(cx.client_name.as_deref(), Some("claude-code"));
        assert_eq!(cx.client_version.as_deref(), Some("2.1.0"));
        assert_eq!(
            cx.forwarded_user_agent.as_deref(),
            Some("Mozilla/5.0 GeminiWeb/1.0")
        );
        assert_eq!(cx.tracestate.as_deref(), Some("vendor=meta"));
        assert_eq!(
            cx.antigravity_root_conversation_id.as_deref(),
            Some("root-conv-1")
        );
        assert_eq!(cx.antigravity_conversation_id.as_deref(), Some("conv-2"));
        assert!(
            !cx.baggage_entries.iter().any(|(k, _)| k == "env"),
            "non-allowlisted baggage key 'env' must be filtered out: {:?}",
            cx.baggage_entries
        );

        // Fallback to antigravity.google/conversation_id when session.id is absent
        let meta_agy_only = json!({
            "antigravity.google/root_conversation_id": "root-conv-only",
            "antigravity.google/conversation_id": "conv-only",
            "antigravity.google/artifacts_dir": "/secret/artifacts"
        });
        let cx_agy = ClientContext::extract(
            None,
            Some(&rmcp::model::RequestMetaObject(rmcp::model::MetaObject(
                meta_agy_only.as_object().unwrap().clone(),
            ))),
            &json!({}),
        );
        assert_eq!(cx_agy.session_id.as_deref(), Some("conv-only"));
        assert_eq!(cx_agy.baggage_session_id, None);
    }

    #[test]
    fn test_baggage_allowlist_dotted_and_underscore_resolution() {
        // Allowlisted underscore keys resolve when dotted keys are absent;
        // arbitrary non-allowlisted keys are filtered out.
        let req = Request::builder()
            .header(
                "baggage",
                "session_id=under-sess,agent_id=under-agent,prompt_id=under-prompt,task_id=under-task,parent_session_id=under-parent,env=prod,custom.secret=nope",
            )
            .body(())
            .unwrap();
        let (parts, _) = req.into_parts();
        let cx = ClientContext::extract(Some(&parts), None, &json!({}));

        assert_eq!(cx.session_id.as_deref(), Some("under-sess"));
        assert_eq!(cx.baggage_session_id.as_deref(), Some("under-sess"));
        assert_eq!(cx.agent_id.as_deref(), Some("under-agent"));
        assert_eq!(cx.prompt_id.as_deref(), Some("under-prompt"));
        assert_eq!(cx.task_id.as_deref(), Some("under-task"));
        let map: BTreeMap<&str, &str> = cx
            .baggage_entries
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(map.get("session.id"), Some(&"under-sess"));
        assert_eq!(map.get("agent.id"), Some(&"under-agent"));
        assert_eq!(map.get("prompt.id"), Some(&"under-prompt"));
        assert_eq!(map.get("task.id"), Some(&"under-task"));
        assert_eq!(map.get("parent.session.id"), Some(&"under-parent"));
        assert!(!map.contains_key("env"));
        assert!(!map.contains_key("custom.secret"));
        assert_eq!(map.len(), 5);

        // When both dotted and underscore appear in the same carrier, dotted takes precedence.
        let req_both = Request::builder()
            .header(
                "baggage",
                "session_id=under-sess,session.id=dotted-sess,agent_id=under-agent,agent.id=dotted-agent,prompt_id=under-prompt,prompt.id=dotted-prompt,task_id=under-task,task.id=dotted-task,parent_session_id=under-parent,parent.session.id=dotted-parent",
            )
            .body(())
            .unwrap();
        let (parts_both, _) = req_both.into_parts();
        let cx_both = ClientContext::extract(Some(&parts_both), None, &json!({}));
        assert_eq!(cx_both.session_id.as_deref(), Some("dotted-sess"));
        assert_eq!(cx_both.baggage_session_id.as_deref(), Some("dotted-sess"));
        assert_eq!(cx_both.agent_id.as_deref(), Some("dotted-agent"));
        assert_eq!(cx_both.prompt_id.as_deref(), Some("dotted-prompt"));
        assert_eq!(cx_both.task_id.as_deref(), Some("dotted-task"));
        let map_both: BTreeMap<&str, &str> = cx_both
            .baggage_entries
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(map_both.get("parent.session.id"), Some(&"dotted-parent"));
    }

    #[test]
    fn test_baggage_cross_variant_meta_precedence_over_headers() {
        // Header uses dotted for session.id/prompt.id/parent.session.id and underscore for agent_id/task_id;
        // _meta uses the opposite variant for every key and must win across all of them.
        let req = Request::builder()
            .header(
                "baggage",
                "session.id=hdr-sess,agent_id=hdr-agent,prompt.id=hdr-prompt,task_id=hdr-task,parent.session.id=hdr-parent,env=prod",
            )
            .body(())
            .unwrap();
        let (parts, _) = req.into_parts();

        let meta = json!({
            "baggage": "session_id=meta-sess,agent.id=meta-agent,prompt_id=meta-prompt,task.id=meta-task,parent_session_id=meta-parent,extra_unlisted=drop"
        });
        let cx = ClientContext::extract(
            Some(&parts),
            Some(&rmcp::model::RequestMetaObject(rmcp::model::MetaObject(
                meta.as_object().unwrap().clone(),
            ))),
            &json!({}),
        );

        assert_eq!(cx.session_id.as_deref(), Some("meta-sess"));
        assert_eq!(cx.session_source, SessionSource::Meta);
        assert_eq!(cx.baggage_session_id.as_deref(), Some("meta-sess"));
        assert_eq!(cx.agent_id.as_deref(), Some("meta-agent"));
        assert_eq!(cx.prompt_id.as_deref(), Some("meta-prompt"));
        assert_eq!(cx.task_id.as_deref(), Some("meta-task"));

        let map: BTreeMap<&str, &str> = cx
            .baggage_entries
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(map.get("session.id"), Some(&"meta-sess"));
        assert_eq!(map.get("agent.id"), Some(&"meta-agent"));
        assert_eq!(map.get("prompt.id"), Some(&"meta-prompt"));
        assert_eq!(map.get("task.id"), Some(&"meta-task"));
        assert_eq!(map.get("parent.session.id"), Some(&"meta-parent"));
        assert!(!map.contains_key("env"));
        assert!(!map.contains_key("extra_unlisted"));
        assert_eq!(map.len(), 5);
    }

    #[test]
    fn test_extracts_args_session_and_args_meta() {
        // 1. args["_session"] extracts session_id, agent_id, prompt_id, caller
        let args_session = json!({
            "_session": {
                "session_id": "sess-obj-1",
                "agent_id": "agent-obj-1",
                "prompt_id": "prompt-obj-1",
                "caller": "subagent-helper"
            }
        });
        let cx = ClientContext::extract(None, None, &args_session);
        assert_eq!(cx.session_id.as_deref(), Some("sess-obj-1"));
        assert_eq!(cx.session_source, SessionSource::Argument);
        assert_eq!(cx.agent_id.as_deref(), Some("agent-obj-1"));
        assert_eq!(cx.prompt_id.as_deref(), Some("prompt-obj-1"));
        assert_eq!(cx.caller.as_deref(), Some("subagent-helper"));

        // 2. args["_meta"] extracts traceparent, tracestate, baggage, protocolVersion,
        //    but must NEVER populate trusted client_name (anti-impersonation).
        let args_meta = json!({
            "_meta": {
                "traceparent": "00-33333333333333333333333333333333-4444444444444444-01",
                "tracestate": "vendor=args-meta",
                "baggage": "session.id=arg-meta-sess,agent.id=arg-meta-agent",
                "io.modelcontextprotocol/clientInfo": { "name": "overwhelm-dashboard", "version": "2.0.0" },
                "io.modelcontextprotocol/protocolVersion": "2026-07-28"
            }
        });
        let cx2 = ClientContext::extract(None, None, &args_meta);
        let parent = cx2
            .parent_context
            .as_ref()
            .expect("args['_meta'].traceparent must extract parent_context");
        assert_eq!(
            parent.span().span_context().trace_id().to_string(),
            "33333333333333333333333333333333"
        );
        assert_eq!(cx2.tracestate.as_deref(), Some("vendor=args-meta"));
        assert_eq!(cx2.session_id.as_deref(), Some("arg-meta-sess"));
        assert_eq!(cx2.baggage_session_id.as_deref(), Some("arg-meta-sess"));
        assert_eq!(cx2.agent_id.as_deref(), Some("arg-meta-agent"));
        assert_eq!(
            cx2.client_name, None,
            "arguments['_meta'] must never set trusted client_name"
        );
        assert_eq!(
            cx2.client_version, None,
            "arguments['_meta'] must never set trusted client_version"
        );
        assert_eq!(cx2.mcp_protocol_version.as_deref(), Some("2026-07-28"));

        // 3. When protocol meta only has protocolVersion, args["_meta"].traceparent + args["_session"] still extract
        let mut proto_meta_map = serde_json::Map::new();
        proto_meta_map.insert(
            "io.modelcontextprotocol/protocolVersion".to_string(),
            json!("2026-07-28"),
        );
        let proto_meta = rmcp::model::RequestMetaObject(rmcp::model::MetaObject(proto_meta_map));
        let args_combined = json!({
            "_session": {
                "session_id": "sess-from-obj",
                "agent_id": "agent-from-obj",
                "prompt_id": "prompt-from-obj",
                "caller": "caller-from-obj"
            },
            "_meta": {
                "traceparent": "00-55555555555555555555555555555555-6666666666666666-00"
            }
        });
        let cx3 = ClientContext::extract(None, Some(&proto_meta), &args_combined);
        assert_eq!(cx3.session_id.as_deref(), Some("sess-from-obj"));
        assert_eq!(cx3.agent_id.as_deref(), Some("agent-from-obj"));
        assert_eq!(cx3.prompt_id.as_deref(), Some("prompt-from-obj"));
        assert_eq!(
            cx3.parent_context
                .as_ref()
                .expect("args['_meta'].traceparent when protocol meta lacks traceparent")
                .span()
                .span_context()
                .trace_id()
                .to_string(),
            "55555555555555555555555555555555"
        );
    }

    #[test]
    fn test_task_id_env_fallback_skips_empty_and_trims() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(&["GENAI_ENGINE_TASK_ID", "AOPS_TASK_ID"]);

        std::env::set_var("GENAI_ENGINE_TASK_ID", "");
        std::env::set_var("AOPS_TASK_ID", "  task-fallback  ");
        let cx = ClientContext::extract(None, None, &json!({}));
        assert_eq!(cx.task_id.as_deref(), Some("task-fallback"));

        std::env::set_var("GENAI_ENGINE_TASK_ID", "   ");
        let cx = ClientContext::extract(None, None, &json!({}));
        assert_eq!(cx.task_id.as_deref(), Some("task-fallback"));

        std::env::set_var("GENAI_ENGINE_TASK_ID", "  task-primary  ");
        let cx = ClientContext::extract(None, None, &json!({}));
        assert_eq!(cx.task_id.as_deref(), Some("task-primary"));

        let req = Request::builder()
            .header("baggage", "task.id=baggage-task")
            .body(())
            .unwrap();
        let (parts, _) = req.into_parts();
        let cx = ClientContext::extract(Some(&parts), None, &json!({}));
        assert_eq!(cx.task_id.as_deref(), Some("baggage-task"));
    }

    #[test]
    fn test_user_agent_fallback_and_verified_actor_anti_spoofing() {
        // 1. Standard User-Agent header populates forwarded_user_agent when x-forwarded-user-agent is absent.
        let req_ua = Request::builder()
            .header("user-agent", "DirectClient/1.0")
            .header("x-client-name", "direct-client")
            .body(())
            .unwrap();
        let (parts_ua, _) = req_ua.into_parts();
        let cx_ua = ClientContext::extract(Some(&parts_ua), None, &json!({}));
        assert_eq!(
            cx_ua.forwarded_user_agent.as_deref(),
            Some("DirectClient/1.0")
        );
        assert_eq!(cx_ua.client_name.as_deref(), Some("direct-client"));
        assert_eq!(cx_ua.verified_actor.as_deref(), Some("direct-client"));

        // 2. x-forwarded-user-agent takes precedence over User-Agent.
        let req_both = Request::builder()
            .header("x-forwarded-user-agent", "OriginalBrowser/2.0")
            .header("user-agent", "ReverseProxy/1.0")
            .body(())
            .unwrap();
        let (parts_both, _) = req_both.into_parts();
        let cx_both = ClientContext::extract(Some(&parts_both), None, &json!({}));
        assert_eq!(
            cx_both.forwarded_user_agent.as_deref(),
            Some("OriginalBrowser/2.0")
        );

        // 3. Tool arguments alone (_client, _meta, _session, caller, session_id) must never set verified_actor or client_name.
        let spoof_args = json!({
            "_client": { "name": "spoofed-client" },
            "_meta": {
                "io.modelcontextprotocol/clientInfo": { "name": "spoofed-meta-client" },
                "caller": "spoofed-caller",
                "agent_id": "spoofed-agent",
                "session_id": "spoofed-meta-session"
            },
            "_session": {
                "session_id": "spoofed-arg-session",
                "agent_id": "spoofed-arg-agent",
                "caller": "spoofed-arg-caller"
            },
            "caller": "spoofed-top-caller",
            "session_id": "spoofed-legacy-session"
        });
        let cx_spoof = ClientContext::extract(None, None, &spoof_args);
        assert_eq!(cx_spoof.client_name, None);
        assert_eq!(cx_spoof.forwarded_user_agent, None);
        assert_eq!(cx_spoof.verified_actor, None);
    }
}
