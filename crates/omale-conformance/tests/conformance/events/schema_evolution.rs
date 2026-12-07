//! At every decode boundary the current version decodes, an older one
//! upcasts and a newer-than-binary one refuses; plus the schema-snapshot
//! guard that catches a shape change without a version bump.

use omale::{
    contract, Ack, AppCtx, Consumes, DevAuthenticator, Event, Host, Module, ModuleCtx, ModuleTx,
    Open, Produces,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

// v2 of an event whose v1 had no `currency`: the upcaster fills the
// historic default, chaining from v1.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct PriceSet {
    amount: i64,
    currency: String,
}

impl Event for PriceSet {
    const NAME: &'static str = "conformance.price.set";
    const SCHEMA_VERSION: u16 = 2;
    fn upcast(from: u16, mut payload: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        if from == 1 {
            // v1 rows were implicitly euro-denominated.
            payload["currency"] = json!("EUR");
        }
        Ok(payload)
    }
}

// Bumped without an upcaster: the default must refuse by name, never let
// serde guess at the old shape.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct Renamed {
    #[allow(dead_code)]
    title: String,
}

impl Event for Renamed {
    const NAME: &'static str = "conformance.renamed";
    const SCHEMA_VERSION: u16 = 2;
}

struct Pricer;

impl Produces<PriceSet> for Pricer {}
impl Produces<Renamed> for Pricer {}

