use axum::extract::{Path, State};
use axum::http::StatusCode;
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

/// Shares the core replay: the console and `op host dlq replay` cannot
/// drift.
pub(crate) async fn api_replay(
    State(c): State<Arc<Console>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    use omale::events::dlq::{self, ReplayError};
    let schema_of = |m: &str| c.schema_of(m).map(str::to_string);
    match dlq::replay(&c.pool, &schema_of, id).await {
        Ok(r) => Ok(Json(json!({ "replayed": true, "id": id, "seq": r.seq }))),
        Err(e) => {
            let status = match e {
                ReplayError::NotFound(_) => StatusCode::NOT_FOUND,
                ReplayError::ProducerAbsent(_) => StatusCode::CONFLICT,
                ReplayError::Db(_) => StatusCode::INTERNAL_SERVER_ERROR,
            };
            Err((status, Json(json!({ "error": e.to_string() }))))
        }
    }
}
