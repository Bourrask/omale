use std::any::Any;
use std::marker::PhantomData;
use std::sync::{Arc, OnceLock};

use sqlx::PgPool;

use super::{Module, ModuleTx, OrgBinding};

/// Reached only through the typed `ModuleCtx<M>`.
pub struct ModuleRuntime {
    #[allow(dead_code)]
    pub(crate) name: &'static str,
    pub(crate) schema: String,
    pub(crate) pool: PgPool,
    /// False only on an inspection of a database where this module has no
    /// schema yet: its pool cannot connect.
    pub(crate) provisioned: bool,
    /// Type-erased because the runtime is built before `M` is in scope; set
    /// once before `routes()`/`start()` run.
    pub(crate) config: OnceLock<Arc<dyn Any + Send + Sync>>,
    pub(crate) wiring: Arc<crate::events::wiring::Wiring>,
    pub(crate) metrics: crate::metrics::HostMetrics,
}

/// Handed by the host once `M`'s schema, pool and migrations exist. Cheap to
/// clone into handler closures.
///
/// Only the host constructs one, only for the module being mounted: a
/// module cannot obtain another module's context and publish as it.
pub struct ModuleCtx<M: Module + ?Sized> {
    pub(crate) rt: Arc<ModuleRuntime>,
    _m: PhantomData<fn() -> M>,
}

impl<M: Module + ?Sized> Clone for ModuleCtx<M> {
    fn clone(&self) -> Self {
        Self {
            rt: self.rt.clone(),
            _m: PhantomData,
        }
    }
}

impl ModuleRuntime {
    pub(crate) fn schema(&self) -> &str {
        &self.schema
    }
    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }
    pub(crate) fn module_name(&self) -> &'static str {
        self.name
    }

    /// Panics only if `C` is not the module this runtime was provisioned for,
    /// which only the string-keyed `TestApp::module_ctx` lookup can express.
    pub(crate) fn config_as<C: 'static>(&self) -> &C {
        self.config
            .get()
            .expect("module config is set during bind")
            .downcast_ref::<C>()
            .expect("ModuleCtx type matches its runtime by construction")
    }
}

impl<M: Module> ModuleCtx<M> {
    #[doc(hidden)]
    pub fn __from_runtime(rt: Arc<ModuleRuntime>) -> Self {
        Self {
            rt,
            _m: PhantomData,
        }
    }

    pub fn schema(&self) -> &str {
        &self.rt.schema
    }

    /// Starts *unbound*: fine for module-internal tables and the outbox, but
    /// touching a declared org table raises. Bind an org with
    /// [`crate::tenancy::OrgScope::tx`], [`Self::tx_for_org`] or
    /// [`Self::tx_cross_org`].
    pub async fn tx(&self) -> anyhow::Result<ModuleTx<'static, M>> {
        self.begin(OrgBinding::Unbound, false).await
    }

    /// Always sets the org setting, even to unbound: a value left on a
    /// pooled connection never leaks in.
    async fn begin(
        &self,
        org: OrgBinding,
        read_write: bool,
    ) -> anyhow::Result<ModuleTx<'static, M>> {
        use tracing::Instrument;
        if let OrgBinding::Org(o) = &org {
            crate::tenancy::check_org_id(o)?;
        }
        let setting = match &org {
            OrgBinding::Unbound => "",
            OrgBinding::CrossOrg => "*",
            OrgBinding::Org(o) => o.as_str(),
        };
        let span = crate::telemetry::db_transaction_span(self.rt.name, &self.rt.pool);
        let open = async {
            let mut tx = self.rt.pool.begin().await?;
            if read_write {
                sqlx::query("SET TRANSACTION READ WRITE")
                    .execute(&mut *tx)
                    .await?;
            }
            sqlx::query("SELECT set_config('omale.org', $1, true)")
                .bind(setting)
                .execute(&mut *tx)
                .await?;
            anyhow::Ok(tx)
        };
        let tx = match open.instrument(span.clone()).await {
            Ok(tx) => tx,
            Err(e) => {
                span.record("otel.status_code", "ERROR");
                return Err(e);
            }
        };
        Ok(ModuleTx {
            tx,
            org,
            actor: crate::tenancy::current_actor(),
            module: self.rt.name,
            rt: self.rt.clone(),
            span,
            _m: PhantomData,
        })
    }

    /// Read-write even on an inspection boot's read-only pool, for the
    /// declared-resources reconciler, whose plan transaction is always rolled
    /// back.
    pub(crate) async fn tx_read_write(&self) -> anyhow::Result<ModuleTx<'static, M>> {
        self.begin(OrgBinding::Unbound, true).await
    }

    /// For work whose org is known from context (a job's target org). Events
    /// staged in it carry the org, and downstream consumers inherit the
    /// binding.
    pub async fn tx_for_org(
        &self,
        org: &crate::tenancy::OrgId,
    ) -> anyhow::Result<ModuleTx<'static, M>> {
        self.begin(OrgBinding::Org(org.0.clone()), false).await
    }

    /// The only spelling under which an org table shows every org's rows:
    /// auditing cross-org reads is a text search.
    pub async fn tx_cross_org(&self) -> anyhow::Result<ModuleTx<'static, M>> {
        self.begin(OrgBinding::CrossOrg, false).await
    }

    pub fn pool(&self) -> &PgPool {
        &self.rt.pool
    }

    /// Precedence: struct defaults < `.config_value(...)` < config file <
    /// env. A bad section fails the boot: this is always valid.
    pub fn config(&self) -> &M::Config {
        self.rt.config_as::<M::Config>()
    }

    /// Whether the product composes a producer of `E` that the host trusts
    /// and this instance can receive from, or declares `E` external. Fixed at
    /// boot. Meaningful for a `Necessity::Optional` edge (a `Required` one
    /// fails the boot when unwired); prefer the declarative
    /// `requires_producer` on `Requirements` and `Schedule`.
    pub fn wired<E: crate::Event>(&self) -> bool {
        self.rt.wiring.is_wired(E::NAME)
    }

    /// Prefixed with the module's id and served on the operator listener's
    /// `/metrics`.
    pub fn metrics(&self) -> crate::metrics::ModuleMetrics {
        crate::metrics::ModuleMetrics::new(self.rt.name, self.rt.metrics.clone())
    }
}
