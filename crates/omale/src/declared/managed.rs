//! The managed flag: the helpers module APIs and UIs use to show a resource
//! read-only and refuse its edits.

use std::collections::HashSet;

use axum::response::IntoResponse;
use serde::Serialize;

use crate::error::ApiError;
use crate::module::{Module, ModuleTx};

/// Keys of this kind currently managed by config — list DTOs set
/// `managed: bool` from it (the UI shows "Managed by config", read-only).
/// To join instead, a row in the module schema's `_omale_declared (kind, key)`
/// means managed.
pub async fn managed_keys<M: Module>(
    tx: &mut ModuleTx<'_, M>,
    kind: &str,
) -> anyhow::Result<HashSet<String>> {
    let rows: Vec<(String,)> = sqlx::query_as("SELECT key FROM _omale_declared WHERE kind = $1")
        .bind(kind)
        .fetch_all(tx.conn())
        .await?;
    Ok(rows.into_iter().map(|(k,)| k).collect())
}

pub async fn is_managed<M: Module>(
    tx: &mut ModuleTx<'_, M>,
    kind: &str,
    key: &str,
) -> anyhow::Result<bool> {
    let row: Option<(i32,)> =
        sqlx::query_as("SELECT 1 FROM _omale_declared WHERE kind = $1 AND key = $2")
            .bind(kind)
            .bind(key)
            .fetch_optional(tx.conn())
            .await?;
    Ok(row.is_some())
}

/// Refuse an API edit (update or delete) of a managed resource — call it in
/// the handler's transaction before writing. `?` converts into
/// [`ApiError`] (409 `managed_by_config`); returned as-is, the body also
/// names the kind and key.
pub async fn refuse_managed<M: Module>(
    tx: &mut ModuleTx<'_, M>,
    kind: &str,
    key: &str,
) -> Result<(), Refused> {
    match is_managed(tx, kind, key).await {
        Ok(false) => Ok(()),
        Ok(true) => Err(Refused::Managed {
            kind: kind.to_string(),
            key: key.to_string(),
        }),
        Err(e) => Err(Refused::Internal(e)),
    }
}

pub const MANAGED_BY_CONFIG: &str = "managed_by_config";

#[derive(Debug)]
pub enum Refused {
    /// The resource is managed by config: edit the files instead.
    Managed {
        kind: String,
        key: String,
    },
    Internal(anyhow::Error),
}

/// The 409 body of [`Refused::Managed`].
#[derive(Serialize, schemars::JsonSchema)]
pub struct ManagedBody {
    /// Always `managed_by_config`.
    pub error: String,
    pub kind: String,
    pub key: String,
}

impl IntoResponse for Refused {
    fn into_response(self) -> axum::response::Response {
        match self {
            Refused::Managed { kind, key } => (
                http::StatusCode::CONFLICT,
                axum::Json(ManagedBody {
                    error: MANAGED_BY_CONFIG.to_string(),
                    kind,
                    key,
                }),
            )
                .into_response(),
            Refused::Internal(e) => ApiError::from(e).into_response(),
        }
    }
}

impl From<Refused> for ApiError {
    fn from(r: Refused) -> Self {
        match r {
            Refused::Managed { .. } => ApiError::conflict(MANAGED_BY_CONFIG),
            Refused::Internal(e) => ApiError::from(e),
        }
    }
}

impl aide::operation::OperationOutput for Refused {
    type Inner = ManagedBody;

    fn operation_response(
        ctx: &mut aide::generate::GenContext,
        operation: &mut aide::openapi::Operation,
    ) -> Option<aide::openapi::Response> {
        axum::Json::<ManagedBody>::operation_response(ctx, operation)
    }
}
