//! Needs the test Postgres on :5433.

use axum::body::Body;
use http_body_util::BodyExt;
use omale::{contract, Ack, Consumes, Event, Module, ModuleCtx, ModuleTx, Produces};
use tower::ServiceExt;

// A module that produces + consumes an event and always fails, to populate
// the DLQ for the console to show.
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
struct Boom {
    n: i64,
}
impl Event for Boom {
    const NAME: &'static str = "debug.boom";
}

struct Boomer;
impl Produces<Boom> for Boomer {}
#[async_trait::async_trait]
impl Consumes<Boom> for Boomer {
    async fn handle(&self, _ev: Boom, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        anyhow::bail!("always fails")
    }
}
#[async_trait::async_trait]
impl Module for Boomer {
    type Config = ();
    fn name(&self) -> &'static str {
        "boomer"
    }
    contract! {
        produces: [Boom],
        consumes: [Boom],
    }
}

async fn get(router: &axum::Router, path: &str) -> (u16, String) {
    let resp = router
        .clone()
        .oneshot(axum::http::Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn get_json(router: &axum::Router, path: &str) -> (u16, serde_json::Value) {
    let (status, body) = get(router, path).await;
    let v = serde_json::from_str(&body)
        .unwrap_or_else(|e| panic!("{path} did not return JSON ({e}): {body}"));
    (status, v)
}

#[tokio::test]
async fn console_serves_the_spa_and_its_json_apis() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        omale::Host::new()
            .module(Boomer)
            .authenticator(omale::DevAuthenticator::default())
            .entitlement(omale::Open),
    )
    .await?;

    // Produce a Boom and deliver it → the consumer fails → DLQ.
    let mc: ModuleCtx<Boomer> = app.module_ctx("boomer");
    app.deliver("boomer", &Boom { n: 1 }).await?;
    let _ = mc; // silence unused if deliver path changes

    let router = omale_debug::console(app.debug_source());

    assert_console_page(&router).await;
    assert_overview_and_contracts(&router).await;

    // Delivery status lives on the outbox event, not on an inbox page (see
    // an_outbox_event_resolves_its_deliveries).
    let (s, _) = get(&router, "/_debug/api/inbox").await;
    assert_eq!(s, 404);

    let (id, event_id) = assert_dead_letter_replays(&router).await;

    // Still-failing consumer → it dead-letters again after redelivery.
    app.drain().await?;
    let (_, v) = get_json(&router, "/_debug/api/dlq").await;
    let again = v
        .as_array()
        .and_then(|a| a.first())
        .expect("re-dead-lettered");
    assert_eq!(again["event_id"], event_id.as_str(), "same event id");

    // Replaying a cleared id is a 404, not a silent success.
    assert_eq!(replay(&router, id).await, 404);

    Ok(())
}

/// The SPA shell and its bundled assets.
#[cfg(feature = "ui")]
async fn assert_console_page(router: &axum::Router) {
    let (s, body) = get(router, "/_debug").await;
    assert_eq!(s, 200);
    assert!(
        body.contains("/_debug/assets/app.js"),
        "shell loads the app bundle"
    );
    let (s, js) = get(router, "/_debug/assets/app.js").await;
    assert_eq!(s, 200);
    assert!(!js.is_empty(), "bundle is embedded");
    let (s, css) = get(router, "/_debug/assets/app.css").await;
    assert_eq!(s, 200);
    assert!(!css.is_empty(), "styles are embedded");
}

/// Without the UI build the page says how to get it; the JSON APIs still work.
#[cfg(not(feature = "ui"))]
async fn assert_console_page(router: &axum::Router) {
    let (s, body) = get(router, "/_debug").await;
    assert_eq!(s, 200);
    assert!(body.contains("feature <code>ui</code>"), "{body}");
    assert!(!body.contains("/_debug/assets/app.js"), "{body}");
    for asset in ["/_debug/assets/app.js", "/_debug/assets/app.css"] {
        assert_eq!(get(router, asset).await.0, 404, "{asset}");
    }
}

