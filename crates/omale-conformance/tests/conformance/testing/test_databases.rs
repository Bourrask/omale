//! The throwaway database `spawn` creates is dropped once nothing can reach
//! it any more, also after a panic or once the runtime is gone; a shared
//! test Postgres does not collect a database per test run.

use crate::support::{server_url, Quiet};
use omale::testing::TestApp;
use omale::{Host, Open};

fn host() -> Host<omale::Gated> {
    Host::new().module(Quiet).entitlement(Open)
}

async fn exists(name: &str) -> anyhow::Result<bool> {
    let observer = sqlx::PgPool::connect(&server_url()).await?;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_database WHERE datname = $1")
        .bind(name)
        .fetch_one(&observer)
        .await?;
    observer.close().await;
    Ok(n == 1)
}

async fn used(app: &TestApp) -> anyhow::Result<()> {
    app.seed_membership("acme", "alice", "owner").await?;
    let (s, _) = app.req("GET", "/_omale/me", Some("alice"), None).await?;
    assert_eq!(s, 200);
    Ok(())
}

#[tokio::test]
async fn dropping_the_test_app_drops_its_database() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    used(&app).await?;
    let name = app.database_name().to_string();
    assert!(name.starts_with("omale_test_"), "{name}");
    assert!(exists(&name).await?);
    drop(app);
    assert!(!exists(&name).await?, "{name} left behind");
    Ok(())
}

#[tokio::test]
async fn a_panicking_test_still_drops_its_database() -> anyhow::Result<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let local = tokio::task::LocalSet::new();
    let task = local.spawn_local(async move {
        let app = omale::testing::spawn(host()).await.unwrap();
        used(&app).await.unwrap();
        tx.send(app.database_name().to_string()).unwrap();
        panic!("the test fails with the app alive");
    });
    let err = local.run_until(task).await.unwrap_err();
    assert!(err.is_panic());
    let name = rx.await?;
    assert!(!exists(&name).await?, "{name} left behind");
    Ok(())
}

/// An app held by a static or a harness outlives the runtime it was spawned
/// on: the drop must not need one.
#[test]
fn a_database_is_dropped_after_its_runtime_shut_down() -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let app = rt.block_on(async {
        let app = omale::testing::spawn(host()).await?;
        used(&app).await?;
        anyhow::Ok(app)
    })?;
    let name = app.database_name().to_string();
    drop(rt);
    drop(app);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    assert!(!rt.block_on(exists(&name))?, "{name} left behind");
    Ok(())
}

/// Restart tests drop the first app before booting again on its url: the
/// url must keep the database alive.
#[tokio::test]
async fn the_database_lives_while_a_boot_or_its_url_does() -> anyhow::Result<()> {
    let first = omale::testing::spawn(host()).await?;
    let name = first.database_name().to_string();
    let url = first.database_url();
    drop(first);
    assert!(exists(&name).await?, "the url keeps it");

    let second = omale::testing::spawn_on(host(), &url).await?;
    drop(url);
    used(&second).await?;
    assert!(exists(&name).await?, "the second boot keeps it");
    let third = omale::testing::spawn_on(host(), &second.database_url()).await?;
    drop(second);
    used(&third).await?;
    drop(third);
    assert!(!exists(&name).await?, "{name} left behind");
    Ok(())
}

/// The module roles a database grants CONNECT to, read from its ACL: the
/// check does not lean on how the host finds them.
async fn module_roles(name: &str) -> anyhow::Result<Vec<String>> {
    let observer = sqlx::PgPool::connect(&server_url()).await?;
    let roles = sqlx::query_scalar(
        "SELECT r.rolname::text FROM pg_database d, aclexplode(d.datacl) a \
         JOIN pg_roles r ON r.oid = a.grantee \
         WHERE d.datname = $1 AND r.rolname LIKE 'om\\_%' ORDER BY 1",
    )
    .bind(name)
    .fetch_all(&observer)
    .await?;
    observer.close().await;
    Ok(roles)
}

async fn existing_roles(roles: &[String]) -> anyhow::Result<Vec<String>> {
    let observer = sqlx::PgPool::connect(&server_url()).await?;
    let left =
        sqlx::query_scalar("SELECT rolname::text FROM pg_roles WHERE rolname = ANY($1) ORDER BY 1")
            .bind(roles)
            .fetch_all(&observer)
            .await?;
    observer.close().await;
    Ok(left)
}

/// Roles are cluster-wide: a shared test Postgres would otherwise gain a
/// role per module per test run.
#[tokio::test]
async fn dropping_the_test_app_drops_its_module_roles_only() -> anyhow::Result<()> {
    let gone = omale::testing::spawn(host()).await?;
    let kept = omale::testing::spawn(host()).await?;
    used(&gone).await?;
    used(&kept).await?;
    let gone_roles = module_roles(gone.database_name()).await?;
    let kept_roles = module_roles(kept.database_name()).await?;
    assert!(!gone_roles.is_empty() && !kept_roles.is_empty());

    drop(gone);
    assert_eq!(existing_roles(&gone_roles).await?, Vec::<String>::new());
    assert_eq!(existing_roles(&kept_roles).await?, kept_roles);
    let kept_name = kept.database_name().to_string();
    drop(kept);
    assert_eq!(
        existing_roles(&kept_roles).await?,
        Vec::<String>::new(),
        "{kept_name}"
    );
    Ok(())
}
