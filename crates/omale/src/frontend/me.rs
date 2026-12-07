//! `GET /_omale/me`: where a shell reads the current subject, operator
//! marking and org list to hand its module remotes. A visitor gets 200 with
//! `subject: null` rather than an error status: a shell's session check
//! does not log an error for every visitor and an unauthenticated caller
//! learns nothing new. Served inside the auth chain on both listeners, it
//! answers exactly what module routes see for the same request. Only the
//! caller's own memberships are exposed.

use axum::extract::{Extension, State};
use axum::Json;
use schemars::JsonSchema;
use serde::Serialize;

use crate::error::ApiError;
use crate::{AppCtx, Subject};

/// `_`-prefixed: it can never collide with a module id.
pub(crate) const PATH: &str = "/_omale/me";

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct MeDoc {
    /// Authenticated subject id; `null` for a visitor.
    pub subject: Option<String>,
    /// After the operator policy: the same flag `Operator` and the requires
    /// layer use.
    pub operator: bool,
    /// Live (non-revoked) org memberships, sorted by org id.
    pub orgs: Vec<MeOrg>,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct MeOrg {
    pub org: String,
    /// The directory's role for this membership, if it carries one.
    pub role: Option<String>,
}

pub(crate) async fn serve_me(
    State(ctx): State<AppCtx>,
    subject: Option<Extension<Subject>>,
) -> Result<Json<MeDoc>, ApiError> {
    let Some(Extension(subject)) = subject else {
        return Ok(Json(MeDoc {
            subject: None,
            operator: false,
            orgs: Vec::new(),
        }));
    };
    let orgs = ctx
        .memberships_for(&subject.id.0)
        .await?
        .into_iter()
        .map(|(org, role)| MeOrg { org, role })
        .collect();
    Ok(Json(MeDoc {
        subject: Some(subject.id.0),
        operator: subject.operator,
        orgs,
    }))
}
