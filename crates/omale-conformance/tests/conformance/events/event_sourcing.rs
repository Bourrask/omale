//! omale-es: expected-version append, and a decider that retries version
//! conflicts instead of surfacing them to concurrent writers.

use omale::{DevAuthenticator, Host, Module, ModuleCtx, Open, OrgId};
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
        None,
        &s,
        |_agg| Ok(vec![Added(10)]),
        |_tx, _evs| Box::pin(async { Ok(()) }),
    );
    let fb = exec::<Counter, _, _, _>(
        &mc,
        None,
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

#[derive(Default)]
struct Notes {
    count: i64,
}

impl Aggregate for Notes {
    type Event = Added;
    const KIND: &'static str = "notes";
    fn fold(&mut self, ev: &Added) {
        self.count += ev.0;
    }
}

#[tokio::test]
async fn exec_events_reach_an_org_scoped_consumer_under_their_org() -> anyhow::Result<()> {
    use omale_conformance::{SecretNoted, Vault};
    let app = omale::testing::spawn(
        Host::new()
            .module(Vault::new())
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let mc = app.module_ctx::<Vault>("vault");
    omale_es::provision(&mc).await?;

    exec::<Notes, _, _, _>(
        &mc,
        Some(&OrgId("acme".into())),
        &StreamId("notes/acme".into()),
        |_agg| Ok(vec![Added(1)]),
        |tx, _evs| {
            Box::pin(async move {
                omale::enqueue(
                    tx,
                    &SecretNoted {
                        org: "acme".into(),
                        value: "es".into(),
                    },
                )
                .await?;
                Ok(())
            })
        },
    )
    .await?;
    app.drain().await?;

    let dlq = app.dead_letters().await?;
    assert!(dlq.is_empty(), "dead-lettered: {:?}", dlq[0].error);
    let n = app
        .as_module_org("vault", "acme", "UPDATE secrets SET value = value")
        .await?;
    assert_eq!(n, 1, "the projection's event landed under acme");
    Ok(())
}

#[tokio::test]
async fn two_kinds_sharing_a_stream_id_append_independently() -> anyhow::Result<()> {
    let (_app, mc) = bank_ctx().await;
    let s = StreamId("shared/1".into());

    let mut tx = mc.tx().await?;
    append::<Counter, _>(&mut tx, &s, 0, &[Added(2)]).await?;
    tx.commit().await?;

    let v = exec::<Notes, _, _, _>(
        &mc,
        None,
        &s,
        |_agg| Ok(vec![Added(7)]),
        |_tx, _evs| Box::pin(async { Ok(()) }),
    )
    .await?;
    assert_eq!(v, 1, "the second kind starts its own version sequence");

    let mut tx = mc.tx().await?;
    let (counter, cv) = load::<Counter, _>(&mut tx, &s).await?;
    let (notes, nv) = load::<Notes, _>(&mut tx, &s).await?;
    tx.commit().await?;
    assert_eq!((counter.total, cv), (2, 1));
    assert_eq!((notes.count, nv), (7, 1));
    Ok(())
}

#[tokio::test]
async fn provision_widens_an_existing_store_keeping_its_events() -> anyhow::Result<()> {
    let (_app, mc) = bank_ctx().await;
    sqlx::raw_sql(
        "DROP TABLE _omale_events; \
         CREATE TABLE _omale_events ( \
             global_seq BIGSERIAL PRIMARY KEY, stream_id TEXT NOT NULL, \
             version BIGINT NOT NULL, kind TEXT NOT NULL, \
             schema_version SMALLINT NOT NULL DEFAULT 1, payload JSONB NOT NULL, \
             recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(), \
             UNIQUE (stream_id, version)); \
         INSERT INTO _omale_events (stream_id, version, kind, payload) \
             VALUES ('shared/2', 1, 'counter', '4');",
    )
    .execute(mc.pool())
    .await?;

    omale_es::provision(&mc).await?;
    omale_es::provision(&mc).await?;

    let s = StreamId("shared/2".into());
    let mut tx = mc.tx().await?;
    append::<Notes, _>(&mut tx, &s, 0, &[Added(1)]).await?;
    let (counter, cv) = load::<Counter, _>(&mut tx, &s).await?;
    let err = append::<Counter, _>(&mut tx, &s, 0, &[Added(1)])
        .await
        .expect_err("the widened key still guards each kind's versions");
    assert!(matches!(err, EsError::VersionConflict(_)), "got: {err:?}");
    tx.rollback().await?;
    assert_eq!((counter.total, cv), (4, 1));
    Ok(())
}
