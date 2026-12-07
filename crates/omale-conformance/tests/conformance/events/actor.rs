//! The host stamps the request's subject onto every event its transactions
//! stage, and deliveries carry it on: an audit of a reaction chain still
//! names who started it. Module code never sets the actor.

use omale::{
    contract, enqueue, post, Ack, ApiRouter, AppCtx, Consumes, DevAuthenticator, Event, Host,
    Module, ModuleCtx, ModuleTx, Open, Produces,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct Noted {
    text: String,
}
impl Event for Noted {
    const SUBJECT: &'static str = "conformance.noted";
}

/// Staged by the `Noted` consumer — the second hop of a reaction chain.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct Echoed {
    text: String,
}
impl Event for Echoed {
    const SUBJECT: &'static str = "conformance.echoed";
}

struct Scribe;

impl Produces<Noted> for Scribe {}
impl Produces<Echoed> for Scribe {}

async fn note(mc: &ModuleCtx<Scribe>, text: &str) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    enqueue(
        &mut tx,
        &Noted {
            text: text.to_string(),
        },
    )
    .await?;
    tx.commit().await
}

async fn record(tx: &mut ModuleTx<'_, Scribe>, hop: &str, text: &str) -> anyhow::Result<()> {
    let actor = tx.actor().cloned();
    sqlx::query("INSERT INTO seen (hop, text, actor, operator) VALUES ($1, $2, $3, $4)")
        .bind(hop)
        .bind(text)
        .bind(actor.as_ref().map(|a| a.id.0.clone()))
        .bind(actor.is_some_and(|a| a.operator))
        .execute(tx.conn())
        .await?;
    Ok(())
}