async fn assert_overview_and_contracts(router: &axum::Router) {
    let (s, v) = get_json(router, "/_debug/api/overview").await;
    assert_eq!(s, 200);
    let modules = v["modules"].as_array().expect("modules array");
    assert!(
        modules.iter().any(|m| m["module"] == "boomer"),
        "overview lists modules: {v}"
    );
    assert_eq!(v["dlq"], 1, "overview counts the dead letter: {v}");

    let (s, v) = get_json(router, "/_debug/api/contracts").await;
    assert_eq!(s, 200);
    let boomer = v
        .as_array()
        .and_then(|a| a.iter().find(|c| c["module"] == "boomer"))
        .expect("boomer contract");
    assert!(
        boomer["produces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == "debug.boom"),
        "contract shows the subject: {v}"
    );
    assert!(
        boomer["schemas"]["debug.boom"]["properties"]["n"].is_object(),
        "contract carries the event's JSON schema (payload prefill): {v}"
    );
    assert_eq!(
        boomer["unwired"],
        serde_json::json!([]),
        "boomer reads its own event — wired; the list is always present: {v}"
    );
}

/// DLQ: the failed event with error + payload, then replay clears it and
/// re-stages it. Returns the cleared row id and the event id.
async fn assert_dead_letter_replays(router: &axum::Router) -> (i64, String) {
    let (s, v) = get_json(router, "/_debug/api/dlq").await;
    assert_eq!(s, 200);
    let row = v
        .as_array()
        .and_then(|a| a.first())
        .expect("one dead letter");
    assert!(
        row["error"].as_str().unwrap().contains("always fails"),
        "DLQ shows the failure: {v}"
    );
    assert_eq!(row["payload"]["n"], 1, "DLQ carries the payload: {v}");

    let id = row["id"].as_i64().unwrap();
    let event_id = row["event_id"].as_str().unwrap().to_string();
    assert_eq!(row["source"], "boomer", "DLQ records the producer: {v}");
    assert_eq!(replay(router, id).await, 200);
    let (_, v) = get_json(router, "/_debug/api/dlq").await;
    assert_eq!(v.as_array().unwrap().len(), 0, "replay cleared the row");

    // Replay re-staged the event — same id, relative subject — into the
    // producing module's outbox and flows through the real pipeline again.
    let (_, outbox) = get_json(router, "/_debug/api/outbox").await;
    let staged = outbox
        .as_array()
        .and_then(|a| a.iter().find(|r| r["event_id"] == event_id.as_str()))
        .expect("replayed event staged in the producer outbox");
    assert_eq!(staged["subject"], "debug.boom", "subject stored relative");
    (id, event_id)
}

async fn replay(router: &axum::Router, id: i64) -> u16 {
    let resp = router
        .clone()
        .oneshot(
            axum::http::Request::post(format!("/_debug/api/dlq/replay/{id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    resp.status().as_u16()
}

async fn post_json(
    router: &axum::Router,
    path: &str,
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    let resp = router
        .clone()
        .oneshot(
            axum::http::Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, v)
}

#[tokio::test]
async fn injecting_an_event_stages_it_through_the_real_pipeline() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        omale::Host::new()
            .module(Boomer)
            .authenticator(omale::DevAuthenticator::default())
            .entitlement(omale::Open),
    )
    .await?;
    let router = omale_debug::console(app.debug_source());

    // Inject as the producing module: the event lands in ITS outbox and then
    // flows through the real relay → inbox pipeline.
    let (s, v) = post_json(
        &router,
        "/_debug/api/inject",
        serde_json::json!({ "module": "boomer", "subject": "debug.boom", "payload": { "n": 7 } }),
    )
    .await;
    assert_eq!(s, 200, "inject accepted: {v}");
    assert!(
        v["event_id"].is_string(),
        "returns the staged event id: {v}"
    );

    let (_, outbox) = get_json(&router, "/_debug/api/outbox").await;
    let staged = outbox
        .as_array()
        .and_then(|a| a.iter().find(|r| r["payload"]["n"] == 7))
        .expect("injected event visible in the outbox");
    assert_eq!(staged["subject"], "debug.boom");

    // Relay it: the always-failing consumer sends it to the DLQ — the "what
    // happens if this event is sent" answer, end to end.
    app.drain().await?;
    let (_, dlq) = get_json(&router, "/_debug/api/dlq").await;
    assert!(
        dlq.as_array()
            .unwrap()
            .iter()
            .any(|r| r["payload"]["n"] == 7),
        "injected event reached the consumer and dead-lettered: {dlq}"
    );

    // Provenance holds even here: a subject the module does not declare
    // producing is refused.
    let (s, _) = post_json(
        &router,
        "/_debug/api/inject",
        serde_json::json!({ "module": "boomer", "subject": "not.declared", "payload": {} }),
    )
    .await;
    assert_eq!(s, 400, "undeclared subject refused");

    Ok(())
}

// A module whose consumer succeeds — for inspecting delivered events.
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
struct Note {
    text: String,
}
impl Event for Note {
    const NAME: &'static str = "debug.note";
}
struct Echo;
impl Produces<Note> for Echo {}
#[async_trait::async_trait]
impl Consumes<Note> for Echo {
    async fn handle(&self, _ev: Note, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        Ok(Ack::Done)
    }
}
#[async_trait::async_trait]
impl Module for Echo {
    type Config = ();
    fn name(&self) -> &'static str {
        "echo"
    }
    contract! {
        produces: [Note],
        consumes: [Note],
    }
}

#[tokio::test]
async fn an_outbox_event_resolves_its_deliveries() -> anyhow::Result<()> {
    // Log source: published rows stay in the outbox.
    let app = omale::testing::spawn(
        omale::Host::new()
            .module(Echo)
            .authenticator(omale::DevAuthenticator::default())
            .entitlement(omale::Open)
            .relay_source(omale::RelaySource::Log),
    )
    .await?;
    let mc: ModuleCtx<Echo> = app.module_ctx("echo");
    let mut tx = mc.tx().await?;
    omale::enqueue(
        &mut tx,
        &Note {
            text: "hi".to_string(),
        },
    )
    .await?;
    tx.commit().await?;
    app.drain().await?;

    let router = omale_debug::console(app.debug_source());

    // The retained outbox row is marked relayed, not pending.
    let (_, outbox) = get_json(&router, "/_debug/api/outbox").await;
    let staged = outbox
        .as_array()
        .and_then(|a| a.first())
        .expect("log retains the row");
    assert_eq!(staged["relayed"], true, "checkpoint passed it: {outbox}");

    // Its per-consumer fate: who acknowledged it, and how.
    let event_id = staged["event_id"].as_str().unwrap();
    let (s, v) = get_json(&router, &format!("/_debug/api/event/{event_id}")).await;
    assert_eq!(s, 200);
    let deliveries = v["deliveries"].as_array().expect("deliveries array");
    assert_eq!(deliveries.len(), 1, "one consumer saw it: {v}");
    assert_eq!(deliveries[0]["module"], "echo");
    assert_eq!(deliveries[0]["status"], "done");
    assert!(deliveries[0]["seen_at"].is_string());
    assert_eq!(v["dlq"].as_array().map(Vec::len), Some(0), "{v}");
    Ok(())
}

// An event-sourced module, to populate `_omale_events` for the inspector.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum TallyEvent {
    Bumped { n: i64 },
}

