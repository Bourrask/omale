//! A producer may declare several snapshots and every replica edge of each is
//! bootstrapped; a producer can also add a snapshot later and existing
//! replicas backfill once.

use omale::{
    contract, enqueue, AppCtx, DevAuthenticator, Event, Host, Module, ModuleCtx, ModuleTx, Open,
    Produces, Replicates, Snapshot, Snapshots,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct ColorSet {
    key: String,
    hex: String,
}
impl Event for ColorSet {
    const NAME: &'static str = "color.set";
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct SizeSet {
    key: String,
    n: i64,
}
impl Event for SizeSet {
    const NAME: &'static str = "size.set";
}

async fn create_palette_tables(pool: &sqlx::PgPool) -> anyhow::Result<()> {
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS colors (key TEXT PRIMARY KEY, hex TEXT NOT NULL); \
         CREATE TABLE IF NOT EXISTS sizes (key TEXT PRIMARY KEY, n BIGINT NOT NULL);",
    )
    .execute(pool)
    .await?;
    Ok(())
}

struct Palette;
impl Produces<ColorSet> for Palette {}
impl Produces<SizeSet> for Palette {}

#[async_trait::async_trait]
impl Snapshots<ColorSet> for Palette {
    async fn snapshot(
        &self,
        tx: &mut ModuleTx<'_, Self>,
    ) -> anyhow::Result<Vec<Snapshot<ColorSet>>> {
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, hex FROM colors")
            .fetch_all(tx.conn())
            .await?;
        Ok(rows
            .into_iter()
            .map(|(key, hex)| ColorSet { key, hex }.into())
            .collect())
    }
}

#[async_trait::async_trait]
impl Snapshots<SizeSet> for Palette {
    async fn snapshot(
        &self,
        tx: &mut ModuleTx<'_, Self>,
    ) -> anyhow::Result<Vec<Snapshot<SizeSet>>> {
        let rows: Vec<(String, i64)> = sqlx::query_as("SELECT key, n FROM sizes")
            .fetch_all(tx.conn())
            .await?;
        Ok(rows
            .into_iter()
            .map(|(key, n)| Snapshot::global(SizeSet { key, n }))
            .collect())
    }
}

#[async_trait::async_trait]
impl Module for Palette {
    type Config = ();
    fn name(&self) -> &'static str {
        "palette"
    }
    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        create_palette_tables(mc.pool()).await
    }
    contract! {
        produces: [ColorSet, SizeSet],
        snapshot: [ColorSet, SizeSet],
    }
}

/// The same module before it declared any snapshot.
struct PaletteV1;
impl Produces<ColorSet> for PaletteV1 {}
impl Produces<SizeSet> for PaletteV1 {}

#[async_trait::async_trait]
impl Module for PaletteV1 {
    type Config = ();
    fn name(&self) -> &'static str {
        "palette"
    }
    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        create_palette_tables(mc.pool()).await
    }
    contract! {
        produces: [ColorSet, SizeSet],
    }
}

