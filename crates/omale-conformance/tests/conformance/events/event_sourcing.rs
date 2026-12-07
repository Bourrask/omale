//! omale-es: expected-version append, and a decider that retries version
//! conflicts instead of surfacing them to concurrent writers.

use omale::{DevAuthenticator, Host, Module, ModuleCtx, Open};
use omale_es::{append, exec, load, Aggregate, EsError, StreamId};
use serde::{Deserialize, Serialize};

#[derive(Default)]
struct Counter {
    total: i64,
}

#[derive(Serialize, Deserialize)]
struct Added(i64);

impl Aggregate for Counter {
    type Event = Added;
    const KIND: &'static str = "counter";
    fn fold(&mut self, ev: &Added) {
        self.total += ev.0;
    }
}

struct Bank;
#[async_trait::async_trait]
impl Module for Bank {
    type Config = ();
    fn name(&self) -> &'static str {
        "bank"
    }
}

async fn bank_ctx() -> (omale::testing::TestApp, ModuleCtx<Bank>) {
    let app = omale::testing::spawn(
        Host::new()
            .module(Bank)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await
    .unwrap();
    let mc = app.module_ctx::<Bank>("bank");
    omale_es::provision(&mc).await.unwrap();
    (app, mc)
}

#[tokio::test]
async fn append_and_fold_roundtrip() -> anyhow::Result<()> {
    let (_app, mc) = bank_ctx().await;
    let s = StreamId("acct/1".into());

    let mut tx = mc.tx().await?;
    let v = append::<Counter, _>(&mut tx, &s, 0, &[Added(5), Added(3)]).await?;
    tx.commit().await?;
    assert_eq!(v, 2);

    let mut tx = mc.tx().await?;
    let (agg, version) = load::<Counter, _>(&mut tx, &s).await?;
    tx.commit().await?;
    assert_eq!(agg.total, 8);
    assert_eq!(version, 2);
    Ok(())
}

#[tokio::test]
async fn stale_expected_version_conflicts() -> anyhow::Result<()> {
    let (_app, mc) = bank_ctx().await;
    let s = StreamId("acct/2".into());

    let mut tx = mc.tx().await?;
    append::<Counter, _>(&mut tx, &s, 0, &[Added(1)]).await?;
    tx.commit().await?;

    // Appending again at the now-stale version 0 must conflict.
    let mut tx = mc.tx().await?;
    let err = append::<Counter, _>(&mut tx, &s, 0, &[Added(1)])
        .await
        .expect_err("must conflict");
    assert!(matches!(err, EsError::VersionConflict(_)), "got: {err:?}");
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
async fn concurrent_deciders_both_succeed_via_retry() -> anyhow::Result<()> {
    let (_app, mc) = bank_ctx().await;
    let s = StreamId("acct/3".into());

    // No spawn needed: the two interleave at the database awaits.
    let fa = exec::<Counter, _, _, _>(
        &mc,
        &s,
        |_agg| Ok(vec![Added(10)]),
        |_tx, _evs| Box::pin(async { Ok(()) }),
    );
    let fb = exec::<Counter, _, _, _>(
        &mc,
        &s,
        |_agg| Ok(vec![Added(20)]),
        |_tx, _evs| Box::pin(async { Ok(()) }),
    );
    let (ra, rb) = tokio::join!(fa, fb);
    ra?;
    rb?;

    let mut tx = mc.tx().await?;
    let (agg, version) = load::<Counter, _>(&mut tx, &s).await?;
    tx.commit().await?;
    assert_eq!(version, 2, "both appends landed");
    assert_eq!(agg.total, 30, "no lost update");
    Ok(())
}
