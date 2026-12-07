use axum::extract::State;
use axum::Json;
use serde_json::{json, Value};
use std::sync::Arc;

use crate::Console;

pub(crate) async fn api_contracts(State(c): State<Arc<Console>>) -> Json<Value> {
    Json(Value::Array(
        c.contracts
            .iter()
            .map(|c| {
                let schemas: serde_json::Map<String, Value> = c
                    .produces_schemas
                    .iter()
                    .map(|(s, sch)| (s.clone(), sch.clone()))
                    .collect();
                json!({
                    "module": c.module,
                    "produces": c.produces,
                    "schemas": schemas,
                    "consumes": c.consumes,
                    "replicates": c.replicates,
                    "unwired": c.unwired,
                })
            })
            .collect(),
    ))
}
