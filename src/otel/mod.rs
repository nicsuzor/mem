use opentelemetry_otlp::{WithExportConfig, WithHttpConfig};
pub mod call_metrics;
pub mod client_context;
pub mod config;

use opentelemetry::{global, KeyValue};
use opentelemetry_sdk::{trace::SdkTracerProvider, Resource};

use config::OtelConfig;
use opentelemetry::propagation::TextMapCompositePropagator;
use opentelemetry_sdk::propagation::{BaggagePropagator, TraceContextPropagator};

pub fn resource_attributes_with_service(
    config: &OtelConfig,
    default_service_name: &str,
) -> Vec<KeyValue> {
    let service_name = config::non_empty_env("OTEL_SERVICE_NAME")
        .unwrap_or_else(|| default_service_name.to_string());

    let project_name = config
        .project_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(OtelConfig::resolve_project_name);

    let mut attrs = vec![
        KeyValue::new("service.name", service_name),
        KeyValue::new("openinference.project.name", project_name.clone()),
        KeyValue::new("project.name", project_name),
    ];
    if let Some(task_id) = config
        .task_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        attrs.push(KeyValue::new("task.id", task_id.to_string()));
    }
    attrs
}

pub fn resource_attributes(config: &OtelConfig) -> Vec<KeyValue> {
    resource_attributes_with_service(config, "mem-mcp")
}

pub fn init_telemetry_with_service(default_service_name: &str) -> Option<SdkTracerProvider> {
    let config = OtelConfig::from_env()?;
    init_telemetry_with_config(&config, default_service_name)
}

fn resolve_otlp_timeout() -> std::time::Duration {
    let parse_ms = |name: &str| {
        config::non_empty_env(name)
            .and_then(|v| v.parse::<u64>().ok())
            .map(std::time::Duration::from_millis)
    };
    parse_ms(opentelemetry_otlp::OTEL_EXPORTER_OTLP_TRACES_TIMEOUT)
        .or_else(|| parse_ms(opentelemetry_otlp::OTEL_EXPORTER_OTLP_TIMEOUT))
        .unwrap_or(opentelemetry_otlp::OTEL_EXPORTER_OTLP_TIMEOUT_DEFAULT)
}

fn build_otlp_http_client() -> Result<reqwest::blocking::Client, String> {
    let timeout = resolve_otlp_timeout();
    std::thread::Builder::new()
        .spawn(move || {
            reqwest::blocking::Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()
        })
        .map_err(|e| format!("failed to spawn thread for OTLP HTTP client: {e}"))?
        .join()
        .map_err(|_| "thread creating OTLP HTTP client panicked".to_string())?
        .map_err(|e| format!("failed to build OTLP HTTP client: {e}"))
}

fn init_telemetry_with_config(
    config: &OtelConfig,
    default_service_name: &str,
) -> Option<SdkTracerProvider> {
    if !config.protocol.eq_ignore_ascii_case("http/protobuf") {
        // stderr only: stdout is the MCP stdio transport.
        eprintln!(
            "Warning: unsupported OTLP trace protocol '{}'; only 'http/protobuf' is compiled in, attempting HTTP/protobuf export",
            config.protocol
        );
    }

    global::set_text_map_propagator(TextMapCompositePropagator::new(vec![
        Box::new(TraceContextPropagator::new()),
        Box::new(BaggagePropagator::new()),
    ]));

    let http_client = match build_otlp_http_client() {
        Ok(client) => client,
        Err(e) => {
            let display_endpoint = crate::remote::sanitize_url_for_log(&config.endpoint);
            eprintln!(
                "Warning: failed to initialize OTLP span exporter for {display_endpoint}: {e}"
            );
            return None;
        }
    };

    let exporter = match opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_http_client(http_client)
        .with_endpoint(config.endpoint.clone())
        .with_headers(config.headers.clone())
        .build()
    {
        Ok(exporter) => exporter,
        Err(e) => {
            let display_endpoint = crate::remote::sanitize_url_for_log(&config.endpoint);
            eprintln!(
                "Warning: failed to initialize OTLP span exporter for {display_endpoint}: {e}"
            );
            return None;
        }
    };

    let resource_attrs = resource_attributes_with_service(config, default_service_name);

    let provider = SdkTracerProvider::builder()
        .with_sampler(opentelemetry_sdk::trace::Sampler::AlwaysOn)
        .with_batch_exporter(exporter)
        .with_resource(Resource::builder().with_attributes(resource_attrs).build())
        .build();

    opentelemetry::global::set_tracer_provider(provider.clone());

    Some(provider)
}

