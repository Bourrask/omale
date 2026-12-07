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

fn resolve_authenticators(
    explicit: Vec<Box<dyn Authenticator>>,
    env: impl Fn(&str) -> Option<String>,
    release: bool,
) -> anyhow::Result<Vec<Box<dyn Authenticator>>> {
    let env = |k: &str| {
        env(k)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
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
        "dev" => {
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
        "proxy" => {
            let mut a = Oauth2ProxyAuthenticator::new();
            if let Some(h) = env("OMALE_AUTH_USER_HEADER") {
                a = a.user_header(h.to_ascii_lowercase());
            }
            if let Some(h) = env("OMALE_AUTH_GROUPS_HEADER") {
                a = a.groups_header(h.to_ascii_lowercase());
            }
            if let Some(g) = env("OMALE_AUTH_OPERATOR_GROUP") {
                a = a.operator_group(g);
            }
            if let Some(peers) = env("OMALE_AUTH_TRUSTED_PEERS") {
                a = a
                    .trusted_peers(peers.split(',').map(str::trim).filter(|p| !p.is_empty()))
                    .map_err(|e| anyhow::anyhow!("OMALE_AUTH_TRUSTED_PEERS: {e}"))?;
            }
            match (
                env("OMALE_AUTH_PROXY_SECRET"),
                env("OMALE_AUTH_PROXY_SECRET_HEADER"),
            ) {
                (Some(secret), header) => {
                    a = a.shared_secret(header.as_deref().unwrap_or(DEFAULT_SECRET_HEADER), secret);
                }
                (None, Some(_)) => anyhow::bail!(
                    "OMALE_AUTH_PROXY_SECRET_HEADER set without OMALE_AUTH_PROXY_SECRET"
                ),
                (None, None) => {}
            }
            if !a.verifies_proxy() {
                tracing::warn!(
                    "auth: proxy, unenforced — forwarded identity headers are trusted from any \
                     peer; set OMALE_AUTH_TRUSTED_PEERS or OMALE_AUTH_PROXY_SECRET unless the \
                     network guarantees only the proxy reaches this listener"
                );
            } else {
                tracing::info!("auth: proxy");
            }
            Ok(vec![Box::new(a)])
        }
        other => anyhow::bail!("OMALE_AUTH='{other}' — expected 'dev' or 'proxy'"),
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
    let env = |k: &str| {
        env(k)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    if from_env {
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
    }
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
    Ok(AuthChain {
        authenticators,
        operators,
        ctx: None,
    })
}

/// Never rejects an anonymous request: routes that need identity extract
/// `Subject` (401 when absent), public routes ignore it.
pub(crate) async fn auth_mw(
    axum::extract::State(chain): axum::extract::State<Arc<AuthChain>>,
    mut req: Request,
    next: Next,
) -> Response {
    let (parts, body) = req.into_parts();
    let mut subject: Option<Subject> = None;
    for a in chain.authenticators.iter() {
        match a.authenticate(&parts).await {
            Ok(Some(s)) => {
                subject = Some(s);
                break;
            }
            Ok(None) => continue,
            Err(AuthError::Invalid(msg)) => {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(serde_json::json!({ "error": "unauthorized", "reason": msg })),
                )
                    .into_response();
            }
            Err(AuthError::Internal(msg)) => {
                tracing::error!(error = %msg, "authenticator failure");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        }
    }
    if let Some(s) = subject.as_mut() {
        chain
            .mark_operator(s, parts.extensions.get::<Listener>().copied())
            .await;
    }
    req = Request::from_parts(parts, body);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tenancy::auth::tests::{from_peer, parts, USER};
    use crate::SingleTenant;
    use http::request::Parts;

    fn resolve(
        explicit: Vec<Box<dyn Authenticator>>,
        vars: &[(&str, &str)],
        release: bool,
    ) -> anyhow::Result<AuthChain> {
        let vars: Vec<(String, String)> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        resolve_chain(
            explicit,
            OperatorPolicy::default(),
            move |k| vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()),
            release,
        )
    }

    async fn subject(chain: &AuthChain, p: &Parts) -> Result<Option<Subject>, ()> {
        let mut s = chain.authenticators[0]
            .authenticate(p)
            .await
            .map_err(|_| ())?;
        if let Some(s) = s.as_mut() {
            chain
                .operators
                .apply(s, p.extensions.get::<Listener>().copied());
        }
        Ok(s)
    }

    async fn who(chain: &AuthChain, p: &Parts) -> Result<Option<String>, ()> {
        Ok(subject(chain, p).await?.map(|s| s.id.0))
    }

    #[tokio::test]
    async fn unset_auth_is_dev_in_debug_and_proxy_in_release() {
        let debug = resolve(vec![], &[], false).unwrap();
        assert_eq!(who(&debug, &parts(&[])).await, Ok(Some("dev".into())));

        let release = resolve(vec![], &[], true).unwrap();
        assert_eq!(who(&release, &parts(&[])).await, Ok(None));
        assert_eq!(
            who(&release, &parts(&[USER])).await,
            Ok(Some("ada@example.com".into()))
        );
        // Blank counts as unset.
        let blank = resolve(vec![], &[("OMALE_AUTH", " ")], true).unwrap();
        assert_eq!(who(&blank, &parts(&[])).await, Ok(None));
    }

    #[tokio::test]
    async fn dev_is_refused_in_release() {
        let err = resolve(vec![], &[("OMALE_AUTH", "dev")], true)
            .err()
            .expect("must fail boot");
        assert!(
            err.to_string().contains("refused in a release build"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn proxy_mode_reads_its_knobs() {
        let chain = resolve(
            vec![],
            &[
                ("OMALE_AUTH", "proxy"),
                ("OMALE_AUTH_TRUSTED_PEERS", "10.0.0.0/8, 127.0.0.1"),
                ("OMALE_AUTH_PROXY_SECRET", "s3cret"),
                ("OMALE_AUTH_OPERATOR_GROUP", "ops"),
                ("OMALE_AUTH_USER_HEADER", "X-Auth-User"),
            ],
            false,
        )
        .unwrap();
        let ok = from_peer(
            "10.1.1.1:1",
            &[
                ("x-auth-user", "ada"),
                ("x-forwarded-groups", "ops"),
                (DEFAULT_SECRET_HEADER, "s3cret"),
            ],
        );
        let s = subject(&chain, &ok).await.unwrap().unwrap();
        assert_eq!(s.id.0, "ada");
        assert!(s.operator);
        let bad_peer = from_peer(
            "192.168.0.1:1",
            &[("x-auth-user", "ada"), (DEFAULT_SECRET_HEADER, "s3cret")],
        );
        assert_eq!(who(&chain, &bad_peer).await, Err(()));
        let no_secret = from_peer("10.1.1.1:1", &[("x-auth-user", "ada")]);
        assert_eq!(who(&chain, &no_secret).await, Err(()));
    }

    #[tokio::test]
    async fn misconfiguration_fails_boot() {
        for (vars, release, needle) in [
            (
                vec![("OMALE_AUTH", "oidc")],
                false,
                "expected 'dev' or 'proxy'",
            ),
            (
                vec![("OMALE_AUTH_OPERATOR_GROUP", "ops")],
                false,
                "auth resolved to dev",
            ),
            (
                vec![("OMALE_AUTH_TRUSTED_PEERS", "10.0.0.0/33")],
                true,
                "OMALE_AUTH_TRUSTED_PEERS",
            ),
            (
                vec![("OMALE_AUTH_PROXY_SECRET_HEADER", "x-s")],
                true,
                "without OMALE_AUTH_PROXY_SECRET",
            ),
        ] {
            let err = resolve(vec![], &vars, release)
                .err()
                .expect("must fail boot")
                .to_string();
            assert!(err.contains(needle), "{vars:?}: {err}");
        }
    }

    #[tokio::test]
    async fn an_explicit_chain_wins_and_rejects_auth_env() {
        let chain = resolve(vec![Box::new(SingleTenant::default())], &[], true).unwrap();
        assert_eq!(who(&chain, &parts(&[])).await, Ok(Some("local".into())));

        let err = resolve(
            vec![Box::new(SingleTenant::default())],
            &[("OMALE_AUTH", "proxy")],
            true,
        )
        .err()
        .expect("must fail boot");
        assert!(err.to_string().contains("fixed by the binary"), "{err}");
    }

    fn on_listener(l: Listener, headers: &[(&str, &str)]) -> Parts {
        let mut p = parts(headers);
        p.extensions.insert(l);
        p
    }

    async fn is_operator(chain: &AuthChain, p: &Parts) -> Option<bool> {
        subject(chain, p).await.unwrap().map(|s| s.operator)
    }

    #[tokio::test]
    async fn allowlisted_operators_from_env_in_either_mode() {
        for (mode, user) in [
            ("proxy", ("x-forwarded-email", "ada@example.com")),
            ("dev", ("x-debug-subject", "ada@example.com")),
        ] {
            let chain = resolve(
                vec![],
                &[
                    ("OMALE_AUTH", mode),
                    ("OMALE_AUTH_OPERATORS", "root@x, ada@example.com"),
                ],
                false,
            )
            .unwrap();
            let p = on_listener(Listener::App, &[user]);
            assert_eq!(is_operator(&chain, &p).await, Some(true), "{mode}");
            let other = on_listener(Listener::App, &[(user.0, "bob@example.com")]);
            assert_eq!(is_operator(&chain, &other).await, Some(false), "{mode}");
        }
    }

    #[tokio::test]
    async fn operator_by_listener_promotes_only_there_and_only_the_authenticated() {
        let chain = resolve(
            vec![],
            &[
                ("OMALE_AUTH", "proxy"),
                ("OMALE_AUTH_OPERATOR_BY_LISTENER", "true"),
            ],
            true,
        )
        .unwrap();
        let op = on_listener(Listener::Operator, &[USER]);
        assert_eq!(is_operator(&chain, &op).await, Some(true));
        let app = on_listener(Listener::App, &[USER]);
        assert_eq!(is_operator(&chain, &app).await, Some(false));
        // No identity: nothing to promote — still anonymous.
        let anon = on_listener(Listener::Operator, &[]);
        assert_eq!(is_operator(&chain, &anon).await, None);

        let err = resolve(vec![], &[("OMALE_AUTH_OPERATOR_BY_LISTENER", "yes")], true)
            .err()
            .expect("must fail boot");
        assert!(err.to_string().contains("expected true or false"), "{err}");
    }

    #[tokio::test]
    async fn the_policy_never_demotes() {
        let chain = resolve(vec![], &[("OMALE_AUTH", "proxy")], false).unwrap();
        // Chain resolved without policy; an authenticator's own marking stays.
        let dev = resolve(vec![], &[], false).unwrap();
        let p = on_listener(Listener::App, &[("x-debug-operator", "true")]);
        assert_eq!(is_operator(&dev, &p).await, Some(true));
        assert!(chain.operators.ids.is_empty() && !chain.operators.by_listener);
    }

    #[test]
    fn operator_org_from_env_and_its_conflicts() {
        // Mode-independent: valid under dev, not a "proxy knob".
        let chain = resolve(vec![], &[("OMALE_AUTH_OPERATOR_ORG", " staff ")], false).unwrap();
        assert_eq!(chain.operators.org.as_deref(), Some("staff"));

        let built = OperatorPolicy {
            org: Some("staff".into()),
            ..Default::default()
        };
        let env = |k: &str| (k == "OMALE_AUTH_OPERATOR_ORG").then(|| "ops".to_string());
        let err = resolve_chain(vec![], built.clone(), env, false)
            .err()
            .expect("must fail boot");
        assert!(err.to_string().contains("contradicts"), "{err}");
        let same = |k: &str| (k == "OMALE_AUTH_OPERATOR_ORG").then(|| "staff".to_string());
        assert!(resolve_chain(vec![], built, same, false).is_ok());
    }
}
