use std::future::Future;
use std::time::SystemTime;

use sqlx::PgPool;

use super::process::process_families;
use super::registry::{ReadEdge, ScrapeFamily, Topology};
use super::{CollectFn, HostMetrics, COLLECT_TIMEOUT};
use crate::events::RelaySource;

impl HostMetrics {
    pub(super) async fn refresh(&self) {
        let collectors: Vec<(&'static str, CollectFn)> =
            self.inner.collectors.lock().expect("metrics lock").clone();
        for (module, f) in collectors {
            if !run_collector(module, f).await {
                self.inner
                    .framework
                    .collect_errors
                    .get_or_create(&vec![("module".to_string(), module.to_string())])
                    .inc();
            }
        }
        let families = self.collect_framework().await;
        *self.inner.scraped.0.lock().expect("metrics lock") = families;
    }

    async fn collect_framework(&self) -> Vec<ScrapeFamily> {
        let mut out = self.identity_families();
        out.extend(process_families());
        out.extend(self.database_families(SystemTime::now()).await);
        out.extend(self.pool_families());
        out.extend(topology_families(self.inner.topology.get()));
        out.extend(self.collect_declared().await);
        out
    }

    fn identity_families(&self) -> Vec<ScrapeFamily> {
        let inner = &self.inner;
        let mut build = ScrapeFamily::gauge(
            "omale_build_info",
            "Build and deployment identity (value always 1)",
        );
        build.push(
            &[
                ("omale_version", env!("CARGO_PKG_VERSION")),
                ("version", &inner.version),
                ("deployment", &inner.deployment),
            ],
            1.0,
        );
        let mut uptime =
            ScrapeFamily::gauge("omale_uptime_seconds", "Seconds since this host booted");
        uptime.push(&[], inner.started_at.elapsed().as_secs_f64());
        let mut start =
            ScrapeFamily::gauge("process_start_time_seconds", "Unix time this host booted");
        start.push(&[], unix(inner.started));
        vec![build, uptime, start]
    }

    async fn database_families(&self, now: SystemTime) -> Vec<ScrapeFamily> {
        let (up, mut db_families) = match bounded(self.collect_database(now)).await {
            Ok(fams) => (1.0, fams),
            Err(missed) => {
                missed.log("database collection");
                (0.0, Vec::new())
            }
        };
        let mut db_up = ScrapeFamily::gauge("omale_db_up", "1 when the host database answers");
        db_up.push(&[], up);
        // Declared even without samples: alerts on them still see the
        // families while the database is down.
        for (name, help) in DB_FAMILIES {
            if !db_families.iter().any(|f| f.name == *name) {
                db_families.push(ScrapeFamily::gauge(name, help));
            }
        }
        let mut out = vec![db_up];
        out.extend(db_families);
        out
    }

    fn pool_families(&self) -> Vec<ScrapeFamily> {
        let mut pool_conns = ScrapeFamily::gauge(
            "omale_db_pool_connections",
            "Open connections per pool, by state",
        );
        let mut pool_max = ScrapeFamily::gauge("omale_db_pool_max", "Pool size limit");
        let mut pools: Vec<(&str, &PgPool)> = vec![("host", &self.inner.host_pool)];
        if let Some(topo) = self.inner.topology.get() {
            pools.extend(topo.modules.iter().map(|m| (m.name, &m.pool)));
        }
        for (name, pool) in pools {
            let size = pool.size() as f64;
            let idle = pool.num_idle() as f64;
            pool_conns.push(
                &[("pool", name), ("state", "active")],
                (size - idle).max(0.0),
            );
            pool_conns.push(&[("pool", name), ("state", "idle")], idle);
            pool_max.push(
                &[("pool", name)],
                pool.options().get_max_connections() as f64,
            );
        }
        vec![pool_conns, pool_max]
    }

    /// A read-only plan without previews, bounded like the database families;
    /// on failure the families are declared empty.
    async fn collect_declared(&self) -> Vec<ScrapeFamily> {
        let mut managed = ScrapeFamily::gauge(
            "omale_declared_managed",
            "Declared resources managed by config, per module and kind",
        );
        let mut drift = ScrapeFamily::gauge(
            "omale_declared_drift",
            "Managed resources changed in the database since their last apply",
        );
        let mut pending = ScrapeFamily::gauge(
            "omale_declared_pending",
            "Changes `op config apply` would make (config files vs database)",
        );
        let mut failed = ScrapeFamily::gauge(
            "omale_declared_apply_failed",
            "1 when the module's last declared-resources apply failed (rolled back; serving on)",
        );
        let Some(state) = self.inner.topology.get().and_then(|t| t.declared.clone()) else {
            return vec![managed, drift, pending, failed];
        };
        for (module, f) in state.failures() {
            failed.push(&[("module", module)], flag(f));
        }
        match bounded(state.probe()).await {
            Ok(rows) => {
                for stat in rows {
                    let labels = [("module", stat.module), ("kind", stat.kind.as_str())];
                    managed.push(&labels, stat.managed as f64);
                    drift.push(&labels, stat.drifted as f64);
                    pending.push(&labels, stat.pending as f64);
                }
            }
            Err(missed) => missed.log("declared resources probe"),
        }
        vec![managed, drift, pending, failed]
    }
}

/// Runs one module collector, bounded; false when it failed or timed out.
async fn run_collector(module: &'static str, f: CollectFn) -> bool {
    match bounded(f()).await {
        Ok(()) => true,
        Err(Missed::Failed(e)) => {
            warn_collector_failed(module, &e);
            false
        }
        Err(Missed::TimedOut) => {
            warn_collector_timed_out(module);
            false
        }
    }
}

/// Why a bounded collection gave nothing.
enum Missed {
    Failed(anyhow::Error),
    TimedOut,
}

/// Bounded: a stuck database or collector must not hang the scrape.
async fn bounded<T>(fut: impl Future<Output = anyhow::Result<T>>) -> Result<T, Missed> {
    match tokio::time::timeout(COLLECT_TIMEOUT, fut).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(Missed::Failed(e)),
        Err(_) => Err(Missed::TimedOut),
    }
}

