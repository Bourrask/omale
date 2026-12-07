//! A host with no `.authenticator(...)` takes its auth chain from
//! `OMALE_AUTH*`: one binary serves local development (no proxy) and
//! production (behind oauth2-proxy) without a per-environment main.

use std::sync::Arc;

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use http::StatusCode;

use super::{
    with_actor, Actor, AuthError, Authenticator, DevAuthenticator, Listener,
    Oauth2ProxyAuthenticator, Subject,
};
use crate::host::AppCtx;

/// A binary that fixes its own chain rejects all of these: nobody believes
/// they switched auth when they didn't.
const AUTH_ENV: &[&str] = &[
    "OMALE_AUTH",
    "OMALE_AUTH_OPERATOR_GROUP",
    "OMALE_AUTH_TRUSTED_PEERS",
    "OMALE_AUTH_PROXY_SECRET",
    "OMALE_AUTH_PROXY_SECRET_HEADER",
    "OMALE_AUTH_USER_HEADER",
    "OMALE_AUTH_GROUPS_HEADER",
    "OMALE_AUTH_OPERATORS",
    "OMALE_AUTH_OPERATOR_BY_LISTENER",
    "OMALE_AUTH_OPERATOR_ORG",
];

/// Independent of the auth mode (`dev` or `proxy`).
const OPERATOR_ENV: &[&str] = &[
    "OMALE_AUTH_OPERATORS",
    "OMALE_AUTH_OPERATOR_BY_LISTENER",
    "OMALE_AUTH_OPERATOR_ORG",
];

const DEFAULT_SECRET_HEADER: &str = "x-omale-proxy-secret";

/// Blank values count as unset: an empty variable in a manifest never
/// switches anything on.
fn trimmed(env: impl Fn(&str) -> Option<String>) -> impl Fn(&str) -> Option<String> {
    move |k: &str| {
        env(k)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }
}

fn resolve_authenticators(
    explicit: Vec<Box<dyn Authenticator>>,
    env: impl Fn(&str) -> Option<String>,
    release: bool,
) -> anyhow::Result<Vec<Box<dyn Authenticator>>> {
    let env = trimmed(env);
    let set: Vec<&str> = AUTH_ENV
        .iter()
        .copied()
        .filter(|k| env(k).is_some())
        .collect();

    if !explicit.is_empty() {
        anyhow::ensure!(
            set.is_empty(),
            "{} set, but this binary installs its own authenticator — auth is fixed by the \
             binary, not the environment",
            set.join(", ")
        );
        return Ok(explicit);
    }

    let mode = env("OMALE_AUTH").unwrap_or_else(|| if release { "proxy" } else { "dev" }.into());
    match mode.as_str() {
        "dev" => dev_authenticator(set, release),
        "proxy" => proxy_authenticator(&env),
        other => anyhow::bail!("OMALE_AUTH='{other}' — expected 'dev' or 'proxy'"),
    }
}

fn dev_authenticator(set: Vec<&str>, release: bool) -> anyhow::Result<Vec<Box<dyn Authenticator>>> {
    anyhow::ensure!(
        !release,
        "OMALE_AUTH=dev is refused in a release build: the dev authenticator lets any \
         caller claim any identity. Use OMALE_AUTH=proxy behind oauth2-proxy"
    );
    let proxy_knobs: Vec<&str> = set
        .into_iter()
        .filter(|k| *k != "OMALE_AUTH" && !OPERATOR_ENV.contains(k))
        .collect();
    anyhow::ensure!(
        proxy_knobs.is_empty(),
        "{} set, but auth resolved to dev (debug-build default) — set OMALE_AUTH=proxy",
        proxy_knobs.join(", ")
    );
    tracing::warn!(
        "auth: dev — X-Debug-Subject picks the identity (default 'dev'); debug builds only"
    );
    Ok(vec![Box::new(DevAuthenticator::default())])
}

fn proxy_authenticator(
    env: &impl Fn(&str) -> Option<String>,
) -> anyhow::Result<Vec<Box<dyn Authenticator>>> {
    let mut a = with_proxy_headers(Oauth2ProxyAuthenticator::new(), env);
    if let Some(peers) = env("OMALE_AUTH_TRUSTED_PEERS") {
        a = a
            .trusted_peers(peers.split(',').map(str::trim).filter(|p| !p.is_empty()))
            .map_err(|e| anyhow::anyhow!("OMALE_AUTH_TRUSTED_PEERS: {e}"))?;
    }
    a = with_proxy_secret(a, env)?;
    log_proxy_enforcement(&a);
    Ok(vec![Box::new(a)])
}

