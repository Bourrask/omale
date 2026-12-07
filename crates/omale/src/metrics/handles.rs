use crate::metrics::Future;
use std::sync::Arc;

use prometheus_client::metrics::counter::Counter as PCounter;
use prometheus_client::metrics::family::{Family, MetricConstructor};
use prometheus_client::metrics::histogram::Histogram as PHistogram;

use super::{CollectFn, FGauge, HostMetrics, Labels};

/// Cheap to clone; clones share the value.
#[derive(Clone, Debug, Default)]
pub struct Counter(PCounter);

impl Counter {
    pub fn inc(&self) {
        self.0.inc();
    }
    pub fn inc_by(&self, n: u64) {
        self.0.inc_by(n);
    }
    pub fn get(&self) -> u64 {
        self.0.get()
    }
}

#[derive(Clone, Debug)]
pub struct CounterVec {
    labels: Arc<[String]>,
    family: Family<Labels, PCounter>,
}

impl CounterVec {
    /// The counter for these label values, in declaration order. Panics when
    /// the number of values differs from the declared labels.
    pub fn with(&self, values: &[&str]) -> Counter {
        Counter(
            self.family
                .get_or_create_owned(&label_set(&self.labels, values)),
        )
    }
}

#[derive(Clone, Debug, Default)]
pub struct Gauge(FGauge);

impl Gauge {
    pub fn set(&self, v: f64) {
        self.0.set(v);
    }
    pub fn add(&self, v: f64) {
        self.0.inc_by(v);
    }
    pub fn inc(&self) {
        self.0.inc_by(1.0);
    }
    pub fn dec(&self) {
        self.0.dec_by(1.0);
    }
    pub fn get(&self) -> f64 {
        self.0.get()
    }
}

#[derive(Clone, Debug)]
pub struct GaugeVec {
    labels: Arc<[String]>,
    family: Family<Labels, FGauge>,
}

impl GaugeVec {
    /// The gauge for these label values, in declaration order.
    pub fn with(&self, values: &[&str]) -> Gauge {
        Gauge(
            self.family
                .get_or_create_owned(&label_set(&self.labels, values)),
        )
    }
    /// Forget every label tuple — a collector recomputing a whole breakdown
    /// calls this first; a vanished value then does not linger.
    pub fn reset(&self) {
        self.family.clear();
    }
}

#[derive(Clone, Debug)]
pub struct Histogram(PHistogram);

impl Histogram {
    pub fn observe(&self, v: f64) {
        self.0.observe(v);
    }
}

#[derive(Clone, Debug)]
pub struct HistogramVec {
    labels: Arc<[String]>,
    family: Family<Labels, PHistogram, Buckets>,
}

impl HistogramVec {
    pub fn with(&self, values: &[&str]) -> Histogram {
        Histogram(
            self.family
                .get_or_create_owned(&label_set(&self.labels, values)),
        )
    }
}

#[derive(Clone, Debug)]
pub(super) struct Buckets(pub(super) Arc<[f64]>);

impl MetricConstructor<PHistogram> for Buckets {
    fn new_metric(&self) -> PHistogram {
        PHistogram::new(self.0.iter().copied())
    }
}

fn label_set(names: &[String], values: &[&str]) -> Labels {
    assert_eq!(
        names.len(),
        values.len(),
        "metric declared with labels {names:?} got {} value(s)",
        values.len()
    );
    names
        .iter()
        .cloned()
        .zip(values.iter().map(|v| v.to_string()))
        .collect()
}

