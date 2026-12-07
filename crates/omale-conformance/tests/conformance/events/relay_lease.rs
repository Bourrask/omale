//! One serving instance relays a module's outbox at a time, and a dead or
//! stopped holder is replaced. The fencing epoch is defended in `relay.rs`.

use std::future::Future;
use std::time::Duration;

use omale::testing::{spawn, spawn_on, spawn_serving_on, TestApp};
use omale::{App, DevAuthenticator, Host, Open};
use omale_conformance::{produce_ping, Mode, Pinger};

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Pinger::new(Mode::Count))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

const TTL: Duration = Duration::from_secs(1);
const RENEW: Duration = Duration::from_millis(200);

/// A serving instance with short lease timing.
async fn serving(owner: &TestApp) -> anyhow::Result<App> {
    spawn_serving_on(host(), &owner.database_url(), TTL, RENEW).await
}

/// `(holder, epoch, expired)`
async fn lease(pool: &sqlx::PgPool) -> anyhow::Result<(String, i64, bool)> {
    Ok(sqlx::query_as(
        "SELECT holder, epoch, (expires_at IS NULL OR expires_at <= now()) \
         FROM omale.relay_lease WHERE module = 'pinger'",
    )
    .fetch_one(pool)
    .await?)
}

async fn relay_active(app: &App) -> Option<f64> {
    app.ctx()
        .metrics()
        .snapshot()
        .await
        .ok()?
        .value("omale_relay_active", &[("module", "pinger")])
}

