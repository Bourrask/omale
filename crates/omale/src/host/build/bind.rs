//! Provisioning and binding each enabled module: schedules, consumers,
//! snapshots, routers behind the module gate, and the manifest slots of its
//! surfaces.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use aide::axum::ApiRouter;
use axum::Extension;
use sqlx::PgPool;

use super::manifest::module_slots;
use super::settings::Selection;
use super::wrap_record_provenance;
use crate::entitlement::{
    requires_mw, Entitlement, GateEnv, GrantProvider, Providers, Requirements, RequiresState,
};
use crate::events::wiring::{TrustTable, Wiring};
use crate::events::{BoundConsumer, DeliverFn, SnapshotFn};
use crate::frontend::ManifestSlot;
use crate::host::app_ctx::AppCtx;
use crate::host::http::with_ui_assets;
use crate::host::register::{BoundDelivery, BoundSnapshot, PendingModule};
use crate::host::Gated;
use crate::metrics::{HostMetrics, ReadEdge};
use crate::module::ops::ErasedOp;
use crate::module::{ModuleId, ModuleRuntime};
use crate::schedule::{Resolved, UnwiredSchedule};
use crate::storage::{provision_module, ModuleSpec, PoolSizing, Provisioning};

/// Read before the bind loop consumes the modules.
pub(super) struct ProductFacts {
    /// Across the whole product, by absolute subject, to tell a replica edge
    /// whose producer is deselected here apart from one whose producer never
    /// declared a snapshot.
    pub(super) declared_snapshot_of: HashMap<String, &'static str>,
    pub(super) metric_edges: Vec<ReadEdge>,
}

