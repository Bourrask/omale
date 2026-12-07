//! Ready-made folds for modules that replicate framework records. The host
//! offers no module-facing view of its own tables: an ambient read would be a
//! cross-module dependency no contract declares. A module declares
//! `replicates: [Grant]` instead and keeps its own copy. The host checks
//! provenance before a fold runs: a fold can trust what it is handed.

use crate::entitlement::CheckSubject;
use crate::module::Module;
use crate::module::{ModuleCtx, ModuleTx};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantedLimit {
    /// The product's default applies.
    NoGrant,
    /// A grant carries a negative value: explicitly unlimited.
    Unlimited,
    /// The most generous bounded value across matching grants.
    Bounded(i64),
}

impl GrantedLimit {
    /// `None` means unlimited, for `default` and the result alike.
    pub fn or_default(self, default: Option<i64>) -> Option<i64> {
        match self {
            GrantedLimit::NoGrant => default,
            GrantedLimit::Unlimited => None,
            GrantedLimit::Bounded(v) => Some(v),
        }
    }
}

/// A module-local copy of [`crate::entitlement::Grant`]s with the host's
/// semantics: one row per (processor, scope), the latest grant wins.
pub mod grants {
    use super::*;
    use crate::entitlement::Grant;

    /// Idempotent; call from `Module::start`.
    pub async fn provision<M: Module>(mc: &ModuleCtx<M>) -> anyhow::Result<()> {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS _omale_grants (
                source      TEXT NOT NULL,
                scope_kind  TEXT NOT NULL,   -- 'deployment' | 'subject' | 'org'
                scope_id    TEXT NOT NULL,   -- '' for deployment
                features    JSONB NOT NULL DEFAULT '[]'::jsonb,
                limits      JSONB NOT NULL DEFAULT '{}'::jsonb,
                valid_until TIMESTAMPTZ,
                updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
                PRIMARY KEY (source, scope_kind, scope_id)
            );
            CREATE INDEX IF NOT EXISTS _omale_grants_by_scope
                ON _omale_grants (scope_kind, scope_id);",
        )
        .execute(mc.pool())
        .await?;
        Ok(())
    }

    /// An idempotent upsert, since snapshot bootstrap may overlap live
    /// delivery.
    pub async fn fold<M: Module>(ev: &Grant, tx: &mut ModuleTx<'_, M>) -> anyhow::Result<()> {
        let crate::entitlement::GrantScope { kind, id } = ev.subject.scope();
        let features = serde_json::to_value(&ev.features)?;
        let limits = serde_json::to_value(&ev.limits)?;
        sqlx::query(
            "INSERT INTO _omale_grants \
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
        .execute(tx.conn())
        .await?;
        Ok(())
    }

    /// Most generous wins across the deployment's and `scope`'s valid grants:
    /// any negative value means **unlimited**, otherwise the maximum.
    pub async fn granted_limit<M: Module>(
        tx: &mut ModuleTx<'_, M>,
        scope: &CheckSubject,
        resource: &str,
    ) -> anyhow::Result<GrantedLimit> {
        let mut scopes: Vec<(&str, String)> = vec![("deployment", String::new())];
        match scope {
            CheckSubject::Deployment => {}
            CheckSubject::Subject(s) => scopes.push(("subject", s.0.clone())),
            CheckSubject::Org { org, subject } => {
                scopes.push(("org", org.0.clone()));
                scopes.push(("subject", subject.0.clone()));
            }
        }
        let mut granted = GrantedLimit::NoGrant;
        for (kind, id) in scopes {
            let values: Vec<(i64,)> = sqlx::query_as(
                "SELECT (limits->>$3)::bigint FROM _omale_grants \
                 WHERE scope_kind = $1 AND scope_id = $2 \
                   AND (valid_until IS NULL OR valid_until > now()) \
                   AND limits ? $3",
            )
            .bind(kind)
            .bind(&id)
            .bind(resource)
            .fetch_all(tx.conn())
            .await?;
            for (v,) in values {
                granted = match (granted, v) {
                    (GrantedLimit::Unlimited, _) => GrantedLimit::Unlimited,
                    (_, v) if v < 0 => GrantedLimit::Unlimited,
                    (GrantedLimit::Bounded(prev), v) => GrantedLimit::Bounded(prev.max(v)),
                    (GrantedLimit::NoGrant, v) => GrantedLimit::Bounded(v),
                };
            }
        }
        Ok(granted)
    }
}