async fn eventually<F, Fut>(within: Duration, mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if check().await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn ping(owner: &TestApp, n: i64) -> anyhow::Result<()> {
    produce_ping(&owner.module_ctx::<Pinger>("pinger"), n).await
}

async fn drained(owner: &TestApp, within: Duration) -> bool {
    eventually(within, || async {
        owner.outbox_len("pinger").await.ok() == Some(0)
    })
    .await
}

/// A booting instance takes a lease only when it is free or expired, and the
/// leader's renewals keep it long past one TTL.
#[tokio::test]
async fn a_booting_instance_stands_by_while_the_lease_is_live() -> anyhow::Result<()> {
    let owner = spawn(host()).await?;
    let pool = sqlx::PgPool::connect(&owner.database_url()).await?;

    let a = serving(&owner).await?;
    let (holder_a, epoch_a, expired) = lease(&pool).await?;
    assert!(!expired, "the leader's lease is live");

    let b = serving(&owner).await?;
    assert_eq!(
        lease(&pool).await?,
        (holder_a.clone(), epoch_a, false),
        "a booting instance stole a live lease"
    );

    tokio::time::sleep(TTL * 3).await;
    let (holder, epoch, expired) = lease(&pool).await?;
    assert_eq!((holder.as_str(), epoch), (holder_a.as_str(), epoch_a));
    assert!(!expired, "the leader renews its lease");

    ping(&owner, 1).await?;
    assert!(
        drained(&owner, Duration::from_secs(3)).await,
        "the leader relays"
    );
    assert_eq!(relay_active(&a).await, Some(1.0));
    assert_eq!(
        relay_active(&b).await,
        Some(0.0),
        "the standby reports itself inactive"
    );

    a.stop_relays().await;
    b.stop_relays().await;
    Ok(())
}

/// A leader that disappears without a successor booting (scale-down, a
/// drained node) is replaced by a standby within about one TTL.
#[tokio::test]
async fn a_standby_takes_over_an_expired_lease_and_drains() -> anyhow::Result<()> {
    let owner = spawn(host()).await?;
    let pool = sqlx::PgPool::connect(&owner.database_url()).await?;
    sqlx::query(
        "UPDATE omale.relay_lease SET epoch = epoch + 1, holder = 'gone', \
         expires_at = now() + interval '1 second' WHERE module = 'pinger'",
    )
    .execute(&pool)
    .await?;
    let (_, dead_epoch, _) = lease(&pool).await?;

    let b = serving(&owner).await?;
    assert_eq!(lease(&pool).await?.0, "gone", "booted as standby");
    ping(&owner, 1).await?;

    assert!(
        drained(&owner, TTL * 4).await,
        "the standby never took the expired lease over"
    );
    let (holder, epoch, expired) = lease(&pool).await?;
    assert_ne!(holder, "gone");
    assert!(epoch > dead_epoch, "a takeover bumps the fencing epoch");
    assert!(!expired);
    assert_eq!(relay_active(&b).await, Some(1.0));

    b.stop_relays().await;
    Ok(())
}

/// A renewal that finds its lease taken must stop relaying at the stale
/// epoch, then stand by to take the lease back once it expires.
#[tokio::test]
async fn a_relay_that_lost_its_lease_stands_by_and_comes_back() -> anyhow::Result<()> {
    let owner = spawn(host()).await?;
    let pool = sqlx::PgPool::connect(&owner.database_url()).await?;
    let a = serving(&owner).await?;
    let (holder_a, _, _) = lease(&pool).await?;

    sqlx::query(
        "UPDATE omale.relay_lease SET epoch = epoch + 1, holder = 'thief', \
         expires_at = now() + interval '2 seconds' WHERE module = 'pinger'",
    )
    .execute(&pool)
    .await?;
    ping(&owner, 1).await?;

    assert!(
        eventually(RENEW * 5, || async { relay_active(&a).await == Some(0.0) }).await,
        "the relay that lost its lease still reports itself active"
    );
    assert_eq!(
        owner.outbox_len("pinger").await?,
        1,
        "fenced: nothing published"
    );

    assert!(
        drained(&owner, Duration::from_secs(5)).await,
        "the instance never took the expired lease back"
    );
    assert_eq!(lease(&pool).await?.0, holder_a);
    assert_eq!(relay_active(&a).await, Some(1.0));

    a.stop_relays().await;
    Ok(())
}

/// Graceful shutdown releases the lease: a rolling update hands the relay
/// over without waiting out the TTL.
#[tokio::test]
async fn stopping_relays_releases_the_lease_for_a_quick_hand_over() -> anyhow::Result<()> {
    let owner = spawn(host()).await?;
    let pool = sqlx::PgPool::connect(&owner.database_url()).await?;
    let long = Duration::from_secs(60);
    let a = spawn_serving_on(host(), &owner.database_url(), long, RENEW).await?;
    let b = spawn_serving_on(host(), &owner.database_url(), long, RENEW).await?;
    let (holder_a, epoch_a, _) = lease(&pool).await?;

    a.stop_relays().await;
    assert_eq!(relay_active(&a).await, Some(0.0));
    ping(&owner, 1).await?;
    assert!(
        drained(&owner, Duration::from_secs(3)).await,
        "the standby did not take the released lease over"
    );
    let (holder, epoch, _) = lease(&pool).await?;
    assert_ne!(holder, holder_a, "the standby holds it now");
    assert!(epoch > epoch_a);

    b.stop_relays().await;
    assert!(
        lease(&pool).await?.2,
        "a stopped holder leaves its lease expired"
    );
    Ok(())
}

/// The holder names one instance: never the bare pid, which is 1 in every
/// container.
#[tokio::test]
async fn lease_holders_are_unique_per_instance() -> anyhow::Result<()> {
    let owner = spawn(host()).await?;
    let pool = sqlx::PgPool::connect(&owner.database_url()).await?;

    let a = serving(&owner).await?;
    let (holder_a, _, _) = lease(&pool).await?;
    a.stop_relays().await;
    let b = serving(&owner).await?;
    let (holder_b, _, _) = lease(&pool).await?;
    b.stop_relays().await;

    assert_ne!(holder_a, holder_b);
    for h in [&holder_a, &holder_b] {
        assert!(!h.starts_with("pid-"), "holder is a bare pid: {h}");
    }
    Ok(())
}

/// The test host takes real leases but runs no background relay: tests
/// drive delivery deterministically, and its lease never keeps a serving
/// instance waiting.
#[tokio::test]
async fn the_test_host_takes_the_lease_without_relaying() -> anyhow::Result<()> {
    let first = spawn(host()).await?;
    let second = spawn_on(host(), &first.database_url()).await?;
    assert!(second.relay_epoch("pinger") > first.relay_epoch("pinger"));

    ping(&second, 1).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(second.outbox_len("pinger").await?, 1, "no background relay");
    assert_eq!(second.relay_once("pinger").await?, 1);

    let pool = sqlx::PgPool::connect(&second.database_url()).await?;
    let a = serving(&second).await?;
    assert!(
        !lease(&pool).await?.2,
        "a serving boot takes the lease at once"
    );
    a.stop_relays().await;
    Ok(())
}

/// `[host]` sizes the relay lease and the module pools, over the test host's
/// own short timing and small pools.
#[tokio::test]
async fn host_config_sizes_the_lease_and_the_pools() -> anyhow::Result<()> {
    let tuned = "[host]\nrelay_lease_seconds = 45\nmodule_pool_size = 3\n";
    let owner = spawn(host().config_toml(tuned)).await?;
    let pinger = owner.module_ctx::<Pinger>("pinger");
    assert_eq!(pinger.pool().options().get_max_connections(), 3);

    let a = spawn_serving_on(host().config_toml(tuned), &owner.database_url(), TTL, RENEW).await?;
    let db = sqlx::PgPool::connect(&owner.database_url()).await?;
    let (secs,): (f64,) = sqlx::query_as(
        "SELECT extract(epoch FROM expires_at - now())::float8 \
         FROM omale.relay_lease WHERE module = 'pinger'",
    )
    .fetch_one(&db)
    .await?;
    a.stop_relays().await;
    db.close().await;
    assert!((40.0..=45.0).contains(&secs), "lease expires in {secs}s");
    Ok(())
}
