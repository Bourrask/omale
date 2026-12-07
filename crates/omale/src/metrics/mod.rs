//! Host metrics, served as OpenMetrics text at [`METRICS_PATH`] on the
//! operator listener only.
//!
//! One registry per [`App`](crate::App), never a process global: test hosts
//! sharing a process never mix their numbers. The route sits outside the auth
//! chain (a scraper carries no session), behind an optional bearer token. To
//! keep module isolation, the host reads only its own tables, each module's
//! `_omale_*` framework tables and catalog statistics, never a module's domain
//! tables; a module exposes its own numbers through
//! [`ModuleCtx::metrics`](crate::ModuleCtx::metrics).

mod collect;
mod collect_db;
mod exposition;
mod handles;
mod http;
mod process;
mod registry;
mod schedule_state;

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

use prometheus_client::metrics::gauge::Gauge as PGauge;

pub use exposition::{parse_exposition, series_key, MetricFamily, Sample, Snapshot};
pub use handles::{
    validate_name, Counter, CounterVec, Gauge, GaugeVec, Histogram, HistogramVec, MetricKind,
    ModuleMetrics,
};
pub(crate) use http::{http_mw, metrics_routes, HttpMetrics};
pub use registry::HostMetrics;
pub(crate) use registry::{ModuleTopology, ReadEdge, ScheduleTopology, Topology};
pub use schedule_state::{schedule_state, ScheduleClaim, ScheduleState};

pub const METRICS_PATH: &str = "/metrics";

/// OpenMetrics 1.0 text, which Prometheus, the Grafana agent and
/// VictoriaMetrics all scrape.
pub const CONTENT_TYPE: &str = "application/openmetrics-text; version=1.0.0; charset=utf-8";

/// How long a slot may lag its instant before it counts as overdue.
pub const SCHEDULE_GRACE: Duration = Duration::from_secs(120);

/// Per collector: one stuck collector cannot hang the scrape.
const COLLECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Seconds.
const HTTP_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

type Labels = Vec<(String, String)>;
type FGauge = PGauge<f64, AtomicU64>;
type CollectFuture = Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;
type CollectFn = Arc<dyn Fn() -> CollectFuture + Send + Sync>;
