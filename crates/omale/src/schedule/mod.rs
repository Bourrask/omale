//! Schedules: a module's named recurring jobs. Each firing is a *slot* (the
//! scheduled instant) that runs once across every replica sharing the database:
//! inserting `(module, schedule, slot)` into `omale.schedule_runs` is the claim,
//! and the loser of a race skips. Loops run in serve mode only, started once the
//! listeners are bound: a process that fails to bind must not claim a slot on its
//! way out.

mod resolve;
mod runner;
mod timing;

pub(crate) use resolve::{erase, resolve, ErasedSchedule, Resolved, UnwiredSchedule};
#[cfg(feature = "testing")]
pub(crate) use runner::tick;
pub(crate) use runner::{invoke, Loops, DDL};
pub(crate) use timing::Timing;

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::host::AppCtx;
use crate::module::{Module, ModuleCtx};

type RunFuture = Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;

/// One declared recurring job of module `M`. It runs with no request actor:
/// nobody caused it.
///
/// Handlers must be idempotent per slot: the claim guarantees one *start*
/// per live holder, but a run whose holder stops heartbeating for
/// [`STALE_AFTER`] (it died mid-run) is started again by the next claimant.
pub struct Schedule<M: Module> {
    pub(crate) name: &'static str,
    pub(crate) timing: String,
    /// A declaration error reported at boot (e.g. a sub-second interval).
    pub(crate) invalid: Option<String>,
    pub(crate) producers: Vec<&'static str>,
    pub(crate) run: Box<dyn Fn(ModuleCtx<M>, AppCtx) -> RunFuture + Send + Sync>,
}

impl<M: Module> Schedule<M> {
    /// `expr` has 5 fields (6 with leading seconds), evaluated in UTC unless
    /// prefixed `CRON_TZ=<IANA zone> `. A bad expression fails the boot.
    pub fn cron<F, Fut>(name: &'static str, expr: &str, f: F) -> Self
    where
        F: Fn(ModuleCtx<M>, AppCtx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        Self {
            name,
            timing: expr.to_string(),
            invalid: None,
            producers: Vec::new(),
            run: Box::new(move |mc, ctx| Box::pin(f(mc, ctx))),
        }
    }

    /// Run every `interval` (whole seconds, at least one), aligned to the
    /// Unix epoch — `every(5 min)` fires at :00, :05, … UTC. A sub-second
    /// part fails the boot rather than being truncated.
    pub fn every<F, Fut>(name: &'static str, interval: Duration, f: F) -> Self
    where
        F: Fn(ModuleCtx<M>, AppCtx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        Self {
            name,
            timing: format!("@every {}s", interval.as_secs()),
            invalid: (interval.subsec_nanos() != 0)
                .then(|| format!("Schedule::every({interval:?}): intervals are whole seconds")),
            producers: Vec::new(),
            run: Box::new(move |mc, ctx| Box::pin(f(mc, ctx))),
        }
    }

    /// Register this schedule only when events `E` are wired. Unwired, it never
    /// fires and `op host run-schedule` refuses it, but a config override for it
    /// is still accepted, letting config survive a composition change.
    pub fn requires_producer<E: crate::Event>(mut self) -> Self {
        self.producers.push(E::SUBJECT);
        self
    }
}

/// How often a running claim refreshes `heartbeat_at`.
pub const HEARTBEAT: Duration = Duration::from_secs(10);
/// An unfinished claim whose heartbeat is older than this is abandoned
/// (its holder died mid-run) and may be claimed again.
pub const STALE_AFTER: Duration = Duration::from_secs(60);
/// The longest single sleep before a loop re-reads the wall clock: tokio's timer
/// is monotonic (it stops during suspend and ignores clock steps), and one long
/// sleep could wake hours late.
pub const MAX_SLEEP: Duration = Duration::from_secs(30);
/// Claims older than this are pruned (the latest per schedule always stays).
pub const RETAIN: Duration = Duration::from_secs(7 * 86_400);
/// At most this many claims are kept per schedule.
pub const RETAIN_ROWS: i64 = 100;
