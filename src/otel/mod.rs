use opentelemetry_otlp::{WithExportConfig, WithHttpConfig};
pub mod config;
pub mod client_context;
pub mod call_metrics;

use opentelemetry::{global, KeyValue};
use opentelemetry_sdk::{
    trace::SdkTracerProvider,
    Resource,
};


use std::env;
use config::OtelConfig;
use opentelemetry::propagation::TextMapCompositePropagator;
use opentelemetry_sdk::propagation::{BaggagePropagator, TraceContextPropagator};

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

        assert_eq!(map.get("openinference.project.name").map(String::as_str), Some("academicOps"));
        assert_eq!(map.get("project.name").map(String::as_str), Some("academicOps"));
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

        assert_eq!(map.get("openinference.project.name").map(String::as_str), Some("my_custom_project"));
        assert_eq!(map.get("project.name").map(String::as_str), Some("my_custom_project"));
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

        env::set_var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", format!("http://{addr}/v1/traces"));
        let provider = init_telemetry().expect("init_telemetry should return provider");
        env::remove_var("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT");

        let mut carrier = HashMap::new();
        carrier.insert(
            "traceparent".to_string(),
            "00-abcdef1234567890abcdef1234567890-1234567890abcdef-00".to_string(),
        );
        let parent_cx = TraceContextPropagator::new().extract(&carrier);

        let tracer = provider.tracer("mem");
        let mut span = tracer.build_with_context(tracer.span_builder("unsampled-parent-test"), &parent_cx);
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
}
