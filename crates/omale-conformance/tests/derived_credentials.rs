//! With `OMALE_CREDENTIAL_KEY` set, module role passwords are derived from
//! the key and nothing secret is stored in the database. Its own binary: the
//! variable is process-wide and would leak into the persisted-posture tests.

use omale::{DevAuthenticator, Host, Open};
use omale_conformance::{Mode, Pinger};

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Pinger::new(Mode::Count))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

#[tokio::test]
async fn derived_credentials_store_no_secret_and_survive_reboots() -> anyhow::Result<()> {
    std::env::set_var("OMALE_CREDENTIAL_KEY", "test-pepper");

    let first = omale::testing::spawn(host()).await?;
    let url = first.database_url();

    let pool = sqlx::PgPool::connect(&url).await?;
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM omale.module_credentials")
        .fetch_one(&pool)
        .await?;
    assert_eq!(n, 0, "derived posture must not persist passwords");

    first.as_module("pinger", "SELECT 1").await?;

    // A second boot derives the same password: a rolling restart never
    // locks the first instance's pool out.
    let second = omale::testing::spawn_on(host(), &url).await?;
    second.as_module("pinger", "SELECT 1").await?;
    first.as_module("pinger", "SELECT 1").await?;
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM omale.module_credentials")
        .fetch_one(&pool)
        .await?;
    assert_eq!(n, 0);
    Ok(())
}
