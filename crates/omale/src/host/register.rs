//! `Host::module` captures everything the host needs from a module while its
//! type is still known, then erases it.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aide::axum::ApiRouter;

use super::app_ctx::AppCtx;
use super::{Host, NoGate};
use crate::entitlement::Requirements;
use crate::events::{DeliverFn, Necessity, SnapshotFn};
use crate::frontend::Frontend;
use crate::module::ops::ErasedOp;
use crate::module::{Module, ModuleCtx, ModuleRuntime};

pub(crate) type SetupFuture = Pin<Box<dyn Future<Output = anyhow::Result<ModuleSetup>> + Send>>;
/// Takes the module's resolved config section, deserialized inside the
/// closure because that is the only place `M` is still concrete.
pub(crate) type BindFn =
    Box<dyn FnOnce(Arc<ModuleRuntime>, AppCtx, Option<serde_json::Value>) -> SetupFuture + Send>;

pub(crate) struct PendingModule {
    pub(crate) name: &'static str,
    pub(crate) migrator: Option<sqlx::migrate::Migrator>,
    pub(crate) org_tables: &'static [&'static str],
    pub(crate) requirements: Requirements,
    /// (nav path, requirements).
    pub(crate) nav_requires: Vec<(&'static str, Requirements)>,
    pub(crate) widgets: Vec<crate::frontend::Widget>,
    /// Surfaces whose remote the shell boots at startup.
    pub(crate) boot: Vec<crate::frontend::SurfaceKind>,
    pub(crate) nav: Vec<crate::frontend::Nav>,
    pub(crate) produces: Vec<&'static str>,
    pub(crate) produces_schemas: Vec<(&'static str, serde_json::Value)>,
    /// (subject, declared trust) of every type the contract names.
    pub(crate) trust: Vec<(&'static str, crate::events::Trust)>,
    pub(crate) consumer_meta: Vec<ConsumerMeta>,
    /// Kept outside the bind closure for module selection to tell "producer
    /// disabled here" apart from "producer never declared a snapshot".
    pub(crate) snapshot_subjects: Vec<&'static str>,
    pub(crate) mount_at_root: bool,
    pub(crate) frontend: Option<Frontend>,
    pub(crate) ops: Vec<ErasedOp>,
    /// Timing is resolved against config at build.
    pub(crate) schedules: Vec<crate::schedule::ErasedSchedule>,
    /// An invalid kind declaration fails build.
    pub(crate) declared: Result<Option<Arc<dyn crate::declared::ErasedKinds>>, String>,
    pub(crate) bind: Option<BindFn>,
}

pub(crate) struct ConsumerMeta {
    pub(crate) subject: &'static str,
    pub(crate) necessity: Necessity,
    /// A `replicates:` edge rather than a plain consumer.
    pub(crate) replica: bool,
}

pub(crate) struct ModuleSetup {
    pub(crate) router: Option<ApiRouter<AppCtx>>,
    /// Mounted only on the operator listener.
    pub(crate) operator_router: Option<ApiRouter<AppCtx>>,
    pub(crate) consumers: Vec<BoundDelivery>,
    pub(crate) snapshots: Vec<BoundSnapshot>,
}

pub(crate) struct BoundDelivery {
    /// Relative, as declared.
    pub(crate) subject: String,
    pub(crate) deliver: DeliverFn,
    /// A `replicates:` edge, eligible for snapshot bootstrap.
    pub(crate) replica: bool,
}

pub(crate) struct BoundSnapshot {
    /// Relative, as declared.
    pub(crate) subject: String,
    pub(crate) schema_version: u16,
    pub(crate) snapshot: SnapshotFn,
}

impl Host<NoGate> {
    /// There is no `remove`: composition is additive, decided in the binary.
    pub fn module<M: Module>(mut self, module: M) -> Self {
        let module = Arc::new(module);
        let name = module.name();
        let migrator = module.migrator();
        let org_tables = module.org_tables();
        let requirements = module.requires();
        let nav_requires = module.nav_requires();
        let widgets = module.widgets();
        let boot = module.boot();
        let nav = module.nav();
        let contract = module.contract();
        let produces = contract.produces.clone();
        let produces_schemas = contract.produces_schemas.clone();
        let trust = contract.trust.clone();
        let consumer_meta: Vec<ConsumerMeta> = contract
            .consumers
            .iter()
            .map(|c| ConsumerMeta {
                subject: c.subject,
                necessity: c.necessity,
                replica: c.replica,
            })
            .collect();
        let snapshot_subjects: Vec<&'static str> =
            contract.snapshots.iter().map(|s| s.subject).collect();
        let mount_at_root = module.mount_at_root();
        let frontend = module.frontend();
        let ops = module
            .ops()
            .into_iter()
            .map(|op| crate::module::ops::erase::<M>(name, op))
            .collect();
        let schedules = module
            .schedules()
            .into_iter()
            .map(|s| crate::schedule::erase::<M>(s))
            .collect();
        let declared =
            crate::declared::erase::<M>(name, module.declared()).map_err(|e| e.to_string());

        let bind: BindFn = Box::new(move |rt, ctx, config_section| {
            Box::pin(async move {
                // Config must be set before routes()/start() read it; a bad
                // section fails the boot, naming the module.
                let config: M::Config = crate::config::section_into(name, config_section)?;
                let _ = rt.config.set(Arc::new(config));
                let mc = ModuleCtx::<M>::__from_runtime(rt.clone());
                let router = module.routes(&mc);
                let operator_router = module.operator_routes(&mc);
                // A read-only inspection runs `inspect`, not `start`: start
                // hooks write (seeding, sweeps, publishing).
                if ctx.inner.inspect {
                    module.inspect(&mc, &ctx).await?;
                } else {
                    module.start(&mc, &ctx).await?;
                }
                let any: Arc<dyn Any + Send + Sync> = module.clone();
                let consumers = contract
                    .consumers
                    .into_iter()
                    .map(|c| BoundDelivery {
                        subject: c.subject.to_string(),
                        deliver: (c.binder)(any.clone(), rt.clone()),
                        replica: c.replica,
                    })
                    .collect();
                let snapshots = contract
                    .snapshots
                    .into_iter()
                    .map(|s| BoundSnapshot {
                        subject: s.subject.to_string(),
                        schema_version: s.schema_version,
                        snapshot: (s.binder)(any.clone(), rt.clone()),
                    })
                    .collect();
                Ok(ModuleSetup {
                    router,
                    operator_router,
                    consumers,
                    snapshots,
                })
            })
        });

        self.modules.push(PendingModule {
            name,
            migrator,
            org_tables,
            requirements,
            nav_requires,
            widgets,
            boot,
            nav,
            produces,
            produces_schemas,
            trust,
            consumer_meta,
            snapshot_subjects,
            mount_at_root,
            frontend,
            ops,
            schedules,
            declared,
            bind: Some(bind),
        });
        self
    }
}
