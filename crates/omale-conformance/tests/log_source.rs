//! `RelaySource::Log` retains published rows, advances a checkpoint, and never
//! skips a lower seq that commits later. Its own binary: the fence reads the
//! cluster-wide snapshot xmin, and an open transaction in any concurrent test
//! would hold the checkpoint back.

use omale::{enqueue, DevAuthenticator, Host, Open, RelaySource};
use omale_conformance::{produce_ping, Mode, Ping, Pinger};

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Pinger::new(Mode::Count))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
        .relay_source(RelaySource::Log)
}

async fn seen(app: &omale::testing::TestApp) -> i64 {
    let ctx = app.module_ctx::<Pinger>("pinger");
    let mut tx = ctx.tx().await.unwrap();
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM seen")
        .fetch_one(tx.conn())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    n
}

#[tokio::test]
async fn log_relay_retains_rows_and_checkpoints() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let mc = app.module_ctx::<Pinger>("pinger");
    for n in 1..=5 {
        produce_ping(&mc, n).await?;
    }
    // Drain (not a single tick): an unrelated in-progress transaction
    // elsewhere in the cluster may fence a pass — the fence is conservative.
    app.drain().await?;

    assert_eq!(seen(&app).await, 5, "all five delivered");
    assert_eq!(
        app.outbox_len("pinger").await?,
        5,
        "the log retains published rows"
    );
    assert_eq!(
        app.relay_checkpoint("pinger").await?,
        5,
        "checkpoint sits at the highest published seq"
    );
    assert_eq!(app.relay_once("pinger").await?, 0);
    assert_eq!(seen(&app).await, 5);
    Ok(())
}

#[tokio::test]
async fn fence_holds_the_checkpoint_for_a_later_committing_lower_seq() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let mc = app.module_ctx::<Pinger>("pinger");

    let mut straggler = mc.tx().await?;
    enqueue(&mut straggler, &Ping { n: 1 }).await?;
    produce_ping(&mc, 2).await?;

    // Checkpointing past seq 2 would skip seq 1 forever once it commits.
    assert_eq!(
        app.relay_once("pinger").await?,
        0,
        "nothing published while an older transaction is still in flight"
    );
    assert_eq!(app.relay_checkpoint("pinger").await?, 0);
    assert_eq!(seen(&app).await, 0);

    straggler.commit().await?;
    app.drain().await?;
    assert_eq!(seen(&app).await, 2, "both delivered after the fence lifted");
    assert_eq!(app.relay_checkpoint("pinger").await?, 2);
    assert_eq!(app.outbox_len("pinger").await?, 2, "log retained");
    Ok(())
}
