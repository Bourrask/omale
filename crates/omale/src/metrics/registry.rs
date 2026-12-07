use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use prometheus_client::collector::Collector;
use prometheus_client::encoding::{DescriptorEncoder, EncodeMetric};
use prometheus_client::metrics::counter::{ConstCounter, Counter as PCounter};
use prometheus_client::metrics::family::Family;
use prometheus_client::metrics::gauge::ConstGauge;
use prometheus_client::metrics::histogram::Histogram as PHistogram;
use prometheus_client::metrics::MetricType;
use prometheus_client::registry::Registry;
use sqlx::PgPool;

use super::handles::{Buckets, Registered};
use super::{parse_exposition, CollectFn, FGauge, Labels, MetricKind, Snapshot, HTTP_BUCKETS};
use crate::events::RelaySource;
use crate::schedule::Timing;

#[derive(Debug, Clone)]
pub(super) struct ScrapeFamily {
    pub(super) name: &'static str,
    help: &'static str,
    kind: MetricKind,
    samples: Vec<(Labels, f64)>,
}

impl ScrapeFamily {
    pub(super) fn gauge(name: &'static str, help: &'static str) -> Self {
        Self {
            name,
            help,
            kind: MetricKind::Gauge,
            samples: Vec::new(),
        }
    }
    pub(super) fn counter(name: &'static str, help: &'static str) -> Self {
        Self {
            kind: MetricKind::Counter,
            ..Self::gauge(name, help)
        }
    }
    pub(super) fn push(&mut self, labels: &[(&str, &str)], v: f64) {
        self.samples.push((
            labels
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            v,
        ));
    }
}

#[derive(Debug, Default)]
pub(super) struct Scraped(pub(super) Mutex<Vec<ScrapeFamily>>);

impl Collector for Scraped {
    fn encode(&self, mut encoder: DescriptorEncoder) -> Result<(), std::fmt::Error> {
        let families = self.0.lock().map_err(|_| std::fmt::Error)?;
        for fam in families.iter() {
            let metric_type = match fam.kind {
                MetricKind::Counter => MetricType::Counter,
                _ => MetricType::Gauge,
            };
            let mut me = encoder.encode_descriptor(fam.name, fam.help, None, metric_type)?;
            // An unlabelled sample is encoded bare (`name 1`, not `name{} 1`).
            if let [(labels, v)] = fam.samples.as_slice() {
                if labels.is_empty() {
                    match fam.kind {
                        MetricKind::Counter => ConstCounter::new(*v).encode(me)?,
                        _ => ConstGauge::new(*v).encode(me)?,
                    }
                    continue;
                }
            }
            for (labels, v) in &fam.samples {
                let fe = me.encode_family(labels)?;
                match fam.kind {
                    MetricKind::Counter => ConstCounter::new(*v).encode(fe)?,
                    _ => ConstGauge::new(*v).encode(fe)?,
                }
            }
        }
        Ok(())
    }
}

pub(crate) struct Topology {
    pub(crate) modules: Vec<ModuleTopology>,
    pub(crate) relay_source: RelaySource,
    pub(crate) schedules: Vec<ScheduleTopology>,
    pub(crate) unwired_schedules: Vec<crate::schedule::UnwiredSchedule>,
    pub(crate) edges: Vec<ReadEdge>,
    pub(crate) declared: Option<std::sync::Arc<crate::declared::DeclaredState>>,
}

pub(crate) struct ScheduleTopology {
    pub(crate) module: &'static str,
    pub(crate) name: &'static str,
    pub(crate) timing: Timing,
}

pub(crate) struct ReadEdge {
    pub(crate) module: &'static str,
    /// The subject as published (`<producer>.<name>`), the same as in dead
    /// letters, logs and traces.
    pub(crate) subject: String,
    /// A `replicates:` edge rather than a plain consumer.
    pub(crate) replica: bool,
    /// A producer reaches this instance.
    pub(crate) wired: bool,
}

pub(crate) struct ModuleTopology {
    pub(crate) name: &'static str,
    pub(crate) schema: String,
    pub(crate) pool: PgPool,
}

pub(super) struct Framework {
    http_requests: Family<Labels, PCounter>,
    http_duration: Family<Labels, PHistogram, Buckets>,
    deliveries: Family<Labels, PCounter>,
    relay_published: Family<Labels, PCounter>,
    relay_errors: Family<Labels, PCounter>,
    relay_active: Family<Labels, FGauge>,
    pub(super) collect_errors: Family<Labels, PCounter>,
}