#[async_trait::async_trait]
impl Consumes<PriceSet> for Pricer {
    async fn handle(&self, ev: PriceSet, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        sqlx::query("INSERT INTO prices (amount, currency) VALUES ($1, $2)")
            .bind(ev.amount)
            .bind(&ev.currency)
            .execute(tx.conn())
            .await?;
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Consumes<Renamed> for Pricer {
    async fn handle(&self, _ev: Renamed, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Module for Pricer {
    type Config = ();
    fn name(&self) -> &'static str {
        "pricer"
    }

    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS prices (amount BIGINT NOT NULL, currency TEXT NOT NULL)",
        )
        .execute(mc.pool())
        .await?;
        Ok(())
    }

    contract! {
        produces: [PriceSet, Renamed],
        consumes: [PriceSet, Renamed],
    }
}

async fn pricer_app() -> anyhow::Result<omale::testing::TestApp> {
    omale::testing::spawn(
        Host::new()
            .module(Pricer)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await
}

async fn prices(app: &omale::testing::TestApp) -> anyhow::Result<Vec<(i64, String)>> {
    let mc = app.module_ctx::<Pricer>("pricer");
    let mut tx = mc.tx().await?;
    let rows = sqlx::query_as("SELECT amount, currency FROM prices ORDER BY amount")
        .fetch_all(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(rows)
}

#[tokio::test]
async fn old_outbox_rows_are_upcast_on_delivery() -> anyhow::Result<()> {
    // A backlog staged by the previous binary is relayed after a redeploy.
    let app = pricer_app().await?;
    app.stage_raw("pricer", PriceSet::NAME, &json!({ "amount": 5 }))
        .await?;
    app.relay_once("pricer").await?;
    assert_eq!(prices(&app).await?, vec![(5, "EUR".to_string())]);
    assert!(app.dead_letters().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn current_version_decodes_untouched() -> anyhow::Result<()> {
    let app = pricer_app().await?;
    app.deliver(
        "pricer",
        &PriceSet {
            amount: 9,
            currency: "USD".to_string(),
        },
    )
    .await?;
    assert_eq!(prices(&app).await?, vec![(9, "USD".to_string())]);
    Ok(())
}

#[tokio::test]
async fn missing_upcaster_dead_letters_with_a_named_error() -> anyhow::Result<()> {
    let app = pricer_app().await?;
    let mut env = app.envelope::<Renamed>(uuid::Uuid::new_v4(), "pricer");
    env.schema_version = 1;
    app.deliver_raw(&env, &json!({ "name": "old shape" }))
        .await?;

    let dlq = app.dead_letters().await?;
    assert_eq!(dlq.len(), 1);
    assert!(
        dlq[0].error.contains("no upcaster from v1"),
        "got: {}",
        dlq[0].error
    );
    Ok(())
}

#[tokio::test]
async fn newer_than_binary_dead_letters() -> anyhow::Result<()> {
    // Even if the payload would deserialize.
    let app = pricer_app().await?;
    let mut env = app.envelope::<PriceSet>(uuid::Uuid::new_v4(), "pricer");
    env.schema_version = 3;
    app.deliver_raw(&env, &json!({ "amount": 1, "currency": "USD" }))
        .await?;

    let dlq = app.dead_letters().await?;
    assert_eq!(dlq.len(), 1);
    assert!(
        dlq[0].error.contains("newer than this binary"),
        "got: {}",
        dlq[0].error
    );
    assert!(prices(&app).await?.is_empty(), "nothing applied");
    Ok(())
}

// An event store keeps old shapes forever; they upcast on load.
// v1 stored `{"euros": n}`; v2 stores cents.
#[derive(Debug, Default)]
struct Wallet {
    cents: i64,
}

#[derive(Serialize, Deserialize)]
struct Deposited {
    cents: i64,
}

impl omale_es::Aggregate for Wallet {
    type Event = Deposited;
    const KIND: &'static str = "wallet";
    const SCHEMA_VERSION: u16 = 2;
    fn fold(&mut self, ev: &Deposited) {
        self.cents += ev.cents;
    }
    fn upcast(from: u16, payload: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        if from == 1 {
            let euros = payload["euros"]
                .as_i64()
                .ok_or_else(|| anyhow::anyhow!("v1 wallet row without euros"))?;
            return Ok(json!({ "cents": euros * 100 }));
        }
        Ok(payload)
    }
}

#[derive(Debug, Default)]
struct Ledger {
    #[allow(dead_code)]
    total: i64,
}

#[derive(Serialize, Deserialize)]
struct Posted {
    #[allow(dead_code)]
    total: i64,
}

impl omale_es::Aggregate for Ledger {
    type Event = Posted;
    const KIND: &'static str = "ledger";
    const SCHEMA_VERSION: u16 = 2;
    fn fold(&mut self, _ev: &Posted) {}
}

async fn wallet_ctx() -> (omale::testing::TestApp, ModuleCtx<Pricer>) {
    let app = pricer_app().await.unwrap();
    let mc = app.module_ctx::<Pricer>("pricer");
    omale_es::provision(&mc).await.unwrap();
    (app, mc)
}

async fn insert_v1_row(
    mc: &ModuleCtx<Pricer>,
    stream: &str,
    kind: &str,
    payload: serde_json::Value,
) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    sqlx::query(
        "INSERT INTO _omale_events (stream_id, version, kind, payload) VALUES ($1, 1, $2, $3)",
    )
    .bind(stream)
    .bind(kind)
    .bind(payload)
    .execute(tx.conn())
    .await?;
    tx.commit().await
}

#[tokio::test]
async fn es_load_upcasts_old_rows_and_append_stamps_the_version() -> anyhow::Result<()> {
    let (_app, mc) = wallet_ctx().await;
    insert_v1_row(&mc, "w/1", "wallet", json!({ "euros": 3 })).await?;

    let mut tx = mc.tx().await?;
    let (agg, version) =
        omale_es::load::<Wallet, _>(&mut tx, &omale_es::StreamId("w/1".into())).await?;
    assert_eq!(agg.cents, 300, "v1 euros upcast to cents");
    assert_eq!(version, 1);
    omale_es::append::<Wallet, _>(
        &mut tx,
        &omale_es::StreamId("w/1".into()),
        version,
        &[Deposited { cents: 50 }],
    )
    .await?;
    tx.commit().await?;

    let mut tx = mc.tx().await?;
    let (agg, _) = omale_es::load::<Wallet, _>(&mut tx, &omale_es::StreamId("w/1".into())).await?;
    assert_eq!(agg.cents, 350, "old and new rows fold together");
    let (stamped,): (i16,) = sqlx::query_as(
        "SELECT schema_version FROM _omale_events WHERE stream_id = 'w/1' AND version = 2",
    )
    .fetch_one(tx.conn())
    .await?;
    tx.commit().await?;
    assert_eq!(stamped, 2, "append stamps the aggregate's SCHEMA_VERSION");
    Ok(())
}

#[tokio::test]
async fn es_missing_upcaster_and_newer_rows_refuse_to_load() -> anyhow::Result<()> {
    let (_app, mc) = wallet_ctx().await;

    insert_v1_row(&mc, "l/1", "ledger", json!({ "sum": 1 })).await?;
    let mut tx = mc.tx().await?;
    let err = omale_es::load::<Ledger, _>(&mut tx, &omale_es::StreamId("l/1".into()))
        .await
        .expect_err("must refuse");
    assert!(
        err.to_string().contains("no upcaster from v1"),
        "got: {err}"
    );
    tx.rollback().await?;

    let mut tx = mc.tx().await?;
    sqlx::query(
        "INSERT INTO _omale_events (stream_id, version, kind, schema_version, payload) \
         VALUES ('w/9', 1, 'wallet', 9, '{\"cents\": 1}')",
    )
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    let mut tx = mc.tx().await?;
    let err = omale_es::load::<Wallet, _>(&mut tx, &omale_es::StreamId("w/9".into()))
        .await
        .expect_err("must refuse");
    assert!(
        err.to_string().contains("newer than this binary"),
        "got: {err}"
    );
    tx.rollback().await?;
    Ok(())
}

fn scratch_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("omale-schema-guard-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn schema_guard_snapshots_then_holds() {
    let dir = scratch_dir();
    omale::testing::assert_event_schema::<PriceSet>(&dir).unwrap();
    let path = dir.join("conformance.price.set.v2.json");
    assert!(path.exists(), "first run writes the snapshot");
    omale::testing::assert_event_schema::<PriceSet>(&dir).unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn schema_guard_fails_on_drift_at_the_same_version() {
    let dir = scratch_dir();
    let path = dir.join("conformance.price.set.v2.json");
    std::fs::write(&path, "{\"stale\": true}\n").unwrap();
    let err = omale::testing::assert_event_schema::<PriceSet>(&dir)
        .expect_err("drift at an unchanged SCHEMA_VERSION must fail");
    assert!(
        err.to_string().contains("SCHEMA_VERSION is still 2"),
        "got: {err}"
    );
    std::fs::remove_file(&path).unwrap();
    omale::testing::assert_event_schema::<PriceSet>(&dir).unwrap();
    std::fs::remove_dir_all(&dir).ok();
}
