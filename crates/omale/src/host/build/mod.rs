//! `Host::build`, one step per file. Everything a deployment can get wrong
//! (config, module names, record trust, the contract graph) is checked before
//! any module is provisioned or its data touched.

mod assemble;
mod bind;
mod bootstrap;
mod connect;
mod declared;
mod folds;
mod manifest;
mod settings;
mod transport;
mod validate;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::{App, Gated, Host};
use crate::events::wiring::{TrustTable, Wiring};

pub(crate) use bind::MountedRouter;
use folds::wrap_record_provenance;

/// What resolves before any DB work: malformed TOML or env fails fast.
struct Preflight {
    listen: settings::Listen,
    auth_chain: crate::tenancy::AuthChain,
    selection: settings::Selection,
    config_sections: HashMap<&'static str, serde_json::Value>,
    declared: DeclaredInput,
}

struct DeclaredInput {
    desired: BTreeMap<&'static str, crate::declared::ModuleDesired>,
    module_names: Vec<&'static str>,
    host_settings: crate::config::HostSettings,
}

struct Checked {
    trust: Arc<TrustTable>,
    wiring: Arc<Wiring>,
    graph: validate::ContractGraph,
    shared: BTreeMap<String, String>,
}

struct EventPlane {
    bus: Arc<crate::events::Bus>,
    nats_permissions: String,
    publisher: Arc<dyn crate::events::Publisher>,
    holder: String,
    relays: Vec<crate::events::RelayLease>,
    relay_fleet: crate::events::RelayFleet,
}

impl Host<Gated> {
    pub async fn build(mut self) -> anyhow::Result<App> {
        let pre = self.preflight()?;
        settings::tune(&mut self, &pre.declared.host_settings);
        let conn = connect::connect(&mut self, &pre.listen).await?;
        let checked = self.check_contracts(&pre.selection)?;

        let product = bind::ProductFacts::of(
            &self.modules,
            &checked.wiring,
            &pre.selection,
            &checked.graph.producer_of,
        );
        let grantless = Arc::new(self.grantless.clone());
        let modules = std::mem::take(&mut self.modules);
        let mut bound = self
            .binder(&conn, &pre.listen, &checked, &grantless)
            .bind_all(modules, &pre.selection, pre.config_sections)
            .await?;
        let declared = self
            .settle(&mut bound, &conn.host_pool, &product, pre.declared)
            .await?;

        let plane = self
            .event_plane(&mut bound, &pre.selection, &conn.host_pool, &conn.metrics)
            .await?;
        // An op run must never fire a live deployment's jobs on the side.
        // Started by `serve` only once its listeners are bound.
        let schedule_loops =
            (!self.op_mode && self.spawn.schedules).then(|| crate::schedule::Loops {
                pool: conn.host_pool.clone(),
                ctx: conn.ctx.clone(),
                schedules: bound.schedules.clone(),
                holder: plane.holder.clone(),
            });

        let (router, operator_router) = assemble::routers(
            &mut bound,
            pre.auth_chain,
            &conn.ctx,
            checked.shared,
            &grantless,
        );
        conn.metrics.set_topology(
            assemble::topology(&bound, self.relay_source, product.metric_edges, &declared),
            conn.metrics_token,
        );

        Ok(App {
            router,
            ctx: conn.ctx,
            bus: plane.bus,
            host_pool: conn.host_pool,
            relays: plane.relays,
            relay_fleet: plane.relay_fleet,
            runtimes: bound.runtimes,
            relay_source: self.relay_source,
            publisher: plane.publisher,
            contracts: checked.graph.contracts,
            ops: bound.ops,
            schedules: bound.schedules,
            unwired_schedules: bound.unwired_schedules,
            schedule_loops,
            nats_permissions: plane.nats_permissions,
            declared,
            addr: pre.listen.addr,
            operator: operator_router,
            operator_addr: pre.listen.operator_addr,
            operator_modules: bound.operator_modules,
        })
    }

