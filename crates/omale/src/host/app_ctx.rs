//! The context handed to `start` hooks and ops. It deliberately offers modules
//! no cross-module reads: a module that needs another module's facts declares
//! a replica in its contract, where the edge is visible to contract validation,
//! the debug console and split-deployment checks.

use std::sync::Arc;

use sqlx::PgPool;

#[derive(Clone)]
pub struct AppCtx {
    pub(crate) inner: Arc<AppCtxInner>,
}

pub(crate) struct AppCtxInner {
    pub(crate) host_pool: PgPool,
    pub(crate) deployment_id: uuid::Uuid,
    pub(crate) op_mode: bool,
    /// No `start()` runs in an inspection boot.
    pub(crate) inspect: bool,
    pub(crate) metrics: crate::metrics::HostMetrics,
}

impl AppCtx {
    /// Per-installation identity, generated at first start and persisted.
    pub fn deployment_id(&self) -> uuid::Uuid {
        self.inner.deployment_id
    }

    /// True when built for a one-shot op rather than to serve. A `start` hook
    /// uses it to skip what only a serving instance may record (an "installed
    /// at" date, a first-boot marker): an op, a dry run included, must not
    /// stamp the deployment as live.
    pub fn op_mode(&self) -> bool {
        self.inner.op_mode
    }

    /// Operational numbers about the deployment, the structured form of what
    /// the operator listener's `/metrics` serves.
    pub fn metrics(&self) -> &crate::metrics::HostMetrics {
        &self.inner.metrics
    }

    /// The tenancy guard's read of the host's membership fold: `(role,
    /// revoked)`. `pub(crate)`, keeping ambient
    /// cross-module views out of the public API.
    pub(crate) async fn membership_of(
        &self,
        org: &str,
        subject: &str,
    ) -> anyhow::Result<Option<(Option<String>, bool)>> {
        let row: Option<(Option<String>, bool)> = sqlx::query_as(
            "SELECT role, revoked FROM omale.membership WHERE org = $1 AND subject = $2",
        )
        .bind(org)
        .bind(subject)
        .fetch_optional(&self.inner.host_pool)
        .await?;
        Ok(row)
    }

    /// Live memberships of one subject, sorted by org, for `/_omale/me`.
    pub(crate) async fn memberships_for(
        &self,
        subject: &str,
    ) -> anyhow::Result<Vec<(String, Option<String>)>> {
        let rows: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT org, role FROM omale.membership \
             WHERE subject = $1 AND NOT revoked ORDER BY org",
        )
        .bind(subject)
        .fetch_all(&self.inner.host_pool)
        .await?;
        Ok(rows)
    }
}
