use async_trait::async_trait;
use omale::{TenantId, Window};
use sqlx::PgPool;
use time::OffsetDateTime;

use crate::machine::{decision, step, Decision, Effect, Input, Policy, State};

/// Carries out the machine's effects: the application decides what confirm
/// and forfeit mean.
#[async_trait]
pub trait Reconciler: Send + Sync {
    async fn confirm(&self, tenant: &TenantId, resource: &str, w: Window) -> anyhow::Result<()>;
    async fn forfeit(&self, tenant: &TenantId, resource: &str, w: Window) -> anyhow::Result<()>;
}

/// One state row per tenant and resource, in a table owned by the quota-using
/// module. The table name is interpolated into SQL, so it must be trusted.
#[derive(Clone)]
pub struct QuotaStore {
    pool: PgPool,
    table: String,
}

impl QuotaStore {
    pub fn new(pool: PgPool, qualified_table: impl Into<String>) -> Self {
        Self {
            pool,
            table: qualified_table.into(),
        }
    }

    pub async fn provision(&self) -> anyhow::Result<()> {
        let ddl = format!(
            r#"
            CREATE TABLE IF NOT EXISTS {t} (
                tenant    TEXT NOT NULL,
                resource  TEXT NOT NULL,
                kind      TEXT NOT NULL DEFAULT 'ok',  -- ok | grace | denied
                breach_at TIMESTAMPTZ,
                deadline  TIMESTAMPTZ,
                updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
                PRIMARY KEY (tenant, resource)
            );
            "#,
            t = self.table
        );
        sqlx::raw_sql(&ddl).execute(&self.pool).await?;
        Ok(())
    }

    async fn load(&self, tenant: &TenantId, resource: &str) -> anyhow::Result<State> {
        let row: Option<(String, Option<OffsetDateTime>, Option<OffsetDateTime>)> =
            sqlx::query_as(&format!(
                "SELECT kind, breach_at, deadline FROM {} WHERE tenant=$1 AND resource=$2",
                self.table
            ))
            .bind(&tenant.0)
            .bind(resource)
            .fetch_optional(&self.pool)
            .await?;
        Ok(match row {
            None => State::Ok,
            Some((kind, breach_at, deadline)) => match kind.as_str() {
                "grace" => State::Grace {
                    breach_at: breach_at.unwrap_or(OffsetDateTime::UNIX_EPOCH),
                    deadline: deadline.unwrap_or(OffsetDateTime::UNIX_EPOCH),
                },
                "denied" => State::Denied,
                _ => State::Ok,
            },
        })
    }

    async fn save(&self, tenant: &TenantId, resource: &str, state: State) -> anyhow::Result<()> {
        let (kind, breach_at, deadline) = match state {
            State::Ok => ("ok", None, None),
            State::Grace {
                breach_at,
                deadline,
            } => ("grace", Some(breach_at), Some(deadline)),
            State::Denied => ("denied", None, None),
        };
        sqlx::query(&format!(
            "INSERT INTO {} (tenant, resource, kind, breach_at, deadline) VALUES ($1,$2,$3,$4,$5) \
             ON CONFLICT (tenant, resource) DO UPDATE \
               SET kind=$3, breach_at=$4, deadline=$5, updated_at=now()",
            self.table
        ))
        .bind(&tenant.0)
        .bind(resource)
        .bind(kind)
        .bind(breach_at)
        .bind(deadline)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Reads one row: no meter query and no network call on the request path.
    pub async fn gate(&self, tenant: &TenantId, resource: &str) -> anyhow::Result<Decision> {
        Ok(decision(self.load(tenant, resource).await?))
    }
}

pub struct Measurement<'a> {
    pub tenant: &'a TenantId,
    pub resource: &'a str,
    pub usage: i64,
    pub limit: Option<i64>,
    pub window: Window,
    pub now: OffsetDateTime,
}

/// Persists the new state, then runs the resulting effects through the
/// `Reconciler`.
pub async fn evaluate(
    store: &QuotaStore,
    reconciler: &dyn Reconciler,
    m: &Measurement<'_>,
    policy: &impl Policy,
) -> anyhow::Result<Decision> {
    let mut state = store.load(m.tenant, m.resource).await?;
    let mut effects = Vec::new();

    // A grace window that lapsed since the last tick forfeits before the fresh
    // reading can clear it.
    let (s1, e1) = step(state, Input::DeadlinePassed { at: m.now }, policy);
    state = s1;
    effects.extend(e1);

    let (s2, e2) = step(
        state,
        Input::Evaluated {
            usage: m.usage,
            limit: m.limit,
            at: m.now,
        },
        policy,
    );
    state = s2;
    effects.extend(e2);

    store.save(m.tenant, m.resource, state).await?;
    run_effects(reconciler, m.tenant, m.resource, m.window, &effects).await?;
    Ok(decision(state))
}

/// Which quota an operator waives.
pub struct Waiver<'a> {
    pub tenant: &'a TenantId,
    pub resource: &'a str,
    pub window: Window,
}

pub async fn waive(
    store: &QuotaStore,
    reconciler: &dyn Reconciler,
    w: &Waiver<'_>,
    policy: &impl Policy,
) -> anyhow::Result<Decision> {
    let state = store.load(w.tenant, w.resource).await?;
    let (next, effects) = step(state, Input::Waived, policy);
    store.save(w.tenant, w.resource, next).await?;
    run_effects(reconciler, w.tenant, w.resource, w.window, &effects).await?;
    Ok(decision(next))
}

async fn run_effects(
    reconciler: &dyn Reconciler,
    tenant: &TenantId,
    resource: &str,
    window: Window,
    effects: &[Effect],
) -> anyhow::Result<()> {
    for e in effects {
        match e {
            Effect::Confirm => reconciler.confirm(tenant, resource, window).await?,
            Effect::Forfeit => reconciler.forfeit(tenant, resource, window).await?,
        }
    }
    Ok(())
}
