use std::time::Instant;

use super::{HostMetrics, CONTENT_TYPE, METRICS_PATH};

#[derive(Clone)]
pub(crate) struct HttpMetrics {
    pub(crate) metrics: HostMetrics,
    pub(crate) module: &'static str,
}

/// The `method` label: the standard methods by name, anything else (a
/// client can send any token) as `other`, which keeps the series bounded.
fn method_label(m: &http::Method) -> &'static str {
    match *m {
        http::Method::GET => "GET",
        http::Method::HEAD => "HEAD",
        http::Method::POST => "POST",
        http::Method::PUT => "PUT",
        http::Method::PATCH => "PATCH",
        http::Method::DELETE => "DELETE",
        http::Method::OPTIONS => "OPTIONS",
        _ => "other",
    }
}

/// Labelled with the matched route template (`/mail/messages/{id}`), never
/// the raw path: ids in paths cannot blow up the series count.
pub(crate) async fn http_mw(
    axum::extract::State(st): axum::extract::State<HttpMetrics>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let started = Instant::now();
    let route = req
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map_or_else(|| "unmatched".to_string(), |p| p.as_str().to_string());
    let listener = match req.extensions().get::<crate::tenancy::Listener>() {
        Some(crate::tenancy::Listener::Operator) => "operator",
        _ => "app",
    };
    let method = method_label(req.method()).to_string();
    crate::telemetry::record("omale.module", st.module);
    let res = next.run(req).await;
    st.metrics.http(
        vec![
            ("module".to_string(), st.module.to_string()),
            ("listener".to_string(), listener.to_string()),
            ("method".to_string(), method),
            ("route".to_string(), route),
        ],
        res.status().as_u16(),
        started.elapsed(),
    );
    res
}

/// Outside the auth chain: a scraper carries no session. The bearer token is
/// compared in constant time, which defeats guessing it byte by byte.
pub(crate) fn metrics_routes(metrics: HostMetrics) -> axum::Router {
    axum::Router::new().route(
        METRICS_PATH,
        axum::routing::get(move |headers: http::HeaderMap| {
            let metrics = metrics.clone();
            async move {
                use axum::response::IntoResponse;
                if let Some(Some(token)) = metrics.inner.token.get() {
                    let given = headers
                        .get(http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.strip_prefix("Bearer "))
                        .unwrap_or("");
                    if !constant_time_eq(given.as_bytes(), token.as_bytes()) {
                        return (
                            http::StatusCode::UNAUTHORIZED,
                            [(http::header::WWW_AUTHENTICATE, "Bearer")],
                            "unauthorized",
                        )
                            .into_response();
                    }
                }
                match metrics.render().await {
                    Ok(text) => (
                        http::StatusCode::OK,
                        [(http::header::CONTENT_TYPE, CONTENT_TYPE)],
                        text,
                    )
                        .into_response(),
                    Err(e) => {
                        tracing::error!(error = %e, "metrics exposition failed");
                        (http::StatusCode::INTERNAL_SERVER_ERROR, "error").into_response()
                    }
                }
            }
        }),
    )
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
