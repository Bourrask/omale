//! Managed Postgres hands out a non-superuser CREATEROLE owner, not a
//! superuser. Since PostgreSQL 16 such a role gets only ADMIN OPTION on the
//! roles it creates; without an explicit membership it cannot touch the
//! tables a module role creates at runtime: every owner-side path must work
//! across repeated boots as such an owner.

use crate::support::server_url;
use omale::{DevAuthenticator, GrantedLimit, Host, Module, ModuleCtx, OpArgs, Open, OrgId};
use omale_conformance::declared::Shelf;
use omale_conformance::{
    grant_cap, metered_limit, note_secret, produce_ping, Biller, Metered, Mode, Pinger, Vault,
};
use omale_es::{append, StreamId};
use serde::{Deserialize, Serialize};

const DECLARED: &str = r#"
[shelf.declared.tag.urgent]
label = "Urgent"
"#;

/// Its table is created at runtime by its own role: the module role owns
/// it, not the database owner.
struct Ledger;

#[async_trait::async_trait]
impl Module for Ledger {
    type Config = ();
    fn name(&self) -> &'static str {
        "ledger"
    }
    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &omale::AppCtx) -> anyhow::Result<()> {
        omale_es::provision(mc).await
    }
}

#[derive(Default)]
struct Tally;
#[derive(Serialize, Deserialize)]
struct Added(i64);
impl omale_es::Aggregate for Tally {
    type Event = Added;
    const KIND: &'static str = "tally";
    fn fold(&mut self, _ev: &Added) {}
}

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Biller)
        .module(Metered)
        .module(Pinger::new(Mode::Count))
        .module(Vault::new())
        .module(Ledger)
        .module(Shelf::default())
        .authorities(["biller"])
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
        .config_toml(DECLARED)
}

fn with_db(url: &str, db: &str) -> String {
    let base = url.rsplit_once('/').map_or(url, |(b, _)| b);
    format!("{base}/{db}")
}

/// Dropped with its owner and module roles when the guard goes, on a panic
/// too. The `omale_test_` prefix lets `just db-sweep` find a leftover.
struct OwnedDb {
    db: String,
    owner: String,
}

impl OwnedDb {
    async fn create() -> anyhow::Result<(Self, String)> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let guard = OwnedDb {
            db: format!("omale_test_{id}"),
            owner: format!("omale_test_owner_{id}"),
        };
        let su = server_url();
        let pool = sqlx::PgPool::connect(&su).await?;
        sqlx::query(&format!(
            r#"CREATE ROLE "{}" LOGIN CREATEROLE NOSUPERUSER PASSWORD 'owner'"#,
            guard.owner
        ))
        .execute(&pool)
        .await?;
        sqlx::query(&format!(
            r#"CREATE DATABASE "{}" OWNER "{}""#,
            guard.db, guard.owner
        ))
        .execute(&pool)
        .await?;
        pool.close().await;
        // The managed-Postgres layout (the PG15+ default).
        let pool = sqlx::PgPool::connect(&with_db(&su, &guard.db)).await?;
        sqlx::raw_sql(
            "ALTER SCHEMA public OWNER TO pg_database_owner; \
             REVOKE CREATE ON SCHEMA public FROM PUBLIC;",
        )
        .execute(&pool)
        .await?;
        pool.close().await;

        let base = su.split_once("://").map_or("", |(_, rest)| rest);
        let hostpart = base.split_once('@').map_or(base, |(_, h)| h);
        let hostpart = hostpart.rsplit_once('/').map_or(hostpart, |(h, _)| h);
        let url = format!("postgres://{}:owner@{hostpart}/{}", guard.owner, guard.db);
        Ok((guard, url))
    }
}

