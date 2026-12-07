use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use http::{Method, StatusCode};

use super::{resolve, Access, Check, CheckSubject, Entitlement, FeatureId, Verdict};
use crate::tenancy::{OrgId, OrgScope, Subject};

/// Stand-down when denied. The host enforces `Refuse` and `ReadOnly`
/// generically; `Degraded` only the module can express (via limits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Refuse,
    ReadOnly,
    Degraded,
}

#[derive(Debug, Clone)]
pub struct Requirements {
    pub(crate) feature: Option<FeatureId>,
    pub(crate) when_denied: Availability,
    pub(crate) when_unclaimed: Access,
    pub(crate) producers: Vec<&'static str>,
}

impl Requirements {
    pub fn none() -> Self {
        Self {
            feature: None,
            when_denied: Availability::Refuse,
            when_unclaimed: Access::Full,
            producers: Vec::new(),
        }
    }

    pub fn feature(id: impl Into<FeatureId>) -> Self {
        Self {
            feature: Some(id.into()),
            when_denied: Availability::Refuse,
            when_unclaimed: Access::Full,
            producers: Vec::new(),
        }
    }

    pub fn when_denied(mut self, a: Availability) -> Self {
        self.when_denied = a;
        self
    }

    /// Access when no provider has an opinion. Defaults to full: a product
    /// gated with `Open` is visibly ungated, never silently locked.
    pub fn when_unclaimed(mut self, a: Access) -> Self {
        self.when_unclaimed = a;
        self
    }

    /// Stand down unless events `E` can reach this instance (see
    /// [`ModuleCtx::wired`](crate::ModuleCtx::wired)): a route answers 404
    /// `unwired`, a nav entry or widget is left out of the manifest. Checked
    /// before entitlement and for everyone, operators and essential modules
    /// included: a feature the composition lacks cannot be granted. Chained
    /// calls all must hold.
    pub fn requires_producer<E: crate::Event>(mut self) -> Self {
        self.producers.push(E::NAME);
        self
    }

    pub(crate) fn declared(&self) -> bool {
        self.feature.is_some() || !self.producers.is_empty()
    }
}

#[derive(Clone)]
pub(crate) struct RequiresState {
    pub entitlement: Arc<dyn Entitlement>,
    pub requirements: Arc<Requirements>,
    pub module_essential: bool,
    /// Members with these roles don't receive the org's grants.
    pub grantless: Arc<BTreeSet<String>>,
    pub wiring: Arc<crate::events::wiring::Wiring>,
}

/// Stamped on every module router: a route-level [`requires`] layer
/// evaluates with the same inputs as the module's own gate.
#[derive(Clone)]
pub(crate) struct GateEnv {
    pub entitlement: Arc<dyn Entitlement>,
    pub module_essential: bool,
    pub grantless: Arc<BTreeSet<String>>,
    pub wiring: Arc<crate::events::wiring::Wiring>,
}