fn with_proxy_headers(
    mut a: Oauth2ProxyAuthenticator,
    env: &impl Fn(&str) -> Option<String>,
) -> Oauth2ProxyAuthenticator {
    if let Some(h) = env("OMALE_AUTH_USER_HEADER") {
        a = a.user_header(h.to_ascii_lowercase());
    }
    if let Some(h) = env("OMALE_AUTH_GROUPS_HEADER") {
        a = a.groups_header(h.to_ascii_lowercase());
    }
    if let Some(g) = env("OMALE_AUTH_OPERATOR_GROUP") {
        a = a.operator_group(g);
    }
    a
}

// Just log lines behind plain branches; tracing's macro expansion is what scores.
#[allow(clippy::cognitive_complexity)]
fn log_proxy_enforcement(a: &Oauth2ProxyAuthenticator) {
    if a.verifies_proxy() {
        tracing::info!("auth: proxy");
        return;
    }
    tracing::warn!(
        "auth: proxy, unenforced — forwarded identity headers are trusted from any \
         peer; set OMALE_AUTH_TRUSTED_PEERS or OMALE_AUTH_PROXY_SECRET unless the \
         network guarantees only the proxy reaches this listener"
    );
}

fn with_proxy_secret(
    a: Oauth2ProxyAuthenticator,
    env: &impl Fn(&str) -> Option<String>,
) -> anyhow::Result<Oauth2ProxyAuthenticator> {
    match (
        env("OMALE_AUTH_PROXY_SECRET"),
        env("OMALE_AUTH_PROXY_SECRET_HEADER"),
    ) {
        (Some(secret), header) => {
            Ok(a.shared_secret(header.as_deref().unwrap_or(DEFAULT_SECRET_HEADER), secret))
        }
        (None, Some(_)) => {
            anyhow::bail!("OMALE_AUTH_PROXY_SECRET_HEADER set without OMALE_AUTH_PROXY_SECRET")
        }
        (None, None) => Ok(a),
    }
}

/// Operator marking for identity providers that carry no groups. Each source
/// can only add the marking, never remove one the authenticator set.
#[derive(Debug, Clone, Default)]
pub(crate) struct OperatorPolicy {
    pub(crate) ids: std::collections::HashSet<String>,
    /// The listener's reachability becomes the operator check.
    pub(crate) by_listener: bool,
    /// Non-revoked members of this one org, per the declared directory.
    pub(crate) org: Option<String>,
}

impl OperatorPolicy {
    /// The sources needing no database lookup.
    fn apply(&self, s: &mut Subject, listener: Option<Listener>) {
        if self.ids.contains(&s.id.0) || (self.by_listener && listener == Some(Listener::Operator))
        {
            s.operator = true;
        }
    }
}

pub(crate) struct AuthChain {
    pub(crate) authenticators: Vec<Box<dyn Authenticator>>,
    pub(crate) operators: OperatorPolicy,
    /// For the operator-org lookup; set by `Host::build` once the context
    /// exists.
    pub(crate) ctx: Option<AppCtx>,
}

impl AuthChain {
    /// The org lookup runs only when nothing cheaper already marked the
    /// subject, and fails closed: a lookup error leaves it a non-operator.
    async fn mark_operator(&self, s: &mut Subject, listener: Option<Listener>) {
        self.operators.apply(s, listener);
        if s.operator {
            return;
        }
        let (Some(org), Some(ctx)) = (&self.operators.org, &self.ctx) else {
            return;
        };
        match ctx.membership_of(org, &s.id.0).await {
            Ok(Some((_, revoked))) => s.operator = !revoked,
            Ok(None) => {}
            Err(err) => tracing::error!(
                error = %err,
                "operator-org membership lookup failed; not marking operator (failing closed)"
            ),
        }
    }
}

