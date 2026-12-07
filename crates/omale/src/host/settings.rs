//! The host's builder settings other than module registration.

use super::{Host, Ungated};
use crate::events::RelaySource;
use crate::module::ModuleId;
use crate::tenancy::Authenticator;

impl Host<Ungated> {
    /// The tenancy and org-profile source: records whose type declares
    /// `Trust::Directory` are accepted only from this module.
    pub fn directory(mut self, id: ModuleId) -> Self {
        self.directory = Some(id);
        self
    }

    /// The modules allowed to issue records whose type declares
    /// `Trust::Authorities` (grants, …): a licence file, an admin tool, a
    /// rollout rule, a payment flow. Such records are believed only from them.
    pub fn authorities(mut self, ids: impl IntoIterator<Item = ModuleId>) -> Self {
        self.authorities.extend(ids);
        self
    }

    #[deprecated(note = "renamed to authorities")]
    pub fn processors(self, ids: impl IntoIterator<Item = ModuleId>) -> Self {
        self.authorities(ids)
    }

    /// Never gate these, whatever they declare. Only the host can say so: a
    /// module cannot exempt itself.
    pub fn essential(mut self, ids: impl IntoIterator<Item = ModuleId>) -> Self {
        self.essential.extend(ids);
        self
    }

    /// Declares events produced outside the host (by their published names) for
    /// contract validation, which requires a producer for every consumed event.
    pub fn external(mut self, source: &str, names: &[&str]) -> Self {
        self.externals.push((
            source.to_string(),
            names.iter().map(|s| s.to_string()).collect(),
        ));
        self
    }

    /// Chainable; the first non-abstaining answer wins. Without any, the chain
    /// comes from the deployment's `OMALE_AUTH`; installing one fixes auth in
    /// the binary and makes any `OMALE_AUTH*` variable a boot error.
    pub fn authenticator(mut self, a: impl Authenticator) -> Self {
        self.authenticators.push(Box::new(a));
        self
    }
}

impl<S> Host<S> {
    /// Falls back to `OMALE_DATABASE_URL`. Available in every gate state
    /// because the test host overrides it after the posture is declared.
    pub fn database_url(mut self, url: impl Into<String>) -> Self {
        self.database_url = Some(url.into());
        self
    }

    pub fn addr(mut self, addr: std::net::SocketAddr) -> Self {
        self.addr = Some(addr);
        self
    }

    /// Falls back to `OMALE_OPERATOR_ADDR`; with neither, operator surfaces are
    /// served nowhere. They are never served on the app listener; the
    /// operator surface can sit behind a stricter proxy.
    pub fn operator_addr(mut self, addr: std::net::SocketAddr) -> Self {
        self.operator_addr = Some(addr);
        self
    }

    /// These subject ids are operators whatever the authenticator says, for
    /// identity providers that carry no groups.
    pub fn operators<I, T>(mut self, ids: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.operator_policy
            .ids
            .extend(ids.into_iter().map(Into::into));
        self
    }

    /// Every authenticated subject on the operator listener is an operator:
    /// who can reach that listener (VPN, port-forward, its own proxy rule)
    /// becomes the operator check.
    pub fn operator_by_listener(mut self) -> Self {
        self.operator_policy.by_listener = true;
        self
    }

    /// Members with these roles don't receive the org's grants (e.g. an
    /// accountant or an auditor who belongs to the org without using its
    /// features), at any gate. Their own grants still count, and membership
    /// itself is unaffected. Default: every role receives them.
    pub fn grantless_roles<I, T>(mut self, roles: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.grantless.extend(roles.into_iter().map(Into::into));
        self
    }

    #[deprecated(note = "renamed to grantless_roles")]
    pub fn seatless_roles<I, T>(self, roles: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.grantless_roles(roles)
    }

    /// Default true; never disable on a serving deployment. Without relay
    /// tasks the build still takes every relay lease (bumping its fencing
    /// epoch) but leaves it expired; a serving instance takes it straight
    /// back.
    pub fn spawn_relays(mut self, yes: bool) -> Self {
        self.spawn.relays = yes;
        self
    }

