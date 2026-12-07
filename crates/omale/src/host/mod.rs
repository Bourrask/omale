//! The host is the one piece that cannot be composed: it registers modules
//! explicitly, provisions their storage, validates their contracts against
//! each other and runs the relays. The gate posture is a typestate: a
//! binary that never declared one does not compile.

mod app;
mod app_ctx;
mod build;
mod http;
mod ops;
mod register;
mod settings;

pub use app::{App, ContractSummary, DebugSource};
pub use app_ctx::AppCtx;
pub use http::{HEALTH_DEPENDENCIES, HEALTH_LIVE, HEALTH_READY};

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::entitlement::Entitlement;
use crate::events::RelaySource;
use crate::module::ops::OpInvocation;
use crate::module::ModuleId;
use crate::tenancy::{Authenticator, OperatorPolicy};
use register::PendingModule;

// `run()` exists only on `Host<Gated>`: a binary declares its gate posture or
// does not compile.

/// The builder before `.entitlement(...)`: no gate posture declared yet, and no
/// `run()`. Not a posture itself; a product with no gate passes
/// [`Open`](crate::Open) to say so.
pub struct Ungated;

#[deprecated(note = "renamed to Ungated")]
pub type NoGate = Ungated;

/// The builder once `.entitlement(...)` has declared the gate posture.
pub struct Gated {
    pub(crate) entitlement: Arc<dyn Entitlement>,
}

/// Background loops `serve` starts; tests and op runs switch them off.
#[derive(Clone, Copy)]
struct Spawn {
    relays: bool,
    schedules: bool,
}

pub struct Host<S = Ungated> {
    gate: S,
    modules: Vec<PendingModule>,
    directory: Option<ModuleId>,
    authorities: Vec<ModuleId>,
    essential: Vec<ModuleId>,
    externals: Vec<(String, Vec<String>)>,
    authenticators: Vec<Box<dyn Authenticator>>,
    operator_policy: OperatorPolicy,
    grantless: BTreeSet<String>,
    database_url: Option<String>,
    addr: Option<std::net::SocketAddr>,
    operator_addr: Option<std::net::SocketAddr>,
    spawn: Spawn,
    /// Lease tests shorten it through the test support.
    relay_lease: crate::events::LeaseTiming,
    relay_source: RelaySource,
    #[cfg_attr(not(feature = "nats"), allow(dead_code))]
    nats_url: Option<String>,
    /// JetStream stream name and first token of every wire subject. Kept
    /// without the `nats` feature because `op host nats-permissions` prints
    /// it.
    nats_prefix: String,
    config_file: Option<std::path::PathBuf>,
    config_dirs: Vec<std::path::PathBuf>,
    config_toml: Option<String>,
    config_values: Vec<(ModuleId, serde_json::Value)>,
    op_mode: bool,
    inspect: bool,
    pool_sizing: crate::storage::PoolSizing,
    /// Which registered modules activate on this instance (`None` = all);
    /// registration always stays the whole product.
    enabled: Option<Vec<String>>,
    metrics_token: Option<String>,
    build_version: String,
}

impl Default for Host<Ungated> {
    fn default() -> Self {
        Self::new()
    }
}

impl Host<Ungated> {
    pub fn new() -> Self {
        Self {
            gate: Ungated,
            modules: Vec::new(),
            directory: None,
            authorities: Vec::new(),
            essential: Vec::new(),
            externals: Vec::new(),
            authenticators: Vec::new(),
            operator_policy: OperatorPolicy::default(),
            grantless: BTreeSet::new(),
            database_url: None,
            addr: None,
            operator_addr: None,
            spawn: Spawn {
                relays: true,
                schedules: true,
            },
            relay_lease: crate::events::LeaseTiming::SERVE,
            relay_source: RelaySource::Table,
            nats_url: None,
            nats_prefix: "omale".to_string(),
            config_file: None,
            config_dirs: Vec::new(),
            config_toml: None,
            config_values: Vec::new(),
            op_mode: false,
            inspect: false,
            pool_sizing: crate::storage::PoolSizing::SERVE,
            enabled: None,
            metrics_token: None,
            build_version: String::new(),
        }
    }

    /// The only way to reach `run()`. An ungated product writes
    /// `.entitlement(omale::Open)`: a visible line, never an omission.
    pub fn entitlement(self, p: impl Entitlement) -> Host<Gated> {
        Host {
            gate: Gated {
                entitlement: Arc::new(p),
            },
            modules: self.modules,
            directory: self.directory,
            authorities: self.authorities,
            essential: self.essential,
            externals: self.externals,
            authenticators: self.authenticators,
            operator_policy: self.operator_policy,
            grantless: self.grantless,
            database_url: self.database_url,
            addr: self.addr,
            operator_addr: self.operator_addr,
            spawn: self.spawn,
            relay_lease: self.relay_lease,
            relay_source: self.relay_source,
            nats_url: self.nats_url,
            nats_prefix: self.nats_prefix,
            config_file: self.config_file,
            config_dirs: self.config_dirs,
            config_toml: self.config_toml,
            config_values: self.config_values,
            op_mode: self.op_mode,
            inspect: self.inspect,
            pool_sizing: self.pool_sizing,
            enabled: self.enabled,
            metrics_token: self.metrics_token,
            build_version: self.build_version,
        }
    }
}

impl Host<Gated> {
    /// Serves, or runs the op named on the command line (`op <module> <name>`)
    /// with the same wiring and config as serving. The host owns argv;
    /// modules never parse it.
    pub async fn run(mut self) -> anyhow::Result<()> {
        // `--modules=` beats `.enabled_modules` and `OMALE_MODULES`.
        let mut argv: Vec<String> = Vec::new();
        for arg in std::env::args().skip(1) {
            match arg.strip_prefix("--modules=") {
                Some(list) => self.enabled = Some(parse_module_selection(list)),
                None => argv.push(arg),
            }
        }
        if let Some(inv) = crate::module::ops::op_invocation(&argv) {
            return self.dispatch_op(inv).await;
        }
        self.build().await?.serve().await
    }

    /// Public for binaries that bypass `run()`, pairing it with
    /// [`op_invocation_from_env`](crate::op_invocation_from_env). Ops never
    /// spawn relays: an op cannot fence out a live instance's relay lease.
    pub async fn dispatch_op(self, inv: OpInvocation) -> anyhow::Result<()> {
        // `config plan` and `config export` change nothing: a read-only boot.
        let inspect = matches!(
            &inv,
            OpInvocation::Run { module, name, .. }
                if module == "config" && (name == "plan" || name == "export")
        );
        let app = self
            .op_mode(true)
            .inspect(inspect)
            .spawn_relays(false)
            .build()
            .await?;
        match inv {
            OpInvocation::List => {
                for (module, name, about) in app.op_list() {
                    println!("{module:<20} {name:<24} {about}");
                }
                Ok(())
            }
            OpInvocation::Run { module, name, args } => app.run_op(&module, &name, args).await,
        }
    }
}

fn parse_module_selection(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}
