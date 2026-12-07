//! The built application, and serving it on the app and operator listeners
//! with a graceful shutdown.

use std::future::IntoFuture;
use std::sync::Arc;

use sqlx::PgPool;

use super::app_ctx::AppCtx;
use super::http::Assembled;
use crate::events::{Bus, Publisher, RelayFleet, RelaySource};
use crate::module::ops::ErasedOp;
use crate::module::ModuleRuntime;

pub struct App {
    pub(super) router: axum::Router,
    pub(super) ctx: AppCtx,
    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    pub(crate) bus: Arc<Bus>,
    pub(crate) host_pool: PgPool,
    /// Test drains re-tick these.
    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    pub(crate) relays: Vec<crate::events::RelayLease>,
    pub(super) relay_fleet: RelayFleet,
    /// Kept for the test host to reach a module's own pool and rebuild its
    /// `ModuleCtx`.
    pub(crate) runtimes: Vec<Arc<ModuleRuntime>>,
    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    pub(crate) relay_source: RelaySource,
    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    pub(crate) publisher: Arc<dyn Publisher>,
    pub(super) contracts: Vec<ContractSummary>,
    pub(super) ops: Vec<ErasedOp>,
    /// `off` ones included: they can still be run by hand.
    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    pub(crate) schedules: Vec<crate::schedule::Resolved>,
    /// Left unregistered because a producer they require is unwired; kept for
    /// `run-schedule` to say why.
    pub(crate) unwired_schedules: Vec<crate::schedule::UnwiredSchedule>,
    /// Printed by `op host nats-permissions`.
    pub(super) nats_permissions: String,
    pub(super) addr: std::net::SocketAddr,
    /// Kept unlayered: `serve_with_operator` extras join inside the auth
    /// chain. Served only on `operator_addr`, never merged into `router`.
    pub(super) operator: Assembled,
    pub(super) operator_addr: Option<std::net::SocketAddr>,
    pub(super) operator_modules: Vec<&'static str>,
    /// `None` once started, in the op posture and with
    /// `spawn_schedules(false)`.
    pub(super) schedule_loops: Option<crate::schedule::Loops>,
    pub(super) declared: Arc<crate::declared::DeclaredState>,
}

/// One module's declared event contract, for the debug console.
#[derive(Clone)]
pub struct ContractSummary {
    pub module: String,
    pub produces: Vec<String>,
    /// (event name, JSON schema of the event type).
    pub produces_schemas: Vec<(String, serde_json::Value)>,
    pub consumes: Vec<String>,
    /// State copies, not business reactions.
    pub replicates: Vec<String>,
    /// Optional edges no producer reaches in this instance.
    pub unwired: Vec<String>,
}

/// Exactly what `omale-debug` needs and nothing domain. The host pool is the
/// one connection that can read framework tables across module schemas.
pub struct DebugSource {
    pub host_pool: PgPool,
    /// (module name, schema).
    pub modules: Vec<(String, String)>,
    pub contracts: Vec<ContractSummary>,
}

impl App {
    pub fn router(&self) -> axum::Router {
        self.router.clone()
    }

    /// For tests and hand-rolled mains; never merge it into
    /// [`router`](App::router), or the operator surface leaks onto the app
    /// listener.
    pub fn operator_router(&self) -> axum::Router {
        self.operator.finish(None)
    }

    /// The operator router with `extra` mounted as
    /// [`serve_with_operator`](App::serve_with_operator) mounts it: inside the
    /// auth chain, operator only.
    pub fn operator_router_with(&self, extra: axum::Router) -> axum::Router {
        self.operator.finish(Some(extra))
    }

    /// Enabled modules with an operator surface that exists only on the
    /// operator listener (an operator UI, or `operator_routes` under their own
    /// mount). Without an operator address they are named in a boot warning.
    pub fn operator_modules(&self) -> &[&'static str] {
        &self.operator_modules
    }

    pub fn ctx(&self) -> &AppCtx {
        &self.ctx
    }

    /// Building the debug console from this, never from a direct `omale`
    /// dependency, is what keeps the console out of production binaries.
    pub fn debug_source(&self) -> DebugSource {
        DebugSource {
            host_pool: self.host_pool.clone(),
            modules: self
                .runtimes
                .iter()
                .map(|rt| (rt.module_name().to_string(), rt.schema().to_string()))
                .collect(),
            contracts: self.contracts.clone(),
        }
    }

    /// Serves the app listener, plus the operator listener when an operator
    /// address is configured; without one the operator surface is served
    /// nowhere. Shuts down gracefully on SIGTERM or Ctrl-C.
    pub async fn serve(self) -> anyhow::Result<()> {
        self.serve_inner(None, None).await
    }

    /// [`serve`](App::serve), also shutting down gracefully when `stop`
    /// resolves: for an embedding program such as a desktop app closing its
    /// window, where no signal comes (Windows has no SIGTERM and a GUI app no
    /// console).
    pub async fn serve_until(
        self,
        stop: impl std::future::Future<Output = ()> + Send + 'static,
    ) -> anyhow::Result<()> {
        self.serve_inner(None, Some(Box::pin(stop))).await
    }