impl ProductFacts {
    pub(super) fn of(
        modules: &[PendingModule],
        wiring: &Wiring,
        selection: &Selection,
        producer_of: &HashMap<&'static str, &'static str>,
    ) -> Self {
        let declared_snapshot_of = modules
            .iter()
            .flat_map(|m| {
                m.snapshot_names
                    .iter()
                    .map(|s| (crate::events::published_name(m.name, s), m.name))
            })
            .collect();
        let metric_edges = modules
            .iter()
            .filter(|m| selection.is_enabled(m.name))
            .flat_map(|m| {
                let mut seen = HashSet::new();
                m.consumer_meta
                    .iter()
                    .filter(move |c| seen.insert(c.name))
                    .map(|c| ReadEdge {
                        module: m.name,
                        subject: absolute_subject(producer_of, c.name),
                        replica: c.replica,
                        wired: wiring.is_wired(c.name),
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        Self {
            declared_snapshot_of,
            metric_edges,
        }
    }
}

/// Domain subjects are namespaced by their unique producer; `omale.*` stay
/// global. With no producer known the name stays as declared, matching what
/// the bus subscribes to.
fn absolute_subject(producer_of: &HashMap<&'static str, &'static str>, subject: &str) -> String {
    match producer_of.get(subject) {
        Some(producer) => crate::events::published_name(producer, subject),
        None => subject.to_string(),
    }
}

/// Grants come first: a subscription or purchase unlocks a feature with no
/// product code; the product's declared provider decides the rest.
pub(super) fn effective_entitlement(host_pool: &PgPool, gate: &Gated) -> Arc<dyn Entitlement> {
    Arc::new(
        Providers::new()
            .push(GrantProvider {
                pool: host_pool.clone(),
            })
            .push(gate.entitlement.clone()),
    )
}

pub(crate) struct MountedRouter {
    pub(crate) at_root: bool,
    pub(crate) module: &'static str,
    pub(crate) router: ApiRouter<AppCtx>,
}

pub(super) struct ReplicaEdge {
    pub(super) consumer: &'static str,
    /// Absolute.
    pub(super) subject: String,
    pub(super) deliver: DeliverFn,
}

/// Keyed by its absolute subject in [`Bound`].
pub(super) struct Snapshot {
    pub(super) producer: &'static str,
    pub(super) schema_version: u16,
    pub(super) snapshot: SnapshotFn,
}

/// Before its lease is taken.
pub(super) struct ModuleRelay {
    pub(super) module: &'static str,
    pub(super) schema: String,
}

#[derive(Default)]
pub(super) struct Bound {
    pub(super) bus_subs: HashMap<String, Vec<BoundConsumer>>,
    pub(super) routers: Vec<MountedRouter>,
    pub(super) operator_routers: Vec<MountedRouter>,
    /// Named in the boot warning when no operator listener is configured.
    pub(super) operator_modules: Vec<&'static str>,
    pub(super) relays: Vec<ModuleRelay>,
    pub(super) runtimes: Vec<Arc<ModuleRuntime>>,
    pub(super) replica_edges: Vec<ReplicaEdge>,
    /// By absolute subject.
    pub(super) snapshots: HashMap<String, Snapshot>,
    pub(super) ops: Vec<ErasedOp>,
    pub(super) schedules: Vec<Resolved>,
    /// Left unregistered: a producer they need is unwired.
    pub(super) unwired_schedules: Vec<UnwiredSchedule>,
    pub(super) manifest_slots: Vec<ManifestSlot>,
    pub(super) operator_manifest_slots: Vec<ManifestSlot>,
    pub(super) declared: Vec<crate::declared::EnabledModule>,
}

pub(super) struct Binder<'a> {
    pub(super) host_pool: &'a PgPool,
    pub(super) database_url: &'a str,
    pub(super) ctx: &'a AppCtx,
    pub(super) metrics: &'a HostMetrics,
    pub(super) pool_sizing: PoolSizing,
    pub(super) inspect: bool,
    pub(super) wiring: &'a Arc<Wiring>,
    pub(super) trust: &'a TrustTable,
    pub(super) producer_of: &'a HashMap<&'static str, &'static str>,
    /// Applied to the host's own folds and to every module consumer of a
    /// trusted subject alike.
    pub(super) directory: Option<ModuleId>,
    pub(super) authorities: HashSet<&'static str>,
    pub(super) essential: &'a [ModuleId],
    pub(super) grantless: &'a Arc<BTreeSet<String>>,
    pub(super) entitlement: Arc<dyn Entitlement>,
}

/// Shared by the requires layer and the manifest: a route and its manifest
/// entry evaluate the same gate.
pub(super) struct ModuleGates {
    pub(super) entitlement: Arc<dyn Entitlement>,
    pub(super) module_essential: bool,
    pub(super) grantless: Arc<BTreeSet<String>>,
    pub(super) wiring: Arc<Wiring>,
}

impl ModuleGates {
    pub(super) fn state(&self, requirements: &Requirements) -> RequiresState {
        RequiresState {
            entitlement: self.entitlement.clone(),
            requirements: Arc::new(requirements.clone()),
            module_essential: self.module_essential,
            grantless: self.grantless.clone(),
            wiring: self.wiring.clone(),
        }
    }

    /// Read by route-level `omale::requires` layers.
    fn env(&self) -> GateEnv {
        GateEnv {
            entitlement: self.entitlement.clone(),
            module_essential: self.module_essential,
            grantless: self.grantless.clone(),
            wiring: self.wiring.clone(),
        }
    }
}

impl Binder<'_> {
    pub(super) async fn bind_all(
        &self,
        modules: Vec<PendingModule>,
        selection: &Selection,
        mut config_sections: HashMap<&'static str, serde_json::Value>,
    ) -> anyhow::Result<Bound> {
        let mut bound = Bound::default();
        for m in modules {
            if !selection.is_enabled(m.name) {
                continue;
            }
            let section = config_sections.remove(m.name);
            self.bind(m, section, &mut bound).await?;
        }
        Ok(bound)
    }

    async fn bind(
        &self,
        mut m: PendingModule,
        mut section: Option<serde_json::Value>,
        bound: &mut Bound,
    ) -> anyhow::Result<()> {
        let rt = self.provision(&m).await?;
        self.register_schedules(&mut m, &mut section, &rt, bound)?;
        let bind = m.bind.take().expect("a module is bound once");
        let setup = bind(rt.clone(), self.ctx.clone(), section).await?;
        if let Ok(Some(kinds)) = &m.declared {
            bound.declared.push(crate::declared::EnabledModule {
                name: m.name,
                kinds: kinds.clone(),
                rt: rt.clone(),
            });
        }
        bound.ops.append(&mut m.ops);
        for delivery in setup.consumers {
            self.subscribe(m.name, delivery, bound);
        }
        for snapshot in setup.snapshots {
            add_snapshot(m.name, snapshot, bound)?;
        }

        self.mount(&m, setup.router, setup.operator_router, bound)?;
        bound.relays.push(ModuleRelay {
            module: m.name,
            schema: rt.schema.clone(),
        });
        bound.runtimes.push(rt);
        Ok(())
    }

    async fn provision(&self, m: &PendingModule) -> anyhow::Result<Arc<ModuleRuntime>> {
        let env = Provisioning {
            owner: self.host_pool,
            database_url: self.database_url,
            sizing: self.pool_sizing,
            inspect: self.inspect,
        };
        provision_module(
            &env,
            ModuleSpec {
                name: m.name,
                migrator: m.migrator.as_ref(),
                org_tables: m.org_tables,
            },
            self.wiring.clone(),
            self.metrics.clone(),
        )
        .await
    }

    /// `resolve` takes the reserved `schedules` key (timing overrides) out of
    /// the section before the module deserializes it. A schedule tied to an
    /// unwired subject, its own or its module's, is not registered: it never
    /// fires, and `run-schedule` names why.
    fn register_schedules(
        &self,
        m: &mut PendingModule,
        section: &mut Option<serde_json::Value>,
        rt: &Arc<ModuleRuntime>,
        bound: &mut Bound,
    ) -> anyhow::Result<()> {
        let schedules = std::mem::take(&mut m.schedules);
        for s in crate::schedule::resolve(m.name, section, schedules, rt)? {
            let required: Vec<&'static str> = m
                .requirements
                .producers
                .iter()
                .chain(&s.producers)
                .copied()
                .collect();
            let missing = self.wiring.missing(&required);
            if missing.is_empty() {
                bound.schedules.push(s);
            } else {
                bound.unwired_schedules.push(UnwiredSchedule {
                    module: s.module,
                    name: s.name,
                    missing,
                });
            }
        }
        Ok(())
    }

    /// Assets ride the module's own router and follow the module's gate;
    /// the operator surface rides the operator router, same path on a
    /// different listener.
    fn mount(
        &self,
        m: &PendingModule,
        router: Option<ApiRouter<AppCtx>>,
        operator_router: Option<ApiRouter<AppCtx>>,
        bound: &mut Bound,
    ) -> anyhow::Result<()> {
        let user_surface = m.frontend.as_ref().and_then(|f| f.user.as_ref());
        let operator_surface = m.frontend.as_ref().and_then(|f| f.operator.as_ref());
        // Warn-worthy: an operator UI, or operator routes under the module's
        // own mount. Root-mounted operator routes alone (the shell serving
        // its bundle on both listeners) are not an operator-only surface.
        if operator_surface.is_some() || (operator_router.is_some() && !m.mount_at_root) {
            bound.operator_modules.push(m.name);
        }
        let router = with_ui_assets(m.name, m.mount_at_root, router, user_surface);
        let operator_router =
            with_ui_assets(m.name, m.mount_at_root, operator_router, operator_surface);
        // Shared by both listeners' router layers and both manifest slots;
        // all four answer identically.
        let gates = ModuleGates {
            entitlement: self.entitlement.clone(),
            module_essential: self.essential.contains(&m.name),
            grantless: self.grantless.clone(),
            wiring: self.wiring.clone(),
        };
        let gate = m
            .requirements
            .declared()
            .then(|| gates.state(&m.requirements));
        let (user_slot, operator_slot) = module_slots(m, &gates, &gate)?;
        bound.manifest_slots.push(user_slot);
        bound.operator_manifest_slots.push(operator_slot);

        let env = gates.env();
        let mounted = |router: ApiRouter<AppCtx>| MountedRouter {
            at_root: m.mount_at_root,
            module: m.name,
            router: self.gated(router, m.name, &gate, &env),
        };
        bound.routers.extend(router.map(mounted));
        bound.operator_routers.extend(operator_router.map(mounted));
        Ok(())
    }

    fn gated(
        &self,
        router: ApiRouter<AppCtx>,
        module: &'static str,
        gate: &Option<RequiresState>,
        env: &GateEnv,
    ) -> ApiRouter<AppCtx> {
        let router = match gate {
            Some(st) => router.layer(axum::middleware::from_fn_with_state(
                st.clone(),
                requires_mw,
            )),
            None => router,
        };
        // Outermost: HTTP metrics count the gate's refusals too.
        router
            .layer(Extension(env.clone()))
            .layer(axum::middleware::from_fn_with_state(
                crate::metrics::HttpMetrics {
                    metrics: self.metrics.clone(),
                    module,
                },
                crate::metrics::http_mw,
            ))
    }

    fn subscribe(&self, module: &'static str, delivery: BoundDelivery, bound: &mut Bound) {
        let BoundDelivery {
            subject,
            deliver,
            replica,
        } = delivery;
        let absolute = absolute_subject(self.producer_of, &subject);
        // Checked here, the one place that knows the trust declarations: a
        // module's fold never sees a forged record on any transport. Wrapped
        // before the replica-edge capture, which covers snapshot bootstrap too.
        let deliver = wrap_record_provenance(
            self.trust.of(&subject),
            deliver,
            self.directory,
            &self.authorities,
        );
        if replica {
            bound.replica_edges.push(ReplicaEdge {
                consumer: module,
                subject: absolute.clone(),
                deliver: deliver.clone(),
            });
        }
        bound
            .bus_subs
            .entry(absolute)
            .or_default()
            .push(BoundConsumer { module, deliver });
    }
}

/// One module owns a subject's current truth: a second snapshot declaration
/// of the same absolute subject fails the boot.
fn add_snapshot(
    module: &'static str,
    snapshot: BoundSnapshot,
    bound: &mut Bound,
) -> anyhow::Result<()> {
    let absolute = crate::events::published_name(module, &snapshot.subject);
    if let Some(other) = bound.snapshots.insert(
        absolute.clone(),
        Snapshot {
            producer: module,
            schema_version: snapshot.schema_version,
            snapshot: snapshot.snapshot,
        },
    ) {
        anyhow::bail!(
            "'{absolute}' has two snapshot declarations ('{}' and '{module}'): \
             one module owns a subject's current truth",
            other.producer
        );
    }
    Ok(())
}
