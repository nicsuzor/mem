use std::collections::HashMap;
use std::env;

#[derive(Debug, Clone)]
pub struct OtelConfig {
    pub endpoint: String,
    pub protocol: String,
    pub task_id: Option<String>,
    pub project_name: Option<String>,
    /// Request headers for the OTLP exporter, merging `OTEL_EXPORTER_OTLP_HEADERS`,
    /// `OTEL_EXPORTER_OTLP_TRACES_HEADERS`, and (for HTTPS endpoints) Cloudflare Access
    /// service-token headers built from `CF_ACCESS_CLIENT_ID` / `CF_ACCESS_CLIENT_SECRET`.
    pub headers: HashMap<String, String>,
}

const GENERIC_SERVICE_NAMES: &[&str] = &["pkb", "mem-mcp", "pkb-cli", "pkb-lsp"];

/// Read an environment variable, trimming whitespace and treating empty as unset.
pub(crate) fn non_empty_env(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn insert_header_ci(map: &mut HashMap<String, String>, key: String, value: String) {
    map.retain(|k, _| !k.eq_ignore_ascii_case(&key));
    map.insert(key, value);
}

/// Parse OTLP header pairs (`k=v,k2=v2`) per the OpenTelemetry spec:
/// split on `,`, split each pair on the first `=`, trim key and value,
/// percent-decode `%XX` sequences in values, and skip empty keys.
pub fn parse_otlp_headers(raw: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    for pair in raw.split(',') {
        let Some((raw_key, raw_val)) = pair.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        let value = percent_decode(raw_val.trim());
        insert_header_ci(&mut headers, key.to_string(), value);
    }
    headers
}

/// Build the Cloudflare Access service-token headers (`CF-Access-Client-Id`,
/// `CF-Access-Client-Secret`) from the client id and secret. Values are trimmed;
/// empty counts as unset. Both must be present: with neither, no headers are sent;
/// with only one, no headers are sent and an `Err` names the missing variable.
pub fn access_headers(
    id: Option<String>,
    secret: Option<String>,
) -> Result<HashMap<String, String>, String> {
    match crate::cf_access::resolve_cf_access_headers(id.as_deref(), secret.as_deref()) {
        Ok(Some(headers)) => Ok(headers
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect()),
        Ok(None) => Ok(Default::default()),
        Err(e) => Err(e.to_string()),
    }
}

impl OtelConfig {
    /// Resolve the Phoenix project name from environment variables,
    /// checking `PHOENIX_PROJECT`, `OPENINFERENCE_PROJECT_NAME`, `PHOENIX_PROJECT_NAME`,
    /// `AOPS_OTEL_PROJECT`, `PHOENIX_MCP_PROJECT`, `GENAI_ENGINE_PROJECT_NAME`, and
    /// `OTEL_SERVICE_NAME` (skipping generic service names `"pkb"`, `"mem-mcp"`,
    /// `"pkb-cli"`, `"pkb-lsp"`), defaulting to "academicOps".
    pub fn resolve_project_name() -> String {
        non_empty_env("PHOENIX_PROJECT")
            .or_else(|| non_empty_env("OPENINFERENCE_PROJECT_NAME"))
            .or_else(|| non_empty_env("PHOENIX_PROJECT_NAME"))
            .or_else(|| non_empty_env("AOPS_OTEL_PROJECT"))
            .or_else(|| non_empty_env("PHOENIX_MCP_PROJECT"))
            .or_else(|| non_empty_env("GENAI_ENGINE_PROJECT_NAME"))
            .or_else(|| {
                non_empty_env("OTEL_SERVICE_NAME").filter(|val| {
                    !GENERIC_SERVICE_NAMES
                        .iter()
                        .any(|generic| val.eq_ignore_ascii_case(generic))
                })
            })
            .unwrap_or_else(|| "academicOps".to_string())
    }

    pub fn from_env() -> Option<Self> {
        let endpoint = non_empty_env("GENAI_ENGINE_TRACE_ENDPOINT")
            .or_else(|| non_empty_env("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT"))
            .or_else(|| {
                non_empty_env("OTEL_EXPORTER_OTLP_ENDPOINT").map(|ep| {
                    if ep.ends_with('/') {
                        format!("{ep}v1/traces")
                    } else {
                        format!("{ep}/v1/traces")
                    }
                })
            })?;

        let protocol = non_empty_env("GENAI_ENGINE_TRACE_PROTOCOL")
            .or_else(|| non_empty_env("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL"))
            .or_else(|| non_empty_env("OTEL_EXPORTER_OTLP_PROTOCOL"))
            .unwrap_or_else(|| "http/protobuf".to_string());

        let task_id =
            non_empty_env("GENAI_ENGINE_TASK_ID").or_else(|| non_empty_env("AOPS_TASK_ID"));

        let project_name = Some(Self::resolve_project_name());

        let mut headers = HashMap::new();
        if let Some(raw) = non_empty_env("OTEL_EXPORTER_OTLP_HEADERS") {
            for (k, v) in parse_otlp_headers(&raw) {
                insert_header_ci(&mut headers, k, v);
            }
        }
        if let Some(raw) = non_empty_env("OTEL_EXPORTER_OTLP_TRACES_HEADERS") {
            for (k, v) in parse_otlp_headers(&raw) {
                insert_header_ci(&mut headers, k, v);
            }
        }
        match crate::cf_access::cf_access_headers_for_url(&endpoint) {
            Ok(Some(cf_headers)) => {
                for (k, v) in cf_headers {
                    insert_header_ci(&mut headers, k.to_string(), v);
                }
            }
            Ok(None) => {}
            Err(e) => {
                // stderr only: stdout is the MCP stdio transport.
                eprintln!("Warning: OTel: skipping Cloudflare Access headers; {e}");
            }
        }

        Some(Self {
            endpoint,
            protocol,
            task_id,
            project_name,
            headers,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    const PROJECT_ENV_KEYS: &[&str] = &[
        "PHOENIX_PROJECT",
        "OPENINFERENCE_PROJECT_NAME",
        "PHOENIX_PROJECT_NAME",
        "AOPS_OTEL_PROJECT",
        "PHOENIX_MCP_PROJECT",
        "GENAI_ENGINE_PROJECT_NAME",
        "OTEL_SERVICE_NAME",
    ];

    const OTEL_ENV_KEYS: &[&str] = &[
        "PHOENIX_PROJECT",
        "OPENINFERENCE_PROJECT_NAME",
        "PHOENIX_PROJECT_NAME",
        "AOPS_OTEL_PROJECT",
        "PHOENIX_MCP_PROJECT",
        "GENAI_ENGINE_PROJECT_NAME",
        "OTEL_SERVICE_NAME",
        "GENAI_ENGINE_TRACE_ENDPOINT",
        "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
        "OTEL_EXPORTER_OTLP_ENDPOINT",
        "GENAI_ENGINE_TRACE_PROTOCOL",
        "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
        "OTEL_EXPORTER_OTLP_PROTOCOL",
        "OTEL_EXPORTER_OTLP_HEADERS",
        "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
        "CF_ACCESS_CLIENT_ID",
        "CF_ACCESS_CLIENT_SECRET",
        "GENAI_ENGINE_TASK_ID",
        "AOPS_TASK_ID",
    ];

    #[test]
    fn test_endpoint_resolution() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(OTEL_ENV_KEYS);
        clear_otel_env();
        // Test GENAI_ENGINE_TRACE_ENDPOINT (verbatim)
        env::set_var(
            "GENAI_ENGINE_TRACE_ENDPOINT",
            "http://host:4318/my/custom/path",
        );
        let config = OtelConfig::from_env().unwrap();
        assert_eq!(config.endpoint, "http://host:4318/my/custom/path");
        env::remove_var("GENAI_ENGINE_TRACE_ENDPOINT");

        // Test OTEL_EXPORTER_OTLP_TRACES_ENDPOINT (verbatim)
        env::set_var(
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
            "http://host:4318/v1/traces",
        );
        let config = OtelConfig::from_env().unwrap();
        assert_eq!(config.endpoint, "http://host:4318/v1/traces");
        env::remove_var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT");

        // Test OTEL_EXPORTER_OTLP_ENDPOINT (appends /v1/traces)
        env::set_var("OTEL_EXPORTER_OTLP_ENDPOINT", "http://host:4318");
        let config = OtelConfig::from_env().unwrap();
        assert_eq!(config.endpoint, "http://host:4318/v1/traces");

        // With trailing slash
        env::set_var("OTEL_EXPORTER_OTLP_ENDPOINT", "http://host:4318/");
        let config = OtelConfig::from_env().unwrap();
        assert_eq!(config.endpoint, "http://host:4318/v1/traces");
        env::remove_var("OTEL_EXPORTER_OTLP_ENDPOINT");
    }

    #[test]
    fn test_access_headers_from_pair() {
        let h = access_headers(Some("abc.access".into()), Some(" x=y ".into())).unwrap();
        assert_eq!(
            h.get("CF-Access-Client-Id").map(String::as_str),
            Some("abc.access")
        );
        assert_eq!(
            h.get("CF-Access-Client-Secret").map(String::as_str),
            Some("x=y")
        );
        assert_eq!(h.len(), 2);
    }

    #[test]
    fn test_access_headers_unset_is_empty() {
        assert!(access_headers(None, None).unwrap().is_empty());
        assert!(access_headers(Some("".into()), Some("  ".into()))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn test_access_headers_half_pair_errors() {
        let e = access_headers(Some("abc.access".into()), None).unwrap_err();
        assert!(e.contains("CF_ACCESS_CLIENT_SECRET"));
        let e = access_headers(None, Some("s".into())).unwrap_err();
        assert!(e.contains("CF_ACCESS_CLIENT_ID"));
    }

    fn clear_otel_env() {
        clear_project_env();
        env::remove_var("GENAI_ENGINE_TRACE_ENDPOINT");
        env::remove_var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT");
        env::remove_var("OTEL_EXPORTER_OTLP_ENDPOINT");
        env::remove_var("GENAI_ENGINE_TRACE_PROTOCOL");
        env::remove_var("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL");
        env::remove_var("OTEL_EXPORTER_OTLP_PROTOCOL");
        env::remove_var("OTEL_EXPORTER_OTLP_HEADERS");
        env::remove_var("OTEL_EXPORTER_OTLP_TRACES_HEADERS");
        env::remove_var("CF_ACCESS_CLIENT_ID");
        env::remove_var("CF_ACCESS_CLIENT_SECRET");
        env::remove_var("GENAI_ENGINE_TASK_ID");
        env::remove_var("AOPS_TASK_ID");
    }

    fn clear_project_env() {
        env::remove_var("PHOENIX_PROJECT");
        env::remove_var("OPENINFERENCE_PROJECT_NAME");
        env::remove_var("PHOENIX_PROJECT_NAME");
        env::remove_var("AOPS_OTEL_PROJECT");
        env::remove_var("PHOENIX_MCP_PROJECT");
        env::remove_var("GENAI_ENGINE_PROJECT_NAME");
        env::remove_var("OTEL_SERVICE_NAME");
    }

    #[test]
    fn test_project_name_defaults_to_academicops() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(PROJECT_ENV_KEYS);
        clear_project_env();
        assert_eq!(OtelConfig::resolve_project_name(), "academicOps");
    }

    #[test]
    fn test_project_name_from_phoenix_project() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(PROJECT_ENV_KEYS);
        clear_project_env();
        env::set_var("PHOENIX_PROJECT", "custom_phoenix");
        assert_eq!(OtelConfig::resolve_project_name(), "custom_phoenix");
    }

    #[test]
    fn test_project_name_from_openinference_project_name() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(PROJECT_ENV_KEYS);
        clear_project_env();
        env::set_var("OPENINFERENCE_PROJECT_NAME", "custom_oi");
        assert_eq!(OtelConfig::resolve_project_name(), "custom_oi");
    }

    #[test]
    fn test_project_name_phoenix_project_takes_precedence() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(PROJECT_ENV_KEYS);
        clear_project_env();
        env::set_var("PHOENIX_PROJECT", "priority_phoenix");
        env::set_var("OPENINFERENCE_PROJECT_NAME", "secondary_oi");
        assert_eq!(OtelConfig::resolve_project_name(), "priority_phoenix");
    }

    #[test]
    fn test_project_name_ignores_pkb_service_name() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(PROJECT_ENV_KEYS);
        clear_project_env();
        env::set_var("OTEL_SERVICE_NAME", "pkb");
        assert_eq!(OtelConfig::resolve_project_name(), "academicOps");
    }

    #[test]
    fn test_project_name_accepts_other_service_name_fallback() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(PROJECT_ENV_KEYS);
        clear_project_env();
        env::set_var("OTEL_SERVICE_NAME", "custom_service");
        assert_eq!(OtelConfig::resolve_project_name(), "custom_service");
    }

    #[test]
    fn test_project_name_empty_env_var_falls_back() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(PROJECT_ENV_KEYS);
        clear_project_env();
        env::set_var("PHOENIX_PROJECT", "   ");
        env::set_var("OPENINFERENCE_PROJECT_NAME", "");
        assert_eq!(OtelConfig::resolve_project_name(), "academicOps");
    }

    #[test]
    fn test_otel_config_from_env_resolves_project() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(OTEL_ENV_KEYS);
        clear_otel_env();
        env::set_var("GENAI_ENGINE_TRACE_ENDPOINT", "http://host:4318/v1/traces");
        let config = OtelConfig::from_env().unwrap();
        assert_eq!(config.project_name, Some("academicOps".to_string()));

        env::set_var("PHOENIX_PROJECT", "test_proj");
        let config = OtelConfig::from_env().unwrap();
        assert_eq!(config.project_name, Some("test_proj".to_string()));
    }

    #[test]
    fn test_empty_env_vars_fall_through_and_trim() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(OTEL_ENV_KEYS);
        clear_otel_env();

        // Empty GENAI_ENGINE_TRACE_ENDPOINT falls through to trimmed OTEL_EXPORTER_OTLP_TRACES_ENDPOINT
        env::set_var("GENAI_ENGINE_TRACE_ENDPOINT", "");
        env::set_var(
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
            "  http://host:4318/v1/traces  ",
        );
        let config = OtelConfig::from_env().unwrap();
        assert_eq!(config.endpoint, "http://host:4318/v1/traces");

        // Whitespace-only higher-precedence endpoints fall through to OTEL_EXPORTER_OTLP_ENDPOINT
        env::set_var("GENAI_ENGINE_TRACE_ENDPOINT", "   ");
        env::set_var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "");
        env::set_var("OTEL_EXPORTER_OTLP_ENDPOINT", "  http://host:4318/  ");
        let config = OtelConfig::from_env().unwrap();
        assert_eq!(config.endpoint, "http://host:4318/v1/traces");

        // Empty/whitespace protocol and task_id fall through and trim
        env::set_var("GENAI_ENGINE_TRACE_PROTOCOL", "  ");
        env::set_var("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL", "");
        env::set_var("OTEL_EXPORTER_OTLP_PROTOCOL", " http/protobuf ");
        env::set_var("GENAI_ENGINE_TASK_ID", "");
        env::set_var("AOPS_TASK_ID", "  task-123  ");
        let config = OtelConfig::from_env().unwrap();
        assert_eq!(config.protocol, "http/protobuf");
        assert_eq!(config.task_id.as_deref(), Some("task-123"));
    }

    #[test]
    fn test_project_name_empty_falls_through_to_phoenix_project_name_and_aops_otel_project() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(PROJECT_ENV_KEYS);
        clear_project_env();

        env::set_var("PHOENIX_PROJECT", "");
        env::set_var("OPENINFERENCE_PROJECT_NAME", "   ");
        env::set_var("PHOENIX_PROJECT_NAME", "  fallback-proj  ");
        assert_eq!(OtelConfig::resolve_project_name(), "fallback-proj");

        env::set_var("PHOENIX_PROJECT_NAME", "");
        env::set_var("AOPS_OTEL_PROJECT", " aops-proj ");
        assert_eq!(OtelConfig::resolve_project_name(), "aops-proj");
    }

    #[test]
    fn test_project_name_skips_generic_service_names() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(PROJECT_ENV_KEYS);
        clear_project_env();

        for name in ["pkb", "mem-mcp", "pkb-cli", "pkb-lsp", "MEM-MCP"] {
            env::set_var("OTEL_SERVICE_NAME", name);
            assert_eq!(
                OtelConfig::resolve_project_name(),
                "academicOps",
                "generic OTEL_SERVICE_NAME={name} should be skipped"
            );
        }
    }

    #[test]
    fn test_parse_otlp_headers_and_precedence_with_cf_access() {
        let _lock = crate::cf_access::ENV_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _guard = crate::cf_access::EnvGuard::capture(OTEL_ENV_KEYS);
        clear_otel_env();

        let parsed = parse_otlp_headers(
            "Authorization=Basic abc==, x-custom = hello%20world%21, =ignored, noequals, X-Utf8=caf%C3%A9, X-Pad=%20val%20, X-Bad=%ZZ",
        );
        assert_eq!(
            parsed.get("Authorization").map(String::as_str),
            Some("Basic abc==")
        );
        assert_eq!(
            parsed.get("x-custom").map(String::as_str),
            Some("hello world!")
        );
        assert_eq!(parsed.get("X-Utf8").map(String::as_str), Some("café"));
        assert_eq!(parsed.get("X-Pad").map(String::as_str), Some(" val "));
        assert_eq!(parsed.get("X-Bad").map(String::as_str), Some("%ZZ"));
        assert!(!parsed.contains_key(""));
        assert_eq!(parsed.len(), 5);

        // Plaintext HTTP must NOT receive CF Access env headers.
        env::set_var(
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
            "http://host:4318/v1/traces",
        );
        env::set_var("OTEL_EXPORTER_OTLP_HEADERS", "x-generic=gen,x-override=old");
        env::set_var(
            "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
            "X-Override=traces-val,x-token=tok%3D123==",
        );
        env::set_var("CF_ACCESS_CLIENT_ID", " id-123 ");
        env::set_var("CF_ACCESS_CLIENT_SECRET", " sec-456 ");

        let http_config = OtelConfig::from_env().unwrap();
        assert!(
            !http_config
                .headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("cf-access-client-id")),
            "CF Access client ID must NOT be attached to http:// OTLP endpoint"
        );
        assert!(
            !http_config
                .headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("cf-access-client-secret")),
            "CF Access client secret must NOT be attached to http:// OTLP endpoint"
        );

        // Traces-specific headers override generic headers (case-insensitively),
        // and canonical CF Access headers overlay both on HTTPS endpoints.
        env::set_var(
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
            "https://host:4318/v1/traces",
        );
        env::set_var(
            "OTEL_EXPORTER_OTLP_HEADERS",
            "x-generic=gen,x-override=old,cf-access-client-id=stale",
        );
        env::set_var(
            "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
            "X-Override=traces-val,x-token=tok%3D123==",
        );
        env::set_var("CF_ACCESS_CLIENT_ID", " id-123 ");
        env::set_var("CF_ACCESS_CLIENT_SECRET", " sec-456 ");

        let config = OtelConfig::from_env().unwrap();
        assert_eq!(
            config.headers.get("x-generic").map(String::as_str),
            Some("gen")
        );
        assert_eq!(
            config.headers.get("X-Override").map(String::as_str),
            Some("traces-val")
        );
        assert!(!config.headers.contains_key("x-override"));
        assert_eq!(
            config.headers.get("x-token").map(String::as_str),
            Some("tok=123==")
        );
        assert_eq!(
            config
                .headers
                .get("CF-Access-Client-Id")
                .map(String::as_str),
            Some("id-123")
        );
        assert!(!config.headers.contains_key("cf-access-client-id"));
        assert_eq!(
            config
                .headers
                .get("CF-Access-Client-Secret")
                .map(String::as_str),
            Some("sec-456")
        );

        clear_otel_env();
    }
}
