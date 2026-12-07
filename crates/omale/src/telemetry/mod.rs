//! The process's tracing subscriber and its optional OpenTelemetry export.
//!
//! Logs go to stderr because stdout is an op's output. OTLP export is
//! configured by the standard `OTEL_*` variables only; without an endpoint no
//! request leaves the process. Spans never record a raw path, query string or
//! payload, since those can carry ids and personal data.

use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Keeps the exporters alive; dropping it flushes and shuts them down. Hold
/// it for the life of `main`.
#[must_use = "dropping the guard shuts the exporters down"]
pub struct Guard {
    #[cfg(feature = "otel")]
    otel: Option<otel::Providers>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        #[cfg(feature = "otel")]
        if let Some(p) = self.otel.take() {
            p.shutdown();
        }
    }
}

/// Install the process-wide subscriber: stderr logs filtered by `RUST_LOG`
/// (default `info`), plus OTLP export of spans and log events when an OTLP
/// endpoint is configured. Fails when a global subscriber is already set or
/// the OTLP configuration is unusable (a gRPC protocol, a bad endpoint).
pub fn init() -> anyhow::Result<Guard> {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let fmt = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
    let registry = tracing_subscriber::registry().with(filter).with(fmt);

    #[cfg(feature = "otel")]
    {
        let providers = otel::Providers::from_env()?;
        let (traces, logs) = match &providers {
            Some(p) => (p.trace_layer(), p.log_layer()),
            None => (None, None),
        };
        registry.with(traces).with(logs).try_init()?;
        if let Some(p) = &providers {
            tracing::info!(traces = p.traces(), logs = p.logs(), "OTLP export on");
        }
        Ok(Guard { otel: providers })
    }
    #[cfg(not(feature = "otel"))]
    {
        registry.try_init()?;
        if let Some(var) = endpoint_without_export(|k| std::env::var(k).ok()) {
            tracing::warn!(
                "{var} is set, but this binary was built without omale's `otel` feature: \
                 no spans or logs are exported"
            );
        }
        Ok(Guard {})
    }
}

/// An OTLP endpoint is a request for export; a binary that cannot export must
/// say so rather than leave its operator waiting for traces that never come.
#[cfg_attr(all(feature = "otel", not(test)), allow(dead_code))]
fn endpoint_without_export(env: impl Fn(&str) -> Option<String>) -> Option<&'static str> {
    [
        "OTEL_EXPORTER_OTLP_ENDPOINT",
        "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
        "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT",
    ]
    .into_iter()
    .find(|k| env(k).is_some_and(|v| !v.trim().is_empty()))
}

/// The W3C `traceparent` of `span`, when it is part of an exported (or
/// captured) trace.
pub(crate) fn traceparent_of(span: &tracing::Span) -> Option<String> {
    #[cfg(feature = "otel")]
    {
        otel::traceparent_of(span)
    }
    #[cfg(not(feature = "otel"))]
    {
        let _ = span;
        None
    }
}

/// Make `span` a child of the remote span named by `traceparent` (a stored
/// or wire value). A malformed value leaves `span` where it is.
pub(crate) fn set_parent(span: &tracing::Span, traceparent: Option<&str>) {
    #[cfg(feature = "otel")]
    if let Some(tp) = traceparent {
        otel::set_parent(span, |key| (key == "traceparent").then(|| tp.to_string()));
    }
    #[cfg(not(feature = "otel"))]
    let _ = (span, traceparent);
}

/// Outside the auth chain: 401s are traced too. Named by the matched route
/// template: the raw path can carry ids, the template cannot. Inner layers
/// fill `omale.module`, `user.id` and `omale.org`.
pub(crate) async fn http_span_mw(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use tracing::field::Empty;
    use tracing::Instrument;

    let route = req
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|p| p.as_str().to_string());
    let listener = match req.extensions().get::<crate::tenancy::Listener>() {
        Some(crate::tenancy::Listener::Operator) => "operator",
        _ => "app",
    };
    let method = req.method().as_str().to_string();
    let name = match &route {
        Some(r) => format!("{method} {r}"),
        None => method.clone(),
    };
    let span = tracing::info_span!(
        "http.request",
        otel.name = %name,
        otel.kind = "server",
        otel.status_code = Empty,
        http.request.method = %method,
        http.route = route.as_deref().unwrap_or(""),
        http.response.status_code = Empty,
        omale.listener = listener,
        omale.module = Empty,
        omale.org = Empty,
        user.id = Empty,
    );
    #[cfg(feature = "otel")]
    {
        let headers = req.headers();
        otel::set_parent(&span, |key| {
            headers
                .get(key)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        });
    }
    async move {
        let res = next.run(req).await;
        let span = tracing::Span::current();
        span.record("http.response.status_code", res.status().as_u16());
        if res.status().is_server_error() {
            span.record("otel.status_code", "ERROR");
        }
        res
    }
    .instrument(span)
    .await
}

