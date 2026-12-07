//! A replica can live in an org table: each snapshot item names its org, and
//! bootstrap binds it, as live delivery binds the producer's.

use omale::{
    contract, enqueue, AppCtx, DevAuthenticator, Event, Host, Module, ModuleCtx, ModuleTx, Open,
    OrgId, Produces, Replicates, Snapshot, Snapshots,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct Seated {
    org_id: String,
    name: String,
}
impl Event for Seated {
    const NAME: &'static str = "seat.set";
}

struct Roster;
impl Produces<Seated> for Roster {}

#[async_trait::async_trait]
impl Snapshots<Seated> for Roster {
    async fn snapshot(&self, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Vec<Snapshot<Seated>>> {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT org_id, name FROM roster ORDER BY seq")
                .fetch_all(tx.conn())
                .await?;
        Ok(rows
            .into_iter()
            .map(|(org_id, name)| Snapshot::for_org(OrgId(org_id.clone()), Seated { org_id, name }))
            .collect())
    }
}

#[async_trait::async_trait]
impl Module for Roster {
    type Config = ();
    fn name(&self) -> &'static str {
        "roster"
    }
    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::raw_sql("CREATE TABLE IF NOT EXISTS roster (seq BIGSERIAL, org_id TEXT, name TEXT)")
            .execute(mc.pool())
            .await?;
        Ok(())
    }
    contract! {
        produces: [Seated],
        snapshot: Seated,
    }
}

async fn seat(mc: &ModuleCtx<Roster>, org: &str, name: &str) -> anyhow::Result<()> {
    let mut tx = mc.tx_for_org(&OrgId(org.into())).await?;
    sqlx::query("INSERT INTO roster (org_id, name) VALUES ($1, $2)")
        .bind(org)
        .bind(name)
        .execute(tx.conn())
        .await?;
    enqueue(
        &mut tx,
        &Seated {
            org_id: org.into(),
            name: name.into(),
        },
    )
    .await?;
    tx.commit().await
}

struct Seats;

#[async_trait::async_trait]
impl Replicates<Seated> for Seats {
    async fn fold(&self, ev: Seated, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<()> {
        sqlx::query("INSERT INTO seats (org_id, name) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(&ev.org_id)
            .bind(&ev.name)
            .execute(tx.conn())
            .await?;
        let (visible,): (i64,) = sqlx::query_as("SELECT count(*) FROM seats")
            .fetch_one(tx.conn())
            .await?;
        sqlx::query(
            "INSERT INTO seen (org_id, name, visible) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(&ev.org_id)
        .bind(&ev.name)
        .bind(visible)
        .execute(tx.conn())
        .await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl Module for Seats {
    type Config = ();
    fn name(&self) -> &'static str {
        "seats"
    }
    fn migrator(&self) -> Option<sqlx::migrate::Migrator> {
        Some(sqlx::migrate!("./migrations_seats"))
    }
    fn org_tables(&self) -> &'static [&'static str] {
        &["seats"]
    }
    contract! {
        replicates: [Seated],
    }
}

fn host(with_seats: bool) -> Host<omale::Gated> {
    let h = Host::new().module(Roster);
    let h = if with_seats { h.module(Seats) } else { h };
    h.authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

#[tokio::test]
async fn a_late_replica_in_an_org_table_is_bootstrapped_org_by_org() -> anyhow::Result<()> {
    let first = omale::testing::spawn(host(false)).await?;
    let mc = first.module_ctx::<Roster>("roster");
    seat(&mc, "org-a", "ada").await?;
    seat(&mc, "org-b", "bob").await?;
    seat(&mc, "org-a", "amy").await?;
    first.drain().await?;
    let url = first.database_url();
    drop(first);

    let second = omale::testing::spawn_on(host(true), &url).await?;
    let mc = second.module_ctx::<Seats>("seats");
    let mut tx = mc.tx_for_org(&OrgId("org-a".into())).await?;
    let a: Vec<(String, String)> = sqlx::query_as("SELECT org_id, name FROM seats ORDER BY name")
        .fetch_all(tx.conn())
        .await?;
    tx.commit().await?;
    assert_eq!(
        a,
        [
            ("org-a".to_string(), "ada".to_string()),
            ("org-a".to_string(), "amy".to_string()),
        ]
    );

    let mut tx = mc.tx().await?;
    let seen: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT org_id, name, visible FROM seen ORDER BY org_id, name")
            .fetch_all(tx.conn())
            .await?;
    tx.commit().await?;
    assert_eq!(
        seen,
        [
            ("org-a".to_string(), "ada".to_string(), 1),
            ("org-a".to_string(), "amy".to_string(), 2),
            ("org-b".to_string(), "bob".to_string(), 1),
        ],
        "each fold saw only its own org's rows"
    );
    Ok(())
}

#[tokio::test]
async fn a_snapshot_item_claiming_every_org_is_never_folded() -> anyhow::Result<()> {
    let first = omale::testing::spawn(host(false)).await?;
    first
        .as_module(
            "roster",
            "INSERT INTO roster (org_id, name) VALUES ('*', 'eve')",
        )
        .await?;
    let url = first.database_url();
    drop(first);

    let Err(err) = omale::testing::spawn_on(host(true), &url).await else {
        panic!("a snapshot item bound to every org was folded");
    };
    assert!(format!("{err:#}").contains("\"*\""), "{err:#}");
    Ok(())
}
