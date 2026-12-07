use aide::operation::OperationInput;
use axum::extract::{FromRequestParts, Request};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use http::request::Parts;
use http::StatusCode;

/// Opaque to the framework: an email is a valid id for a directory that
/// invites people before they register.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct SubjectId(pub String);

#[derive(
    Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct OrgId(pub String);

/// Whether `org` may be bound as a single org. The row-level-security policy
/// reads `*` as every org and an empty setting as unbound: an id that is
/// blank or contains `*` would bind something other than one org; control
/// characters only come from malformed input. Anything else is an opaque id.
pub(crate) fn valid_org_id(org: &str) -> bool {
    !org.trim().is_empty() && !org.contains('*') && !org.chars().any(char::is_control)
}

pub(crate) fn check_org_id(org: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        valid_org_id(org),
        "invalid org id {org:?}: refusing to bind it"
    );
    Ok(())
}

#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct Role(pub String);

/// The authenticated caller, set by the host's auth layer; module code
/// never parses a token.
#[derive(Debug, Clone)]
pub struct Subject {
    pub id: SubjectId,
    /// Honoured by the host's requires layer: one reviewable rule instead of
    /// per-module bypasses.
    pub operator: bool,
}

/// Who caused an event, stamped by the host, never by module code. Kept
/// apart from [`Subject`] because it travels (outbox, wire, DLQ) while
/// `Subject` is request-local.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Actor {
    pub id: SubjectId,
    /// An operator acting on another subject's data is named here; the
    /// target is in the payload.
    pub operator: bool,
}

impl From<&Subject> for Actor {
    fn from(s: &Subject) -> Self {
        Self {
            id: s.id.clone(),
            operator: s.operator,
        }
    }
}

tokio::task_local! {
    /// A task-local rather than a parameter: the `ModuleTx` constructors
    /// stamp it without module code passing it along.
    static REQUEST_ACTOR: Actor;
}

pub(crate) fn current_actor() -> Option<Actor> {
    REQUEST_ACTOR.try_with(Clone::clone).ok()
}

pub(crate) async fn with_actor<F: std::future::Future>(actor: Option<Actor>, fut: F) -> F::Output {
    match actor {
        Some(a) => REQUEST_ACTOR.scope(a, fut).await,
        None => fut.await,
    }
}

pub(crate) fn with_actor_sync<R>(actor: Option<Actor>, f: impl FnOnce() -> R) -> R {
    match actor {
        Some(a) => REQUEST_ACTOR.sync_scope(a, f),
        None => f(),
    }
}

/// Stamped into request extensions before the auth chain runs:
/// authenticators and handlers can tell the app surface from the operator
/// surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listener {
    App,
    Operator,
}

impl OperationInput for Subject {}

/// 401 when the chain produced none.
impl<S: Send + Sync> FromRequestParts<S> for Subject {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<Subject>().cloned().ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                axum::Json(serde_json::json!({ "error": "unauthorized" })),
            )
                .into_response()
        })
    }
}

/// The caller, required to be an operator: 401 without a subject, 403 for a
/// non-operator. Use it on operator routes that read cross-tenant data: being
/// on the operator listener is not an operator check.
#[derive(Debug, Clone)]
pub struct Operator(Subject);

impl Operator {
    pub fn subject(&self) -> &Subject {
        &self.0
    }
}

/// The one operator rule, shared by the [`Operator`] extractor and
/// [`operator_mw`].
fn require_operator(extensions: &http::Extensions) -> Result<Subject, OperatorRejection> {
    match extensions.get::<Subject>() {
        Some(s) if s.operator => Ok(s.clone()),
        Some(_) => Err(OperatorRejection(
            StatusCode::FORBIDDEN,
            "operator_required",
        )),
        None => Err(OperatorRejection(StatusCode::UNAUTHORIZED, "unauthorized")),
    }
}

struct OperatorRejection(StatusCode, &'static str);

impl IntoResponse for OperatorRejection {
    fn into_response(self) -> Response {
        (self.0, axum::Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

impl OperationInput for Operator {}

impl<S: Send + Sync> FromRequestParts<S> for Operator {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        require_operator(&parts.extensions)
            .map(Operator)
            .map_err(IntoResponse::into_response)
    }
}

/// For routes carrying no extractor of their own (the `serve_with_operator`
/// extras). Must run inside `auth_mw`.
pub(crate) async fn operator_mw(req: Request, next: Next) -> Response {
    match require_operator(req.extensions()) {
        Ok(_) => next.run(req).await,
        Err(rejection) => rejection.into_response(),
    }
}
