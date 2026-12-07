//! The JetStream transport: the checkpoint advances only on the stream's ack,
//! durable consumers replay what they missed, the stream dedups a republished
//! outbox row but not a dead-letter replay, and provenance comes from the
//! wire subject, never the payload.
//! Feature-gated; needs a JetStream-enabled nats-server.
#![cfg(feature = "nats")]

use omale::{DevAuthenticator, Grant, GrantSubject, GrantedLimit, Host, Open, RelaySource};
use omale_conformance::{
    grant_cap, grant_feature, heard, metered_limit, picked, produce_ping, say, Biller, Listener,
    Metered, Mode, Picky, Pinger, Premium, Speaker,
};
use std::collections::{BTreeMap, BTreeSet};

fn nats_url() -> Option<String> {
    std::env::var("OMALE_TEST_NATS_URL").ok()
}

/// The NATS server is shared and durables are named by subject: two tests
/// on one prefix would work-share each other's events.
fn unique_prefix() -> String {
    format!("t{}", uuid::Uuid::new_v4().simple())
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
async fn events_flow_over_jetstream_with_unchanged_delivery_policy() -> anyhow::Result<()> {
    let Some(url) = nats_url() else {
        eprintln!("skipping: OMALE_TEST_NATS_URL not set");
        return Ok(());
    };

    let app = omale::testing::spawn(
        Host::new()
            .module(Pinger::new(Mode::Count))
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .relay_source(RelaySource::Log)
            .nats(&url)
            .nats_prefix(unique_prefix()),
    )
    .await?;

    let mc = app.module_ctx::<Pinger>("pinger");
    for n in 1..=3 {
        produce_ping(&mc, n).await?;
    }
    // Delivery is asynchronous once the relay has published: poll.
    app.drain().await?;
    let mut applied = 0;
    for _ in 0..200 {
        applied = seen(&app).await;
        if applied == 3 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(applied, 3, "all three delivered over the wire");

    let inbox = app.inbox("pinger").await?;
    assert_eq!(inbox.len(), 3);
    assert!(inbox.iter().all(|(_, status, _)| status == "done"));

    assert_eq!(app.relay_checkpoint("pinger").await?, 3);
    Ok(())
}

/// Events published while no consumer instance exists are replayed when one
/// boots later.
#[tokio::test]
async fn a_consumer_slice_that_was_down_replays_the_stream() -> anyhow::Result<()> {
    let Some(url) = nats_url() else {
        eprintln!("skipping: OMALE_TEST_NATS_URL not set");
        return Ok(());
    };
    let prefix = unique_prefix();

    let app_a = omale::testing::spawn(
        Host::new()
            .module(Speaker)
            .module(Listener)
            .enabled_modules(["speaker"])
            .entitlement(Open)
            .relay_source(RelaySource::Log)
            .nats(&url)
            .nats_prefix(&prefix),
    )
    .await?;
    let mc = app_a.module_ctx::<Speaker>("speaker");
    say(&mc, "first").await?;
    say(&mc, "second").await?;
    app_a.drain().await?; // acked into the stream; nobody is listening yet

    let app_b = omale::testing::spawn_on(
        Host::new()
            .module(Speaker)
            .module(Listener)
            .enabled_modules(["listener"])
            .entitlement(Open)
            .relay_source(RelaySource::Log)
            .nats(&url)
            .nats_prefix(&prefix),
        &app_a.database_url(),
    )
    .await?;

    let lc = app_b.module_ctx::<Listener>("listener");
    let mut texts = Vec::new();
    for _ in 0..200 {
        texts = heard(&lc).await?;
        if texts.len() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        texts,
        vec!["first".to_string(), "second".to_string()],
        "the late-booted slice replayed everything, in order"
    );
    Ok(())
}

/// A record's source comes from the wire subject, which server authorization
/// can police, never from the payload: a grant claiming `source: "billing"`
/// on another module's subject token is rejected.
#[tokio::test]
async fn a_forged_source_is_rejected_on_the_wire() -> anyhow::Result<()> {
    let Some(url) = nats_url() else {
        eprintln!("skipping: OMALE_TEST_NATS_URL not set");
        return Ok(());
    };
    let prefix = unique_prefix();

    let app = omale::testing::spawn(
        Host::new()
            .module(Premium)
            .module(omale::testing::StandIn("billing"))
            .authorities(["billing"]) // only "billing" may mint grants
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .relay_source(RelaySource::Log)
            .nats(&url)
            .nats_prefix(&prefix),
    )
    .await?;
    let (status, _) = app.req("GET", "/premium", Some("alice"), None).await?;
    assert_eq!(status, 403, "premium is not free");

    let grant = Grant {
        subject: GrantSubject::Deployment,
        features: BTreeSet::from(["premium.feature".to_string()]),
        limits: BTreeMap::new(),
        valid_until: None,
        source: "billing".to_string(), // the payload CLAIMS billing either way
    };
    let wire = |payload: &Grant| {
        serde_json::to_vec(&serde_json::json!({
            "event_id": uuid::Uuid::new_v4(),
            "schema_version": 1,
            "correlation_id": null,
            "payload": payload,
        }))
        .unwrap()
    };
    let js = async_nats::jetstream::new(async_nats::connect(&url).await?);

    js.publish(format!("{prefix}.rogue.omale.grant"), wire(&grant).into())
        .await?
        .await?;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let owner = sqlx::PgPool::connect(&app.database_url()).await?;
    let (grants,): (i64,) = sqlx::query_as("SELECT count(*) FROM omale.grants")
        .fetch_one(&owner)
        .await?;
    assert_eq!(grants, 0, "a forged grant must not reach the grants view");
    let (status, _) = app.req("GET", "/premium", Some("alice"), None).await?;
    assert_eq!(status, 403, "a forged grant must not unlock anything");

    js.publish(format!("{prefix}.billing.omale.grant"), wire(&grant).into())
        .await?
        .await?;
    let mut status = http::StatusCode::FORBIDDEN;
    for _ in 0..200 {
        status = app.req("GET", "/premium", Some("alice"), None).await?.0;
        if status == 200 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(status, 200, "the genuine grant unlocks premium");
    Ok(())
}

/// Two instances with different module selections on different databases
/// each bind their own durable and a framework record reaches both: with one
/// shared durable they would work-share it and one database's fold would
/// silently miss it.
#[tokio::test]
async fn each_slice_converges_its_own_host_folds_across_databases() -> anyhow::Result<()> {
    let Some(url) = nats_url() else {
        eprintln!("skipping: OMALE_TEST_NATS_URL not set");
        return Ok(());
    };
    let prefix = unique_prefix();
    let compose = |slice: &[&str]| {
        Host::new()
            .module(Biller)
            .module(Premium)
            .authorities(["biller"])
            .enabled_modules(slice.iter().copied())
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .relay_source(RelaySource::Log)
            .nats(&url)
            .nats_prefix(&prefix)
    };

    let slice_a = omale::testing::spawn(compose(&["biller"])).await?;
    let slice_b = omale::testing::spawn(compose(&["premium"])).await?;

    let (status, _) = slice_b.req("GET", "/premium", Some("alice"), None).await?;
    assert_eq!(status, 403, "premium starts locked on slice B");

    grant_feature(&slice_a.module_ctx::<Biller>("biller"), "premium.feature").await?;
    slice_a.drain().await?;

    let mut status = http::StatusCode::FORBIDDEN;
    for _ in 0..200 {
        status = slice_b.req("GET", "/premium", Some("alice"), None).await?.0;
        if status == 200 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(status, 200, "slice B's host fold converged from the wire");

    let owner_a = sqlx::PgPool::connect(&slice_a.database_url()).await?;
    let (grants_a,): (i64,) = sqlx::query_as("SELECT count(*) FROM omale.grants")
        .fetch_one(&owner_a)
        .await?;
    assert_eq!(grants_a, 1, "the producing slice's fold also converged");
    Ok(())
}

/// On one database, a record consumed by every slice's host fold and by a
/// module replica in one slice must reach both, not be split between them.
#[tokio::test]
async fn a_record_reaches_both_a_module_replica_and_every_slice() -> anyhow::Result<()> {
    let Some(url) = nats_url() else {
        eprintln!("skipping: OMALE_TEST_NATS_URL not set");
        return Ok(());
    };
    let prefix = unique_prefix();
    let compose = |slice: Option<&[&str]>| {
        let host = Host::new()
            .module(Biller)
            .module(Metered)
            .authorities(["biller"]);
        let host = match slice {
            Some(names) => host.enabled_modules(names.iter().copied()),
            None => host,
        };
        host.authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .relay_source(RelaySource::Log)
            .nats(&url)
            .nats_prefix(&prefix)
    };

    // Split deployments take the replica's snapshot bootstrap in a combined
    // first boot.
    let combined = omale::testing::spawn(compose(None)).await?;
    let db = combined.database_url();
    drop(combined);
    let slice_a = omale::testing::spawn_on(compose(Some(&["biller"])), &db).await?;
    let slice_b = omale::testing::spawn_on(compose(Some(&["metered"])), &db).await?;

    grant_cap(&slice_a.module_ctx::<Biller>("biller"), "alice", 9).await?;
    slice_a.drain().await?;

    let metered = slice_b.module_ctx::<Metered>("metered");
    let mut limit = GrantedLimit::NoGrant;
    for _ in 0..200 {
        limit = metered_limit(&metered, "alice").await?;
        if limit != GrantedLimit::NoGrant {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        limit,
        GrantedLimit::Bounded(9),
        "the module replica in slice B saw the record"
    );
    Ok(())
}

/// A message id the stream already holds is dropped inside its duplicate
/// window.
#[tokio::test]
async fn republished_event_ids_dedup_in_the_stream() -> anyhow::Result<()> {
    let Some(url) = nats_url() else {
        eprintln!("skipping: OMALE_TEST_NATS_URL not set");
        return Ok(());
    };
    let prefix = unique_prefix();

    let _app = omale::testing::spawn(
        Host::new()
            .module(Speaker)
            .entitlement(Open)
            .relay_source(RelaySource::Log)
            .nats(&url)
            .nats_prefix(&prefix),
    )
    .await?;

    let js = async_nats::jetstream::new(async_nats::connect(&url).await?);
    let mut stream = js.get_stream(&prefix).await?;
    let before = stream.info().await?.state.messages;

    let event_id = uuid::Uuid::new_v4();
    let payload = serde_json::to_vec(&serde_json::json!({
        "event_id": event_id,
        "schema_version": 1,
        "correlation_id": null,
        "payload": {"text": "once"},
    }))?;
    for _ in 0..2 {
        let mut headers = async_nats::HeaderMap::new();
        headers.insert(
            async_nats::header::NATS_MESSAGE_ID,
            event_id.to_string().as_str(),
        );
        js.publish_with_headers(
            format!("{prefix}.speaker.conformance.said"),
            headers,
            payload.clone().into(),
        )
        .await?
        .await?;
    }

    let after = stream.info().await?.state.messages;
    assert_eq!(after, before + 1, "the republish deduped in the stream");
    Ok(())
}

async fn stream_messages(url: &str, prefix: &str) -> anyhow::Result<u64> {
    let js = async_nats::jetstream::new(async_nats::connect(url).await?);
    Ok(js.get_stream(prefix).await?.info().await?.state.messages)
}

/// The relay republishing a row it already published (a crash before the
/// checkpoint moved) must not put the event in the stream twice.
#[tokio::test]
async fn a_relay_republish_of_the_same_row_dedups_in_the_stream() -> anyhow::Result<()> {
    let Some(url) = nats_url() else {
        eprintln!("skipping: OMALE_TEST_NATS_URL not set");
        return Ok(());
    };
    let prefix = unique_prefix();
    let app = omale::testing::spawn(
        Host::new()
            .module(Speaker)
            .entitlement(Open)
            .relay_source(RelaySource::Log)
            .nats(&url)
            .nats_prefix(&prefix),
    )
    .await?;
    say(&app.module_ctx::<Speaker>("speaker"), "once").await?;
    app.drain().await?;
    assert_eq!(stream_messages(&url, &prefix).await?, 1);

    let pool = sqlx::PgPool::connect(&app.database_url()).await?;
    sqlx::query("UPDATE omale.relay_checkpoint SET seq = 0 WHERE module = 'speaker'")
        .execute(&pool)
        .await?;
    assert_eq!(
        app.relay_once("speaker").await?,
        1,
        "the row went out again"
    );

    assert_eq!(
        stream_messages(&url, &prefix).await?,
        1,
        "the republish deduped in the stream"
    );
    Ok(())
}

/// A dead-letter replay reuses the event id; inside the stream's duplicate
/// window it must still reach the consumer that failed, not be dropped as a
/// duplicate after its dead letter is gone.
#[tokio::test]
async fn a_dead_letter_replayed_inside_the_duplicate_window_is_delivered() -> anyhow::Result<()> {
    let Some(url) = nats_url() else {
        eprintln!("skipping: OMALE_TEST_NATS_URL not set");
        return Ok(());
    };
    let (picky, broken) = Picky::broken();
    let app = omale::testing::spawn(
        Host::new()
            .module(Pinger::new(Mode::Count))
            .module(picky)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .nats(&url)
            .nats_prefix(unique_prefix()),
    )
    .await?;
    produce_ping(&app.module_ctx::<Pinger>("pinger"), 42).await?;
    app.drain().await?;

    let mut dead = Vec::new();
    for _ in 0..500 {
        dead = app.dead_letters().await?;
        if !dead.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(dead.len(), 1, "picky dead-lettered the ping");

    broken.store(false, std::sync::atomic::Ordering::SeqCst);
    app.replay_dlq(dead[0].id).await?;
    app.drain().await?;

    let picky = app.module_ctx::<Picky>("picky");
    let mut got = Vec::new();
    for _ in 0..250 {
        got = picked(&picky).await?;
        if !got.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(got, vec![42], "the replay reached the healed consumer");
    assert_eq!(seen(&app).await, 1, "the consumer that succeeded dedups");
    Ok(())
}

/// A producer left out of this instance's selection still wires an optional
/// edge over NATS, since another instance can bring its events; without NATS
/// the same selection is unwired.
#[tokio::test]
async fn a_producer_in_another_instance_wires_over_nats() -> anyhow::Result<()> {
    use omale_conformance::optional_wiring::{Payments, People, Reports};
    let Some(url) = nats_url() else {
        eprintln!("skipping: OMALE_TEST_NATS_URL not set");
        return Ok(());
    };
    let app = omale::testing::spawn(
        Host::new()
            .module(Payments)
            .module(People)
            .module(Reports)
            .enabled_modules(["reports", "people"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .nats(&url)
            .nats_prefix(unique_prefix()),
    )
    .await?;
    let (_, body) = app
        .req("GET", "/reports/wired", Some("alice"), None)
        .await?;
    assert_eq!(body, serde_json::json!({"paid": true, "joined": true}));
    let (s, _) = app
        .req("GET", "/reports/revenue", Some("alice"), None)
        .await?;
    assert_eq!(s, 200);
    assert!(app.run_schedule("reports", "sync-revenue").await.is_ok());
    Ok(())
}

/// Trace context crosses the wire: the consuming side's delivery span is a
/// child of the producer span.
#[tokio::test]
async fn trace_context_crosses_the_wire() -> anyhow::Result<()> {
    let Some(url) = nats_url() else {
        eprintln!("skipping: OMALE_TEST_NATS_URL not set");
        return Ok(());
    };
    let app = omale::testing::spawn(
        Host::new()
            .module(Pinger::new(Mode::Count))
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .relay_source(RelaySource::Log)
            .nats(&url)
            .nats_prefix(unique_prefix()),
    )
    .await?;
    let capture = omale::testing::capture_traces();

    let mc = app.module_ctx::<Pinger>("pinger");
    tracing::Instrument::instrument(produce_ping(&mc, 1), tracing::info_span!("caller")).await?;
    app.drain().await?;
    let mut consumer = None;
    for _ in 0..200 {
        consumer = capture.spans().into_iter().find(|s| s.kind == "consumer");
        if consumer.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let consumer = consumer
        .unwrap_or_else(|| panic!("a delivery span over the wire in {:#?}", capture.spans()));
    let spans = capture.spans();
    let find = |prefix: &str| {
        spans
            .iter()
            .find(|s| s.name.starts_with(prefix))
            .unwrap_or_else(|| panic!("a '{prefix}' span in {spans:#?}"))
            .clone()
    };
    let (publish, send) = (find("publish "), find("send "));
    assert_eq!(send.kind, "producer");
    assert_eq!(
        send.attributes.get("messaging.system").map(String::as_str),
        Some("nats")
    );
    assert_eq!(
        send.parent_span_id.as_deref(),
        Some(publish.span_id.as_str())
    );
    assert_eq!(consumer.trace_id, publish.trace_id);
    assert_eq!(consumer.parent_span_id, Some(send.span_id));
    Ok(())
}

/// Panics on ping 2; the module is listed before the pinger, whose own
/// consumer must still receive every ping off the same edge.
struct Panicker;

#[async_trait::async_trait]
impl omale::Consumes<omale_conformance::Ping> for Panicker {
    async fn handle(
        &self,
        ev: omale_conformance::Ping,
        _tx: &mut omale::ModuleTx<'_, Self>,
    ) -> anyhow::Result<omale::Ack> {
        assert_ne!(ev.n, 2, "boom on ping 2");
        Ok(omale::Ack::Done)
    }
}

impl omale::Module for Panicker {
    type Config = ();
    fn name(&self) -> &'static str {
        "panicker"
    }
    omale::contract! {
        consumes: [omale_conformance::Ping],
    }
}

#[tokio::test]
async fn a_panicking_consumer_is_dead_lettered_off_the_wire() -> anyhow::Result<()> {
    let Some(url) = nats_url() else {
        eprintln!("skipping: OMALE_TEST_NATS_URL not set");
        return Ok(());
    };
    let app = omale::testing::spawn(
        Host::new()
            .module(Panicker)
            .module(Pinger::new(Mode::Count))
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .relay_source(RelaySource::Log)
            .nats(&url)
            .nats_prefix(unique_prefix()),
    )
    .await?;

    let mc = app.module_ctx::<Pinger>("pinger");
    for n in 1..=4 {
        produce_ping(&mc, n).await?;
    }
    app.drain().await?;
    let mut applied = 0;
    for _ in 0..300 {
        applied = seen(&app).await;
        if applied == 4 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(applied, 4, "the edge kept delivering after the panic");
    let dead = app.dead_letters().await?;
    assert_eq!(dead.len(), 1, "{dead:?}");
    assert_eq!(dead[0].module, "panicker");
    assert!(dead[0].error.contains("boom on ping 2"), "{dead:?}");
    Ok(())
}
