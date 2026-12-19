use opentelemetry_otlp::{WithExportConfig, WithHttpConfig};
pub mod call_metrics;
pub mod client_context;
pub mod config;

use opentelemetry::{global, KeyValue};
use opentelemetry_sdk::{trace::SdkTracerProvider, Resource};

use config::OtelConfig;
use opentelemetry::propagation::TextMapCompositePropagator;
use opentelemetry_sdk::propagation::{BaggagePropagator, TraceContextPropagator};
use std::env;

pub fn resource_attributes(config: &OtelConfig) -> Vec<KeyValue> {
    let service_name = env::var("OTEL_SERVICE_NAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "mem-mcp".to_string());

    let project_name = config
        .project_name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(OtelConfig::resolve_project_name);

    vec![
        KeyValue::new("service.name", service_name),
        KeyValue::new("openinference.project.name", project_name.clone()),
        KeyValue::new("project.name", project_name),
    ]
}

pub fn init_telemetry() -> Option<SdkTracerProvider> {
    let config = OtelConfig::from_env()?;

    global::set_text_map_propagator(TextMapCompositePropagator::new(vec![
        Box::new(TraceContextPropagator::new()),
        Box::new(BaggagePropagator::new()),
    ]));

    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(config.endpoint.clone())
        .with_headers(config.headers.clone())
        .build()
        .ok()?;

    let resource_attrs = resource_attributes(&config);

    let provider = SdkTracerProvider::builder()
        .with_sampler(opentelemetry_sdk::trace::Sampler::AlwaysOn)
        .with_batch_exporter(exporter)
        .with_resource(Resource::builder().with_attributes(resource_attrs).build())
        .build();

    opentelemetry::global::set_tracer_provider(provider.clone());

    Some(provider)
}

#[cfg(test)]
pub(crate) static GLOBAL_OTEL_TEST_MUTEX: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn test_resource_attributes_default_academicops() {
        let _guard = GLOBAL_OTEL_TEST_MUTEX.blocking_lock();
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
        let _guard = GLOBAL_OTEL_TEST_MUTEX.blocking_lock();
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

        env::set_var(
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
            format!("http://{addr}/v1/traces"),
        );
        let provider = init_telemetry().expect("init_telemetry should return provider");
        env::remove_var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT");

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

        struct EnvRestore(Vec<(&'static str, Option<String>)>);
        impl EnvRestore {
            fn clear_and_set(keys_to_clear: &[&'static str], set: (&'static str, String)) -> Self {
                let mut saved = Vec::with_capacity(keys_to_clear.len() + 1);
                for &k in keys_to_clear {
                    saved.push((k, env::var(k).ok()));
                    env::remove_var(k);
                }
                saved.push((set.0, env::var(set.0).ok()));
                env::set_var(set.0, set.1);
                Self(saved)
            }
        }
        impl Drop for EnvRestore {
            fn drop(&mut self) {
                for (k, v) in self.0.drain(..).rev() {
                    match v {
                        Some(val) => env::set_var(k, val),
                        None => env::remove_var(k),
                    }
                }
            }
        }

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

        let _env_guard = EnvRestore::clear_and_set(
            &[
                "GENAI_ENGINE_TRACE_ENDPOINT",
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                "GENAI_ENGINE_TRACE_PROTOCOL",
                "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
                "OTEL_EXPORTER_OTLP_PROTOCOL",
                "CF_ACCESS_CLIENT_ID",
                "CF_ACCESS_CLIENT_SECRET",
            ],
            ("OTEL_EXPORTER_OTLP_ENDPOINT", format!("http://{addr}")),
        );

        let provider = init_telemetry().expect("init_telemetry should return provider");
        drop(_env_guard);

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
}
