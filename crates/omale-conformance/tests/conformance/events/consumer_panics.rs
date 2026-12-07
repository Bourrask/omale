//! A consumer or replica fold that panics fails its attempt like one that
//! returns an error: retried, then dead-lettered with the panic message, while
//! the relay keeps going and the other consumers of the same events still get
//! every one of them.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use omale::testing::{spawn, spawn_serving_on};
use omale::{contract, Ack, Consumes, DevAuthenticator, Host, Module, ModuleTx, Open, Replicates};
use omale_conformance::{produce_ping, Mode, Ping, Pinger};

const BOOM: i64 = 2;

/// Panics on the `BOOM` ping and remembers every other one it handled.
#[derive(Clone, Default)]
struct Panicker {
    handled: Arc<Mutex<Vec<i64>>>,
}

#[async_trait::async_trait]
impl Consumes<Ping> for Panicker {
    async fn handle(&self, ev: Ping, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        if ev.n == BOOM {
            panic!("boom on ping {}", ev.n);
        }
        self.handled.lock().unwrap().push(ev.n);
        Ok(Ack::Done)
    }
}

impl Module for Panicker {
    type Config = ();
    fn name(&self) -> &'static str {
        "panicker"
    }
    contract! {
        consumes: [Ping],
    }
}

/// The same, as a replica fold.
#[derive(Clone, Default)]
struct PanickyMirror {
    folded: Arc<Mutex<Vec<i64>>>,
}

#[async_trait::async_trait]
impl Replicates<Ping> for PanickyMirror {
    async fn fold(&self, ev: Ping, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<()> {
        if ev.n == BOOM {
            panic!("fold boom on ping {}", ev.n);
        }
        self.folded.lock().unwrap().push(ev.n);
        Ok(())
    }
}

impl Module for PanickyMirror {
    type Config = ();
    fn name(&self) -> &'static str {
        "panicky_mirror"
    }
    contract! {
        replicates: [Ping],
    }
}

/// The panicking modules come first; the pinger's own consumer is a
/// later-listed one that must still see every ping.
fn host(panicker: &Panicker, mirror: &PanickyMirror) -> Host<omale::Gated> {
    Host::new()
        .module(panicker.clone())
        .module(mirror.clone())
        .module(Pinger::new(Mode::Count))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

async fn seen(app: &omale::testing::TestApp) -> anyhow::Result<Vec<i64>> {
    let mut tx = app.module_ctx::<Pinger>("pinger").tx().await?;
    Ok(sqlx::query_scalar("SELECT n FROM seen ORDER BY n")
        .fetch_all(tx.conn())
        .await?)
}

async fn assert_isolated(
    app: &omale::testing::TestApp,
    panicker: &Panicker,
    mirror: &PanickyMirror,
) -> anyhow::Result<()> {
    assert_eq!(seen(app).await?, vec![1, 2, 3, 4]);
    assert_eq!(*panicker.handled.lock().unwrap(), vec![1, 3, 4]);
    assert_eq!(*mirror.folded.lock().unwrap(), vec![1, 3, 4]);
    let mut dead: Vec<(String, String, i32)> = app
        .dead_letters()
        .await?
        .into_iter()
        .map(|d| (d.module, d.error, d.attempts))
        .collect();
    dead.sort();
    assert_eq!(dead.len(), 2, "{dead:?}");
    assert_eq!(dead[0].0, "panicker");
    assert!(dead[0].1.contains("boom on ping 2"), "{dead:?}");
    assert_eq!(dead[1].0, "panicky_mirror");
    assert!(dead[1].1.contains("fold boom on ping 2"), "{dead:?}");
    assert!(dead.iter().all(|d| d.2 >= 3), "retried first: {dead:?}");
    Ok(())
}

#[tokio::test]
async fn a_panicking_consumer_is_dead_lettered_and_the_relay_carries_on() -> anyhow::Result<()> {
    let (panicker, mirror) = (Panicker::default(), PanickyMirror::default());
    let owner = spawn(host(&panicker, &mirror)).await?;
    let serving = spawn_serving_on(
        host(&panicker, &mirror),
        &owner.database_url(),
        Duration::from_secs(1),
        Duration::from_millis(200),
    )
    .await?;

    let pinger = owner.module_ctx::<Pinger>("pinger");
    for n in 1..=4 {
        produce_ping(&pinger, n).await?;
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while (owner.outbox_len("pinger").await? > 0 || seen(&owner).await?.len() < 4)
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(owner.outbox_len("pinger").await?, 0, "the relay stalled");
    assert_isolated(&owner, &panicker, &mirror).await?;

    // The relay task survived: a later event still flows.
    produce_ping(&pinger, 5).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while seen(&owner).await?.len() < 5 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(seen(&owner).await?, vec![1, 2, 3, 4, 5]);

    serving.stop_relays().await;
    Ok(())
}

#[tokio::test]
async fn a_panicking_consumer_does_not_break_a_drain() -> anyhow::Result<()> {
    let (panicker, mirror) = (Panicker::default(), PanickyMirror::default());
    let app = spawn(host(&panicker, &mirror)).await?;
    let pinger = app.module_ctx::<Pinger>("pinger");
    for n in 1..=4 {
        produce_ping(&pinger, n).await?;
    }
    app.drain().await?;
    assert_eq!(app.outbox_len("pinger").await?, 0);
    assert_isolated(&app, &panicker, &mirror).await
}