/// A metric name or label: lowercase snake case, starting with a letter,
/// not ending with `_`.
pub fn validate_name(name: &str) -> Result<(), String> {
    let ok = name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !name.ends_with('_');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "metric name '{name}' must be lowercase snake case ([a-z][a-z0-9_]*), not ending in '_'"
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricKind {
    Counter,
    Gauge,
    Histogram,
    Info,
    Unknown,
}

pub(super) struct Registered {
    kind: MetricKind,
    labels: Vec<String>,
    handle: Box<dyn std::any::Any + Send + Sync>,
}

/// Every name is prefixed with the module's id (`mail` + `messages` →
/// `mail_messages`); a counter is exposed with the conventional `_total`
/// suffix (a name already ending in `_total` is not doubled). Registering the
/// same name again with the same kind and labels returns the same series:
/// registering from both `routes()` and `start()` is harmless. An invalid
/// name, or a name reused with another kind or labels, panics: it is a
/// programming error, caught by the module's first boot.
#[derive(Clone)]
pub struct ModuleMetrics {
    module: &'static str,
    prefix: String,
    metrics: HostMetrics,
}

impl ModuleMetrics {
    pub(crate) fn new(module: &'static str, metrics: HostMetrics) -> Self {
        let prefix: String = module
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        Self {
            module,
            prefix,
            metrics,
        }
    }

    fn full_name(&self, name: &str, kind: MetricKind) -> String {
        if let Err(e) = validate_name(name) {
            panic!("module '{}': {e}", self.module);
        }
        let name = match kind {
            MetricKind::Counter => name.strip_suffix("_total").unwrap_or(name),
            _ => name,
        };
        format!("{}_{name}", self.prefix)
    }

    fn register<T: Clone + Send + Sync + 'static, P: prometheus_client::registry::Metric>(
        &self,
        spec: MetricSpec<'_>,
        make: impl FnOnce() -> (T, P),
    ) -> T {
        let MetricSpec {
            name,
            help,
            kind,
            labels,
        } = spec;
        let full = self.full_name(name, kind);
        for l in labels {
            if let Err(e) = validate_name(l) {
                panic!("module '{}' metric '{full}': label {e}", self.module);
            }
        }
        let labels: Vec<String> = labels.iter().map(|l| l.to_string()).collect();
        let inner = &self.metrics.inner;
        let mut registered = inner.registered.lock().expect("metrics lock");
        if let Some(r) = registered.get(&full) {
            assert!(
                r.kind == kind && r.labels == labels,
                "module '{}' registers metric '{full}' twice with different kinds or labels",
                self.module
            );
            return r
                .handle
                .downcast_ref::<T>()
                .expect("same kind, same handle type")
                .clone();
        }
        let (handle, metric) = make();
        inner.registry.lock().expect("metrics lock").register(
            full.clone(),
            help.to_string(),
            metric,
        );
        inner
            .owners
            .lock()
            .expect("metrics lock")
            .insert(full.clone(), self.module);
        registered.insert(
            full,
            Registered {
                kind,
                labels,
                handle: Box::new(handle.clone()),
            },
        );
        handle
    }

    pub fn counter(&self, name: &str, help: &str) -> Counter {
        self.register(
            MetricSpec {
                name,
                help,
                kind: MetricKind::Counter,
                labels: &[],
            },
            || {
                let c = PCounter::default();
                (Counter(c.clone()), c)
            },
        )
    }

    pub fn counter_vec(&self, name: &str, help: &str, labels: &[&str]) -> CounterVec {
        let names: Arc<[String]> = labels.iter().map(|l| l.to_string()).collect();
        self.register(
            MetricSpec {
                name,
                help,
                kind: MetricKind::Counter,
                labels,
            },
            || {
                let family = Family::<Labels, PCounter>::default();
                (
                    CounterVec {
                        labels: names,
                        family: family.clone(),
                    },
                    family,
                )
            },
        )
    }

    pub fn gauge(&self, name: &str, help: &str) -> Gauge {
        self.register(
            MetricSpec {
                name,
                help,
                kind: MetricKind::Gauge,
                labels: &[],
            },
            || {
                let g = FGauge::default();
                (Gauge(g.clone()), g)
            },
        )
    }

    pub fn gauge_vec(&self, name: &str, help: &str, labels: &[&str]) -> GaugeVec {
        let names: Arc<[String]> = labels.iter().map(|l| l.to_string()).collect();
        self.register(
            MetricSpec {
                name,
                help,
                kind: MetricKind::Gauge,
                labels,
            },
            || {
                let family = Family::<Labels, FGauge>::default();
                (
                    GaugeVec {
                        labels: names,
                        family: family.clone(),
                    },
                    family,
                )
            },
        )
    }

    /// `buckets`: upper bounds, ascending (`+Inf` is implied).
    pub fn histogram(&self, name: &str, help: &str, buckets: &[f64]) -> Histogram {
        self.register(
            MetricSpec {
                name,
                help,
                kind: MetricKind::Histogram,
                labels: &[],
            },
            || {
                let h = PHistogram::new(buckets.iter().copied());
                (Histogram(h.clone()), h)
            },
        )
    }

    pub fn histogram_vec(
        &self,
        name: &str,
        help: &str,
        labels: &[&str],
        buckets: &[f64],
    ) -> HistogramVec {
        let names: Arc<[String]> = labels.iter().map(|l| l.to_string()).collect();
        let buckets = Buckets(buckets.iter().copied().collect());
        self.register(
            MetricSpec {
                name,
                help,
                kind: MetricKind::Histogram,
                labels,
            },
            || {
                let family = Family::new_with_constructor(buckets);
                (
                    HistogramVec {
                        labels: names,
                        family: family.clone(),
                    },
                    family,
                )
            },
        )
    }

    /// Run `f` before every scrape and snapshot — the place to set gauges
    /// computed from the module's OWN schema (queue depth, rows per status).
    /// Collectors run one after another; each gets a few seconds, and an
    /// error or timeout is logged and counted
    /// (`omale_collect_errors_total{module}`), never failing the scrape.
    pub fn on_collect<F, Fut>(&self, f: F)
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let f: CollectFn = Arc::new(move || Box::pin(f()));
        self.metrics
            .inner
            .collectors
            .lock()
            .expect("metrics lock")
            .push((self.module, f));
    }
}

/// What identifies a registration, for checking a repeat against it.
struct MetricSpec<'a> {
    name: &'a str,
    help: &'a str,
    kind: MetricKind,
    labels: &'a [&'a str],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn counter_names_are_not_doubled() {
        // The prefix is the module id; a counter's `_total` is the encoder's.
        let t = ModuleMetrics {
            module: "e-mail",
            prefix: "e_mail".into(),
            metrics: HostMetrics::new(
                sqlx::PgPool::connect_lazy("postgres://x@localhost/x").unwrap(),
                uuid::Uuid::nil(),
                String::new(),
            ),
        };
        assert_eq!(
            t.full_name("sent_total", MetricKind::Counter),
            "e_mail_sent"
        );
        assert_eq!(t.full_name("depth", MetricKind::Gauge), "e_mail_depth");
    }
}