fn is_read(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

#[derive(Debug, Clone)]
pub(crate) enum OrgContext {
    /// No org named: the subject's direct grants, or a membership in any
    /// entitled org.
    Unscoped,
    /// A live membership whose role is not grantless.
    Member(OrgId),
    /// Non-member, revoked, or a grantless role: the org's grants confer
    /// nothing, only direct grants count.
    NonMember,
}

#[derive(Debug)]
pub(crate) enum GateError {
    Refused(String),
    /// Callers fail closed (500).
    Lookup(anyhow::Error),
}

fn passes(access: Access, req: &Requirements, method: &Method) -> bool {
    match access {
        Access::Full => true,
        Access::ReadOnly => is_read(method),
        Access::None => match req.when_denied {
            Availability::ReadOnly => is_read(method),
            Availability::Refuse => false,
            // Only the module knows what degraded means; it reads its limits.
            Availability::Degraded => true,
        },
    }
}

fn member_context(org: &OrgId, role: Option<&str>, grantless: &BTreeSet<String>) -> OrgContext {
    if grantless.contains(role.unwrap_or_default()) {
        OrgContext::NonMember
    } else {
        OrgContext::Member(org.clone())
    }
}

/// Shared by module gates, route-level [`requires`] layers and the frontend
/// manifest: all answer "would this request pass?" identically. A
/// guard-inserted `OrgScope` takes precedence over `org`.
pub(crate) async fn gate_decision(
    st: &RequiresState,
    extensions: &http::Extensions,
    method: &Method,
    org: &OrgContext,
) -> Result<(), GateError> {
    let Some(feature) = st.requirements.feature.clone() else {
        return Ok(());
    };
    if st.module_essential {
        return Ok(());
    }

    // Operators pass here, in the host; no module carries bypass code.
    let subject = extensions.get::<Subject>();
    if subject.is_some_and(|s| s.operator) {
        return Ok(());
    }

    let scoped;
    let org = match extensions.get::<OrgScope>() {
        Some(scope) => {
            scoped = member_context(scope.org(), Some(&scope.role().0), &st.grantless);
            &scoped
        }
        None => org,
    };

    let check = |subject: CheckSubject| {
        let feature = feature.clone();
        async move {
            let verdict = st.entitlement.check(&Check { subject, feature }).await;
            let access = resolve(&verdict, st.requirements.when_unclaimed);
            (passes(access, &st.requirements, method), verdict)
        }
    };

    let Some(subject) = subject else {
        let (ok, verdict) = check(CheckSubject::Deployment).await;
        return if ok {
            Ok(())
        } else {
            Err(refusal(verdict, &feature))
        };
    };
    let first = match org {
        OrgContext::Member(org) => CheckSubject::Org {
            org: org.clone(),
            subject: subject.id.clone(),
        },
        OrgContext::NonMember | OrgContext::Unscoped => CheckSubject::Subject(subject.id.clone()),
    };
    let (ok, verdict) = check(first).await;
    if ok {
        return Ok(());
    }
    // A veto aimed at the subject is final: no org membership can undo it.
    if matches!(org, OrgContext::Unscoped) && !matches!(verdict, Verdict::Deny(_)) {
        if let Some(ctx) = extensions.get::<crate::host::AppCtx>() {
            let orgs = ctx
                .memberships_for(&subject.id.0)
                .await
                .map_err(GateError::Lookup)?;
            for (org, role) in orgs {
                if st.grantless.contains(role.as_deref().unwrap_or_default()) {
                    continue;
                }
                let (ok, _) = check(CheckSubject::Org {
                    org: OrgId(org),
                    subject: subject.id.clone(),
                })
                .await;
                if ok {
                    return Ok(());
                }
            }
        }
    }
    Err(refusal(verdict, &feature))
}

fn refusal(verdict: Verdict, feature: &FeatureId) -> GateError {
    GateError::Refused(match verdict {
        Verdict::Deny(r) => r,
        _ => format!("feature '{}' is not granted", feature.0),
    })
}

/// `Ok(None)` when there is no subject or it is not a live member.
pub(crate) async fn org_context(
    extensions: &http::Extensions,
    org_id: &str,
    grantless: &BTreeSet<String>,
) -> anyhow::Result<Option<OrgContext>> {
    let (Some(ctx), Some(subject)) = (
        extensions.get::<crate::host::AppCtx>(),
        extensions.get::<Subject>(),
    ) else {
        return Ok(None);
    };
    Ok(match ctx.membership_of(org_id, &subject.id.0).await? {
        Some((role, revoked)) if !revoked => Some(member_context(
            &OrgId(org_id.to_string()),
            role.as_deref(),
            grantless,
        )),
        _ => None,
    })
}

pub(super) fn org_param(params: Option<&axum::extract::RawPathParams>) -> Option<String> {
    params?
        .iter()
        .find(|(k, _)| *k == "org_id")
        .map(|(_, v)| v.to_string())
}

/// A gate wrapping `org_scoped` from outside runs before the tenancy guard
/// inserts `OrgScope` and verifies membership in the `{org_id}` path
/// parameter itself: an org grant unlocks a feature for that org's
/// members (grantless roles excepted) and no one else.
pub(super) async fn enforce(
    st: &RequiresState,
    extensions: &http::Extensions,
    method: &Method,
    org_id: Option<String>,
) -> Result<(), Response> {
    // A feature the composition lacks is absent for everyone, operators and
    // essential modules included.
    let missing = st.wiring.missing(&st.requirements.producers);
    if !missing.is_empty() {
        return Err(crate::events::wiring::unwired_response(&missing));
    }
    let skip_lookup = st.requirements.feature.is_none()
        || st.module_essential
        || extensions.get::<Subject>().is_some_and(|s| s.operator)
        || extensions.get::<OrgScope>().is_some();
    let org = match org_id {
        Some(id) if !skip_lookup => match org_context(extensions, &id, &st.grantless).await {
            Ok(ctx) => ctx.unwrap_or(OrgContext::NonMember),
            Err(err) => return Err(lookup_failed(err)),
        },
        Some(_) => OrgContext::NonMember,
        None => OrgContext::Unscoped,
    };
    match gate_decision(st, extensions, method, &org).await {
        Ok(()) => Ok(()),
        Err(GateError::Refused(reason)) => {
            let org_member = match extensions.get::<OrgScope>() {
                Some(scope) => matches!(
                    member_context(scope.org(), Some(&scope.role().0), &st.grantless),
                    OrgContext::Member(_)
                ),
                None => matches!(org, OrgContext::Member(_)),
            };
            let mut resp = (
                StatusCode::FORBIDDEN,
                axum::Json(serde_json::json!({ "error": "entitlement", "reason": reason })),
            )
                .into_response();
            resp.extensions_mut().insert(GateRefused {
                feature: st.requirements.feature.as_ref().map(|f| f.0.clone()),
                org_member,
            });
            Err(resp)
        }
        Err(GateError::Lookup(err)) => Err(lookup_failed(err)),
    }
}

/// A response extension on every 403 `{"error":"entitlement"}` a gate
/// answers: a layer outside the gate can tell an entitlement refusal from
/// any other 403 without reading the body. Never on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRefused {
    pub feature: Option<String>,
    /// The subject is a member of the route's org (not in a grantless
    /// role): the org lacks the feature rather than the person lacking a
    /// membership. `false` on subject-level routes.
    pub org_member: bool,
}

fn lookup_failed(err: anyhow::Error) -> Response {
    tracing::error!(error = %err, "membership lookup failed (failing closed)");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// A denied feature refuses requests; it never blocks boot or unloads the
/// module.
pub(crate) async fn requires_mw(
    axum::extract::State(st): axum::extract::State<RequiresState>,
    params: Result<axum::extract::RawPathParams, axum::extract::rejection::RawPathParamsRejection>,
    req: Request,
    next: Next,
) -> Response {
    let org_id = org_param(params.as_ref().ok());
    match enforce(&st, req.extensions(), req.method(), org_id).await {
        Ok(()) => next.run(req).await,
        Err(resp) => resp,
    }
}

impl Requirements {
    pub(crate) fn feature_declared(&self) -> bool {
        self.feature.is_some()
    }
}
