//! An op runs with its module's own schema and config, and never steals a
//! live instance's relay lease.

use omale::{DevAuthenticator, Host, OpArgs, Open};
use omale_conformance::{Mode, Pinger, Tuner};
use serde_json::json;

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Tuner)
        .module(Pinger::new(Mode::Count))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn args(raw: &[&str]) -> OpArgs {
    let raw: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
    OpArgs::parse(&raw)
}

#[tokio::test]
async fn an_op_runs_with_module_tx_and_config() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host().config_value("tuner", json!({"label": "prod"}))).await?;
    app.run_op("tuner", "mark", args(&["note=hello"])).await?;

    let mc = app.module_ctx::<Tuner>("tuner");
    let mut tx = mc.tx().await?;
    let (note, label): (String, String) = sqlx::query_as("SELECT note, label FROM marks")
        .fetch_one(tx.conn())
        .await?;
    assert_eq!((note.as_str(), label.as_str()), ("hello", "prod"));

    let missing = app.run_op("tuner", "mark", args(&[])).await;
    assert!(missing.is_err(), "require() surfaces as an op failure");
    Ok(())
}

#[tokio::test]
async fn unknown_ops_error_and_the_listing_names_declared_ones() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    assert!(app.run_op("tuner", "nope", args(&[])).await.is_err());
    assert!(app.run_op("ghost", "mark", args(&[])).await.is_err());
    assert!(app
        .op_list()
        .contains(&("tuner", "mark", "Write a mark row (note=<text>)")));
    Ok(())
}

/// `host migrate` provisions and migrates for deploy pipelines; unknown host
/// ops error.
#[tokio::test]
async fn host_migrate_is_built_in() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let modules: Vec<&str> = app.op_list().iter().map(|(m, _, _)| *m).collect();
    assert!(modules.contains(&"host"));
    app.run_op("host", "migrate", args(&[])).await?;
    assert!(app.run_op("host", "nope", args(&[])).await.is_err());
    Ok(())
}

/// Break-glass rotate-credentials: the stored password changes and a brand
/// new connection with it authenticates as the module role.
#[tokio::test]
async fn host_rotate_credentials_rotates_one_role() -> anyhow::Result<()> {
    use sqlx::Row;
    let app = omale::testing::spawn(host()).await?;
    let owner = sqlx::PgPool::connect(&app.database_url()).await?;
    let creds = |pool: sqlx::PgPool| async move {
        let rows = sqlx::query("SELECT role, password FROM omale.module_credentials ORDER BY role")
            .fetch_all(&pool)
            .await?;
        anyhow::Ok(
            rows.into_iter()
                .map(|r| (r.get::<String, _>(0), r.get::<String, _>(1)))
                .collect::<Vec<_>>(),
        )
    };
    let before = creds(owner.clone()).await?;

    app.run_op("host", "rotate-credentials", args(&["module=tuner"]))
        .await?;

    let after = creds(owner.clone()).await?;
    let changed: Vec<_> = before
        .iter()
        .zip(&after)
        .filter(|(b, a)| b.1 != a.1)
        .collect();
    assert_eq!(changed.len(), 1, "exactly one role rotated");
    let (role, password) = changed[0].1;

    use sqlx::ConnectOptions;
    let opts = std::str::FromStr::from_str(&app.database_url())
        .map(|o: sqlx::postgres::PgConnectOptions| o.username(role).password(password))?;
    let mut conn = opts.connect().await?;
    sqlx::query("SELECT 1").fetch_one(&mut conn).await?;

    assert!(
        app.run_op("host", "rotate-credentials", args(&["module=ghost"]))
            .await
            .is_err(),
        "unknown module refused"
    );
    Ok(())
}

/// A module cannot claim the built-in `host` op namespace.
#[tokio::test]
async fn the_host_module_name_is_reserved() {
    struct Impostor;
    impl omale::Module for Impostor {
        type Config = ();
        fn name(&self) -> &'static str {
            "host"
        }
    }
    let err = omale::testing::spawn(
        Host::new()
            .module(Impostor)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await
    .err()
    .expect("boot must fail");
    assert!(err.to_string().contains("reserved"), "got: {err}");
}

/// A serving build bumps the fencing epoch of every lease it takes, which
/// would fence out the live instance. The test host leaves its lease
/// expired: a lease-taking op would bump it.
#[tokio::test]
async fn an_op_mode_build_steals_no_relay_lease() -> anyhow::Result<()> {
    let _live = omale::testing::spawn(host()).await?;
    let url = _live.database_url();
    let owner_pool = sqlx::PgPool::connect(&url).await?;
    let epoch = |pool: sqlx::PgPool| async move {
        sqlx::query_as::<_, (i64,)>("SELECT epoch FROM omale.relay_lease WHERE module = 'tuner'")
            .fetch_one(&pool)
            .await
            .map(|(e,)| e)
    };
    let before = epoch(owner_pool.clone()).await?;

    // As `run()` builds an op invocation.
    let op_app = host()
        .database_url(&url)
        .op_mode(true)
        .spawn_relays(false)
        .build()
        .await?;
    op_app
        .run_op("tuner", "mark", args(&["note=from-op"]))
        .await?;

    let after = epoch(owner_pool).await?;
    assert_eq!(before, after, "op-mode build bumped the fencing epoch");
    // A `start` hook uses this to skip what only serving may record.
    assert!(op_app.ctx().op_mode());
    assert!(!_live.ctx().op_mode());
    Ok(())
}