    /// [`serve`](App::serve), with `extra` (e.g. a dev-only debug console)
    /// mounted on the operator listener only, inside the same auth chain and
    /// operator-only: 401 without a subject, 403 for a non-operator.
    pub async fn serve_with_operator(self, extra: axum::Router) -> anyhow::Result<()> {
        self.serve_inner(Some(extra), None).await
    }

    /// Only for a hand-rolled main serving [`router`](App::router) itself
    /// (`serve` does this on its own), and only after binding: a process
    /// that fails to come up never claims a schedule slot. Idempotent.
    pub fn start_schedules(&mut self) {
        if let Some(loops) = self.schedule_loops.take() {
            loops.spawn();
        }
    }

    /// Releases the relay leases: standbys on other instances take over at
    /// their next poll rather than after the lease TTL. `serve` does this on
    /// shutdown; a hand-rolled main calls it on its own. Idempotent; relaying
    /// does not resume afterwards.
    pub async fn stop_relays(&self) {
        self.relay_fleet.stop().await;
    }

    async fn serve_inner(
        mut self,
        extra: Option<axum::Router>,
        stop: Option<StopFuture>,
    ) -> anyhow::Result<()> {
        let listener = bind("app", self.addr).await?;
        // Bind the operator listener too before anything claims work: a
        // failed bind must not leave a schedule slot claimed and unrun.
        let operator_listener = match self.operator_addr {
            Some(addr) => Some((addr, bind("operator", addr).await?)),
            None => None,
        };
        self.start_schedules();
        // PID 1 in a container ignores an unhandled SIGTERM; without this
        // the binary would sit out the grace period and die by SIGKILL
        // mid-request. Relays stop at once and release their leases; the
        // replacement relays at its next poll, and what in-flight requests
        // still enqueue waits in the outbox for it. Schedules need no drain: a
        // stale claim is taken over.
        let stopping = shutdown_signal(stop);
        let relays_stopped = stop_relays_on(self.relay_fleet.clone(), stopping.clone());
        let app = serve_listener(
            "omale host",
            self.addr,
            listener,
            self.router,
            stopping.clone(),
        );
        let Some((operator_addr, operator_listener)) = operator_listener else {
            warn_operator_unserved(&self.operator_modules, extra.is_some());
            tokio::try_join!(app, relays_stopped)?;
            return Ok(());
        };
        let operator = serve_listener(
            "omale operator",
            operator_addr,
            operator_listener,
            self.operator.finish(extra),
            stopping,
        );
        // Either listener failing stops the host.
        tokio::try_join!(app, operator, relays_stopped)?;
        Ok(())
    }
}

// The cause goes into the message itself: a main returning the error
// prints it on one line, naming which listener to move.
async fn bind(
    listener: &str,
    addr: std::net::SocketAddr,
) -> anyhow::Result<tokio::net::TcpListener> {
    tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|e| anyhow::anyhow!("{listener} listener: cannot bind {addr}: {e}"))
}

fn serve_listener(
    what: &'static str,
    addr: std::net::SocketAddr,
    listener: tokio::net::TcpListener,
    router: axum::Router,
    stopping: Stopping,
) -> futures::future::BoxFuture<'static, std::io::Result<()>> {
    tracing::info!(%addr, "{what} listening");
    let serve = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(stopping.wait());
    Box::pin(serve.into_future())
}

async fn stop_relays_on(fleet: RelayFleet, stopping: Stopping) -> std::io::Result<()> {
    stopping.wait().await;
    fleet.stop().await;
    Ok(())
}

fn warn_operator_unserved(operator_modules: &[&'static str], extra: bool) {
    let mut unserved = operator_modules.to_vec();
    if extra {
        unserved.push("extra operator routes");
    }
    if !unserved.is_empty() {
        tracing::warn!(
            surfaces = %unserved.join(","),
            "operator surface NOT served: no operator address is configured (set \
             OMALE_OPERATOR_ADDR or .operator_addr(...))"
        );
    }
}

/// `App::serve_until`'s trigger.
type StopFuture = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// Resolves for every clone: both listeners and the relays stop on one
/// signal.
#[derive(Clone)]
struct Stopping(tokio::sync::watch::Receiver<bool>);

impl Stopping {
    async fn wait(mut self) {
        // The sender only goes away after sending `true`.
        let _ = self.0.wait_for(|stop| *stop).await;
    }
}

fn shutdown_signal(stop: Option<StopFuture>) -> Stopping {
    let (tx, rx) = tokio::sync::watch::channel(false);
    crate::spawn(async move {
        let embedder = async {
            match stop {
                Some(stop) => stop.await,
                None => std::future::pending::<()>().await,
            }
        };
        // A signal source that cannot be installed never fires (it must not
        // read as "stop now").
        let ctrl_c = async {
            if tokio::signal::ctrl_c().await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        #[cfg(unix)]
        let term = async {
            use tokio::signal::unix::{signal, SignalKind};
            match signal(SignalKind::terminate()) {
                Ok(mut s) => {
                    s.recv().await;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "no SIGTERM handler: shutdown only by SIGKILL");
                    std::future::pending::<()>().await;
                }
            }
        };
        #[cfg(not(unix))]
        let term = std::future::pending::<()>();
        tokio::select! {
            _ = ctrl_c => {}
            _ = term => {}
            _ = embedder => {}
        }
        tracing::info!("shutdown signal: finishing in-flight requests");
        let _ = tx.send(true);
    });
    Stopping(rx)
}
