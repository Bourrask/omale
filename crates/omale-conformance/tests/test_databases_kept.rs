//! `OMALE_TEST_KEEP_DB=1` keeps the test host's databases and their roles for
//! debugging. Its own binary: the variable is process-wide.

use omale::{Host, Module, Open};

struct Quiet;

impl Module for Quiet {
    type Config = ();
    fn name(&self) -> &'static str {
        "quiet"
    }
}

#[tokio::test]
async fn the_keep_variable_keeps_the_database_and_its_roles() -> anyhow::Result<()> {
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
    let roles: Vec<String> = sqlx::query_scalar(
        "SELECT r.rolname::text FROM pg_database d, aclexplode(d.datacl) a \
         JOIN pg_roles r ON r.oid = a.grantee \
         WHERE d.datname = $1 AND r.rolname LIKE 'om\\_%'",
    )
    .bind(&name)
    .fetch_all(&observer)
    .await?;
    sqlx::query(&format!(r#"DROP DATABASE IF EXISTS "{name}" WITH (FORCE)"#))
        .execute(&observer)
        .await?;
    for role in &roles {
        sqlx::query(&format!(r#"DROP ROLE IF EXISTS "{role}""#))
            .execute(&observer)
            .await?;
    }
    observer.close().await;
    assert_eq!(n, 1, "{name} kept");
    assert!(!roles.is_empty(), "{name}'s module roles kept");
    Ok(())
}
