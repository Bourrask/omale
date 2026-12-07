//! A second boot on the same database must not invalidate a running
//! instance's credentials: rotating a module role's password would fail the
//! live pools' next fresh connection.

use omale::{DevAuthenticator, Host, Open};
use omale_conformance::{Mode, Pinger};
use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, Row};
use std::str::FromStr;

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Pinger::new(Mode::Count))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

async fn credentials(url: &str) -> anyhow::Result<(String, String)> {
    let pool = sqlx::PgPool::connect(url).await?;
    let row = sqlx::query("SELECT role, password FROM omale.module_credentials")
        .fetch_one(&pool)
        .await?;
    Ok((row.get::<String, _>(0), row.get::<String, _>(1)))
}

#[tokio::test]
async fn a_second_boot_keeps_the_first_boots_module_credentials() -> anyhow::Result<()> {
    let _running = omale::testing::spawn(host()).await?;
    let url = _running.database_url();
    let (role, first_password) = credentials(&url).await?;

    let _second = host()
        .database_url(&url)
        .spawn_relays(false)
        .build()
        .await?;
    let (_, second_password) = credentials(&url).await?;
    assert_eq!(
        first_password, second_password,
        "re-provisioning rotated the module-role password — a running \
         instance's pools would fail auth on their next fresh connection"
    );

    // A fresh physical connection is what a live pool opens when it grows.
    let opts = PgConnectOptions::from_str(&url)?
        .username(&role)
        .password(&first_password);
    let mut conn = opts.connect().await?;
    sqlx::query("SELECT 1").fetch_one(&mut conn).await?;
    Ok(())
}
