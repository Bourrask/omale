//! A second consumer of `Ping` that reads its config in `handle` and can be
//! broken and healed at runtime, for config-in-consumer and DLQ replay tests.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use omale::{contract, Ack, AppCtx, Consumes, Module, ModuleCtx, ModuleTx};
use serde::Deserialize;

use crate::Ping;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct PickyConfig {
    /// Pings below it are rejected.
    pub min: i64,
}

#[derive(Default)]
pub struct Picky {
    pub broken: Arc<AtomicBool>,
}

impl Picky {
    /// Starts broken; the returned switch heals it.
    pub fn broken() -> (Self, Arc<AtomicBool>) {
        let broken = Arc::new(AtomicBool::new(true));
        (
            Self {
                broken: broken.clone(),
            },
            broken,
        )
    }
}

#[async_trait::async_trait]
impl Consumes<Ping> for Picky {
    async fn handle(&self, ev: Ping, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        if self.broken.load(Ordering::SeqCst) {
            anyhow::bail!("picky is broken");
        }
        if ev.n < tx.config().min {
            return Ok(Ack::Rejected("below min"));
        }
        sqlx::query("INSERT INTO picked (n) VALUES ($1)")
            .bind(ev.n)
            .execute(tx.conn())
            .await?;
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Module for Picky {
    type Config = PickyConfig;
    fn name(&self) -> &'static str {
        "picky"
    }

    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::raw_sql("CREATE TABLE IF NOT EXISTS picked (n BIGINT NOT NULL)")
            .execute(mc.pool())
            .await?;
        Ok(())
    }

    contract! {
        consumes: [Ping],
    }
}

pub async fn picked(mc: &ModuleCtx<Picky>) -> anyhow::Result<Vec<i64>> {
    let mut tx = mc.tx().await?;
    Ok(sqlx::query_scalar("SELECT n FROM picked ORDER BY n")
        .fetch_all(tx.conn())
        .await?)
}
