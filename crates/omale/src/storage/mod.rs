//! One schema and one non-superuser role per module: a module reading
//! another module's tables is a permission error rather than a code-review
//! catch; row-level security on declared org tables makes tenant isolation
//! hold even for a query without a `WHERE`.

mod host_schema;
mod module_schema;

pub(crate) use host_schema::{existing_deployment, provision_host};
pub(crate) use module_schema::{provision_module, ModuleSpec, Provisioning};

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, Postgres, Transaction};

/// [`PoolSizing::TEST`] exists because a test binary runs many apps at once
/// against one Postgres, each with a host pool plus one pool per module:
/// idle connections, not concurrent work, exhaust `max_connections`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PoolSizing {
    pub(crate) host_max: u32,
    pub(crate) module_max: u32,
    /// `None` keeps sqlx's default.
    pub(crate) idle_timeout: Option<std::time::Duration>,
    /// Serving connects eagerly: bad credentials fail boot.
    pub(crate) lazy_modules: bool,
}

impl PoolSizing {
    pub(crate) const SERVE: Self = Self {
        host_max: 10,
        module_max: 5,
        idle_timeout: None,
        lazy_modules: false,
    };

    #[cfg_attr(not(feature = "testing"), allow(dead_code))]
    pub(crate) const TEST: Self = Self {
        host_max: 3,
        module_max: 2,
        idle_timeout: Some(std::time::Duration::from_millis(500)),
        lazy_modules: true,
    };

    pub(crate) fn options(&self, max: u32) -> PgPoolOptions {
        let opts = PgPoolOptions::new().max_connections(max).min_connections(0);
        match self.idle_timeout {
            Some(t) => opts.idle_timeout(t),
            None => opts,
        }
    }
}

pub(crate) fn schema_for(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("m_{safe}")
}

/// `IF NOT EXISTS` DDL is not concurrency-safe: two instances booting at once
/// (a rolling deploy, an op beside the server) collide on the catalog's
/// unique index, and two first boots would each mint a deployment id. The
/// transaction-scoped advisory lock queues them.
async fn locked_ddl_tx(
    owner: &PgPool,
    key: &str,
) -> anyhow::Result<Transaction<'static, Postgres>> {
    let mut tx = owner.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1)::bigint)")
        .bind(key)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// Hex output, safe to interpolate into quoted DDL.
fn derive_password(key: &str, database: &str, role: &str) -> String {
    use hmac::{Hmac, Mac};
    let mut mac =
        Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).expect("HMAC accepts any key length");
    mac.update(b"omale-module-credential:");
    mac.update(database.as_bytes());
    mac.update(b":");
    mac.update(role.as_bytes());
    let out = mac.finalize().into_bytes();
    out.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn module_role(database: &str, module: &str) -> String {
    role_for(database, &schema_for(module))
}

/// The comment provisioning puts on a module role. Roles outlive their
/// database and the hashed name cannot be traced back to it; this is what
/// lets a cleanup find the roles of a dropped database, and only those.
pub(crate) fn module_role_comment(database: &str) -> String {
    format!("omale module role of database {database}")
}

/// Hashed because roles are cluster-wide while schemas are per database, and
/// Postgres truncates identifiers at 63 bytes.
fn role_for(database: &str, schema: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (database, schema).hash(&mut h);
    format!("om_{:016x}", h.finish())
}

/// Keeps the idempotent DDL's "already exists, skipping" notices out of the
/// logs: an op's output stays its own.
pub(crate) fn quiet(opts: PgConnectOptions) -> PgConnectOptions {
    opts.options([("client_min_messages", "warning")])
}
