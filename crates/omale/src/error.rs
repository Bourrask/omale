//! The shared handler error. Internal failures (`From<anyhow::Error>`,
//! `From<sqlx::Error>`) are logged and rendered as an opaque 500: a message
//! reaches the client only when a constructor was handed one deliberately.

use axum::response::IntoResponse;
use axum::Json;
use http::StatusCode;
use schemars::JsonSchema;
use serde::Serialize;

/// The response body every `ApiError` renders to: a stable machine code, and
/// optionally a client-safe human detail (e.g. what a payment provider said
/// about the caller's own request).
#[derive(Serialize, JsonSchema)]
pub struct ErrorBody {
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
    detail: Option<String>,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            detail: None,
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    /// Adds a client-safe detail beside the code (rendered as `detail`).
    /// Only text meant for the caller: never internals or secrets.
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!(error = %e, "handler error");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal")
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        Self::from(anyhow::Error::from(e))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        (
            self.status,
            Json(ErrorBody {
                error: self.message,
                detail: self.detail,
            }),
        )
            .into_response()
    }
}

impl aide::operation::OperationOutput for ApiError {
    type Inner = ErrorBody;

    fn operation_response(
        ctx: &mut aide::generate::GenContext,
        operation: &mut aide::openapi::Operation,
    ) -> Option<aide::openapi::Response> {
        Json::<ErrorBody>::operation_response(ctx, operation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn body(e: ApiError) -> (StatusCode, serde_json::Value) {
        let r = e.into_response();
        let status = r.status();
        let bytes = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn a_code_alone_renders_without_detail() {
        let (s, b) = body(ApiError::conflict("taken")).await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert_eq!(b, serde_json::json!({"error": "taken"}));
    }

    #[tokio::test]
    async fn a_detail_renders_beside_the_code() {
        let e = ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "refused")
            .with_detail("why it was refused");
        assert_eq!(e.detail(), Some("why it was refused"));
        let (s, b) = body(e).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            b,
            serde_json::json!({"error": "refused", "detail": "why it was refused"})
        );
    }
}