async fn set_color<M: Produces<ColorSet>>(
    mc: &ModuleCtx<M>,
    key: &str,
    hex: &str,
) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    sqlx::query(
        "INSERT INTO colors (key, hex) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET hex = $2",
    )
    .bind(key)
    .bind(hex)
    .execute(tx.conn())
    .await?;
    enqueue(
        &mut tx,
        &ColorSet {
            key: key.into(),
            hex: hex.into(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn set_size<M: Produces<SizeSet>>(
    mc: &ModuleCtx<M>,
    key: &str,
    n: i64,
) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    sqlx::query(
        "INSERT INTO sizes (key, n) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET n = $2",
    )
    .bind(key)
    .bind(n)
    .execute(tx.conn())
    .await?;
    enqueue(&mut tx, &SizeSet { key: key.into(), n }).await?;
    tx.commit().await?;
    Ok(())
}

struct Swatch;

async fn fold_swatch<M: Module>(
    tx: &mut ModuleTx<'_, M>,
    kind: &str,
    key: &str,
    value: String,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO swatch (kind, key, value) VALUES ($1, $2, $3) \
         ON CONFLICT (kind, key) DO UPDATE SET value = $3",
    )
    .bind(kind)
    .bind(key)
    .bind(value)
    .execute(tx.conn())
    .await?;
    Ok(())
}

#[async_trait::async_trait]
impl Replicates<ColorSet> for Swatch {
    async fn fold(&self, ev: ColorSet, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<()> {
        fold_swatch(tx, "color", &ev.key, ev.hex).await
    }
}

#[async_trait::async_trait]
impl Replicates<SizeSet> for Swatch {
    async fn fold(&self, ev: SizeSet, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<()> {
        fold_swatch(tx, "size", &ev.key, ev.n.to_string()).await
    }
}

#[async_trait::async_trait]
impl Module for Swatch {
    type Config = ();
    fn name(&self) -> &'static str {
        "swatch"
    }
    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS swatch (kind TEXT, key TEXT, value TEXT NOT NULL, \
             PRIMARY KEY (kind, key))",
        )
        .execute(mc.pool())
        .await?;
        Ok(())
    }
    contract! {
        replicates: [ColorSet, SizeSet],
    }
}

async fn swatch_rows(
    app: &omale::testing::TestApp,
) -> anyhow::Result<Vec<(String, String, String)>> {
    let mc = app.module_ctx::<Swatch>("swatch");
    let mut tx = mc.tx().await?;
    let rows = sqlx::query_as("SELECT kind, key, value FROM swatch ORDER BY kind, key")
        .fetch_all(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(rows)
}

fn host<P: Module>(producer: P, with_swatch: bool) -> Host<omale::Gated> {
    let h = Host::new().module(producer);
    let h = if with_swatch { h.module(Swatch) } else { h };
    h.authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn row(kind: &str, key: &str, value: &str) -> (String, String, String) {
    (kind.into(), key.into(), value.into())
}

#[tokio::test]
async fn late_joiner_is_bootstrapped_from_every_declared_snapshot() -> anyhow::Result<()> {
    let first = omale::testing::spawn(host(Palette, false)).await?;
    let mc = first.module_ctx::<Palette>("palette");
    set_color(&mc, "sky", "#88f").await?;
    set_size(&mc, "big", 3).await?;
    first.drain().await?;
    let url = first.database_url();
    drop(first);

    let second = omale::testing::spawn_on(host(Palette, true), &url).await?;
    assert_eq!(
        swatch_rows(&second).await?,
        vec![row("color", "sky", "#88f"), row("size", "big", "3")],
        "both snapshots fed the late-joining replica"
    );
    Ok(())
}

#[tokio::test]
async fn a_snapshot_declared_later_backfills_existing_replicas_once() -> anyhow::Result<()> {
    // Boot 1: the producer, snapshot-less, builds state nobody replicates.
    let first = omale::testing::spawn(host(PaletteV1, false)).await?;
    let mc = first.module_ctx::<PaletteV1>("palette");
    set_color(&mc, "sky", "#88f").await?;
    set_size(&mc, "big", 3).await?;
    first.drain().await?;
    let url = first.database_url();
    drop(first);

    // Boot 2: the replica joins with nothing to bootstrap from.
    let second = omale::testing::spawn_on(host(PaletteV1, true), &url).await?;
    assert!(swatch_rows(&second).await?.is_empty());
    drop(second);

    // Boot 3: the producer now declares its snapshots; the replica is fed.
    let third = omale::testing::spawn_on(host(Palette, true), &url).await?;
    assert_eq!(
        swatch_rows(&third).await?,
        vec![row("color", "sky", "#88f"), row("size", "big", "3")],
        "the new snapshots backfilled the replica that joined before them"
    );
    let fed = third.inbox("swatch").await?.len();
    assert_eq!(fed, 2);
    drop(third);

    // Boot 4: no second backfill.
    let fourth = omale::testing::spawn_on(host(Palette, true), &url).await?;
    assert_eq!(fourth.inbox("swatch").await?.len(), fed, "no re-feed");
    Ok(())
}
