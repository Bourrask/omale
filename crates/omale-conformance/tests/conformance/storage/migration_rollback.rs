//! A deployment rollback boots the previous binary on a database the newer
//! one already migrated: unknown migrations are tolerated only when all are
//! newer than every migration the binary ships and all of its own are applied.

use std::borrow::Cow;

use omale::{AppCtx, DevAuthenticator, Host, Module, ModuleCtx, Open};
use sqlx::migrate::{Migration, MigrationType, Migrator};

/// One migration set per simulated release.
struct Ledger(Vec<(i64, &'static str)>);

#[async_trait::async_trait]
impl Module for Ledger {
    type Config = ();
    fn name(&self) -> &'static str {
        "ledger"
    }

    fn migrator(&self) -> Option<Migrator> {
        Some(Migrator {
            migrations: Cow::Owned(
                self.0
                    .iter()
                    .map(|(v, sql)| {
                        Migration::new(
                            *v,
                            Cow::Owned(format!("step {v}")),
                            MigrationType::Simple,
                            Cow::Borrowed(*sql),
                            false,
                        )
                    })
                    .collect(),
            ),
            ignore_missing: false,
            locking: true,
            no_tx: false,
        })
    }

    async fn start(&self, _mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        Ok(())
    }
}

const M1: (i64, &str) = (
    1,
    "CREATE TABLE entries (id BIGINT PRIMARY KEY, label TEXT NOT NULL)",
);
// The expand step: additive; the previous release keeps working on it.
const M2: (i64, &str) = (2, "ALTER TABLE entries ADD COLUMN note TEXT");
const M3: (i64, &str) = (3, "CREATE TABLE tags (name TEXT PRIMARY KEY)");

fn host(migrations: Vec<(i64, &'static str)>) -> Host<omale::Gated> {
    Host::new()
        .module(Ledger(migrations))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

async fn boot(url: &str, migrations: Vec<(i64, &'static str)>) -> anyhow::Result<omale::App> {
    host(migrations)
        .database_url(url)
        .spawn_relays(false)
        .build()
        .await
}

fn refused(result: anyhow::Result<omale::App>, needle: &str) {
    match result {
        Ok(_) => panic!("the boot was expected to refuse ({needle})"),
        Err(e) => {
            let msg = format!("{e:#}");
            assert!(msg.contains(needle), "got: {msg}");
        }
    }
}

#[tokio::test]
async fn the_previous_release_boots_on_newer_migrations() -> anyhow::Result<()> {
    let newer = omale::testing::spawn(host(vec![M1, M2])).await?;
    let url = newer.database_url();
    let mc = newer.module_ctx::<Ledger>("ledger");
    let mut tx = mc.tx().await?;
    sqlx::query("INSERT INTO entries (id, label, note) VALUES (1, 'kept', 'new column')")
        .execute(tx.conn())
        .await?;
    tx.commit().await?;

    let _previous = boot(&url, vec![M1]).await?;
    let pool = sqlx::PgPool::connect(&url).await?;
    let label: String = sqlx::query_scalar(&format!(
        r#"SELECT label FROM "{}".entries WHERE id = 1"#,
        mc.schema()
    ))
    .fetch_one(&pool)
    .await?;
    assert_eq!(label, "kept");
    let _again = boot(&url, vec![M1, M2]).await?;
    Ok(())
}

#[tokio::test]
async fn an_unknown_older_migration_refuses() -> anyhow::Result<()> {
    // An unknown migration older than the binary's latest means another
    // line or a deleted file, never a rollback.
    let first = omale::testing::spawn(host(vec![M1, M2])).await?;
    refused(
        boot(&first.database_url(), vec![M2, M3]).await,
        "at or below its latest",
    );
    Ok(())
}

#[tokio::test]
async fn a_known_migration_pending_behind_newer_ones_refuses() -> anyhow::Result<()> {
    // 2 would be applied out of order underneath the unknown 3.
    let first = omale::testing::spawn(host(vec![M1, M3])).await?;
    refused(
        boot(&first.database_url(), vec![M1, M2]).await,
        "still pending",
    );
    Ok(())
}

#[tokio::test]
async fn a_changed_known_migration_still_refuses() -> anyhow::Result<()> {
    // Rollback tolerance never extends to checksums.
    let first = omale::testing::spawn(host(vec![M1, M2])).await?;
    let edited = (1, "CREATE TABLE entries (id BIGINT PRIMARY KEY)");
    refused(
        boot(&first.database_url(), vec![edited]).await,
        "previously applied",
    );
    Ok(())
}
