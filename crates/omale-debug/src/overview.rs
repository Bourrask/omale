use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};
use std::sync::Arc;

use crate::{Console, ModuleSchema};

pub(crate) async fn api_overview(State(c): State<Arc<Console>>) -> Json<Value> {
    let mut modules = Vec::new();
    for ModuleSchema { module, schema } in &c.modules {
        let pending: i64 =
            sqlx::query_scalar(&format!("SELECT count(*) FROM \"{schema}\"._omale_outbox"))
                .fetch_one(&c.pool)
                .await
                .unwrap_or(0);
        let by_status: Vec<(String, i64)> = sqlx::query_as(&format!(
            "SELECT status, count(*) FROM \"{schema}\"._omale_inbox GROUP BY status"
        ))
        .fetch_all(&c.pool)
        .await
        .unwrap_or_default();
        let count_of = |wanted: &str| {
            by_status
                .iter()
                .find(|(s, _)| s == wanted)
                .map(|(_, n)| *n)
                .unwrap_or(0)
        };
        modules.push(json!({
            "module": module,
            "schema": schema,
            "outbox_pending": pending,
            "inbox_done": count_of("done"),
            "inbox_rejected": count_of("rejected"),
        }));
    }
    let dlq: i64 = sqlx::query_scalar("SELECT count(*) FROM omale.dlq")
        .fetch_one(&c.pool)
        .await
        .unwrap_or(0);
    Json(json!({ "modules": modules, "dlq": dlq }))
}