#[derive(Default)]
struct Tally;
impl omale_es::Aggregate for Tally {
    type Event = TallyEvent;
    const KIND: &'static str = "tally";
    fn fold(&mut self, _ev: &TallyEvent) {}
}

struct Ledgerish;
#[async_trait::async_trait]
impl Module for Ledgerish {
    type Config = ();
    fn name(&self) -> &'static str {
        "ledgerish"
    }
    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &omale::AppCtx) -> anyhow::Result<()> {
        omale_es::provision(mc).await
    }
}

async fn bump(mc: &ModuleCtx<Ledgerish>, stream: &str, from: i64, n: i64) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    omale_es::append::<Tally, _>(
        &mut tx,
        &omale_es::StreamId(stream.to_string()),
        from,
        &[TallyEvent::Bumped { n }],
    )
    .await?;
    tx.commit().await
}

#[tokio::test]
async fn event_store_streams_and_events_are_inspectable() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        omale::Host::new()
            .module(Ledgerish)
            .module(Boomer) // has no event store — must not break the api
            .authenticator(omale::DevAuthenticator::default())
            .entitlement(omale::Open),
    )
    .await?;
    let mc: ModuleCtx<Ledgerish> = app.module_ctx("ledgerish");
    bump(&mc, "t/alice", 0, 1).await?;
    bump(&mc, "t/alice", 1, 2).await?;
    bump(&mc, "t/bob", 0, 7).await?;

    let router = omale_debug::console(app.debug_source());

    // Stream summaries, only for modules that actually have an event store.
    let (s, es) = get_json(&router, "/_debug/api/es").await;
    assert_eq!(s, 200);
    let modules = es.as_array().unwrap();
    assert_eq!(modules.len(), 1, "boomer has no event store: {es}");
    assert_eq!(modules[0]["module"], "ledgerish");
    let streams = modules[0]["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 2);
    let alice = streams
        .iter()
        .find(|st| st["stream_id"] == "t/alice")
        .expect("t/alice stream listed");
    assert_eq!(alice["kind"], "tally");
    assert_eq!(alice["events"], 2);
    assert_eq!(alice["last_version"], 2);

    // One stream's events, oldest first, payloads verbatim.
    let (s, events) = get_json(&router, "/_debug/api/es/ledgerish/stream?id=t/alice").await;
    assert_eq!(s, 200);
    let events = events.as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["version"], 1);
    assert_eq!(events[0]["payload"]["Bumped"]["n"], 1);
    assert_eq!(events[1]["payload"]["Bumped"]["n"], 2);
    assert!(events[0]["recorded_at"].is_string());

    // Unknown module → empty, not an error.
    let (s, none) = get_json(&router, "/_debug/api/es/ghost/stream?id=x").await;
    assert_eq!(s, 200);
    assert_eq!(none.as_array().unwrap().len(), 0);
    Ok(())
}