// Each log call sits in its own function: the tracing macros expand into
// branches that would otherwise swamp the callers' control flow.
impl Missed {
    fn log(self, what: &str) {
        match self {
            Missed::Failed(e) => warn_failed(what, &e),
            Missed::TimedOut => warn_timed_out(what),
        }
    }
}

fn warn_failed(what: &str, e: &anyhow::Error) {
    tracing::warn!(error = %e, "metrics: {what} failed");
}

fn warn_timed_out(what: &str) {
    tracing::warn!("metrics: {what} timed out");
}

fn warn_collector_failed(module: &str, e: &anyhow::Error) {
    tracing::warn!(module, error = %e, "metrics collector failed");
}

fn warn_collector_timed_out(module: &str) {
    tracing::warn!(module, "metrics collector timed out");
}

/// Declared even before the topology is set: the families never vanish.
fn topology_families(topo: Option<&Topology>) -> Vec<ScrapeFamily> {
    let mut module_info = ScrapeFamily::gauge(
        "omale_module_info",
        "Modules enabled in this instance (value 1)",
    );
    let mut edges = ScrapeFamily::gauge(
        "omale_edge_wired",
        "Per read edge (consume or replicate): 1 when a producer reaches this instance",
    );
    let mut relay_source = ScrapeFamily::gauge(
        "omale_relay_source_info",
        "The outbox relay source (value 1)",
    );
    if let Some(topo) = topo {
        for m in &topo.modules {
            module_info.push(&[("module", m.name), ("schema", &m.schema)], 1.0);
        }
        for ReadEdge {
            module,
            subject,
            replica,
            wired,
        } in &topo.edges
        {
            let edge = if *replica { "replicate" } else { "consume" };
            edges.push(
                &[("module", module), ("subject", subject), ("edge", edge)],
                flag(*wired),
            );
        }
        let source = match topo.relay_source {
            RelaySource::Table => "table",
            RelaySource::Log => "log",
        };
        relay_source.push(&[("source", source)], 1.0);
    }
    vec![module_info, edges, relay_source]
}

const DB_FAMILIES: &[(&str, &str)] = &[
    ("omale_db_size_bytes", "Size of the host database"),
    (
        "omale_db_connections",
        "Server-side connections to the host database (every instance)",
    ),
    (
        "omale_module_storage_bytes",
        "Tables + indexes + TOAST in each module's schema",
    ),
    (
        "omale_outbox_backlog",
        "Outbox rows not yet published by the relay",
    ),
    (
        "omale_outbox_oldest_age_seconds",
        "Age of the oldest unpublished outbox row (relay lag; 0 when empty)",
    ),
    (
        "omale_dlq_events",
        "Dead-lettered deliveries waiting in the DLQ, per consumer",
    ),
];

pub(super) fn flag(on: bool) -> f64 {
    if on {
        1.0
    } else {
        0.0
    }
}

fn unix(t: SystemTime) -> f64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}
