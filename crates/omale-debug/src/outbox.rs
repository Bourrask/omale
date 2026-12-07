use axum::extract::{Path, State};
use axum::Json;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;

use crate::{Console, ModuleSchema};

/// Empty under the delete-based relay, where every present row is pending.
async fn checkpoints(pool: &PgPool) -> std::collections::HashMap<String, i64> {
    sqlx::query("SELECT module, seq FROM omale.relay_checkpoint")
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r.get::<String, _>(0), r.get::<i64, _>(1)))
        .collect()
}

/// Under `RelaySource::Log` the outbox is the retained event log, and
/// `relayed` says whether the checkpoint has passed a row.
pub(crate) async fn api_outbox(State(c): State<Arc<Console>>) -> Json<Value> {
    let cps = checkpoints(&c.pool).await;
    let mut rows = Vec::new();
    for ModuleSchema { module, schema } in &c.modules {
        let checkpoint = cps.get(module).copied().unwrap_or(0);
        let r = sqlx::query(&format!(
            "SELECT seq, event_id::text, subject, schema_version::int4, \
                    correlation_id::text, payload, created_at::text \
             FROM \"{schema}\"._omale_outbox ORDER BY seq DESC LIMIT 200"
        ))
        .fetch_all(&c.pool)
        .await
        .unwrap_or_default();
        for row in r {
            let seq = row.get::<i64, _>(0);
            rows.push(json!({
                "module": module,
                "seq": seq,
                "event_id": row.get::<String, _>(1),
                "subject": row.get::<String, _>(2),
                "schema_version": row.get::<i32, _>(3),
                "correlation_id": row.get::<Option<String>, _>(4),
                "payload": row.get::<Value, _>(5),
                "created_at": row.get::<String, _>(6),
                "relayed": seq <= checkpoint,
            }));
        }
    }
    Json(Value::Array(rows))
}

/// One event's fate per consumer (never arrived, deduped, processed,
/// rejected): the most common question about an event system. Inboxes store
/// only the acknowledgement; dead letters come from the host DLQ.
pub(crate) async fn api_event(
    State(c): State<Arc<Console>>,
    Path(event_id): Path<String>,
) -> Json<Value> {
    let Ok(id) = event_id.parse::<sqlx::types::Uuid>() else {
        return Json(json!({ "deliveries": [], "dlq": [] }));
    };
    let mut deliveries = Vec::new();
    for ModuleSchema { module, schema } in &c.modules {
        let r = sqlx::query(&format!(
            "SELECT status, reason, seen_at::text \
             FROM \"{schema}\"._omale_inbox WHERE event_id = $1"
        ))
        .bind(id)
        .fetch_all(&c.pool)
        .await
        .unwrap_or_default();
        for row in r {
            deliveries.push(json!({
                "module": module,
                "status": row.get::<String, _>(0),
                "reason": row.get::<Option<String>, _>(1),
                "seen_at": row.get::<String, _>(2),
            }));
        }
    }
    let dlq: Vec<Value> = sqlx::query(
        "SELECT id, module, error, attempts, created_at::text \
         FROM omale.dlq WHERE event_id = $1",
    )
    .bind(id)
    .fetch_all(&c.pool)
    .await
    .unwrap_or_default()
    .iter()
    .map(|r| {
        json!({
            "id": r.get::<i64, _>(0),
            "module": r.get::<String, _>(1),
            "error": r.get::<String, _>(2),
            "attempts": r.get::<i32, _>(3),
            "created_at": r.get::<String, _>(4),
        })
    })
    .collect();
    Json(json!({ "deliveries": deliveries, "dlq": dlq }))
}
