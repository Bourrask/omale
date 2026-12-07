use axum::extract::{Path, State};
use axum::Json;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;

use crate::Console;

pub(crate) async fn api_dlq(State(c): State<Arc<Console>>) -> Json<Value> {
    let r = sqlx::query(
        "SELECT id, event_id::text, module, subject, error, attempts, payload, \
                created_at::text, source \
         FROM omale.dlq ORDER BY id DESC LIMIT 200",
    )
    .fetch_all(&c.pool)
    .await
    .unwrap_or_default();
    Json(Value::Array(
        r.into_iter()
            .map(|row| {
                json!({
                    "id": row.get::<i64, _>(0),
                    "event_id": row.get::<String, _>(1),
                    "module": row.get::<String, _>(2),
                    "subject": row.get::<String, _>(3),
                    "error": row.get::<String, _>(4),
                    "attempts": row.get::<i32, _>(5),
                    "payload": row.get::<Value, _>(6),
                    "created_at": row.get::<String, _>(7),
                    "source": row.get::<String, _>(8),
                })
            })
            .collect(),
    ))
}

/// Re-stages the event into the producing module's outbox with the same
/// event_id, rather than delivering it directly, so it goes through the real
/// relay again: consumers that already processed it dedup, and the failed
/// one gets a fresh delivery.
pub(crate) async fn api_replay(
    State(c): State<Arc<Console>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, (axum::http::StatusCode, Json<Value>)> {
    let fail =
        |status: axum::http::StatusCode, msg: String| (status, Json(json!({ "error": msg })));
    let mut tx = c
        .pool
        .begin()
        .await
        .map_err(|e| fail(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let row = sqlx::query(
        "SELECT event_id, subject, source, schema_version::int4, correlation_id, payload, org, \
                actor, actor_operator, traceparent \
         FROM omale.dlq WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| fail(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .ok_or_else(|| {
        fail(
            axum::http::StatusCode::NOT_FOUND,
            "no such DLQ row".to_string(),
        )
    })?;
    let source: String = row.get(2);
    let schema = c.schema_of(&source).ok_or_else(|| {
        fail(
            axum::http::StatusCode::CONFLICT,
            format!("producing module '{source}' is not composed in this host"),
        )
    })?;
    // The DLQ records the absolute subject, the outbox the module-relative
    // one; `omale.*` subjects are absolute in both.
    let absolute: String = row.get(1);
    let relative = absolute
        .strip_prefix(&format!("{source}."))
        .filter(|_| !absolute.starts_with("omale."))
        .unwrap_or(&absolute);
    let (seq,): (i64,) = sqlx::query_as(&format!(
        "INSERT INTO \"{schema}\"._omale_outbox \
             (event_id, subject, schema_version, correlation_id, payload, org, \
              actor, actor_operator, traceparent) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING seq"
    ))
    .bind(row.get::<sqlx::types::Uuid, _>(0))
    .bind(relative)
    .bind(row.get::<i32, _>(3) as i16)
    .bind(row.get::<Option<sqlx::types::Uuid>, _>(4))
    .bind(row.get::<Value, _>(5))
    .bind(row.get::<Option<String>, _>(6))
    .bind(row.get::<Option<String>, _>(7))
    .bind(row.get::<bool, _>(8))
    .bind(row.get::<Option<String>, _>(9))
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| fail(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    sqlx::query("DELETE FROM omale.dlq WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| fail(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    tx.commit()
        .await
        .map_err(|e| fail(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "replayed": true, "id": id, "seq": seq })))
}
