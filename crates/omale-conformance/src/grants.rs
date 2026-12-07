//! The canned grants replica pair: `Biller` emits and snapshots `Grant`s,
//! `Metered` keeps the canned `omale::replicas::grants` copy. Compose with
//! `.authorities(["biller"])`: `Grant` is authority-only, and every fold
//! rejects it otherwise.

use omale::{
    contract, enqueue, AppCtx, CheckSubject, Grant, GrantSubject, GrantedLimit, Module, ModuleCtx,
    ModuleTx, Necessity, Produces, Replicates, Snapshot, Snapshots, SubjectId,
};

pub const RES_CAP: &str = "widgets.cap";

#[derive(Default)]
pub struct Biller;

impl Produces<Grant> for Biller {}

#[async_trait::async_trait]
impl Snapshots<Grant> for Biller {
    async fn snapshot(&self, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Vec<Snapshot<Grant>>> {
        let rows: Vec<(String, i64)> = sqlx::query_as("SELECT subject, cap FROM bgrants")
            .fetch_all(tx.conn())
            .await?;
        Ok(rows
            .into_iter()
            .map(|(subject, cap)| Grant {
                subject: GrantSubject::Subject(SubjectId(subject)),
                features: Default::default(),
                limits: [(RES_CAP.to_string(), cap)].into_iter().collect(),
                valid_until: None,
                source: "biller".to_string(),
            })
            .map(Into::into)
            .collect())
    }
}

#[async_trait::async_trait]
impl Module for Biller {
    type Config = ();
    fn name(&self) -> &'static str {
        "biller"
    }

    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS bgrants (subject TEXT PRIMARY KEY, cap BIGINT NOT NULL)",
        )
        .execute(mc.pool())
        .await?;
        Ok(())
    }

    contract! {
        produces: [Grant],
        snapshot: Grant,
    }
}

/// A negative cap means unlimited.
pub async fn grant_cap(mc: &ModuleCtx<Biller>, subject: &str, cap: i64) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    sqlx::query(
        "INSERT INTO bgrants (subject, cap) VALUES ($1, $2) \
         ON CONFLICT (subject) DO UPDATE SET cap = $2",
    )
    .bind(subject)
    .bind(cap)
    .execute(tx.conn())
    .await?;
    enqueue(
        &mut tx,
        &Grant {
            subject: GrantSubject::Subject(SubjectId(subject.to_string())),
            features: Default::default(),
            limits: [(RES_CAP.to_string(), cap)].into_iter().collect(),
            valid_until: None,
            source: "biller".to_string(),
        },
    )
    .await?;
    tx.commit().await
}

pub async fn grant_feature(mc: &ModuleCtx<Biller>, feature: &str) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    enqueue(
        &mut tx,
        &Grant {
            subject: GrantSubject::Deployment,
            features: [feature.to_string()].into_iter().collect(),
            limits: Default::default(),
            valid_until: None,
            source: "biller".to_string(),
        },
    )
    .await?;
    tx.commit().await
}

#[derive(Default)]
pub struct Metered;

#[async_trait::async_trait]
impl Replicates<Grant> for Metered {
    const NECESSITY: Necessity = Necessity::Optional;
    async fn fold(&self, ev: Grant, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<()> {
        omale::replicas::grants::fold(&ev, tx).await
    }
}

#[async_trait::async_trait]
impl Module for Metered {
    type Config = ();
    fn name(&self) -> &'static str {
        "metered"
    }

    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        omale::replicas::grants::provision(mc).await
    }

    contract! {
        replicates: [Grant],
    }
}

pub async fn metered_limit(mc: &ModuleCtx<Metered>, subject: &str) -> anyhow::Result<GrantedLimit> {
    let mut tx = mc.tx().await?;
    let limit = omale::replicas::grants::granted_limit(
        &mut tx,
        &CheckSubject::Subject(SubjectId(subject.to_string())),
        RES_CAP,
    )
    .await?;
    tx.commit().await?;
    Ok(limit)
}
