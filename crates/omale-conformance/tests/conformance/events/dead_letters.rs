//! Dead letters are listable, replayable and discardable: a replay goes
//! through the producer's outbox again with the same event id; only the
//! consumers that never processed it run.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use omale::{DevAuthenticator, Host, OpArgs, Open};
use omale_conformance::{picked, produce_ping, Mode, Picky, Pinger};

async fn spawn() -> anyhow::Result<(omale::testing::TestApp, Arc<AtomicBool>)> {
    let (picky, broken) = Picky::broken();
    let app = omale::testing::spawn(
        Host::new()
            .module(Pinger::new(Mode::Count))
            .module(picky)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    Ok((app, broken))
}

fn args(raw: &[&str]) -> OpArgs {
    let raw: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
    OpArgs::parse(&raw)
}

async fn seen(app: &omale::testing::TestApp) -> anyhow::Result<i64> {
    let mut tx = app.module_ctx::<Pinger>("pinger").tx().await?;
    Ok(sqlx::query_scalar("SELECT count(*) FROM seen")
        .fetch_one(tx.conn())
        .await?)
}

#[tokio::test]
async fn a_replayed_dead_letter_reaches_only_the_failed_consumer() -> anyhow::Result<()> {
    let (app, broken) = spawn().await?;
    produce_ping(&app.module_ctx::<Pinger>("pinger"), 42).await?;
    app.drain().await?;

    let dead = app.dead_letters().await?;
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].module, "picky");
    assert_eq!(dead[0].subject, "pinger.conformance.ping");
    assert!(dead[0].attempts >= 3, "{:?}", dead[0]);
    assert!(dead[0].error.contains("picky is broken"));
    assert_eq!(seen(&app).await?, 1);

    broken.store(false, Ordering::SeqCst);
    app.replay_dlq(dead[0].id).await?;
    app.drain().await?;

    assert_eq!(picked(&app.module_ctx::<Picky>("picky")).await?, vec![42]);
    assert_eq!(seen(&app).await?, 1, "the consumer that succeeded dedups");
    assert!(app.dead_letters().await?.is_empty());
    assert!(
        app.replay_dlq(dead[0].id).await.is_err(),
        "already replayed"
    );
    Ok(())
}

#[tokio::test]
async fn the_dlq_op_lists_and_replays_one_consumer() -> anyhow::Result<()> {
    let (app, broken) = spawn().await?;
    let pinger = app.module_ctx::<Pinger>("pinger");
    produce_ping(&pinger, 1).await?;
    produce_ping(&pinger, 2).await?;
    app.drain().await?;
    assert_eq!(app.dead_letters().await?.len(), 2);

    app.run_op("host", "dlq", args(&["list"])).await?;
    app.run_op("host", "dlq", args(&["list", "module=picky"]))
        .await?;

    broken.store(false, Ordering::SeqCst);
    app.run_op("host", "dlq", args(&["replay", "module=picky"]))
        .await?;
    app.drain().await?;

    assert_eq!(picked(&app.module_ctx::<Picky>("picky")).await?, vec![1, 2]);
    assert_eq!(seen(&app).await?, 2);
    assert!(app.dead_letters().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_discarded_dead_letter_is_gone_for_good() -> anyhow::Result<()> {
    let (app, broken) = spawn().await?;
    produce_ping(&app.module_ctx::<Pinger>("pinger"), 7).await?;
    app.drain().await?;
    let id = app.dead_letters().await?[0].id;

    broken.store(false, Ordering::SeqCst);
    app.run_op("host", "dlq", args(&["discard", &format!("id={id}")]))
        .await?;
    app.drain().await?;

    assert!(app.dead_letters().await?.is_empty());
    assert!(picked(&app.module_ctx::<Picky>("picky")).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_dlq_op_refuses_bad_arguments() -> anyhow::Result<()> {
    let (app, _) = spawn().await?;
    for bad in [
        &[][..],
        &["purge"],
        &["replay"],
        &["replay", "id=1", "module=picky"],
        &["replay", "id=x"],
        &["replay", "id=999"],
        &["discard"],
        &["discard", "id=999"],
        &["show"],
        &["show", "id=x"],
        &["show", "id=999"],
    ] {
        assert!(
            app.run_op("host", "dlq", args(bad)).await.is_err(),
            "dlq {bad:?} must fail"
        );
    }
    assert!(app
        .op_list()
        .iter()
        .any(|(m, n, _)| (*m, *n) == ("host", "dlq")));
    Ok(())
}

#[tokio::test]
async fn the_dlq_op_shows_one_dead_letter() -> anyhow::Result<()> {
    let (app, _) = spawn().await?;
    produce_ping(&app.module_ctx::<Pinger>("pinger"), 5).await?;
    app.drain().await?;
    let dead = &app.dead_letters().await?[0];
    assert_eq!(dead.source, "pinger");
    assert_eq!(dead.org, None);
    assert_eq!(dead.payload, serde_json::json!({ "n": 5 }));

    app.run_op("host", "dlq", args(&["show", &format!("id={}", dead.id)]))
        .await?;
    assert_eq!(app.dead_letters().await?.len(), 1, "show changes nothing");
    Ok(())
}
