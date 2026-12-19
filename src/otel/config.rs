use std::env;

#[derive(Debug, Clone)]
pub struct OtelConfig {
    pub endpoint: String,
    pub protocol: String,
    pub task_id: Option<String>,
    pub project_name: Option<String>,
    /// Request headers for the OTLP exporter: the Cloudflare Access service-token
    /// headers built from `CF_ACCESS_CLIENT_ID` / `CF_ACCESS_CLIENT_SECRET`.
    pub headers: std::collections::HashMap<String, String>,
}

/// Build the Cloudflare Access service-token headers (`CF-Access-Client-Id`,
/// `CF-Access-Client-Secret`) from the client id and secret. Values are trimmed;
/// empty counts as unset. Both must be present: with neither, no headers are sent;
/// with only one, no headers are sent and an `Err` names the missing variable.
pub fn access_headers(
    id: Option<String>,
    secret: Option<String>,
) -> Result<std::collections::HashMap<String, String>, String> {
    let clean = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    match (clean(id), clean(secret)) {
        (Some(id), Some(secret)) => Ok([
            ("CF-Access-Client-Id".to_string(), id),
            ("CF-Access-Client-Secret".to_string(), secret),
        ]
        .into_iter()
        .collect()),
        (None, None) => Ok(Default::default()),
        (Some(_), None) => {
            Err("CF_ACCESS_CLIENT_ID is set but CF_ACCESS_CLIENT_SECRET is not".into())
        }
        (None, Some(_)) => {
            Err("CF_ACCESS_CLIENT_SECRET is set but CF_ACCESS_CLIENT_ID is not".into())
        }
    }
}