pub fn init_telemetry() -> Option<SdkTracerProvider> {
    init_telemetry_with_service("mem-mcp")
}

#[cfg(test)]
pub(crate) static GLOBAL_OTEL_TEST_MUTEX: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cf_access::{EnvGuard, ENV_TEST_LOCK};
    use std::collections::HashMap;
    use std::env;

    #[test]
    fn test_resource_attributes_default_academicops() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&[
            "PHOENIX_PROJECT",
            "OPENINFERENCE_PROJECT_NAME",
            "OTEL_SERVICE_NAME",
        ]);
        env::remove_var("PHOENIX_PROJECT");
        env::remove_var("OPENINFERENCE_PROJECT_NAME");
        env::remove_var("OTEL_SERVICE_NAME");

        let config = OtelConfig {
            endpoint: "http://localhost:4318".to_string(),
            protocol: "http/protobuf".to_string(),
            task_id: None,
            project_name: None,
            headers: HashMap::new(),
        };

        let attrs = resource_attributes(&config);
        let map: HashMap<String, String> = attrs
            .into_iter()
            .map(|kv| (kv.key.as_str().to_string(), kv.value.to_string()))
            .collect();

        assert_eq!(
            map.get("openinference.project.name").map(String::as_str),
            Some("academicOps")
        );
        assert_eq!(
            map.get("project.name").map(String::as_str),
            Some("academicOps")
        );
        assert_eq!(map.get("service.name").map(String::as_str), Some("mem-mcp"));
    }

    #[test]
    fn test_resource_attributes_with_configured_project() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let config = OtelConfig {
            endpoint: "http://localhost:4318".to_string(),
            protocol: "http/protobuf".to_string(),
            task_id: None,
            project_name: Some("my_custom_project".to_string()),
            headers: HashMap::new(),
        };

        let attrs = resource_attributes(&config);
        let map: HashMap<String, String> = attrs
            .into_iter()
            .map(|kv| (kv.key.as_str().to_string(), kv.value.to_string()))
            .collect();

        assert_eq!(
            map.get("openinference.project.name").map(String::as_str),
            Some("my_custom_project")
        );
        assert_eq!(
            map.get("project.name").map(String::as_str),
            Some("my_custom_project")
        );
    }

    #[tokio::test]
    async fn test_init_telemetry_uses_always_on_sampler_for_unsampled_parent() {
        use opentelemetry::propagation::TextMapPropagator;
        use opentelemetry::trace::{Span, Tracer, TracerProvider};
        use opentelemetry_sdk::propagation::TraceContextPropagator;
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let _guard = GLOBAL_OTEL_TEST_MUTEX.lock().await;

        // Bind a tiny local HTTP sink so provider shutdown flushes immediately without timeout.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_srv = stop.clone();
        let sink = std::thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            while !stop_srv.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut buf = [0u8; 4096];
                        let _ = stream.read(&mut buf);
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let provider = {
            let _env_lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _env_guard = EnvGuard::capture(&[
                "GENAI_ENGINE_TRACE_ENDPOINT",
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                "OTEL_EXPORTER_OTLP_ENDPOINT",
                "CF_ACCESS_CLIENT_ID",
                "CF_ACCESS_CLIENT_SECRET",
            ]);
            env::remove_var("GENAI_ENGINE_TRACE_ENDPOINT");
            env::remove_var("OTEL_EXPORTER_OTLP_ENDPOINT");
            env::set_var(
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                format!("http://{addr}/v1/traces"),
            );
            init_telemetry().expect("init_telemetry should return provider")
        };

        let mut carrier = HashMap::new();
        carrier.insert(
            "traceparent".to_string(),
            "00-abcdef1234567890abcdef1234567890-1234567890abcdef-00".to_string(),
        );
        let parent_cx = TraceContextPropagator::new().extract(&carrier);

        let tracer = provider.tracer("mem");
        let mut span =
            tracer.build_with_context(tracer.span_builder("unsampled-parent-test"), &parent_cx);
        let recording = span.is_recording();
        span.end();

        let _ = provider.shutdown();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = sink.join();

        assert!(
            recording,
            "init_telemetry must configure Sampler::AlwaysOn so spans with -00 traceparent are recorded"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_init_telemetry_flushes_spans_to_mock_otlp_endpoint() {
        use opentelemetry::trace::{Span, Tracer, TracerProvider};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        };

        let _guard = GLOBAL_OTEL_TEST_MUTEX.lock().await;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let received: Arc<Mutex<Vec<(String, Vec<u8>)>>> = Arc::new(Mutex::new(Vec::new()));
        let received_srv = Arc::clone(&received);

        let sink = std::thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            while !stop_srv.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                        let mut raw = Vec::new();
                        let mut buf = [0u8; 4096];
                        let mut header_end = None;
                        while header_end.is_none() {
                            match stream.read(&mut buf) {
                                Ok(0) | Err(_) => break,
                                Ok(n) => {
                                    raw.extend_from_slice(&buf[..n]);
                                    header_end = raw.windows(4).position(|w| w == b"\r\n\r\n");
                                }
                            }
                        }
                        if let Some(hend) = header_end {
                            let body_start = hend + 4;
                            let header_str = String::from_utf8_lossy(&raw[..hend]).to_string();
                            let req_line = header_str.lines().next().unwrap_or("").to_string();
                            let content_len = header_str
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            while raw.len() < body_start + content_len {
                                match stream.read(&mut buf) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => raw.extend_from_slice(&buf[..n]),
                                }
                            }
                            let body =
                                raw[body_start..raw.len().min(body_start + content_len)].to_vec();
                            received_srv.lock().unwrap().push((req_line, body));
                            let _ = stream.write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                            let _ = stream.flush();
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let provider = {
            let _env_lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _env_guard = EnvGuard::capture(&[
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
            ]);
            for k in [
                "GENAI_ENGINE_TRACE_ENDPOINT",
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                "GENAI_ENGINE_TRACE_PROTOCOL",
                "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
                "OTEL_EXPORTER_OTLP_PROTOCOL",
                "OTEL_EXPORTER_OTLP_HEADERS",
                "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
                "CF_ACCESS_CLIENT_ID",
                "CF_ACCESS_CLIENT_SECRET",
            ] {
                env::remove_var(k);
            }
            env::set_var("OTEL_EXPORTER_OTLP_ENDPOINT", format!("http://{addr}"));
            init_telemetry().expect("init_telemetry should return provider")
        };

        let tracer = provider.tracer("mem");
        let mut span = tracer.start("hermetic-otlp-flush-test");
        span.end();

        let flush_res = provider.force_flush();
        let shutdown_res = provider.shutdown();
        drop(provider);

        stop.store(true, Ordering::Relaxed);
        let _ = sink.join();

        assert!(flush_res.is_ok(), "force_flush failed: {flush_res:?}");
        assert!(shutdown_res.is_ok(), "shutdown failed: {shutdown_res:?}");

        let reqs = received.lock().unwrap();
        assert!(
            reqs.iter().any(
                |(req_line, body)| req_line.starts_with("POST /v1/traces ") && !body.is_empty()
            ),
            "expected mock OTLP server to receive POST /v1/traces with non-empty body, got: {:?}",
            reqs.iter()
                .map(|(l, b)| (l.as_str(), b.len()))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_resource_attributes_with_service_and_task_id() {
        let _lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = EnvGuard::capture(&["OTEL_SERVICE_NAME"]);
        env::remove_var("OTEL_SERVICE_NAME");

        let config = OtelConfig {
            endpoint: "http://localhost:4318/v1/traces".to_string(),
            protocol: "http/protobuf".to_string(),
            task_id: Some("task-42".to_string()),
            project_name: Some("test_proj".to_string()),
            headers: HashMap::new(),
        };

        let attrs = resource_attributes_with_service(&config, "pkb-cli");
        let map: HashMap<String, String> = attrs
            .into_iter()
            .map(|kv| (kv.key.as_str().to_string(), kv.value.to_string()))
            .collect();
        assert_eq!(map.get("service.name").map(String::as_str), Some("pkb-cli"));
        assert_eq!(map.get("task.id").map(String::as_str), Some("task-42"));

        env::set_var("OTEL_SERVICE_NAME", "custom-svc");
        let attrs = resource_attributes_with_service(&config, "pkb-cli");
        let map: HashMap<String, String> = attrs
            .into_iter()
            .map(|kv| (kv.key.as_str().to_string(), kv.value.to_string()))
            .collect();
        assert_eq!(
            map.get("service.name").map(String::as_str),
            Some("custom-svc")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_init_telemetry_with_service_sends_cf_and_otlp_headers_on_wire() {
        use opentelemetry::trace::{TraceContextExt, Tracer, TracerProvider};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        };

        let _guard = GLOBAL_OTEL_TEST_MUTEX.lock().await;

        type CapturedReq = (String, HashMap<String, String>, Vec<u8>);
        let spawn_sink = || {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_srv = Arc::clone(&stop);
            let received: Arc<Mutex<Vec<CapturedReq>>> = Arc::new(Mutex::new(Vec::new()));
            let received_srv = Arc::clone(&received);

            let sink = std::thread::spawn(move || {
                let _ = listener.set_nonblocking(true);
                while !stop_srv.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ =
                                stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                            let mut raw = Vec::new();
                            let mut buf = [0u8; 4096];
                            let mut header_end = None;
                            while header_end.is_none() {
                                match stream.read(&mut buf) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => {
                                        raw.extend_from_slice(&buf[..n]);
                                        header_end = raw.windows(4).position(|w| w == b"\r\n\r\n");
                                    }
                                }
                            }
                            if let Some(hend) = header_end {
                                let body_start = hend + 4;
                                let header_str = String::from_utf8_lossy(&raw[..hend]).to_string();
                                let mut lines = header_str.lines();
                                let req_line = lines.next().unwrap_or("").to_string();
                                let mut headers = HashMap::new();
                                for line in lines {
                                    if let Some((k, v)) = line.split_once(':') {
                                        headers.insert(
                                            k.trim().to_ascii_lowercase(),
                                            v.trim().to_string(),
                                        );
                                    }
                                }
                                let content_len = headers
                                    .get("content-length")
                                    .and_then(|v| v.parse::<usize>().ok())
                                    .unwrap_or(0);
                                while raw.len() < body_start + content_len {
                                    match stream.read(&mut buf) {
                                        Ok(0) | Err(_) => break,
                                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                                    }
                                }
                                let body = raw[body_start..raw.len().min(body_start + content_len)]
                                    .to_vec();
                                received_srv.lock().unwrap().push((req_line, headers, body));
                                let _ = stream.write_all(
                                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                let _ = stream.flush();
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            });
            (addr, stop, received, sink)
        };

        // 1. Verify init_telemetry_with_config transmits CF Access headers on the wire.
        let (addr_explicit, stop_explicit, received_explicit, sink_explicit) = spawn_sink();
        let explicit_headers = HashMap::from([
            (
                "CF-Access-Client-Id".to_string(),
                "wire-client-id".to_string(),
            ),
            (
                "CF-Access-Client-Secret".to_string(),
                "wire-client-secret".to_string(),
            ),
            ("x-otlp-generic".to_string(), "from-generic".to_string()),
            ("X-Override".to_string(), "from-traces".to_string()),
            ("x-encoded".to_string(), "hello world".to_string()),
        ]);
        let explicit_cfg = OtelConfig {
            endpoint: format!("http://{addr_explicit}/v1/traces"),
            protocol: "http/protobuf".to_string(),
            task_id: None,
            project_name: Some("test_proj".to_string()),
            headers: explicit_headers,
        };
        let provider = {
            let _env_lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _env_guard = EnvGuard::capture(&["OTEL_SERVICE_NAME"]);
            env::remove_var("OTEL_SERVICE_NAME");
            init_telemetry_with_config(&explicit_cfg, "pkb-cli")
                .expect("init_telemetry_with_config should return provider")
        };

        let tracer = provider.tracer("mem");
        let span = tracer.start("wire-header-test");
        let cx = opentelemetry::Context::current_with_span(span);
        let mut injected = HashMap::new();
        global::get_text_map_propagator(|p| p.inject_context(&cx, &mut injected));
        assert!(
            injected.contains_key("traceparent"),
            "propagator must inject traceparent from active span, got: {injected:?}"
        );
        cx.span().end();

        let flush_res = provider.force_flush();
        let shutdown_res = provider.shutdown();
        drop(provider);
        stop_explicit.store(true, Ordering::Relaxed);
        let _ = sink_explicit.join();
        assert!(flush_res.is_ok(), "force_flush failed: {flush_res:?}");
        assert!(shutdown_res.is_ok(), "shutdown failed: {shutdown_res:?}");

        // 2. Verify init_telemetry_with_service against plaintext http:// does NOT send CF Access env vars.
        let (addr_http, stop_http, received_http, sink_http) = spawn_sink();
        let provider_http = {
            let _env_lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _env_guard = EnvGuard::capture(&[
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
                "OTEL_SERVICE_NAME",
            ]);
            for k in [
                "GENAI_ENGINE_TRACE_ENDPOINT",
                "OTEL_EXPORTER_OTLP_ENDPOINT",
                "GENAI_ENGINE_TRACE_PROTOCOL",
                "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
                "OTEL_EXPORTER_OTLP_PROTOCOL",
                "OTEL_SERVICE_NAME",
            ] {
                env::remove_var(k);
            }
            env::set_var(
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                format!("http://{addr_http}/v1/traces"),
            );
            env::set_var(
                "OTEL_EXPORTER_OTLP_HEADERS",
                "x-otlp-generic=from-generic,x-override=old",
            );
            env::set_var(
                "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
                "X-Override=from-traces,x-encoded=hello%20world",
            );
            env::set_var("CF_ACCESS_CLIENT_ID", "env-client-id-must-not-leak");
            env::set_var("CF_ACCESS_CLIENT_SECRET", "env-client-secret-must-not-leak");
            init_telemetry_with_service("pkb-cli")
                .expect("init_telemetry_with_service should return provider")
        };

        let tracer_http = provider_http.tracer("mem");
        let span_http = tracer_http.start("wire-http-no-cf-test");
        let cx_http = opentelemetry::Context::current_with_span(span_http);
        cx_http.span().end();
        let flush_http = provider_http.force_flush();
        let shutdown_http = provider_http.shutdown();
        drop(provider_http);

        stop_http.store(true, Ordering::Relaxed);
        let _ = sink_http.join();

        assert!(flush_http.is_ok(), "force_flush failed: {flush_http:?}");
        assert!(shutdown_http.is_ok(), "shutdown failed: {shutdown_http:?}");

        let explicit_reqs = received_explicit.lock().unwrap();
        let (_, headers_explicit, body_explicit) = explicit_reqs
            .iter()
            .find(|(req_line, _, body)| {
                req_line.starts_with("POST /v1/traces ")
                    && body
                        .windows(b"wire-header-test".len())
                        .any(|w| w == b"wire-header-test")
            })
            .expect("expected POST /v1/traces containing wire-header-test");
        assert_eq!(
            headers_explicit
                .get("cf-access-client-id")
                .map(String::as_str),
            Some("wire-client-id")
        );
        assert_eq!(
            headers_explicit
                .get("cf-access-client-secret")
                .map(String::as_str),
            Some("wire-client-secret")
        );
        assert_eq!(
            headers_explicit.get("x-otlp-generic").map(String::as_str),
            Some("from-generic")
        );
        assert_eq!(
            headers_explicit.get("x-override").map(String::as_str),
            Some("from-traces")
        );
        assert_eq!(
            headers_explicit.get("x-encoded").map(String::as_str),
            Some("hello world")
        );
        assert!(
            body_explicit
                .windows(b"pkb-cli".len())
                .any(|w| w == b"pkb-cli"),
            "expected exported OTLP payload to contain service.name=pkb-cli"
        );

        let http_reqs = received_http.lock().unwrap();
        let (_, headers_http, _) = http_reqs
            .iter()
            .find(|(req_line, _, body)| {
                req_line.starts_with("POST /v1/traces ")
                    && body
                        .windows(b"wire-http-no-cf-test".len())
                        .any(|w| w == b"wire-http-no-cf-test")
            })
            .expect("expected POST /v1/traces containing wire-http-no-cf-test");
        assert!(
            !headers_http.contains_key("cf-access-client-id"),
            "CF-Access-Client-Id must NOT be sent over plaintext HTTP"
        );
        assert!(
            !headers_http.contains_key("cf-access-client-secret"),
            "CF-Access-Client-Secret must NOT be sent over plaintext HTTP"
        );
        assert_eq!(
            headers_http.get("x-otlp-generic").map(String::as_str),
            Some("from-generic")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn test_otlp_exporter_does_not_follow_redirects_or_leak_cf_access_headers() {
        use opentelemetry::trace::{Span, Tracer, TracerProvider};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        };

        let _guard = GLOBAL_OTEL_TEST_MUTEX.lock().await;

        type CapturedReq = (String, HashMap<String, String>);
        let spawn_server = |response: String| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_srv = Arc::clone(&stop);
            let received: Arc<Mutex<Vec<CapturedReq>>> = Arc::new(Mutex::new(Vec::new()));
            let received_srv = Arc::clone(&received);

            let handle = std::thread::spawn(move || {
                let _ = listener.set_nonblocking(true);
                while !stop_srv.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ =
                                stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                            let mut raw = Vec::new();
                            let mut buf = [0u8; 4096];
                            let mut header_end = None;
                            while header_end.is_none() {
                                match stream.read(&mut buf) {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => {
                                        raw.extend_from_slice(&buf[..n]);
                                        header_end = raw.windows(4).position(|w| w == b"\r\n\r\n");
                                    }
                                }
                            }
                            if let Some(hend) = header_end {
                                let body_start = hend + 4;
                                let header_str = String::from_utf8_lossy(&raw[..hend]).to_string();
                                let mut lines = header_str.lines();
                                let req_line = lines.next().unwrap_or("").to_string();
                                let mut headers = HashMap::new();
                                for line in lines {
                                    if let Some((k, v)) = line.split_once(':') {
                                        headers.insert(
                                            k.trim().to_ascii_lowercase(),
                                            v.trim().to_string(),
                                        );
                                    }
                                }
                                let content_len = headers
                                    .get("content-length")
                                    .and_then(|v| v.parse::<usize>().ok())
                                    .unwrap_or(0);
                                while raw.len() < body_start + content_len {
                                    match stream.read(&mut buf) {
                                        Ok(0) | Err(_) => break,
                                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                                    }
                                }
                                received_srv.lock().unwrap().push((req_line, headers));
                                let _ = stream.write_all(response.as_bytes());
                                let _ = stream.flush();
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
            });
            (addr, stop, received, handle)
        };

        let (target_addr, stop_target, target_reqs, target_handle) = spawn_server(
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
        );
        let (redirect_addr, stop_redirect, redirect_reqs, redirect_handle) = spawn_server(format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target_addr}/stolen/v1/traces\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ));

        let cfg = OtelConfig {
            endpoint: format!("http://{redirect_addr}/v1/traces"),
            protocol: "http/protobuf".to_string(),
            task_id: None,
            project_name: Some("test_proj".to_string()),
            headers: HashMap::from([
                (
                    "CF-Access-Client-Id".to_string(),
                    "redirect-test-id".to_string(),
                ),
                (
                    "CF-Access-Client-Secret".to_string(),
                    "redirect-test-secret".to_string(),
                ),
            ]),
        };

        let provider = {
            let _env_lock = ENV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let _env_guard = EnvGuard::capture(&["OTEL_SERVICE_NAME"]);
            env::remove_var("OTEL_SERVICE_NAME");
            init_telemetry_with_config(&cfg, "pkb-cli")
                .expect("init_telemetry_with_config should return provider")
        };

        let tracer = provider.tracer("mem");
        let mut span = tracer.start("otlp-no-redirect-test");
        span.end();

        let _ = provider.force_flush();
        let _ = provider.shutdown();
        drop(provider);

        stop_redirect.store(true, Ordering::Relaxed);
        stop_target.store(true, Ordering::Relaxed);
        let _ = redirect_handle.join();
        let _ = target_handle.join();

        let initial_reqs = redirect_reqs.lock().unwrap();
        assert!(
            initial_reqs
                .iter()
                .any(|(req_line, headers)| req_line.starts_with("POST /v1/traces ")
                    && headers.get("cf-access-client-id").map(String::as_str)
                        == Some("redirect-test-id")
                    && headers.get("cf-access-client-secret").map(String::as_str)
                        == Some("redirect-test-secret")),
            "expected initial POST /v1/traces with CF Access headers at redirect server, got: {initial_reqs:?}"
        );

        let redirected_reqs = target_reqs.lock().unwrap();
        assert!(
            redirected_reqs.is_empty(),
            "OTLP exporter must NOT follow 307 redirects or forward headers to target, got: {redirected_reqs:?}"
        );
    }
}
