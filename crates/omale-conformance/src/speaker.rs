//! A cross-module produce/consume pair with no replica or snapshot, for
//! split deployments: `Speaker` in one instance, `Listener` in another.

use omale::{
    contract, enqueue, Ack, AppCtx, Consumes, Event, Module, ModuleCtx, ModuleTx, Produces,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Said {
    pub text: String,
}

impl Event for Said {
    const SUBJECT: &'static str = "conformance.said";
}

#[derive(Default)]
pub struct Speaker;

impl Produces<Said> for Speaker {}

#[async_trait::async_trait]
impl Module for Speaker {
    type Config = ();
    fn name(&self) -> &'static str {
        "speaker"
    }

    contract! {
        produces: [Said],
    }
}

pub async fn say(mc: &ModuleCtx<Speaker>, text: &str) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    enqueue(
        &mut tx,
        &Said {
            text: text.to_string(),
        },
    )
    .await?;
    tx.commit().await
}

#[derive(Default)]
pub struct Listener;

#[async_trait::async_trait]
impl Consumes<Said> for Listener {
    async fn handle(&self, ev: Said, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        sqlx::query("INSERT INTO heard (text) VALUES ($1)")
            .bind(&ev.text)
            .execute(tx.conn())
            .await?;
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Module for Listener {
    type Config = ();
    fn name(&self) -> &'static str {
        "listener"
    }

    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::raw_sql("CREATE TABLE IF NOT EXISTS heard (text TEXT NOT NULL)")
            .execute(mc.pool())
            .await?;
        Ok(())
    }

    contract! {
        consumes: [Said],
    }
}

pub async fn heard(mc: &ModuleCtx<Listener>) -> anyhow::Result<Vec<String>> {
    let mut tx = mc.tx().await?;
    let rows: Vec<(String,)> = sqlx::query_as("SELECT text FROM heard")
        .fetch_all(tx.conn())
        .await?;
    tx.commit().await?;
    Ok(rows.into_iter().map(|(t,)| t).collect())
}