pub(super) struct Inner {
    pub(super) registry: Mutex<Registry>,
    pub(super) registered: Mutex<HashMap<String, Registered>>,
    /// Module-registered family name → module id.
    pub(super) owners: Mutex<BTreeMap<String, &'static str>>,
    pub(super) collectors: Mutex<Vec<(&'static str, CollectFn)>>,
    pub(super) framework: Framework,
    pub(super) scraped: Arc<Scraped>,
    /// One refresh + encode at a time: a scrape's gauges are a consistent set.
    scrape: tokio::sync::Mutex<()>,
    pub(super) started: SystemTime,
    pub(super) started_at: Instant,
    pub(super) host_pool: PgPool,
    pub(super) deployment: String,
    pub(super) version: String,
    pub(super) topology: OnceLock<Topology>,
    pub(super) token: OnceLock<Option<String>>,
}

/// The host's metrics: one per [`App`](crate::App), reached by modules
/// through [`AppCtx::metrics`](crate::AppCtx::metrics) (read) and
/// [`ModuleCtx::metrics`](crate::ModuleCtx::metrics) (register).
#[derive(Clone)]
pub struct HostMetrics {
    pub(super) inner: Arc<Inner>,
}

impl HostMetrics {
    pub(crate) fn new(host_pool: PgPool, deployment: uuid::Uuid, version: String) -> Self {
        let mut registry = Registry::default();
        let http_buckets = Buckets(HTTP_BUCKETS.iter().copied().collect());
        let framework = Framework {
            http_requests: Family::default(),
            http_duration: Family::new_with_constructor(http_buckets),
            deliveries: Family::default(),
            relay_published: Family::default(),
            relay_errors: Family::default(),
            relay_active: Family::default(),
            collect_errors: Family::default(),
        };
        registry.register(
            "omale_http_requests",
            "HTTP requests served by module routers, by route template",
            framework.http_requests.clone(),
        );
        registry.register(
            "omale_http_request_duration_seconds",
            "HTTP request latency by route template",
            framework.http_duration.clone(),
        );
        registry.register(
            "omale_deliveries",
            "Event delivery attempts per consumer: done, rejected (domain no-op), retried, \
             dead_lettered",
            framework.deliveries.clone(),
        );
        registry.register(
            "omale_relay_published",
            "Outbox rows published by this instance's relay",
            framework.relay_published.clone(),
        );
        registry.register(
            "omale_relay_errors",
            "Failed relay ticks on this instance",
            framework.relay_errors.clone(),
        );
        registry.register(
            "omale_relay_active",
            "1 while this instance runs the module's relay (it holds the lease)",
            framework.relay_active.clone(),
        );
        registry.register(
            "omale_collect_errors",
            "Scrape-time collectors that failed or timed out",
            framework.collect_errors.clone(),
        );
        let scraped = Arc::new(Scraped::default());
        registry.register_collector(Box::new(scraped.clone()));
        Self {
            inner: Arc::new(Inner {
                registry: Mutex::new(registry),
                registered: Mutex::new(HashMap::new()),
                owners: Mutex::new(BTreeMap::new()),
                collectors: Mutex::new(Vec::new()),
                framework,
                scraped,
                scrape: tokio::sync::Mutex::new(()),
                started: SystemTime::now(),
                started_at: Instant::now(),
                host_pool,
                deployment: deployment.to_string(),
                version,
                topology: OnceLock::new(),
                token: OnceLock::new(),
            }),
        }
    }

    pub(crate) fn set_topology(&self, topology: Topology, token: Option<String>) {
        let _ = self.inner.topology.set(topology);
        let _ = self.inner.token.set(token.filter(|t| !t.is_empty()));
    }

    /// The OpenMetrics text exposition, collectors run first: exactly what
    /// the operator listener's `/metrics` answers.
    pub async fn render(&self) -> anyhow::Result<String> {
        let _guard = self.inner.scrape.lock().await;
        self.refresh().await;
        let mut out = String::new();
        {
            let registry = self.inner.registry.lock().expect("metrics lock");
            prometheus_client::encoding::text::encode(&mut out, &registry)?;
        }
        Ok(out)
    }

    /// The same values, structured: every family with its kind, help, owning
    /// module (`None` for the framework's own) and samples.
    pub async fn snapshot(&self) -> anyhow::Result<Snapshot> {
        let text = self.render().await?;
        let owners = self.inner.owners.lock().expect("metrics lock").clone();
        let mut snap = parse_exposition(&text);
        for fam in &mut snap.families {
            fam.module = owners.get(&fam.name).map(|m| m.to_string());
        }
        Ok(snap)
    }

    pub(crate) fn delivery(&self, module: &str, outcome: &str) {
        self.inner
            .framework
            .deliveries
            .get_or_create(&vec![
                ("module".to_string(), module.to_string()),
                ("outcome".to_string(), outcome.to_string()),
            ])
            .inc();
    }

    pub(crate) fn relay_published(&self, module: &str, n: usize) {
        self.inner
            .framework
            .relay_published
            .get_or_create(&vec![("module".to_string(), module.to_string())])
            .inc_by(n as u64);
    }

    pub(crate) fn relay_error(&self, module: &str) {
        self.inner
            .framework
            .relay_errors
            .get_or_create(&vec![("module".to_string(), module.to_string())])
            .inc();
    }

    pub(crate) fn relay_active(&self, module: &str, active: bool) {
        self.inner
            .framework
            .relay_active
            .get_or_create(&vec![("module".to_string(), module.to_string())])
            .set(if active { 1.0 } else { 0.0 });
    }

    pub(super) fn http(&self, labels: Labels, status: u16, elapsed: Duration) {
        self.inner
            .framework
            .http_duration
            .get_or_create(&labels)
            .observe(elapsed.as_secs_f64());
        let mut with_status = labels;
        with_status.push(("status".to_string(), status.to_string()));
        self.inner
            .framework
            .http_requests
            .get_or_create(&with_status)
            .inc();
    }
}
