//! Billing as three separate concerns: a unit-opaque append-only [`Ledger`],
//! a [`Meter`] reading usage per window, and [`Commerce`] moving money. They
//! are deliberately not one aggregate, and none of them answers entitlement:
//! that comes only from grants, so a failing payment provider can never sit in
//! the enforcement path.

use async_trait::async_trait;
use sqlx::PgPool;

/// Opaque to the framework: a subject, an org or a deployment id, as the
/// product chooses.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TenantId(pub String);

/// Half-open: `from` inclusive, `to` exclusive.
#[derive(Debug, Clone, Copy)]
pub struct Window {
    pub from: time::OffsetDateTime,
    pub to: time::OffsetDateTime,
}

/// `unit` is free text (`"USD"`, `"GB"`, `"credits"`) that the framework never
/// interprets.
#[derive(Debug, Clone)]
pub struct Entry {
    pub tenant: TenantId,
    pub resource: String,
    pub value: i64,
    pub unit: String,
    pub note: Option<String>,
}

/// Append-only record of what was consumed, owed or paid.
#[async_trait]
pub trait Ledger: Send + Sync {
    async fn append(&self, entry: &Entry) -> anyhow::Result<()>;
    /// Sums `value` without looking at `unit`: callers keep one unit per
    /// resource.
    async fn total(&self, tenant: &TenantId, resource: &str, w: Window) -> anyhow::Result<i64>;
}

#[async_trait]
pub trait Meter: Send + Sync {
    async fn usage(&self, tenant: &TenantId, resource: &str, w: Window) -> anyhow::Result<i64>;
}

/// Allowed to fail and never consulted by enforcement, so a payment provider
/// outage cannot lock anyone out.
#[async_trait]
pub trait Commerce: Send + Sync {
    /// Returns an opaque reference such as a checkout URL or an invoice id.
    async fn charge(&self, tenant: &TenantId, sku: &str) -> anyhow::Result<String>;
}

/// Owns its own table; call [`provision`](Self::provision) once from the
/// owning module's `start`.
#[derive(Clone)]
pub struct PgLedger {
    pool: PgPool,
    table: String,
}

impl PgLedger {
    /// `qualified_table` is interpolated into SQL unescaped, so it must be a
    /// trusted, schema-qualified name.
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
                id       BIGSERIAL PRIMARY KEY,
                tenant   TEXT NOT NULL,
                resource TEXT NOT NULL,
                value    BIGINT NOT NULL,
                unit     TEXT NOT NULL,
                note     TEXT,
                at       TIMESTAMPTZ NOT NULL DEFAULT now()
            );
            CREATE INDEX IF NOT EXISTS {idx} ON {t} (tenant, resource, at);
            "#,
            t = self.table,
            idx = self.table.replace(['.', '"'], "_") + "_by_tenant",
        );
        sqlx::raw_sql(&ddl).execute(&self.pool).await?;
        Ok(())
    }
}

#[async_trait]
impl Ledger for PgLedger {
    async fn append(&self, entry: &Entry) -> anyhow::Result<()> {
        sqlx::query(&format!(
            "INSERT INTO {} (tenant, resource, value, unit, note) VALUES ($1,$2,$3,$4,$5)",
            self.table
        ))
        .bind(&entry.tenant.0)
        .bind(&entry.resource)
        .bind(entry.value)
        .bind(&entry.unit)
        .bind(&entry.note)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn total(&self, tenant: &TenantId, resource: &str, w: Window) -> anyhow::Result<i64> {
        let (sum,): (Option<i64>,) = sqlx::query_as(&format!(
            "SELECT sum(value) FROM {} WHERE tenant=$1 AND resource=$2 AND at >= $3 AND at < $4",
            self.table
        ))
        .bind(&tenant.0)
        .bind(resource)
        .bind(w.from)
        .bind(w.to)
        .fetch_one(&self.pool)
        .await?;
        Ok(sum.unwrap_or(0))
    }
}

#[derive(Clone)]
pub struct PgMeter {
    ledger: PgLedger,
}

impl PgMeter {
    pub fn new(ledger: PgLedger) -> Self {
        Self { ledger }
    }
}

#[async_trait]
impl Meter for PgMeter {
    async fn usage(&self, tenant: &TenantId, resource: &str, w: Window) -> anyhow::Result<i64> {
        self.ledger.total(tenant, resource, w).await
    }
}