    /// Default true. An op-mode build never runs the loops either way.
    pub fn spawn_schedules(mut self, yes: bool) -> Self {
        self.spawn.schedules = yes;
        self
    }

    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    pub(crate) fn relay_lease(mut self, timing: crate::events::LeaseTiming) -> Self {
        self.relay_lease = timing;
        self
    }

    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    pub(crate) fn pool_sizing(mut self, sizing: crate::storage::PoolSizing) -> Self {
        self.pool_sizing = sizing;
        self
    }

    pub fn relay_source(mut self, source: RelaySource) -> Self {
        self.relay_source = source;
        self
    }

    /// Routes the event plane over NATS JetStream instead of the in-process
    /// bus: delivery survives down-time and work distributes across
    /// instances.
    #[cfg(feature = "nats")]
    pub fn nats(mut self, url: impl Into<String>) -> Self {
        self.nats_url = Some(url.into());
        self
    }

    /// The JetStream stream name and first token of every wire subject
    /// (default `"omale"`). Give each product sharing a NATS server its own.
    #[cfg(feature = "nats")]
    pub fn nats_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.nats_prefix = prefix.into();
        self
    }

    /// Each module owns its `[<module-id>]` section. Falls back to
    /// `OMALE_CONFIG_FILE`.
    pub fn config_file(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.config_file = Some(path.into());
        self
    }

    /// Every `*.toml` in it, in file name order. Falls back to
    /// `OMALE_CONFIG_DIR`. Replaces any directories set before.
    pub fn config_dir(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.config_dirs = vec![path.into()];
        self
    }

    /// Later directories overlay earlier ones: settings deep-merge, and a
    /// declared resource a later directory declares again is merged field by
    /// field. Within one directory a key declared twice fails the boot.
    pub fn config_dirs<P: Into<std::path::PathBuf>>(
        mut self,
        dirs: impl IntoIterator<Item = P>,
    ) -> Self {
        self.config_dirs = dirs.into_iter().map(Into::into).collect();
        self
    }

    /// The code spelling of `[host] apply_declared = "boot"`, which config
    /// files and env override.
    pub fn apply_declared_at_boot(mut self, yes: bool) -> Self {
        self.config_values.push((
            crate::config::HOST_SECTION,
            serde_json::json!({ "apply_declared": if yes { "boot" } else { "off" } }),
        ));
        self
    }

    /// Layered after the config files. Tests use it instead of env vars,
    /// which are process-global.
    pub fn config_toml(mut self, toml: impl Into<String>) -> Self {
        self.config_toml = Some(toml.into());
        self
    }

    /// Profile facts baked into the binary. The lowest layer above the struct
    /// defaults; files and env override it.
    pub fn config_value(mut self, module: ModuleId, value: serde_json::Value) -> Self {
        self.config_values.push((module, value));
        self
    }

    /// Provisioning, migrations and config run as for serving, but the build
    /// takes no relay lease (an op must never fence out a live instance's
    /// relays), runs no replica bootstrap and opens no transport
    /// subscriptions. `run()` sets this itself.
    pub fn op_mode(mut self, yes: bool) -> Self {
        self.op_mode = yes;
        self
    }

    /// A boot that changes nothing: no migration runs (pending migrations fail
    /// the build instead), no module `start()` runs, no declared default is
    /// written. Provisioning still re-asserts the framework's own idempotent
    /// bookkeeping. Pair with [`op_mode`](Host::op_mode).
    pub fn inspect(mut self, yes: bool) -> Self {
        self.inspect = yes;
        self
    }

    /// Activates only these registered modules in this instance: one
    /// product binary can run as several deployments, each a slice. Selection
    /// can only remove capability, never a gate. Registration stays the whole
    /// product, and contract validation sees the full graph; an unknown name
    /// fails the boot.
    pub fn enabled_modules<I>(mut self, ids: I) -> Self
    where
        I: IntoIterator,
        I::Item: Into<String>,
    {
        self.enabled = Some(ids.into_iter().map(Into::into).collect());
        self
    }
}

impl<S> Host<S> {
    /// Requires `Authorization: Bearer <token>` on `/metrics`. Falls back to
    /// `OMALE_METRICS_TOKEN`; with neither, `/metrics` answers anyone who
    /// reaches the operator listener.
    pub fn metrics_token(mut self, token: impl Into<String>) -> Self {
        self.metrics_token = Some(token.into());
        self
    }

    /// The `version` label of `omale_build_info`.
    pub fn build_version(mut self, version: impl Into<String>) -> Self {
        self.build_version = version.into();
        self
    }
}
