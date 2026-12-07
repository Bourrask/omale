//! A producer with a snapshot and a module-owned replica of it: `Mirror`
//! must be bootstrapped from `Registry`'s snapshot when it joins a
//! deployment where names already exist.

use omale::{
    contract, enqueue, AppCtx, Event, Module, ModuleCtx, ModuleTx, Produces, Replicates, Snapshot,
    Snapshots,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NameSet {
    pub key: String,
    pub value: String,
}

impl Event for NameSet {
    const NAME: &'static str = "conformance.name.set";
}

#[derive(Default)]
pub struct Registry;

impl Produces<NameSet> for Registry {}

#[async_trait::async_trait]
impl Snapshots<NameSet> for Registry {
    async fn snapshot(
        &self,
        tx: &mut ModuleTx<'_, Self>,
    ) -> anyhow::Result<Vec<Snapshot<NameSet>>> {
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT key, value FROM names")
            .fetch_all(tx.conn())
            .await?;
        Ok(rows
            .into_iter()
            .map(|(key, value)| NameSet { key, value }.into())
            .collect())
    }
}

#[async_trait::async_trait]
impl Module for Registry {
    type Config = ();
    fn name(&self) -> &'static str {
        "registry"
    }

    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS names (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        )
        .execute(mc.pool())
        .await?;
        Ok(())
    }

    contract! {
        produces: [NameSet],
        snapshot: NameSet,
    }
}

pub async fn set_name(mc: &ModuleCtx<Registry>, key: &str, value: &str) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    sqlx::query(
        "INSERT INTO names (key, value) VALUES ($1, $2) \
         ON CONFLICT (key) DO UPDATE SET value = $2",
    )
    .bind(key)
    .bind(value)
    .execute(tx.conn())
    .await?;
    enqueue(
        &mut tx,
        &NameSet {
            key: key.to_string(),
            value: value.to_string(),
        },
    )
    .await?;
    tx.commit().await
}

#[derive(Default)]
pub struct Mirror;

#[async_trait::async_trait]
impl Replicates<NameSet> for Mirror {
    async fn fold(&self, ev: NameSet, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO mirror_names (key, value) VALUES ($1, $2) \
             ON CONFLICT (key) DO UPDATE SET value = $2",
        )
        .bind(&ev.key)
        .bind(&ev.value)
        .execute(tx.conn())
        .await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl Module for Mirror {
    type Config = ();
    fn name(&self) -> &'static str {
        "mirror"
    }

    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS mirror_names (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        )
        .execute(mc.pool())
        .await?;
        Ok(())
    }

    contract! {
        replicates: [NameSet],
    }
}

pub async fn mirror_rows(mc: &ModuleCtx<Mirror>) -> anyhow::Result<Vec<(String, String)>> {
    let mut tx = mc.tx().await?;
    let rows = sqlx::query_as("SELECT key, value FROM mirror_names ORDER BY key")
        .fetch_all(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(rows)
}