    fn binder<'a>(
        &'a self,
        conn: &'a connect::Connected,
        listen: &'a settings::Listen,
        checked: &'a Checked,
        grantless: &'a Arc<std::collections::BTreeSet<String>>,
    ) -> bind::Binder<'a> {
        bind::Binder {
            host_pool: &conn.host_pool,
            database_url: &listen.database_url,
            ctx: &conn.ctx,
            metrics: &conn.metrics,
            pool_sizing: self.pool_sizing,
            inspect: self.inspect,
            wiring: &checked.wiring,
            trust: &checked.trust,
            producer_of: &checked.graph.producer_of,
            directory: self.directory,
            authorities: self.authorities.iter().copied().collect(),
            essential: &self.essential,
            grantless,
            entitlement: bind::effective_entitlement(&conn.host_pool, &self.gate),
        }
    }

    /// Declared resources, replica bootstrap and the host's own folds, once
    /// every module is bound.
    async fn settle(
        &self,
        bound: &mut bind::Bound,
        host_pool: &sqlx::PgPool,
        product: &bind::ProductFacts,
        input: DeclaredInput,
    ) -> anyhow::Result<Arc<crate::declared::DeclaredState>> {
        let declared = declared::prepare(
            input.desired,
            std::mem::take(&mut bound.declared),
            &input.module_names,
            &input.host_settings,
            self.inspect,
        )
        .await?;
        // An op run must not spend a first-boot replica bootstrap the serving
        // instance would otherwise perform.
        if !self.op_mode {
            bootstrap::replicas(
                host_pool,
                std::mem::take(&mut bound.replica_edges),
                &bound.snapshots,
                &product.declared_snapshot_of,
            )
            .await?;
        }
        folds::subscribe(
            &mut bound.bus_subs,
            host_pool,
            self.directory,
            self.authorities.iter().copied().collect(),
        );
        declared::apply_at_boot(&declared, &input.host_settings, self.op_mode).await?;
        Ok(declared)
    }

    fn preflight(&mut self) -> anyhow::Result<Preflight> {
        let listen = settings::listen(self)?;
        let auth_chain = settings::auth_chain(self)?;
        validate::module_names(&self.modules)?;
        validate::named_modules(self)?;
        let module_names: Vec<&'static str> = self.modules.iter().map(|m| m.name).collect();
        let selection = settings::selection(self, &module_names)?;
        let crate::config::Resolved {
            sections: config_sections,
            declared: raw_declared,
            host: host_settings,
        } = settings::config(self, &module_names)?;
        let declared_desired = validate::declared(&self.modules, raw_declared)?;
        Ok(Preflight {
            listen,
            auth_chain,
            selection,
            config_sections,
            declared: DeclaredInput {
                desired: declared_desired,
                module_names,
                host_settings,
            },
        })
    }

    fn check_contracts(&self, selection: &settings::Selection) -> anyhow::Result<Checked> {
        let trust = Arc::new(validate::trust_table(&self.modules)?);
        let wiring = Arc::new(validate::wiring(self, &trust, selection));
        validate::log_unwired(&self.modules, &wiring, selection);
        let graph = validate::contract_graph(self, &wiring, selection)?;
        // One import map serves every module UI: a shared dependency
        // (react, …) must be pinned to the same exact version by all of them.
        let shared = crate::frontend::agree_shared(
            self.modules
                .iter()
                .filter_map(|m| m.frontend.as_ref().map(|f| (m.name, f))),
        )?;
        validate::warn_unconsumed(&self.modules);
        validate::warn_untrusted_producers(self, &trust);
        Ok(Checked {
            trust,
            wiring,
            graph,
            shared,
        })
    }

    async fn event_plane(
        &self,
        bound: &mut bind::Bound,
        selection: &settings::Selection,
        host_pool: &sqlx::PgPool,
        metrics: &crate::metrics::HostMetrics,
    ) -> anyhow::Result<EventPlane> {
        let bus = Arc::new(crate::events::Bus {
            subs: std::mem::take(&mut bound.bus_subs),
            metrics: metrics.clone(),
        });
        let nats_permissions =
            transport::nats_permissions(&self.nats_prefix, &bound.runtimes, &bus);
        let publisher = transport::publisher(self, selection, &bus, host_pool).await?;
        let holder = transport::instance_holder();
        let (relays, relay_fleet) = transport::relay_fleet(
            self,
            std::mem::take(&mut bound.relays),
            transport::FleetDeps {
                host_pool,
                publisher: &publisher,
                holder: &holder,
                metrics,
            },
        )
        .await?;
        Ok(EventPlane {
            bus,
            nats_permissions,
            publisher,
            holder,
            relays,
            relay_fleet,
        })
    }
}
