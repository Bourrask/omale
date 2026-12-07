use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};

use sqlx::{PgConnection, Postgres, Transaction};

use super::Module;

/// Only the framework sets it, together with the `omale.org` session
/// variable: the two cannot drift.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OrgBinding {
    /// Org tables raise.
    Unbound,
    Org(String),
    CrossOrg,
}

/// A transaction on module `M`'s own schema, the only place events are
/// staged. Only omale constructs one. `commit`/`rollback` are its own methods
/// because sqlx's consume `self` and cannot be reached through `Deref`.
pub struct ModuleTx<'a, M: Module> {
    pub(crate) tx: Transaction<'a, Postgres>,
    pub(crate) org: OrgBinding,
    pub(crate) actor: Option<crate::tenancy::Actor>,
    pub(crate) module: &'static str,
    pub(crate) rt: std::sync::Arc<super::ModuleRuntime>,
    /// Closed with the transaction.
    pub(crate) span: tracing::Span,
    pub(super) _m: PhantomData<fn() -> M>,
}

impl<'a, M: Module> ModuleTx<'a, M> {
    /// Crate-private: deliveries bind the envelope's org, while modules use
    /// the typed constructors.
    pub(crate) async fn bind_org(&mut self, org: &str) -> anyhow::Result<()> {
        crate::tenancy::check_org_id(org)?;
        sqlx::query("SELECT set_config('omale.org', $1, true)")
            .bind(org)
            .execute(&mut *self.tx)
            .await?;
        self.org = OrgBinding::Org(org.to_string());
        Ok(())
    }

    /// For a module's own audit columns. Set by the host: module code
    /// cannot claim to be someone else. `None` outside a request (ops,
    /// timers, snapshot bootstrap) and for events staged without one.
    pub fn actor(&self) -> Option<&crate::tenancy::Actor> {
        self.actor.as_ref()
    }

    /// The same resolved config as `ModuleCtx::config`, for code that only
    /// holds a transaction (consumers, folds).
    pub fn config(&self) -> &M::Config {
        self.rt.config_as::<M::Config>()
    }

    pub async fn commit(self) -> anyhow::Result<()> {
        use tracing::Instrument;
        let span = self.span;
        span.record("omale.outcome", "commit");
        if let Err(e) = self.tx.commit().instrument(span.clone()).await {
            span.record("otel.status_code", "ERROR");
            return Err(e.into());
        }
        Ok(())
    }

    pub async fn rollback(self) -> anyhow::Result<()> {
        use tracing::Instrument;
        let span = self.span;
        span.record("omale.outcome", "rollback");
        self.tx.rollback().instrument(span).await?;
        Ok(())
    }

    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.tx
    }
}

impl<'a, M: Module> Deref for ModuleTx<'a, M> {
    type Target = Transaction<'a, Postgres>;
    fn deref(&self) -> &Self::Target {
        &self.tx
    }
}

impl<'a, M: Module> DerefMut for ModuleTx<'a, M> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.tx
    }
}
