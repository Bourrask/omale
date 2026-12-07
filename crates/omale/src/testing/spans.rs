//! Span capture (feature `otel`): what the host traces, in memory.

use std::sync::OnceLock;
/// One finished span as the OTLP exporter would have sent it.
#[cfg(feature = "otel")]
#[derive(Debug, Clone)]
pub struct CapturedSpan {
    /// The exported span name (`otel.name`, e.g. `POST /scribe/note`).
    pub name: String,
    /// `server`, `producer`, `consumer`, `internal`, `client`.
    pub kind: &'static str,
    pub trace_id: String,
    pub span_id: String,
    /// `None` for a root span.
    pub parent_span_id: Option<String>,
    pub attributes: std::collections::BTreeMap<String, String>,
    /// Status `Error`.
    pub error: bool,
}

/// Routes the current thread's spans into an in-memory exporter until
/// dropped, through the same OpenTelemetry layer `telemetry::init` installs.
/// Thread-local (a scoped default subscriber): use it on a current-thread
/// test runtime, and drive delivery with `drain()`, not background relays.
#[cfg(feature = "otel")]
pub struct TraceCapture {
    provider: opentelemetry_sdk::trace::SdkTracerProvider,
    exporter: opentelemetry_sdk::trace::InMemorySpanExporter,
    _default: tracing::subscriber::DefaultGuard,
}

#[cfg(feature = "otel")]
pub fn capture_traces() -> TraceCapture {
    use opentelemetry::trace::TracerProvider as _;
    use tracing_subscriber::layer::SubscriberExt;

    // While exactly one dispatcher is registered, tracing-core computes a
    // new callsite's interest from the *registering thread's* default alone:
    // a callsite first hit on another test thread would cache "never" for
    // this one. A second, permanent dispatcher makes it consult them all.
    static WITNESS: OnceLock<tracing::Dispatch> = OnceLock::new();
    WITNESS.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));

    let exporter = opentelemetry_sdk::trace::InMemorySpanExporter::default();
    let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let subscriber = tracing_subscriber::registry().with(
        tracing_opentelemetry::layer()
            .with_tracer(provider.tracer("omale-test"))
            .with_tracked_inactivity(false),
    );
    TraceCapture {
        provider,
        exporter,
        _default: tracing::subscriber::set_default(subscriber),
    }
}

#[cfg(feature = "otel")]
impl TraceCapture {
    /// Every span finished so far, in finish order.
    pub fn spans(&self) -> Vec<CapturedSpan> {
        use opentelemetry::trace::{SpanId, SpanKind, Status};

        let _ = self.provider.force_flush();
        self.exporter
            .get_finished_spans()
            .unwrap_or_default()
            .into_iter()
            .map(|s| CapturedSpan {
                name: s.name.to_string(),
                kind: match s.span_kind {
                    SpanKind::Server => "server",
                    SpanKind::Producer => "producer",
                    SpanKind::Consumer => "consumer",
                    SpanKind::Client => "client",
                    SpanKind::Internal => "internal",
                },
                trace_id: s.span_context.trace_id().to_string(),
                span_id: s.span_context.span_id().to_string(),
                parent_span_id: (s.parent_span_id != SpanId::INVALID)
                    .then(|| s.parent_span_id.to_string()),
                attributes: s
                    .attributes
                    .iter()
                    .map(|kv| (kv.key.to_string(), kv.value.to_string()))
                    .collect(),
                error: matches!(s.status, Status::Error { .. }),
            })
            .collect()
    }

    /// The finished spans whose name is `name`.
    pub fn named(&self, name: &str) -> Vec<CapturedSpan> {
        self.spans()
            .into_iter()
            .filter(|s| s.name == name)
            .collect()
    }
}
