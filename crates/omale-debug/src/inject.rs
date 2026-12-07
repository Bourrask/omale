use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;

use crate::Console;

/// Stages the event in a producing module's outbox: it goes through the
/// real relay, ordering, dedup and DLQ included. The subject must be one the
/// module declares: even a debug tool respects provenance. The payload is
/// free-form on purpose, to exercise consumers' rejection paths.
pub(crate) async fn api_inject(
    State(c): State<Arc<Console>>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (axum::http::StatusCode, Json<Value>)> {
    let bad = |msg: &str| {
        (
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({ "error": msg })),
        )
    };
    let module = body["module"]
        .as_str()
        .ok_or_else(|| bad("missing module"))?;
    let subject = body["subject"]
        .as_str()
        .ok_or_else(|| bad("missing subject"))?;
    let payload = body
        .get("payload")
        .cloned()
        .ok_or_else(|| bad("missing payload"))?;
    let declared = c
        .contracts
        .iter()
        .any(|ct| ct.module == module && ct.produces.iter().any(|s| s == subject));
    if !declared {
        return Err(bad("module does not declare producing this subject"));
    }
    let schema = c.schema_of(module).ok_or_else(|| bad("unknown module"))?;
    let row = sqlx::query(&format!(
        "INSERT INTO \"{schema}\"._omale_outbox (subject, payload) \
         VALUES ($1, $2) RETURNING seq, event_id::text"
    ))
    .bind(subject)
    .bind(&payload)
    .fetch_one(&c.pool)
    .await
    .map_err(|e| {
        (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(json!({
        "staged": true,
        "module": module,
        "subject": subject,
        "seq": row.get::<i64, _>(0),
        "event_id": row.get::<String, _>(1),
    })))
}