/// The builder's operator policy is extended from the environment only when
/// the chain itself comes from the environment.
pub(crate) fn resolve_chain(
    explicit: Vec<Box<dyn Authenticator>>,
    mut operators: OperatorPolicy,
    env: impl Fn(&str) -> Option<String>,
    release: bool,
) -> anyhow::Result<AuthChain> {
    let from_env = explicit.is_empty();
    let authenticators = resolve_authenticators(explicit, &env, release)?;
    if from_env {
        operators_from_env(&mut operators, &trimmed(&env))?;
    }
    log_operator_policy(&operators);
    Ok(AuthChain {
        authenticators,
        operators,
        ctx: None,
    })
}

fn operators_from_env(
    operators: &mut OperatorPolicy,
    env: &impl Fn(&str) -> Option<String>,
) -> anyhow::Result<()> {
    if let Some(ids) = env("OMALE_AUTH_OPERATORS") {
        operators.ids.extend(
            ids.split(',')
                .map(str::trim)
                .filter(|i| !i.is_empty())
                .map(str::to_string),
        );
    }
    match env("OMALE_AUTH_OPERATOR_BY_LISTENER").as_deref() {
        None | Some("false" | "0") => {}
        Some("true" | "1") => operators.by_listener = true,
        Some(other) => {
            anyhow::bail!("OMALE_AUTH_OPERATOR_BY_LISTENER='{other}' — expected true or false")
        }
    }
    if let Some(org) = env("OMALE_AUTH_OPERATOR_ORG") {
        if let Some(built) = operators.org.as_deref().filter(|b| *b != org) {
            anyhow::bail!(
                "OMALE_AUTH_OPERATOR_ORG='{org}' contradicts the binary's .operator_org('{built}')"
            );
        }
        operators.org = Some(org);
    }
    Ok(())
}

// Just log lines behind plain branches; tracing's macro expansion is what scores.
#[allow(clippy::cognitive_complexity)]
fn log_operator_policy(operators: &OperatorPolicy) {
    if !operators.ids.is_empty() {
        tracing::info!(count = operators.ids.len(), "auth: allowlisted operators");
    }
    if let Some(org) = &operators.org {
        tracing::info!(org = %org, "auth: members of the operator org are operators");
    }
    if operators.by_listener {
        tracing::warn!(
            "auth: every authenticated subject on the operator listener is an operator — \
             whoever can reach that listener is staff; keep it off public networks"
        );
    }
}

/// Never rejects an anonymous request: routes that need identity extract
/// `Subject` (401 when absent), public routes ignore it.
pub(crate) async fn auth_mw(
    axum::extract::State(chain): axum::extract::State<Arc<AuthChain>>,
    req: Request,
    next: Next,
) -> Response {
    let (parts, body) = req.into_parts();
    let mut subject = match authenticate(&chain, &parts).await {
        Ok(subject) => subject,
        Err(refusal) => return refusal,
    };
    if let Some(s) = subject.as_mut() {
        chain
            .mark_operator(s, parts.extensions.get::<Listener>().copied())
            .await;
    }
    let mut req = Request::from_parts(parts, body);
    let actor = subject.as_ref().map(Actor::from);
    if let Some(a) = &actor {
        crate::telemetry::record("user.id", &a.id.0);
    }
    if let Some(s) = subject {
        req.extensions_mut().insert(s);
    }
    // Every ModuleTx the handler opens picks the actor up: every envelope
    // names who caused it without module code doing anything.
    with_actor(actor, next.run(req)).await
}

/// The first authenticator that recognizes the request wins; one that finds
/// its credentials invalid refuses the request outright.
async fn authenticate(
    chain: &AuthChain,
    parts: &http::request::Parts,
) -> Result<Option<Subject>, Response> {
    for a in chain.authenticators.iter() {
        match a.authenticate(parts).await {
            Ok(Some(s)) => return Ok(Some(s)),
            Ok(None) => continue,
            Err(AuthError::Invalid(msg)) => {
                return Err((
                    StatusCode::UNAUTHORIZED,
                    axum::Json(serde_json::json!({ "error": "unauthorized", "reason": msg })),
                )
                    .into_response());
            }
            Err(AuthError::Internal(msg)) => {
                tracing::error!(error = %msg, "authenticator failure");
                return Err(StatusCode::INTERNAL_SERVER_ERROR.into_response());
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
