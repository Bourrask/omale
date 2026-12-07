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
    pub name: &'static str,
    pub necessity: Necessity,
    /// The event's Rust type, last path segment, for boot errors.
    pub(crate) type_name: &'static str,
    /// Only replicas are bootstrapped from snapshots: replaying current truth
    /// into a business reaction would re-trigger its side effects.
    pub replica: bool,
    pub(crate) binder: Binder,
}

/// Each item with the org its delivery binds.
pub(crate) type SnapshotFuture =
    Pin<Box<dyn Future<Output = anyhow::Result<Vec<(Option<String>, serde_json::Value)>>> + Send>>;
pub(crate) type SnapshotFn = Arc<dyn Fn() -> SnapshotFuture + Send + Sync>;
pub(crate) type SnapshotBinder =
    Box<dyn Fn(Arc<dyn Any + Send + Sync>, Arc<ModuleRuntime>) -> SnapshotFn + Send + Sync>;

pub struct SnapshotDecl {
    pub name: &'static str,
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
    /// agree on each event's trust.
    pub(crate) trust: Vec<(&'static str, Trust)>,
}

impl Contract {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn produces_for<E: Event, M: Produces<E>>(&mut self) {
        self.trust.push((E::NAME, E::TRUST));
        self.produces.push(E::NAME);
        let schema =
            serde_json::to_value(schemars::schema_for!(E)).unwrap_or(serde_json::Value::Null);
        self.produces_schemas.push((E::NAME, schema));
    }

    pub fn consumes_for<E: Event, M: Consumes<E>>(&mut self) {
        self.consumes_with::<E, M>(<M as Consumes<E>>::NECESSITY);
    }

    /// `contract!`'s `optional` marker. The impl's `NECESSITY` cannot make
    /// the edge required again: either one marking it optional is enough.
    pub fn consumes_optional_for<E: Event, M: Consumes<E>>(&mut self) {
        self.consumes_with::<E, M>(Necessity::Optional);
    }

    fn consumes_with<E: Event, M: Consumes<E>>(&mut self, necessity: Necessity) {
        self.trust.push((E::NAME, E::TRUST));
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
            name: E::NAME,
            necessity,
            type_name: short_type_name::<E>(),
            replica: false,
            binder,
        });
    }

    pub fn replicates_for<E: Event, M: Replicates<E>>(&mut self) {
        self.replicates_with::<E, M>(<M as Replicates<E>>::NECESSITY);
    }

    /// As [`Self::consumes_optional_for`].
    pub fn replicates_optional_for<E: Event, M: Replicates<E>>(&mut self) {
        self.replicates_with::<E, M>(Necessity::Optional);
    }

    fn replicates_with<E: Event, M: Replicates<E>>(&mut self, necessity: Necessity) {
        self.trust.push((E::NAME, E::TRUST));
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
            name: E::NAME,
            necessity,
            type_name: short_type_name::<E>(),
            replica: true,
            binder,
        });
    }

    pub fn snapshot_for<E: Event, M: Snapshots<E>>(&mut self) {
        self.trust.push((E::NAME, E::TRUST));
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
                    evs.into_iter()
                        .map(|s| Ok((s.org.map(|o| o.0), serde_json::to_value(&s.event)?)))
                        .collect()
                })
            });
            snap
        });
        self.snapshots.push(SnapshotDecl {
            name: E::NAME,
            schema_version: E::SCHEMA_VERSION,
            binder,
        });
    }
}

fn short_type_name<E>() -> &'static str {
    let full = std::any::type_name::<E>();
    // Generic arguments may hold `::` too, so split only before them.
    let head = full.split('<').next().unwrap_or(full);
    let start = head.rfind("::").map_or(0, |i| i + 2);
    &full[start..]
}
