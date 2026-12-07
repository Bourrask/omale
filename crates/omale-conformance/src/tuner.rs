//! Config + ops fixture: a typed config, a route that reads it, and an op
//! that writes through the module's own transaction.

use omale::{get, ApiRouter, AppCtx, Module, ModuleCtx, Op};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct TunerConfig {
    pub label: Option<String>,
    pub level: i64,
    pub nested: TunerNested,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct TunerNested {
    pub depth: i64,
}

#[derive(Default)]
pub struct Tuner;

#[async_trait::async_trait]
impl Module for Tuner {
    type Config = TunerConfig;
    fn name(&self) -> &'static str {
        "tuner"
    }

    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        let mc = mc.clone();
        Some(ApiRouter::new().api_route(
            "/",
            get(move || {
                let mc = mc.clone();
                async move { mc.config().label.clone().unwrap_or_default() }
            }),
        ))
    }

    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::raw_sql("CREATE TABLE IF NOT EXISTS marks (note TEXT NOT NULL, label TEXT NOT NULL)")
            .execute(mc.pool())
            .await?;
        Ok(())
    }

    fn ops(&self) -> Vec<Op<Self>> {
        vec![Op::new(
            "mark",
            "Write a mark row (note=<text>)",
            |mc: ModuleCtx<Tuner>, _ctx, args| async move {
                let note = args.require("note")?.to_string();
                let label = mc.config().label.clone().unwrap_or_default();
                let mut tx = mc.tx().await?;
                sqlx::query("INSERT INTO marks (note, label) VALUES ($1, $2)")
                    .bind(&note)
                    .bind(&label)
                    .execute(tx.conn())
                    .await?;
                tx.commit().await
            },
        )]
    }
}
