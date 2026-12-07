//! HTTP against the test app's routers, in memory: JSON round trips and raw
//! answers, on the app and the operator listener.

use http::StatusCode;
use http_body_util::BodyExt;
use tower::ServiceExt;

use super::TestApp;

impl TestApp {
    /// One in-memory HTTP round trip. `subject` sets `X-Debug-Subject` —
    /// pair it with `DevAuthenticator` on the host.
    pub async fn req(
        &self,
        method: &str,
        path: &str,
        subject: Option<&str>,
        body: Option<serde_json::Value>,
    ) -> anyhow::Result<(StatusCode, serde_json::Value)> {
        let headers: Vec<(&str, &str)> = subject
            .map(|s| vec![("x-debug-subject", s)])
            .unwrap_or_default();
        self.req_headers(method, path, &headers, body).await
    }

    /// Round trip with arbitrary headers (operator flags, tokens, …).
    pub async fn req_headers(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<serde_json::Value>,
    ) -> anyhow::Result<(StatusCode, serde_json::Value)> {
        json_round_trip(self.app.router(), method, path, headers, body).await
    }

    /// Raw GET round trip: status, headers and body bytes, for non-JSON
    /// responses (embedded UI assets, …).
    pub async fn get_raw(
        &self,
        path: &str,
    ) -> anyhow::Result<(StatusCode, http::HeaderMap, Vec<u8>)> {
        raw_get(self.app.router(), path).await
    }

    /// [`get_raw`](TestApp::get_raw) with request headers (`Accept`,
    /// `Host`, …).
    pub async fn get_raw_headers(
        &self,
        path: &str,
        headers: &[(&str, &str)],
    ) -> anyhow::Result<(StatusCode, http::HeaderMap, Vec<u8>)> {
        raw_get_headers(self.app.router(), path, headers).await
    }

    /// [`req`](TestApp::req) against the OPERATOR listener's router
    /// (`Module::operator_routes`, operator UI, operator manifest) — the surface the
    /// app listener never serves.
    pub async fn operator_req(
        &self,
        method: &str,
        path: &str,
        subject: Option<&str>,
        body: Option<serde_json::Value>,
    ) -> anyhow::Result<(StatusCode, serde_json::Value)> {
        let headers: Vec<(&str, &str)> = subject
            .map(|s| vec![("x-debug-subject", s)])
            .unwrap_or_default();
        self.operator_req_headers(method, path, &headers, body)
            .await
    }

    /// [`req_headers`](TestApp::req_headers) against the operator listener.
    pub async fn operator_req_headers(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<serde_json::Value>,
    ) -> anyhow::Result<(StatusCode, serde_json::Value)> {
        json_round_trip(self.operator_router(), method, path, headers, body).await
    }

    /// [`get_raw`](TestApp::get_raw) against the operator listener.
    pub async fn operator_get_raw(
        &self,
        path: &str,
    ) -> anyhow::Result<(StatusCode, http::HeaderMap, Vec<u8>)> {
        raw_get(self.operator_router(), path).await
    }

    /// [`operator_get_raw`](TestApp::operator_get_raw) with request headers
    /// (a scraper's bearer token, …).
    pub async fn operator_get_raw_headers(
        &self,
        path: &str,
        headers: &[(&str, &str)],
    ) -> anyhow::Result<(StatusCode, http::HeaderMap, Vec<u8>)> {
        raw_get_headers(self.operator_router(), path, headers).await
    }
}

async fn json_round_trip(
    router: axum::Router,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<serde_json::Value>,
) -> anyhow::Result<(StatusCode, serde_json::Value)> {
    let mut builder = http::Request::builder().method(method).uri(path);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let request = match body {
        Some(v) => builder
            .header(http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(serde_json::to_vec(&v)?))?,
        None => builder.body(axum::body::Body::empty())?,
    };
    let response = router.oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let json = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::String(
            String::from_utf8_lossy(&bytes).to_string(),
        ))
    };
    Ok((status, json))
}

async fn raw_get(
    router: axum::Router,
    path: &str,
) -> anyhow::Result<(StatusCode, http::HeaderMap, Vec<u8>)> {
    raw_get_headers(router, path, &[]).await
}

async fn raw_get_headers(
    router: axum::Router,
    path: &str,
    headers: &[(&str, &str)],
) -> anyhow::Result<(StatusCode, http::HeaderMap, Vec<u8>)> {
    let mut builder = http::Request::builder().method("GET").uri(path);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let request = builder.body(axum::body::Body::empty())?;
    let response = router.oneshot(request).await?;
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await?.to_bytes();
    Ok((parts.status, parts.headers, bytes.to_vec()))
}
