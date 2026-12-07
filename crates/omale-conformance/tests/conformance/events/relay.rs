//! The relay and inbox guarantees: ordered publish, fencing, dead-lettering,
//! and exactly-once application.

use omale::{DevAuthenticator, Host, Open};
use omale_conformance::{produce_ping, Mode, Ping, Pinger};

fn host(mode: Mode) -> Host<omale::Gated> {
    Host::new()
        .module(Pinger::new(mode))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

async fn seen(app: &omale::testing::TestApp, module: &str) -> i64 {
    app.as_module(module, "SELECT 1").await.ok(); // ensure role usable
    let ctx = app.module_ctx::<Pinger>(module);
    let mut tx = ctx.tx().await.unwrap();
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM seen")
        .fetch_one(tx.conn())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    n
}

#[tokio::test]
async fn relay_delivers_in_sequence_order() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host(Mode::Count)).await?;
    let mc = app.module_ctx::<Pinger>("pinger");
    for n in 1..=5 {
        produce_ping(&mc, n).await?;
    }
    let published = app.relay_once("pinger").await?;
    assert_eq!(published, 5);
    assert_eq!(app.outbox_len("pinger").await?, 0, "outbox drained");
    assert_eq!(seen(&app, "pinger").await, 5, "all five applied");
    Ok(())
}

#[tokio::test]
async fn fencing_epoch_refuses_a_stale_leader() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host(Mode::Count)).await?;
    let mc = app.module_ctx::<Pinger>("pinger");
    produce_ping(&mc, 1).await?;

    let good = app.relay_epoch("pinger");
    // Fenced inside the claim transaction: a stale leader can never
    // publish between check and claim.
    let stale = good - 1;
    let err = app
        .relay_once_with_epoch("pinger", stale)
        .await
        .expect_err("stale epoch fenced");
    assert!(err.to_string().contains("relay lease lost"), "got: {err}");
    assert_eq!(
        app.outbox_len("pinger").await?,
        1,
        "stale relay must not consume"
    );
    let published = app.relay_once_with_epoch("pinger", good).await?;
    assert_eq!(published, 1);
    Ok(())
}

#[tokio::test]
async fn poison_consumer_dead_letters_after_retries() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host(Mode::AlwaysFail)).await?;
    let mc = app.module_ctx::<Pinger>("pinger");
    produce_ping(&mc, 42).await?;

    app.relay_once("pinger").await?;
    let dlq = app.dead_letters().await?;
    assert_eq!(dlq.len(), 1, "one dead-lettered event");
    let d = &dlq[0];
    assert_eq!(d.module, "pinger");
    assert_eq!(d.subject, "pinger.conformance.ping");
    assert!(d.error.contains("boom"));
    assert!(
        d.attempts >= 3,
        "retried before dead-lettering, got {}",
        d.attempts
    );
    Ok(())
}

#[tokio::test]
async fn a_failed_dead_letter_keeps_the_event_in_the_outbox() -> anyhow::Result<()> {
    // Consumer failures are often database-correlated and the DLQ insert can
    // fail too: swallowing that would delete the outbox row and lose the
    // event. A tick that cannot dead-letter must fail instead.
    let app = omale::testing::spawn(host(Mode::AlwaysFail)).await?;
    let mc = app.module_ctx::<Pinger>("pinger");
    produce_ping(&mc, 13).await?;

    let owner = sqlx::PgPool::connect(&app.database_url()).await?;
    sqlx::query("ALTER TABLE omale.dlq RENAME TO dlq_broken")
        .execute(&owner)
        .await?;

    let res = app.relay_once("pinger").await;
    assert!(
        res.is_err(),
        "a tick that could not dead-letter must fail, got {res:?}"
    );
    assert_eq!(
        app.outbox_len("pinger").await?,
        1,
        "the event survives in the outbox"
    );

    sqlx::query("ALTER TABLE omale.dlq_broken RENAME TO dlq")
        .execute(&owner)
        .await?;
    app.relay_once("pinger").await?;
    assert_eq!(app.outbox_len("pinger").await?, 0, "outbox drained");
    assert_eq!(
        app.dead_letters().await?.len(),
        1,
        "dead-lettered once healed"
    );
    Ok(())
}

#[tokio::test]
async fn rejected_is_a_no_op_not_a_dead_letter() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host(Mode::AlwaysReject)).await?;
    let mc = app.module_ctx::<Pinger>("pinger");
    produce_ping(&mc, 7).await?;

    app.relay_once("pinger").await?;
    assert!(
        app.dead_letters().await?.is_empty(),
        "Rejected must never dead-letter"
    );
    let inbox = app.inbox("pinger").await?;
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].1, "rejected");
    assert_eq!(inbox[0].2.as_deref(), Some("not interested"));
    Ok(())
}

#[tokio::test]
async fn redelivery_is_suppressed_exactly_once_effect() -> anyhow::Result<()> {
    // The inbox mark commits in the handler's transaction: a redelivered
    // event id applies once.
    let app = omale::testing::spawn(host(Mode::Count)).await?;
    let id = uuid::Uuid::new_v4();
    let env = app.envelope::<Ping>(id, "pinger");
    let payload = serde_json::to_value(Ping { n: 99 })?;

    app.deliver_raw(&env, &payload).await?;
    app.deliver_raw(&env, &payload).await?; // crash-and-republish, same id

    assert_eq!(seen(&app, "pinger").await, 1, "applied exactly once");
    let inbox = app.inbox("pinger").await?;
    assert_eq!(inbox.len(), 1, "one inbox row");
    assert_eq!(inbox[0].1, "done");
    Ok(())
}
