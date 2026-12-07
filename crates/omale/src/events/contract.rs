use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use super::deliver::{deliver_one, deliver_replica};
use super::{Consumes, Envelope, Event, Necessity, Produces, Replicates, Snapshots, Trust};
use crate::module::{ModuleCtx, ModuleRuntime};

pub(crate) type DeliverFuture = Pin<Box<dyn Future<Output = anyhow::Result<Delivery>> + Send>>;
pub(crate) type DeliverFn = Arc<dyn Fn(Envelope, serde_json::Value) -> DeliverFuture + Send + Sync>;
pub(crate) type Binder =
    Box<dyn Fn(Arc<dyn Any + Send + Sync>, Arc<ModuleRuntime>) -> DeliverFn + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    Done,
    Rejected(&'static str),
    /// Already in the inbox: skipped.
    Duplicate,
}

pub struct ConsumerDecl {
    pub subject: &'static str,
    pub necessity: Necessity,
    /// Only replicas are bootstrapped from snapshots: replaying current truth
    /// into a business reaction would re-trigger its side effects.
    pub replica: bool,
    pub(crate) binder: Binder,
}

pub(crate) type SnapshotFuture =
    Pin<Box<dyn Future<Output = anyhow::Result<Vec<serde_json::Value>>> + Send>>;
pub(crate) type SnapshotFn = Arc<dyn Fn() -> SnapshotFuture + Send + Sync>;
pub(crate) type SnapshotBinder =
    Box<dyn Fn(Arc<dyn Any + Send + Sync>, Arc<ModuleRuntime>) -> SnapshotFn + Send + Sync>;

pub struct SnapshotDecl {
    pub subject: &'static str,
    pub schema_version: u16,
    pub(crate) binder: SnapshotBinder,
}

/// Built by `omale::contract!`; the generic bounds turn a
/// listed-but-unimplemented event into a compile error.
#[derive(Default)]
pub struct Contract {
    pub(crate) produces: Vec<&'static str>,
    pub(crate) produces_schemas: Vec<(&'static str, serde_json::Value)>,
    pub(crate) consumers: Vec<ConsumerDecl>,
    pub(crate) snapshots: Vec<SnapshotDecl>,
    /// Every type the contract names, in any role: the host checks they all
    /// agree on each subject's trust.
    pub(crate) trust: Vec<(&'static str, Trust)>,
}

impl Contract {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn produces_for<E: Event, M: Produces<E>>(&mut self) {
        self.trust.push((E::SUBJECT, E::TRUST));
        self.produces.push(E::SUBJECT);
        let schema =
            serde_json::to_value(schemars::schema_for!(E)).unwrap_or(serde_json::Value::Null);
        self.produces_schemas.push((E::SUBJECT, schema));
    }

    pub fn consumes_for<E: Event, M: Consumes<E>>(&mut self) {
        self.trust.push((E::SUBJECT, E::TRUST));
        let binder: Binder = Box::new(|any, rt| {
            let module: Arc<M> = any.downcast::<M>().expect("module type mismatch in binder");
            let deliver: DeliverFn = Arc::new(move |env, payload| {
                let module = module.clone();
                let rt = rt.clone();
                Box::pin(async move { deliver_one::<E, M>(module, rt, env, payload).await })
            });
            deliver
        });
        self.consumers.push(ConsumerDecl {
            subject: E::SUBJECT,
            necessity: <M as Consumes<E>>::NECESSITY,
            replica: false,
            binder,
        });
    }

    pub fn replicates_for<E: Event, M: Replicates<E>>(&mut self) {
        self.trust.push((E::SUBJECT, E::TRUST));
        let binder: Binder = Box::new(|any, rt| {
            let module: Arc<M> = any.downcast::<M>().expect("module type mismatch in binder");
            let deliver: DeliverFn = Arc::new(move |env, payload| {
                let module = module.clone();
                let rt = rt.clone();
                Box::pin(async move { deliver_replica::<E, M>(module, rt, env, payload).await })
            });
            deliver
        });
        self.consumers.push(ConsumerDecl {
            subject: E::SUBJECT,
            necessity: <M as Replicates<E>>::NECESSITY,
            replica: true,
            binder,
        });
    }

    pub fn snapshot_for<E: Event, M: Snapshots<E>>(&mut self) {
        self.trust.push((E::SUBJECT, E::TRUST));
        let binder: SnapshotBinder = Box::new(|any, rt| {
            let module: Arc<M> = any.downcast::<M>().expect("module type mismatch in binder");
            let snap: SnapshotFn = Arc::new(move || {
                let module = module.clone();
                let rt = rt.clone();
                Box::pin(async move {
                    let mc = ModuleCtx::<M>::__from_runtime(rt);
                    // Current truth spans every org.
                    let mut tx = mc.tx_cross_org().await?;
                    let evs = module.snapshot(&mut tx).await?;
                    tx.commit().await?;
                    evs.iter()
                        .map(|e| serde_json::to_value(e).map_err(Into::into))
                        .collect()
                })
            });
            snap
        });
        self.snapshots.push(SnapshotDecl {
            subject: E::SUBJECT,
            schema_version: E::SCHEMA_VERSION,
            binder,
        });
    }
}
