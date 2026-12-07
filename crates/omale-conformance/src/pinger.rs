//! A trivial event and a module that produces + consumes it into a counter,
//! with a knob to make the consumer fail (for DLQ / retry tests).

use omale::{contract, enqueue, Ack, Consumes, Event, Module, ModuleCtx, ModuleTx, Produces};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Ping {
    pub n: i64,
}

impl Event for Ping {
    const SUBJECT: &'static str = "conformance.ping";
}

#[derive(Clone, Copy)]
pub enum Mode {
    Count,
    /// Always return an error — drives the retry→DLQ path.
    AlwaysFail,
    /// Return `Ack::Rejected` — a domain no-op, never dead-lettered.
    AlwaysReject,
}

pub struct Pinger {
    pub mode: Mode,
}

impl Pinger {
    pub fn new(mode: Mode) -> Self {
        Self { mode }
    }
}

impl Produces<Ping> for Pinger {}

#[async_trait::async_trait]
impl Consumes<Ping> for Pinger {
    async fn handle(&self, ev: Ping, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        match self.mode {
            Mode::AlwaysFail => anyhow::bail!("boom"),
            Mode::AlwaysReject => Ok(Ack::Rejected("not interested")),
            Mode::Count => {
                sqlx::query("INSERT INTO seen (n) VALUES ($1)")
                    .bind(ev.n)
                    .execute(tx.conn())
                    .await?;
                Ok(Ack::Done)
            }
        }
    }
}

#[async_trait::async_trait]
impl Module for Pinger {
    type Config = ();
    fn name(&self) -> &'static str {
        "pinger"
    }

    fn migrator(&self) -> Option<sqlx::migrate::Migrator> {
        Some(sqlx::migrate!("./migrations"))
    }

    contract! {
        produces: [Ping],
        consumes: [Ping],
    }
}

pub async fn produce_ping(mc: &ModuleCtx<Pinger>, n: i64) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    enqueue(&mut tx, &Ping { n }).await?;
    tx.commit().await?;
    Ok(())
}
