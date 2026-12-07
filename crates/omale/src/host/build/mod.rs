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

use std::sync::Arc;

use super::{App, Gated, Host};

pub(crate) use bind::MountedRouter;
use folds::wrap_record_provenance;

impl Host<Gated> {
    pub async fn build(mut self) -> anyhow::Result<App> {
        // Config resolves before any DB work, so malformed TOML or env fails
        // fast.
        let listen = settings::listen(&self)?;
        let auth_chain = settings::auth_chain(&mut self)?;
        validate::module_names(&self.modules)?;
        let module_names: Vec<&'static str> = self.modules.iter().map(|m| m.name).collect();
        let selection = settings::selection(&self, &module_names)?;
        let crate::config::Resolved {
            sections: config_sections,
            declared: raw_declared,
            host: host_settings,
        } = settings::config(&self, &module_names)?;
        let declared_desired = validate::declared(&self.modules, raw_declared)?;

        let connect::Connected {
            host_pool,
            ctx,
            metrics,
            metrics_token,
        } = connect::connect(&mut self, &listen).await?;
        let trust = Arc::new(validate::trust_table(&self.modules)?);
        let wiring = Arc::new(validate::wiring(&self, &trust, &selection));
        validate::log_unwired(&self.modules, &wiring, &selection);
        let graph = validate::contract_graph(&self, &wiring, &selection)?;
        // One import map serves every module UI: a shared dependency
        // (react, …) must be pinned to the same exact version by all of them.
        let shared = crate::frontend::agree_shared(
            self.modules
                .iter()
                .filter_map(|m| m.frontend.as_ref().map(|f| (m.name, f))),
        )?;
        validate::warn_unconsumed(&self.modules);
        validate::warn_untrusted_producers(&self, &trust);

        let product = bind::ProductFacts::of(&self.modules, &wiring, &selection);
        let seatless = Arc::new(self.seatless.clone());
        let modules = std::mem::take(&mut self.modules);
        let mut bound = bind::Binder {
            host_pool: &host_pool,
            database_url: &listen.database_url,
            ctx: &ctx,
            metrics: &metrics,
            pool_sizing: self.pool_sizing,
            inspect: self.inspect,
            wiring: &wiring,
            trust: &trust,
            producer_of: &graph.producer_of,
            directory: self.directory,
            processors: self.processors.iter().copied().collect(),
            essential: &self.essential,
            seatless: &seatless,
            entitlement: bind::effective_entitlement(&host_pool, &self.gate),
        }
        .bind_all(modules, &selection, config_sections)
        .await?;

        // An op run must not spend a first-boot replica bootstrap the serving
        // instance would otherwise perform.
        let declared = declared::prepare(
            declared_desired,
            std::mem::take(&mut bound.declared),
            &module_names,
            &host_settings,
            self.inspect,
        )
        .await?;
        if !self.op_mode {
            bootstrap::replicas(
                &host_pool,
                std::mem::take(&mut bound.replica_edges),
                &bound.snapshots,
                &product.declared_snapshot_of,
            )
            .await?;
        }
        folds::subscribe(
            &mut bound.bus_subs,
            &host_pool,
            self.directory,
            self.processors.iter().copied().collect(),
        );
        declared::apply_at_boot(&declared, &host_settings, self.op_mode).await?;

        let bus = Arc::new(crate::events::Bus {
            subs: std::mem::take(&mut bound.bus_subs),
            metrics: metrics.clone(),
        });
        let nats_permissions =
            transport::nats_permissions(&self.nats_prefix, &bound.runtimes, &bus);
        let publisher = transport::publisher(&self, &selection, &bus, &host_pool).await?;
        let holder = transport::instance_holder();
        let (relays, relay_fleet) = transport::relay_fleet(
            &self,
            std::mem::take(&mut bound.relays),
            &host_pool,
            &publisher,
            &holder,
            &metrics,
        )
        .await?;
        // An op run must never fire a live deployment's jobs on the side.
        // Started by `serve` only once its listeners are bound.
        let schedule_loops =
            (!self.op_mode && self.spawn_schedules).then(|| crate::schedule::Loops {
                pool: host_pool.clone(),
                ctx: ctx.clone(),
                schedules: bound.schedules.clone(),
                holder: holder.clone(),
            });

        let (router, operator_router) =
            assemble::routers(&mut bound, auth_chain, &ctx, shared, &seatless);
        metrics.set_topology(
            assemble::topology(&bound, self.relay_source, product.metric_edges, &declared),
            metrics_token,
        );

        Ok(App {
            router,
            ctx,
            bus,
            host_pool,
            relays,
            relay_fleet,
            runtimes: bound.runtimes,
            relay_source: self.relay_source,
            publisher,
            contracts: graph.contracts,
            ops: bound.ops,
            schedules: bound.schedules,
            unwired_schedules: bound.unwired_schedules,
            schedule_loops,
            nats_permissions,
            declared,
            addr: listen.addr,
            operator: operator_router,
            operator_addr: listen.operator_addr,
            operator_modules: bound.operator_modules,
        })
    }
}
