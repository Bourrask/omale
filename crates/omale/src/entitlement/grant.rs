use std::collections::HashSet;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{Check, CheckSubject, Entitlement, Level, Verdict};
use crate::events::{DeliverFn, Delivery, Envelope, Event, Trust};
use crate::tenancy::{OrgId, SubjectId};

/// Emitted by authority modules (a licence import, an operator tool, a rollout
/// rule, a payment flow, …) and believed only from them. An event rather than
/// a call: enforcement reads local state and never round-trips the issuer.
/// Each grant is the current truth for its (source, scope): re-emitting
/// replaces the prior one, and an empty grant revokes.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Grant {
    pub subject: GrantSubject,
    pub features: std::collections::BTreeSet<String>,
    /// Feeds quota; merged per resource by maximum.
    pub limits: std::collections::BTreeMap<String, i64>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schemars(with = "Option<String>")]
    pub valid_until: Option<time::OffsetDateTime>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum GrantSubject {
    Deployment,
    Subject(SubjectId),
    Org(OrgId),
}

/// `kind` is `deployment`, `subject` or `org`; `id` is empty for the
/// deployment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantScope {
    pub kind: &'static str,
    pub id: String,
}

impl GrantSubject {
    pub fn scope(&self) -> GrantScope {
        let (kind, id) = match self {
            GrantSubject::Deployment => ("deployment", String::new()),
            GrantSubject::Subject(s) => ("subject", s.0.clone()),
            GrantSubject::Org(o) => ("org", o.0.clone()),
        };
        GrantScope { kind, id }
    }
}

impl Event for Grant {
    const NAME: &'static str = "omale.grant";
    const TRUST: Trust = Trust::Authorities;
}

/// Always composed ahead of the product's provider: an authority's grant
/// unlocks a feature with no product code.
pub struct GrantProvider {
    pub(crate) pool: sqlx::PgPool,
}

#[async_trait::async_trait]
impl Entitlement for GrantProvider {
    async fn check(&self, req: &Check) -> Verdict {
        let mut scopes = vec![GrantSubject::Deployment.scope()];
        match &req.subject {
            CheckSubject::Deployment => {}
            CheckSubject::Subject(s) => scopes.push(GrantSubject::Subject(s.clone()).scope()),
            CheckSubject::Org { org, subject } => {
                scopes.push(GrantSubject::Org(org.clone()).scope());
                scopes.push(GrantSubject::Subject(subject.clone()).scope());
            }
        }
        for GrantScope { kind, id } in scopes {
            let found: Result<Option<(bool,)>, _> = sqlx::query_as(
                "SELECT true FROM omale.grants \
                 WHERE scope_kind = $1 AND scope_id = $2 \
                   AND (valid_until IS NULL OR valid_until > now()) \
                   AND features ? $3 LIMIT 1",
            )
            .bind(kind)
            .bind(&id)
            .bind(&req.feature.0)
            .fetch_optional(&self.pool)
            .await;
            match found {
                Ok(Some(_)) => return Verdict::Allow(Level::Full),
                Ok(None) => {}
                // An Abstain would fall through to `when_unclaimed`, which may
                // be open: a failed lookup must veto.
                Err(e) => {
                    tracing::error!(feature = %req.feature.0, error = %e,
                        "entitlement: grants lookup failed; denying");
                    return Verdict::Deny("entitlement lookup failed".to_string());
                }
            }
        }
        Verdict::Abstain
    }
}

pub(crate) fn grants_fold(pool: sqlx::PgPool, authorities: HashSet<&'static str>) -> DeliverFn {
    Arc::new(move |env: Envelope, payload: serde_json::Value| {
        let pool = pool.clone();
        let is_authority = authorities.contains(env.source.as_str());
        Box::pin(async move {
            if !is_authority {
                return Ok(Delivery::Rejected("not a declared authority"));
            }
            let ev: Grant = serde_json::from_value(payload)?;
            let GrantScope { kind, id } = ev.subject.scope();
            let features = serde_json::to_value(&ev.features)?;
            let limits = serde_json::to_value(&ev.limits)?;
            sqlx::query(
                "INSERT INTO omale.grants \
                   (source, scope_kind, scope_id, features, limits, valid_until) \
                 VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (source, scope_kind, scope_id) DO UPDATE \
                   SET features = $4, limits = $5, valid_until = $6, updated_at = now()",
            )
            .bind(&ev.source)
            .bind(kind)
            .bind(&id)
            .bind(&features)
            .bind(&limits)
            .bind(ev.valid_until)
            .execute(&pool)
            .await?;
            Ok(Delivery::Done)
        })
    })
}
