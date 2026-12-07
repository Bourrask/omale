//! One test binary runs many `TestApp`s at once against one shared server,
//! each with a pool per module: test pools must open lazily and idle out
//! quickly; serving keeps the production pool sizing.

use crate::support::Quiet;
use std::time::Duration;

use omale::{Host, Open};

async fn open_connections(app: &omale::testing::TestApp) -> anyhow::Result<i64> {
    let url = app.database_url();
    let db = url.rsplit('/').next().unwrap_or_default().to_string();
    let base = &url[..url.len() - db.len()];
    let observer = sqlx::PgPool::connect(&format!("{base}postgres")).await?;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity WHERE datname = $1")
        .bind(&db)
        .fetch_one(&observer)
        .await?;
    observer.close().await;
    Ok(n)
}

#[tokio::test]
async fn idle_test_host_pools_release_their_connections() -> anyhow::Result<()> {
    let app = omale::testing::spawn(Host::new().module(Quiet).entitlement(Open)).await?;
    app.seed_membership("acme", "alice", "owner").await?;
    let (status, _) = app.req("GET", "/_omale/me", Some("alice"), None).await?;
    assert_eq!(status, 200);

    let mut open = i64::MAX;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        open = open_connections(&app).await?;
        if open == 0 {
            break;
        }
    }
    assert_eq!(open, 0, "idle pooled connections still open");
    Ok(())
}
