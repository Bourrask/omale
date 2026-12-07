//! `OMALE_TEST_KEEP_DB=1` keeps the test host's databases for debugging.
//! Its own binary: the variable is process-wide.

use omale::{Host, Module, Open};

struct Quiet;

impl Module for Quiet {
    type Config = ();
    fn name(&self) -> &'static str {
        "quiet"
    }
}

#[tokio::test]
async fn the_keep_variable_keeps_the_database() -> anyhow::Result<()> {
    std::env::set_var("OMALE_TEST_KEEP_DB", "1");
    let app = omale::testing::spawn(Host::new().module(Quiet).entitlement(Open)).await?;
    let name = app.database_name().to_string();
    drop(app);

    let server = std::env::var("OMALE_TEST_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://omale:omale@127.0.0.1:5433/postgres".into());
    let observer = sqlx::PgPool::connect(&server).await?;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_database WHERE datname = $1")
        .bind(&name)
        .fetch_one(&observer)
        .await?;
    sqlx::query(&format!(r#"DROP DATABASE IF EXISTS "{name}" WITH (FORCE)"#))
        .execute(&observer)
        .await?;
    observer.close().await;
    assert_eq!(n, 1, "{name} kept");
    Ok(())
}
