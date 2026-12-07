use aide::axum::ApiRouter;
use aide::operation::OperationInput;
use axum::extract::{FromRequestParts, Request};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use http::request::Parts;
use http::StatusCode;

use super::{OrgId, Role, Subject};
use crate::host::AppCtx;
use crate::module::{Module, ModuleCtx, ModuleTx};

/// Proof that the caller is a current member of the org. Only the guard
/// layer of [`org_scoped`] constructs one; a handler cannot fabricate it.
#[derive(Debug, Clone)]
pub struct OrgScope {
    org: OrgId,
    subject: Subject,
    role: Role,
}

impl OrgScope {
    pub fn org(&self) -> &OrgId {
        &self.org
    }

    pub fn subject(&self) -> &Subject {
        &self.subject
    }

    pub fn role(&self) -> &Role {
        &self.role
    }

    /// Binds the org for row-level security: queries on declared org tables
    /// are filtered by Postgres even without a `WHERE`.
    pub async fn tx<M: Module>(&self, mc: &ModuleCtx<M>) -> anyhow::Result<ModuleTx<'static, M>> {
        mc.tx_for_org(&self.org).await
    }
}

impl OperationInput for OrgScope {}

/// 500 on a route outside [`org_scoped`]: a programming error, not a client
/// one.
impl<S: Send + Sync> FromRequestParts<S> for OrgScope {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<OrgScope>().cloned().ok_or_else(|| {
            tracing::error!("OrgScope extracted on a route outside org_scoped(): unguarded route");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        })
    }
}

async fn org_guard(
    Extension(ctx): Extension<AppCtx>,
    params: axum::extract::RawPathParams,
    mut req: Request,
    next: Next,
) -> Response {
    let Some(subject) = req.extensions().get::<Subject>().cloned() else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "unauthorized" })),
        )
            .into_response();
    };
    let Some(org_id) = params
        .iter()
        .find(|(k, _)| *k == "org_id")
        .map(|(_, v)| v.to_string())
    else {
        tracing::error!("org_scoped route without an org_id path parameter");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    match member_scope(&ctx, org_id, subject).await {
        Ok(scope) => {
            req.extensions_mut().insert(scope);
            next.run(req).await
        }
        Err(refusal) => refusal,
    }
}

/// Fails closed: no membership row, a revoked one or a failed lookup all
/// refuse the request.
async fn member_scope(
    ctx: &AppCtx,
    org_id: String,
    subject: Subject,
) -> Result<OrgScope, Response> {
    let membership = if super::valid_org_id(&org_id) {
        ctx.membership_of(&org_id, &subject.id.0).await
    } else {
        // Nobody can be a member of an id that would not bind one org.
        Ok(None)
    };
    match membership {
        Ok(Some((role, revoked))) if !revoked => {
            crate::telemetry::record("omale.org", &org_id);
            Ok(OrgScope {
                org: OrgId(org_id),
                subject,
                role: Role(role.unwrap_or_default()),
            })
        }
        Ok(_) => Err((
            StatusCode::FORBIDDEN,
            axum::Json(serde_json::json!({ "error": "not_a_member" })),
        )
            .into_response()),
        Err(err) => {
            tracing::error!(error = %err, "membership lookup failed (failing closed)");
            Err(StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
    }
}

/// Nests `inner` under `/orgs/{org_id}` behind the membership guard (401
/// without a subject, 403 for a non-member), in one step: route and guard
/// cannot drift apart.
pub fn org_scoped(inner: ApiRouter<AppCtx>) -> ApiRouter<AppCtx> {
    ApiRouter::new().nest(
        "/orgs/{org_id}",
        inner.layer(axum::middleware::from_fn(org_guard)),
    )
}
