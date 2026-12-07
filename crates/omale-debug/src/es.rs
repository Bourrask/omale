use axum::extract::{Path, State};
use axum::Json;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;

use crate::{Console, ModuleSchema};

/// The `_omale_events` table is module-owned: this reads it only when the
/// host role can, as on a dev database.
pub(crate) async fn api_es(State(c): State<Arc<Console>>) -> Json<Value> {
    let mut modules = Vec::new();
    for ModuleSchema { module, schema } in &c.modules {
        let streams = sqlx::query(&format!(
            "SELECT stream_id, kind, count(*)::int8, max(version), \
                    max(recorded_at)::text \
             FROM \"{schema}\"._omale_events \
             GROUP BY stream_id, kind \
             ORDER BY max(recorded_at) DESC LIMIT 200"
        ))
        .fetch_all(&c.pool)
        .await;
        let Ok(streams) = streams else { continue };
        modules.push(json!({
            "module": module,
            "streams": streams.iter().map(|r| json!({
                "stream_id": r.get::<String, _>(0),
                "kind": r.get::<String, _>(1),
                "events": r.get::<i64, _>(2),
                "last_version": r.get::<i64, _>(3),
                "last_recorded_at": r.get::<String, _>(4),
            })).collect::<Vec<_>>(),
        }));
    }
    Json(Value::Array(modules))
}

/// Stream ids contain `/`, hence a query param rather than a path segment.
pub(crate) async fn api_es_stream(
    State(c): State<Arc<Console>>,
    Path(module): Path<String>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Json<Value> {
    let Some(schema) = c.schema_of(&module) else {
        return Json(Value::Array(Vec::new()));
    };
    let stream_id = q.get("id").cloned().unwrap_or_default();
    let rows = sqlx::query(&format!(
        "SELECT global_seq, version, kind, payload, recorded_at::text \
         FROM \"{schema}\"._omale_events WHERE stream_id = $1 \
         ORDER BY version LIMIT 500"
    ))
    .bind(&stream_id)
    .fetch_all(&c.pool)
    .await
    .unwrap_or_default();
    Json(Value::Array(
        rows.iter()
            .map(|r| {
                json!({
                    "global_seq": r.get::<i64, _>(0),
                    "version": r.get::<i64, _>(1),
                    "kind": r.get::<String, _>(2),
                    "payload": r.get::<Value, _>(3),
                    "recorded_at": r.get::<String, _>(4),
                })
            })
            .collect(),
    ))
}
