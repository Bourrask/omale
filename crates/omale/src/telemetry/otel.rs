use opentelemetry::propagation::{Injector, TextMapPropagator};
use opentelemetry::trace::{TraceContextExt, TracerProvider as _};
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::SdkTracerProvider;
use opentelemetry_sdk::Resource;
use tracing_opentelemetry::OpenTelemetrySpanExt;
use tracing_subscriber::Layer;

/// Either signal can be off (no endpoint for it, or its `OTEL_*_EXPORTER=none`).
pub(crate) struct Providers {
    tracer: Option<SdkTracerProvider>,
    logger: Option<SdkLoggerProvider>,
}

/// Excludes the exporter's own stack (its HTTP client logs through `tracing`
/// too: exporting that would feed the exporter itself) and aide, which
/// spans every route it documents at boot.
fn exported(meta: &tracing::Metadata<'_>) -> bool {
    let krate = meta.target().split("::").next().unwrap_or_default();
    !["opentelemetry", "hyper", "reqwest", "h2", "rustls", "aide"]
        .iter()
        .any(|p| {
            krate
                .strip_prefix(p)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
        })
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// A signal exports when the generic or its own endpoint is set and its
/// exporter selector is not `none`.
fn signal_on(signal: &str) -> bool {
    let upper = signal.to_ascii_uppercase();
    let endpoint = env("OTEL_EXPORTER_OTLP_ENDPOINT").is_some()
        || env(&format!("OTEL_EXPORTER_OTLP_{upper}_ENDPOINT")).is_some();
    let disabled = env(&format!("OTEL_{upper}_EXPORTER")).is_some_and(|v| v == "none");
    endpoint && !disabled
}

impl Providers {
    pub(crate) fn from_env() -> anyhow::Result<Option<Self>> {
        if env("OTEL_SDK_DISABLED").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
            return Ok(None);
        }
        let (traces, logs) = (signal_on("traces"), signal_on("logs"));
        if !traces && !logs {
            return Ok(None);
        }
        for key in [
            "OTEL_EXPORTER_OTLP_PROTOCOL",
            "OTEL_EXPORTER_OTLP_TRACES_PROTOCOL",
            "OTEL_EXPORTER_OTLP_LOGS_PROTOCOL",
        ] {
            if let Some(p) = env(key) {
                anyhow::ensure!(
                    p == "http/protobuf",
                    "{key}={p}: omale exports OTLP over http/protobuf only (port 4318)"
                );
            }
        }
        // The exporter's reqwest client takes rustls's process default
        // provider; ring, like sqlx. Already installed is fine.
        let _ = rustls::crypto::ring::default_provider().install_default();

        let resource = resource();
        let tracer = if traces {
            let exporter = opentelemetry_otlp::SpanExporter::builder()
                .with_http()
                .build()?;
            Some(
                SdkTracerProvider::builder()
                    .with_batch_exporter(exporter)
                    .with_resource(resource.clone())
                    .build(),
            )
        } else {
            None
        };
        let logger = if logs {
            let exporter = opentelemetry_otlp::LogExporter::builder()
                .with_http()
                .build()?;
            Some(
                SdkLoggerProvider::builder()
                    .with_batch_exporter(exporter)
                    .with_resource(resource)
                    .build(),
            )
        } else {
            None
        };
        Ok(Some(Self { tracer, logger }))
    }

    pub(crate) fn traces(&self) -> bool {
        self.tracer.is_some()
    }

    pub(crate) fn logs(&self) -> bool {
        self.logger.is_some()
    }

    pub(crate) fn trace_layer<S>(&self) -> Option<impl Layer<S>>
    where
        S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    {
        self.tracer.as_ref().map(|p| {
            tracing_opentelemetry::layer()
                .with_tracer(p.tracer("omale"))
                .with_tracked_inactivity(false)
                .with_filter(tracing_subscriber::filter::filter_fn(exported))
        })
    }

    pub(crate) fn log_layer<S>(&self) -> Option<impl Layer<S>>
    where
        S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    {
        self.logger.as_ref().map(|p| {
            opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new(p)
                .with_filter(tracing_subscriber::filter::filter_fn(exported))
        })
    }

    pub(crate) fn shutdown(self) {
        if let Some(t) = self.tracer {
            if let Err(e) = t.shutdown() {
                eprintln!("OTLP trace exporter shutdown: {e}");
            }
        }
        if let Some(l) = self.logger {
            if let Err(e) = l.shutdown() {
                eprintln!("OTLP log exporter shutdown: {e}");
            }
        }
    }
}

/// Without a service name, the executable's name rather than the SDK's
/// `unknown_service`.
fn resource() -> Resource {
    let builder = Resource::builder();
    if env("OTEL_SERVICE_NAME").is_some()
        || env("OTEL_RESOURCE_ATTRIBUTES").is_some_and(|a| a.contains("service.name="))
    {
        return builder.build();
    }
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "omale".to_string());
    builder.with_service_name(exe).build()
}

struct One(Option<String>);

impl Injector for One {
    fn set(&mut self, key: &str, value: String) {
        if key == "traceparent" {
            self.0 = Some(value);
        }
    }
}

pub(crate) fn traceparent_of(span: &tracing::Span) -> Option<String> {
    let cx = span.context();
    if !cx.span().span_context().is_valid() {
        return None;
    }
    let mut one = One(None);
    TraceContextPropagator::new().inject_context(&cx, &mut one);
    one.0
}

/// Parent `span` on the remote context `lookup` yields (`traceparent`,
/// optional `tracestate`). Invalid or absent → unchanged.
pub(crate) fn set_parent(span: &tracing::Span, lookup: impl Fn(&str) -> Option<String>) {
    let carrier: std::collections::HashMap<String, String> = ["traceparent", "tracestate"]
        .into_iter()
        .filter_map(|k| lookup(k).map(|v| (k.to_string(), v)))
        .collect();
    if !carrier.contains_key("traceparent") {
        return;
    }
    let cx = TraceContextPropagator::new().extract(&carrier);
    if cx.span().span_context().is_valid() {
        let _ = span.set_parent(cx);
    }
}