/// From `BEGIN` to commit, rollback or drop; the statements inside are not
/// spans of their own. `omale.outcome` is absent when the transaction was
/// dropped.
pub(crate) fn db_transaction_span(module: &'static str, pool: &sqlx::PgPool) -> tracing::Span {
    use tracing::field::Empty;
    let opts = pool.connect_options();
    tracing::info_span!(
        "db.transaction",
        otel.name = %format!("transaction {module}"),
        otel.kind = "client",
        otel.status_code = Empty,
        db.system.name = "postgresql",
        db.operation.name = "transaction",
        db.namespace = opts.get_database().unwrap_or_default(),
        server.address = opts.get_host(),
        server.port = opts.get_port(),
        omale.module = module,
        omale.outcome = Empty,
    )
}

/// One outbound HTTP call as a client span. `send` receives the W3C
/// `traceparent` to put in the request's headers: an instrumented peer
/// continues the trace. `peer` names the remote service
/// (`service.peer.name`). The query string is never recorded, since it can
/// carry personal data. A status ≥ 400 or a transport error marks the span
/// as an error.
pub async fn http_call<T, E, Fut>(
    peer: &str,
    method: &str,
    url: &str,
    send: impl FnOnce(Option<String>) -> Fut,
    status: impl FnOnce(&T) -> u16,
) -> Result<T, E>
where
    Fut: std::future::Future<Output = Result<T, E>>,
{
    use tracing::field::Empty;
    use tracing::Instrument;

    let uri = url.parse::<http::Uri>().ok();
    let host = uri.as_ref().and_then(|u| u.host()).unwrap_or_default();
    let scheme = uri
        .as_ref()
        .and_then(|u| u.scheme_str())
        .unwrap_or_default();
    let port = uri.as_ref().and_then(|u| u.port_u16()).or(match scheme {
        "https" => Some(443),
        "http" => Some(80),
        _ => None,
    });
    let span = tracing::info_span!(
        "http.client",
        otel.name = %format!("{method} {peer}"),
        otel.kind = "client",
        otel.status_code = Empty,
        http.request.method = method,
        http.response.status_code = Empty,
        server.address = host,
        server.port = port,
        url.scheme = scheme,
        url.path = uri.as_ref().map(|u| u.path()).unwrap_or_default(),
        service.peer.name = peer,
    );
    let traceparent = traceparent_of(&span);
    let res = send(traceparent).instrument(span.clone()).await;
    match &res {
        Ok(r) => {
            let code = status(r);
            span.record("http.response.status_code", code);
            if code >= 400 {
                span.record("otel.status_code", "ERROR");
            }
        }
        Err(_) => {
            span.record("otel.status_code", "ERROR");
        }
    }
    res
}

/// Record a field on the current span (a no-op when the current span does
/// not declare it).
pub(crate) fn record(field: &'static str, value: &str) {
    tracing::Span::current().record(field, value);
}

#[cfg(feature = "otel")]
pub(crate) mod otel;

#[cfg(test)]
mod tests {
    use super::endpoint_without_export;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            vars.iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn an_endpoint_without_the_otel_feature_is_named() {
        assert_eq!(endpoint_without_export(env(&[])), None);
        assert_eq!(
            endpoint_without_export(env(&[("OTEL_EXPORTER_OTLP_ENDPOINT", " ")])),
            None
        );
        assert_eq!(
            endpoint_without_export(env(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c:4318")])),
            Some("OTEL_EXPORTER_OTLP_ENDPOINT")
        );
        assert_eq!(
            endpoint_without_export(env(&[(
                "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT",
                "http://c:4318/v1/logs"
            )])),
            Some("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT")
        );
    }
}