impl Drop for OwnedDb {
    fn drop(&mut self) {
        let (db, owner, su) = (self.db.clone(), self.owner.clone(), server_url());
        let done = std::thread::spawn(move || -> anyhow::Result<()> {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(async {
                let roles: Vec<String> = match sqlx::PgPool::connect(&with_db(&su, &db)).await {
                    Ok(p) => {
                        let r = sqlx::query_scalar("SELECT role FROM omale.module_credentials")
                            .fetch_all(&p)
                            .await
                            .unwrap_or_default();
                        p.close().await;
                        r
                    }
                    Err(_) => Vec::new(),
                };
                let pool = sqlx::PgPool::connect(&su).await?;
                sqlx::query(&format!(r#"DROP DATABASE IF EXISTS "{db}" WITH (FORCE)"#))
                    .execute(&pool)
                    .await?;
                for role in roles.iter().chain(std::iter::once(&owner)) {
                    sqlx::query(&format!(r#"DROP ROLE IF EXISTS "{role}""#))
                        .execute(&pool)
                        .await?;
                }
                pool.close().await;
                anyhow::Ok(())
            })
        })
        .join();
        match done {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("could not drop {} / {}: {e:#}", self.db, self.owner),
            Err(_) => eprintln!("cleanup thread panicked for {}", self.db),
        }
    }
}

async fn seen(app: &omale::testing::TestApp) -> anyhow::Result<i64> {
    let mc = app.module_ctx::<Pinger>("pinger");
    Ok(sqlx::query_scalar("SELECT count(*) FROM seen")
        .fetch_one(mc.pool())
        .await?)
}

async fn secrets(app: &omale::testing::TestApp, org: &str) -> anyhow::Result<i64> {
    let mc = app.module_ctx::<Vault>("vault");
    let mut tx = mc.tx_for_org(&OrgId(org.to_string())).await?;
    let n = sqlx::query_scalar("SELECT count(*) FROM secrets")
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(n)
}

async fn ledger_append(
    app: &omale::testing::TestApp,
    stream: &str,
    expected: i64,
) -> anyhow::Result<()> {
    let mc = app.module_ctx::<Ledger>("ledger");
    let mut tx = mc.tx().await?;
    append::<Tally, _>(&mut tx, &StreamId(stream.into()), expected, &[Added(1)]).await?;
    tx.commit().await?;
    Ok(())
}

async fn exercise(app: &omale::testing::TestApp, owner: &str, round: i64) -> anyhow::Result<()> {
    assert_pipeline_delivers(app, round).await?;
    assert_scoped_reads_and_appends(app, round).await?;
    assert_isolation_holds(app, owner).await?;
    assert_ops_and_metrics_work(app).await
}

/// Grants and events flow through the module roles.
async fn assert_pipeline_delivers(app: &omale::testing::TestApp, round: i64) -> anyhow::Result<()> {
    grant_cap(&app.module_ctx::<Biller>("biller"), "alice", 5 + round).await?;
    produce_ping(&app.module_ctx::<Pinger>("pinger"), round).await?;
    note_secret(&app.module_ctx::<Vault>("vault"), "acme", "s").await?;
    app.drain().await?;

    assert_eq!(
        metered_limit(&app.module_ctx::<Metered>("metered"), "alice").await?,
        GrantedLimit::Bounded(5 + round),
        "the grant folded into the module's replica"
    );
    assert_eq!(seen(app).await?, round + 1, "the ping was delivered");
    assert!(
        app.inbox("pinger").await?.len() as i64 > round,
        "the delivery is recorded in the inbox"
    );
    assert_eq!(
        app.outbox_len("pinger").await?,
        0,
        "the relay drained the outbox"
    );
    Ok(())
}

/// RLS-scoped reads and event-sourced appends work as the module roles.
async fn assert_scoped_reads_and_appends(
    app: &omale::testing::TestApp,
    round: i64,
) -> anyhow::Result<()> {
    assert_eq!(secrets(app, "acme").await?, round + 1);
    assert_eq!(secrets(app, "globex").await?, 0, "RLS scopes the read");
    ledger_append(app, "s/1", round).await?;
    Ok(())
}

async fn assert_isolation_holds(app: &omale::testing::TestApp, owner: &str) -> anyhow::Result<()> {
    // FORCE row level security: table ownership must not bypass it.
    let err = app
        .as_module_org(
            "vault",
            "acme",
            "INSERT INTO secrets (org_id, value) VALUES ('globex','leak')",
        )
        .await
        .expect_err("cross-org write must be refused by RLS");
    assert!(err.to_string().contains("row-level security"), "{err}");

    // The owner's membership in every module role must not leak across
    // modules.
    for (module, sql) in [
        ("pinger", "SELECT * FROM m_metered._omale_grants"),
        ("metered", "SELECT * FROM m_vault.secrets"),
        ("vault", "SELECT * FROM m_ledger._omale_events"),
        ("ledger", "SELECT * FROM omale.module_credentials"),
    ] {
        let err = app
            .as_module(module, sql)
            .await
            .expect_err("cross-schema access must be denied");
        let msg = err.to_string();
        assert!(
            msg.contains("permission denied") || msg.contains("does not exist"),
            "{module}: {sql}: {msg}"
        );
    }
    let err = app
        .as_module("biller", &format!(r#"SET ROLE "{owner}""#))
        .await
        .expect_err("a module role must not assume the owner");
    assert!(err.to_string().contains("permission denied"), "{err}");
    Ok(())
}

async fn assert_ops_and_metrics_work(app: &omale::testing::TestApp) -> anyhow::Result<()> {
    app.run_op("config", "apply", OpArgs::parse(&[])).await?;

    let (status, _, body) = app.operator_get_raw_headers("/metrics", &[]).await?;
    let body = String::from_utf8(body)?;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("omale_db_up 1"), "{body}");
    assert!(
        body.contains("omale_module_storage_bytes{module=\"metered\"}"),
        "{body}"
    );
    Ok(())
}

#[tokio::test]
async fn a_non_superuser_owner_boots_twice_and_everything_works() -> anyhow::Result<()> {
    let (guard, url) = OwnedDb::create().await?;

    let first = omale::testing::spawn_on(host(), &url).await?;
    exercise(&first, &guard.owner, 0).await?;
    first
        .run_op(
            "host",
            "rotate-credentials",
            OpArgs::parse(&["module=metered".to_string()]),
        )
        .await?;
    drop(first);

    // Strip the owner to the ADMIN OPTION that CREATE ROLE gives it: the next
    // boot must restore a usable membership before touching module tables.
    let su = sqlx::PgPool::connect(&with_db(&server_url(), &guard.db)).await?;
    let roles: Vec<String> = sqlx::query_scalar("SELECT role FROM omale.module_credentials")
        .fetch_all(&su)
        .await?;
    assert_eq!(roles.len(), 6, "{roles:?}");
    for role in &roles {
        sqlx::query(&format!(
            r#"REVOKE "{role}" FROM "{o}" GRANTED BY "{o}""#,
            o = guard.owner
        ))
        .execute(&su)
        .await?;
    }
    let usable: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.roleid \
         WHERE m.member = (SELECT oid FROM pg_roles WHERE rolname = $1) \
           AND r.rolname = ANY($2) AND (m.inherit_option OR m.set_option)",
    )
    .bind(&guard.owner)
    .bind(&roles)
    .fetch_one(&su)
    .await?;
    assert_eq!(usable, 0, "the owner is back to ADMIN OPTION only");
    su.close().await;

    let second = omale::testing::spawn_on(host(), &url)
        .await
        .map_err(|e| anyhow::anyhow!("second boot as a non-superuser owner failed: {e:#}"))?;
    exercise(&second, &guard.owner, 1).await?;
    drop(second);

    let third = omale::testing::spawn_on(host(), &url).await?;
    exercise(&third, &guard.owner, 2).await?;
    drop(third);
    drop(guard);
    Ok(())
}