impl OtelConfig {
    /// Resolve the Phoenix project name from environment variables,
    /// checking `PHOENIX_PROJECT`, `OPENINFERENCE_PROJECT_NAME`, `PHOENIX_PROJECT_NAME`,
    /// `PHOENIX_MCP_PROJECT`, `GENAI_ENGINE_PROJECT_NAME`, and non-pkb `OTEL_SERVICE_NAME`,
    /// defaulting to "academicOps".
    pub fn resolve_project_name() -> String {
        env::var("PHOENIX_PROJECT")
            .or_else(|_| env::var("OPENINFERENCE_PROJECT_NAME"))
            .or_else(|_| env::var("PHOENIX_PROJECT_NAME"))
            .or_else(|_| env::var("PHOENIX_MCP_PROJECT"))
            .or_else(|_| env::var("GENAI_ENGINE_PROJECT_NAME"))
            .or_else(|_| {
                env::var("OTEL_SERVICE_NAME").and_then(|val| {
                    if val.trim().eq_ignore_ascii_case("pkb") {
                        Err(env::VarError::NotPresent)
                    } else {
                        Ok(val)
                    }
                })
            })
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "academicOps".to_string())
    }

    pub fn from_env() -> Option<Self> {
        let endpoint = if let Ok(ep) = env::var("GENAI_ENGINE_TRACE_ENDPOINT") {
            if ep.is_empty() {
                return None;
            }
            ep
        } else if let Ok(ep) = env::var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT") {
            if ep.is_empty() {
                return None;
            }
            ep
        } else if let Ok(ep) = env::var("OTEL_EXPORTER_OTLP_ENDPOINT") {
            if ep.is_empty() {
                return None;
            }
            if ep.ends_with('/') {
                format!("{}v1/traces", ep)
            } else {
                format!("{}/v1/traces", ep)
            }
        } else {
            return None;
        };

        let protocol = env::var("GENAI_ENGINE_TRACE_PROTOCOL")
            .or_else(|_| env::var("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL"))
            .or_else(|_| env::var("OTEL_EXPORTER_OTLP_PROTOCOL"))
            .unwrap_or_else(|_| "http/protobuf".to_string());

        let task_id = env::var("GENAI_ENGINE_TASK_ID")
            .or_else(|_| env::var("AOPS_TASK_ID"))
            .ok()
            .filter(|s| !s.is_empty());

        let project_name = Some(Self::resolve_project_name());

        let headers = access_headers(
            env::var("CF_ACCESS_CLIENT_ID").ok(),
            env::var("CF_ACCESS_CLIENT_SECRET").ok(),
        )
        .unwrap_or_else(|e| {
            // stderr only: stdout is the MCP stdio transport.
            eprintln!("mem otel: {e}; exporting traces without Cloudflare Access headers");
            Default::default()
        });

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

    #[test]
    fn test_endpoint_resolution() {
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

    static ENV_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn clear_project_env() {
        env::remove_var("PHOENIX_PROJECT");
        env::remove_var("OPENINFERENCE_PROJECT_NAME");
        env::remove_var("PHOENIX_PROJECT_NAME");
        env::remove_var("PHOENIX_MCP_PROJECT");
        env::remove_var("GENAI_ENGINE_PROJECT_NAME");
        env::remove_var("OTEL_SERVICE_NAME");
    }

    #[test]
    fn test_project_name_defaults_to_academicops() {
        let _guard = ENV_MUTEX.lock().unwrap();
        clear_project_env();
        assert_eq!(OtelConfig::resolve_project_name(), "academicOps");
    }

    #[test]
    fn test_project_name_from_phoenix_project() {
        let _guard = ENV_MUTEX.lock().unwrap();
        clear_project_env();
        env::set_var("PHOENIX_PROJECT", "custom_phoenix");
        assert_eq!(OtelConfig::resolve_project_name(), "custom_phoenix");
        clear_project_env();
    }

    #[test]
    fn test_project_name_from_openinference_project_name() {
        let _guard = ENV_MUTEX.lock().unwrap();
        clear_project_env();
        env::set_var("OPENINFERENCE_PROJECT_NAME", "custom_oi");
        assert_eq!(OtelConfig::resolve_project_name(), "custom_oi");
        clear_project_env();
    }

    #[test]
    fn test_project_name_phoenix_project_takes_precedence() {
        let _guard = ENV_MUTEX.lock().unwrap();
        clear_project_env();
        env::set_var("PHOENIX_PROJECT", "priority_phoenix");
        env::set_var("OPENINFERENCE_PROJECT_NAME", "secondary_oi");
        assert_eq!(OtelConfig::resolve_project_name(), "priority_phoenix");
        clear_project_env();
    }

    #[test]
    fn test_project_name_ignores_pkb_service_name() {
        let _guard = ENV_MUTEX.lock().unwrap();
        clear_project_env();
        env::set_var("OTEL_SERVICE_NAME", "pkb");
        assert_eq!(OtelConfig::resolve_project_name(), "academicOps");
        clear_project_env();
    }

    #[test]
    fn test_project_name_accepts_other_service_name_fallback() {
        let _guard = ENV_MUTEX.lock().unwrap();
        clear_project_env();
        env::set_var("OTEL_SERVICE_NAME", "custom_service");
        assert_eq!(OtelConfig::resolve_project_name(), "custom_service");
        clear_project_env();
    }

    #[test]
    fn test_project_name_empty_env_var_falls_back() {
        let _guard = ENV_MUTEX.lock().unwrap();
        clear_project_env();
        env::set_var("PHOENIX_PROJECT", "   ");
        env::set_var("OPENINFERENCE_PROJECT_NAME", "");
        assert_eq!(OtelConfig::resolve_project_name(), "academicOps");
        clear_project_env();
    }

    #[test]
    fn test_otel_config_from_env_resolves_project() {
        let _guard = ENV_MUTEX.lock().unwrap();
        clear_project_env();
        env::set_var("GENAI_ENGINE_TRACE_ENDPOINT", "http://host:4318/v1/traces");
        let config = OtelConfig::from_env().unwrap();
        assert_eq!(config.project_name, Some("academicOps".to_string()));

        env::set_var("PHOENIX_PROJECT", "test_proj");
        let config = OtelConfig::from_env().unwrap();
        assert_eq!(config.project_name, Some("test_proj".to_string()));
        clear_project_env();
        env::remove_var("GENAI_ENGINE_TRACE_ENDPOINT");
    }
}
