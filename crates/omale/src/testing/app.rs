//! The test app: spawning a host against a throwaway database, and what a
//! test reaches through it (context, module ctx, ops, schedules, SQL as a
//! module).

use std::sync::{Arc, Weak};

use uuid::Uuid;

use super::db::{live_dbs, operator_url, TestDb};
use super::TestDbUrl;
use crate::host::AppCtx;
use crate::host::{App, Gated, Host};
use crate::module::{Module, ModuleCtx, ModuleRuntime};

pub struct TestApp {
    pub(super) app: App,
    /// Extras mounted on the operator router, as `App::serve_with_operator` would.
    operator_extra: Option<axum::Router>,
    db_name: String,
    url: String,
    /// Keeps a `spawn`-created database alive; `None` for a database the
    /// test host did not create (never dropped). Last field: the app and its
    /// pools go first.
    db: Option<Arc<TestDb>>,
}

/// Build the host against a fresh database. The caller supplies a fully
/// declared `Host<Gated>` (posture and all); tests exercise the same
/// composition surface as production `main`s.
pub async fn spawn(host: Host<Gated>) -> anyhow::Result<TestApp> {
    let operator = operator_url();
    let db_name = format!("omale_test_{}", Uuid::new_v4().simple());
    {
        let pool = sqlx::PgPool::connect(&operator).await.map_err(|e| {
            anyhow::anyhow!(
                "cannot reach the test Postgres at {operator} ({e}); start one with:\n  docker run -d \
                 --name omale-pg -e POSTGRES_USER=omale -e POSTGRES_PASSWORD=omale -p 5433:5432 \
                 postgres:16-alpine"
            )
        })?;
        sqlx::query(&format!(r#"CREATE DATABASE "{db_name}""#))
            .execute(&pool)
            .await?;
        // Close now rather than on drop: boots overlap, and a lingering
        // owner connection per spawning test adds up.
        pool.close().await;
    }
    // From here on the database goes with its last handle (this one too,
    // should the boot fail).
    let db = Arc::new(TestDb {
        name: db_name.clone(),
        owner_url: operator.clone(),
    });
    live_dbs().insert(db_name.clone(), Arc::downgrade(&db));
    let base = match operator.rfind('/') {
        Some(pos) => &operator[..pos],
        None => operator.as_str(),
    };
    let url = format!("{base}/{db_name}");
    let app = spawn_on(host, &url).await;
    drop(db);
    app
}

/// Boot a SERVING instance (background relays on, schedules off, small
/// pools) against an existing test database, for relay lease and
/// hand-over tests, which need real contending relays. `ttl` / `renew_every`
/// shorten the relay lease timing (serving defaults: 30s / 10s). Call
/// [`App::stop_relays`] before dropping it.
pub async fn spawn_serving_on(
    host: Host<Gated>,
    database_url: &str,
    ttl: std::time::Duration,
    renew_every: std::time::Duration,
) -> anyhow::Result<App> {
    host.database_url(database_url)
        .spawn_relays(true)
        .spawn_schedules(false)
        .relay_lease(crate::events::LeaseTiming { ttl, renew_every })
        .pool_sizing(crate::storage::PoolSizing::TEST)
        .build()
        .await
}

/// Build the host against an existing database, for multi-boot tests
/// (reprovisioning, replica bootstrap, upgrade paths). Get the first boot's
/// url from [`TestApp::database_url`].
pub async fn spawn_on(host: Host<Gated>, database_url: &str) -> anyhow::Result<TestApp> {
    let db_name = database_url
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_string();
    // Deterministic relays: tests drive delivery via drain()/relay_once().
    let app = host
        .database_url(database_url)
        .spawn_relays(false)
        .spawn_schedules(false)
        .pool_sizing(crate::storage::PoolSizing::TEST)
        .build()
        .await?;
    // A `spawn`-created database still alive: this boot keeps it alive too.
    let db = live_dbs().get(&db_name).and_then(Weak::upgrade);
    Ok(TestApp {
        app,
        operator_extra: None,
        db_name,
        url: database_url.to_string(),
        db,
    })
}

impl TestApp {
    pub fn ctx(&self) -> &AppCtx {
        self.app.ctx()
    }

    pub fn app(&self) -> &App {
        &self.app
    }

    /// Mount `extra` on the operator router exactly as
    /// [`App::serve_with_operator`] does (inside the auth chain, operator only);
    /// the `operator_*` round trips then reach it.
    pub fn with_operator_extra(mut self, extra: axum::Router) -> Self {
        self.operator_extra = Some(extra);
        self
    }

    pub(super) fn operator_router(&self) -> axum::Router {
        match &self.operator_extra {
            Some(extra) => self.app.operator_router_with(extra.clone()),
            None => self.app.operator_router(),
        }
    }

    /// This app's database url; pass to [`spawn_on`] to boot a second host
    /// on the same database. Holding it keeps the database alive (see
    /// [`TestDbUrl`]).
    pub fn database_url(&self) -> TestDbUrl {
        TestDbUrl {
            url: self.url.clone(),
            _db: self.db.clone(),
        }
    }

    /// This app's database name (`omale_test_…` for a `spawn`ed one).
    pub fn database_name(&self) -> &str {
        &self.db_name
    }

    pub(super) fn runtime(&self, module: &str) -> Arc<ModuleRuntime> {
        self.app
            .runtimes
            .iter()
            .find(|rt| rt.module_name() == module)
            .unwrap_or_else(|| panic!("no such module '{module}'"))
            .clone()
    }

    /// Rebuild a module's typed `ModuleCtx`, for exercising `omale-es` and
    /// other module-facing APIs directly.
    pub fn module_ctx<M: Module>(&self, module: &str) -> ModuleCtx<M> {
        ModuleCtx::<M>::__from_runtime(self.runtime(module))
    }

    /// Run a declared op against the test host's wiring.
    pub async fn run_op(
        &self,
        module: &str,
        name: &str,
        args: crate::module::ops::OpArgs,
    ) -> anyhow::Result<()> {
        self.app.run_op(module, name, args).await
    }

    /// Run one declared schedule's handler now, deterministically: no slot
    /// claim, whatever its timing (an `off` schedule runs too). The test host
    /// never runs schedules on its own.
    pub async fn run_schedule(&self, module: &str, name: &str) -> anyhow::Result<()> {
        let s = self
            .app
            .schedules
            .iter()
            .find(|s| s.module == module && s.name == name)
            .ok_or_else(|| {
                match self
                    .app
                    .unwired_schedules
                    .iter()
                    .find(|u| u.module == module && u.name == name)
                {
                    Some(crate::schedule::UnwiredSchedule { missing, .. }) => anyhow::anyhow!(
                        "schedule '{module} {name}' is not registered: not wired (no producer \
                         of {})",
                        missing.join(", ")
                    ),
                    None => anyhow::anyhow!("no schedule '{module} {name}'"),
                }
            })?;
        crate::schedule::invoke(s, self.app.ctx()).await
    }

    /// One scheduler pass as if the clock read `at`: claim and run each
    /// schedule's latest slot at or before `at`, exactly as a serving
    /// instance's loop would (claim row in `omale.schedule_runs`, contended
    /// by hosts sharing the database). Returns what THIS host ran:
    /// (module, schedule, slot).
    pub async fn tick_schedules(
        &self,
        at: std::time::SystemTime,
    ) -> anyhow::Result<Vec<(String, String, std::time::SystemTime)>> {
        let at: chrono::DateTime<chrono::Utc> = at.into();
        let holder = format!("test-{}", self.db_name);
        let ran = crate::schedule::tick(
            &self.app.host_pool,
            self.app.ctx(),
            &self.app.schedules,
            at,
            &holder,
        )
        .await?;
        Ok(ran
            .into_iter()
            .map(|(m, n, slot)| (m.to_string(), n.to_string(), slot.into()))
            .collect())
    }

    /// Every declared op: (module, name, about).
    pub fn op_list(&self) -> Vec<(&'static str, &'static str, &'static str)> {
        self.app.op_list()
    }

    /// The debug-console ingredients (for testing `omale-debug`).
    pub fn debug_source(&self) -> crate::host::DebugSource {
        self.app.debug_source()
    }

    /// Run SQL as a module's own Postgres role (no org bound). `Err` means the
    /// database refused it. Used to prove cross-schema isolation.
    pub async fn as_module(&self, module: &str, sql: &str) -> anyhow::Result<u64> {
        let rt = self.runtime(module);
        let res = sqlx::query(sql).execute(rt.pool()).await?;
        Ok(res.rows_affected())
    }

    /// Run SQL as a module's role with an org bound in the session, used to
    /// prove RLS `WITH CHECK` rejects a cross-org write. `org` must be one
    /// org: the cross-org value is refused, as everywhere an org is bound.
    pub async fn as_module_org(&self, module: &str, org: &str, sql: &str) -> anyhow::Result<u64> {
        crate::tenancy::check_org_id(org)?;
        let rt = self.runtime(module);
        let mut tx = rt.pool().begin().await?;
        sqlx::query("SELECT set_config('omale.org', $1, true)")
            .bind(org)
            .execute(&mut *tx)
            .await?;
        let res = sqlx::query(sql).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(res.rows_affected())
    }

    /// Seed the host membership view directly: the fake directory.
    pub async fn seed_membership(
        &self,
        org: &str,
        subject: &str,
        role: &str,
    ) -> anyhow::Result<()> {
        crate::tenancy::check_org_id(org)?;
        sqlx::query(
            "INSERT INTO omale.membership (org, subject, role, revoked) VALUES ($1, $2, $3, false) \
             ON CONFLICT (org, subject) DO UPDATE SET role = $3, revoked = false",
        )
        .bind(org)
        .bind(subject)
        .bind(role)
        .execute(&self.app.host_pool)
        .await?;
        Ok(())
    }
}
