//! Instances booting together on an unprovisioned database all come up with
//! one deployment identity: `IF NOT EXISTS` DDL is not concurrency-safe in
//! Postgres, and the host must serialise provisioning.

use omale::{DevAuthenticator, Host, Open};
use omale_conformance::{Mode, Pinger, Vault};

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Pinger::new(Mode::Count))
        .module(Vault::new())
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

#[tokio::test]
async fn racing_first_boots_all_succeed_with_one_deployment_id() -> anyhow::Result<()> {
    let seed = omale::testing::spawn(host()).await?;
    let url = seed.database_url();
    let pool = sqlx::PgPool::connect(&url).await?;
    sqlx::raw_sql(
        "DROP SCHEMA omale CASCADE; DROP SCHEMA m_pinger CASCADE; DROP SCHEMA m_vault CASCADE;",
    )
    .execute(&pool)
    .await?;
    drop(seed);

    const BOOTS: usize = 8;
    let boots = (0..BOOTS).map(|_| omale::testing::spawn_on(host(), &url));
    let apps = futures::future::join_all(boots).await;
    let mut up = Vec::new();
    for (i, app) in apps.into_iter().enumerate() {
        up.push(app.map_err(|e| anyhow::anyhow!("boot {i} of {BOOTS} failed: {e:#}"))?);
    }

    let (ids,): (i64,) = sqlx::query_as("SELECT count(*) FROM omale.deployment")
        .fetch_one(&pool)
        .await?;
    assert_eq!(ids, 1, "racing first boots minted {ids} deployment ids");
    for app in &up {
        app.as_module("pinger", "SELECT 1").await?;
        app.as_module("vault", "SELECT 1").await?;
    }
    Ok(())
}