#[async_trait::async_trait]
impl Consumes<Noted> for Scribe {
    async fn handle(&self, ev: Noted, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        record(tx, "noted", &ev.text).await?;
        enqueue(tx, &Echoed { text: ev.text }).await?;
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Consumes<Echoed> for Scribe {
    async fn handle(&self, ev: Echoed, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        record(tx, "echoed", &ev.text).await?;
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Module for Scribe {
    type Config = ();
    fn name(&self) -> &'static str {
        "scribe"
    }

    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        let (a, b, c) = (mc.clone(), mc.clone(), mc.clone());
        Some(
            ApiRouter::new()
                .api_route(
                    "/note",
                    post(move || {
                        let mc = a.clone();
                        async move {
                            note(&mc, "direct").await.map_err(|e| e.to_string())?;
                            Ok::<_, String>("ok")
                        }
                    }),
                )
                .api_route(
                    "/note-spawned",
                    post(move || {
                        let mc = b.clone();
                        async move {
                            omale::spawn(async move { note(&mc, "spawned").await })
                                .await
                                .map_err(|e| e.to_string())?
                                .map_err(|e| e.to_string())?;
                            Ok::<_, String>("ok")
                        }
                    }),
                )
                .api_route(
                    "/note-blocking",
                    post(move || {
                        let mc = c.clone();
                        async move {
                            let handle = tokio::runtime::Handle::current();
                            omale::spawn_blocking(move || handle.block_on(note(&mc, "blocking")))
                                .await
                                .map_err(|e| e.to_string())?
                                .map_err(|e| e.to_string())?;
                            Ok::<_, String>("ok")
                        }
                    }),
                ),
        )
    }

    async fn start(&self, mc: &ModuleCtx<Self>, _ctx: &AppCtx) -> anyhow::Result<()> {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS seen \
             (hop TEXT NOT NULL, text TEXT NOT NULL, actor TEXT, operator BOOLEAN NOT NULL)",
        )
        .execute(mc.pool())
        .await?;
        Ok(())
    }

    contract! {
        produces: [Noted, Echoed],
        consumes: [Noted, Echoed],
    }
}

async fn app() -> anyhow::Result<omale::testing::TestApp> {
    omale::testing::spawn(
        Host::new()
            .module(Scribe)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await
}

type Row = (String, String, Option<String>, bool);

async fn seen(mc: &ModuleCtx<Scribe>) -> anyhow::Result<Vec<Row>> {
    Ok(
        sqlx::query_as("SELECT hop, text, actor, operator FROM seen ORDER BY hop, text")
            .fetch_all(mc.pool())
            .await?,
    )
}

async fn staged_actors(mc: &ModuleCtx<Scribe>) -> anyhow::Result<Vec<(Option<String>, bool)>> {
    Ok(
        sqlx::query_as("SELECT actor, actor_operator FROM _omale_outbox ORDER BY seq")
            .fetch_all(mc.pool())
            .await?,
    )
}

/// The request's subject lands on the outbox row, and every hop of the
/// reaction chain sees — and re-stamps — the same actor.
#[tokio::test]
async fn a_request_stamps_its_subject_through_the_reaction_chain() -> anyhow::Result<()> {
    let app = app().await?;
    let mc = app.module_ctx::<Scribe>("scribe");
    let (status, _) = app.req("POST", "/scribe/note", Some("alice"), None).await?;
    assert!(status.is_success(), "{status}");

    assert_eq!(staged_actors(&mc).await?, [(Some("alice".into()), false)]);
    app.drain().await?;
    assert_eq!(
        seen(&mc).await?,
        [
            (
                "echoed".into(),
                "direct".into(),
                Some("alice".into()),
                false
            ),
            ("noted".into(), "direct".into(), Some("alice".into()), false),
        ]
    );
    Ok(())
}

/// The operator marking travels too: an operator acting on someone else's
/// behalf is named as the operator.
#[tokio::test]
async fn an_operator_actor_is_marked() -> anyhow::Result<()> {
    let app = app().await?;
    let mc = app.module_ctx::<Scribe>("scribe");
    let headers = [("x-debug-subject", "root"), ("x-debug-operator", "true")];
    let (status, _) = app
        .req_headers("POST", "/scribe/note", &headers, None)
        .await?;
    assert!(status.is_success(), "{status}");
    assert_eq!(staged_actors(&mc).await?, [(Some("root".into()), true)]);
    Ok(())
}

/// `omale::spawn` carries the request actor, like the tracing span.
#[tokio::test]
async fn spawned_request_work_keeps_the_actor() -> anyhow::Result<()> {
    let app = app().await?;
    let mc = app.module_ctx::<Scribe>("scribe");
    let (status, _) = app
        .req("POST", "/scribe/note-spawned", Some("bob"), None)
        .await?;
    assert!(status.is_success(), "{status}");
    assert_eq!(staged_actors(&mc).await?, [(Some("bob".into()), false)]);
    Ok(())
}

/// `omale::spawn_blocking` carries the request actor onto the blocking
/// thread, which is not a task.
#[tokio::test]
async fn blocking_request_work_keeps_the_actor() -> anyhow::Result<()> {
    let app = app().await?;
    let mc = app.module_ctx::<Scribe>("scribe");
    let (status, _) = app
        .req("POST", "/scribe/note-blocking", Some("carol"), None)
        .await?;
    assert!(status.is_success(), "{status}");
    assert_eq!(staged_actors(&mc).await?, [(Some("carol".into()), false)]);
    Ok(())
}

/// Outside a request nobody is the cause: no actor staged, none delivered —
/// and a delivery never borrows the delivering task's context.
#[tokio::test]
async fn work_outside_a_request_stages_no_actor() -> anyhow::Result<()> {
    let app = app().await?;
    let mc = app.module_ctx::<Scribe>("scribe");
    note(&mc, "background").await?;
    assert_eq!(staged_actors(&mc).await?, [(None, false)]);
    app.drain().await?;
    assert_eq!(
        seen(&mc).await?,
        [
            ("echoed".into(), "background".into(), None, false),
            ("noted".into(), "background".into(), None, false),
        ]
    );
    Ok(())
}
