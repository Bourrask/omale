//! A request, the events it stages and every reaction they cause are one
//! trace, carried on the envelope; spans name route templates, never raw
//! paths.

use omale::testing::CapturedSpan;
use omale::{
    contract, enqueue, org_scoped, post, Ack, ApiRouter, AppCtx, Consumes, DevAuthenticator, Event,
    Host, Module, ModuleCtx, ModuleTx, Open, OrgScope, Produces,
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

/// Staged by the `Noted` consumer — the second hop.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct Echoed {
    text: String,
}
impl Event for Echoed {
    const SUBJECT: &'static str = "conformance.echoed";
}

/// Its consumer always fails: retried, then dead-lettered.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct Doomed {}
impl Event for Doomed {
    const SUBJECT: &'static str = "conformance.doomed";
}

struct Tracer;

impl Produces<Noted> for Tracer {}
impl Produces<Echoed> for Tracer {}
impl Produces<Doomed> for Tracer {}

#[async_trait::async_trait]
impl Consumes<Noted> for Tracer {
    async fn handle(&self, ev: Noted, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        enqueue(tx, &Echoed { text: ev.text }).await?;
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Consumes<Echoed> for Tracer {
    async fn handle(&self, _: Echoed, _: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Consumes<Doomed> for Tracer {
    async fn handle(&self, _: Doomed, _: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        anyhow::bail!("doomed")
    }
}

async fn stage<E: Event>(mc: &ModuleCtx<Tracer>, ev: &E) -> anyhow::Result<()>
where
    Tracer: Produces<E>,
{
    let mut tx = mc.tx().await?;
    enqueue(&mut tx, ev).await?;
    tx.commit().await
}

#[async_trait::async_trait]
impl Module for Tracer {
    type Config = ();
    fn name(&self) -> &'static str {
        "tracer"
    }

    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        let (a, b) = (mc.clone(), mc.clone());
        Some(
            ApiRouter::new()
                .merge(org_scoped(ApiRouter::new().api_route(
                    "/note",
                    post(move |scope: OrgScope| {
                        let mc = a.clone();
                        async move {
                            let mut tx = scope.tx(&mc).await.map_err(|e| e.to_string())?;
                            enqueue(&mut tx, &Noted { text: "hi".into() })
                                .await
                                .map_err(|e| e.to_string())?;
                            tx.commit().await.map_err(|e| e.to_string())?;
                            Ok::<_, String>("ok")
                        }
                    }),
                )))
                .api_route(
                    "/doom",
                    post(move || {
                        let mc = b.clone();
                        async move {
                            stage(&mc, &Doomed {}).await.map_err(|e| e.to_string())?;
                            Ok::<_, String>("ok")
                        }
                    }),
                ),
        )
    }

    contract! {
        produces: [Noted, Echoed, Doomed],
        consumes: [Noted, Echoed, Doomed],
    }
}

async fn app() -> anyhow::Result<omale::testing::TestApp> {
    omale::testing::spawn(
        Host::new()
            .module(Tracer)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await
}

fn one(spans: &[CapturedSpan], name: &str) -> CapturedSpan {
    let found: Vec<_> = spans.iter().filter(|s| s.name == name).collect();
    assert_eq!(
        found.len(),
        1,
        "exactly one span named '{name}' in {:#?}",
        spans.iter().map(|s| &s.name).collect::<Vec<_>>()
    );
    found[0].clone()
}

fn attr<'a>(s: &'a CapturedSpan, key: &str) -> &'a str {
    s.attributes
        .get(key)
        .unwrap_or_else(|| panic!("span '{}' has no '{key}': {:?}", s.name, s.attributes))
}

/// Each span is the child of the one that caused it, across reactions.
#[tokio::test]
async fn a_request_and_its_reaction_chain_are_one_trace() -> anyhow::Result<()> {
    let app = app().await?;
    app.seed_membership("acme", "alice", "member").await?;
    let capture = omale::testing::capture_traces();

    let (status, _) = app
        .req("POST", "/tracer/orgs/acme/note", Some("alice"), None)
        .await?;
    assert!(status.is_success(), "{status}");
    app.drain().await?;

    let spans = capture.spans();
    let server = one(&spans, "POST /tracer/orgs/{org_id}/note");
    let published = one(&spans, "publish conformance.noted");
    let noted = one(&spans, "process tracer.conformance.noted");
    let echo_published = one(&spans, "publish conformance.echoed");
    let echoed = one(&spans, "process tracer.conformance.echoed");

    assert_eq!(server.kind, "server");
    assert_eq!(server.parent_span_id, None);
    assert_eq!(attr(&server, "http.route"), "/tracer/orgs/{org_id}/note");
    assert_eq!(attr(&server, "http.request.method"), "POST");
    assert_eq!(attr(&server, "http.response.status_code"), "200");
    assert_eq!(attr(&server, "omale.listener"), "app");
    assert_eq!(attr(&server, "omale.module"), "tracer");
    assert_eq!(attr(&server, "omale.org"), "acme");
    assert_eq!(attr(&server, "user.id"), "alice");

    assert_eq!(published.kind, "producer");
    assert_eq!(noted.kind, "consumer");
    assert_eq!(attr(&noted, "omale.module"), "tracer");
    assert_eq!(attr(&noted, "omale.org"), "acme");
    assert_eq!(attr(&noted, "omale.outcome"), "done");

    // The request's transaction: a database client span under the request.
    let tx = spans
        .iter()
        .find(|s| {
            s.name == "transaction tracer"
                && s.parent_span_id.as_deref() == Some(server.span_id.as_str())
        })
        .expect("the request transaction span");
    assert_eq!(tx.kind, "client");
    assert_eq!(attr(tx, "db.system.name"), "postgresql");
    assert_eq!(attr(tx, "omale.outcome"), "commit");
    assert_eq!(attr(&published, "omale.module"), "tracer");

    for (child, parent) in [
        (&published, &server),
        (&noted, &published),
        (&echo_published, &noted),
        (&echoed, &echo_published),
    ] {
        assert_eq!(
            child.trace_id, server.trace_id,
            "{} in the trace",
            child.name
        );
        assert_eq!(
            child.parent_span_id.as_deref(),
            Some(parent.span_id.as_str()),
            "{} is a child of {}",
            child.name,
            parent.name
        );
    }
    Ok(())
}

/// A caller's `traceparent` header continues its trace.
#[tokio::test]
async fn an_incoming_traceparent_continues_the_callers_trace() -> anyhow::Result<()> {
    let app = app().await?;
    let capture = omale::testing::capture_traces();
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";
    let parent = "00f067aa0ba902b7";
    let traceparent = format!("00-{trace}-{parent}-01");

    let (status, _) = app
        .req_headers(
            "POST",
            "/tracer/doom",
            &[("x-debug-subject", "alice"), ("traceparent", &traceparent)],
            None,
        )
        .await?;
    assert!(status.is_success(), "{status}");

    let server = one(&capture.spans(), "POST /tracer/doom");
    assert_eq!(server.trace_id, trace);
    assert_eq!(server.parent_span_id.as_deref(), Some(parent));
    Ok(())
}

/// The DLQ row keeps the trace context, and a replay continues the same
/// trace.
#[tokio::test]
async fn a_dead_letter_keeps_the_trace() -> anyhow::Result<()> {
    let app = app().await?;
    let capture = omale::testing::capture_traces();

    let (status, _) = app.req("POST", "/tracer/doom", Some("alice"), None).await?;
    assert!(status.is_success(), "{status}");
    app.drain().await?;

    let spans = capture.spans();
    let published = one(&spans, "publish conformance.doomed");
    let delivery = one(&spans, "process tracer.conformance.doomed");
    assert!(delivery.error, "a dead letter is an error span");
    assert_eq!(attr(&delivery, "omale.outcome"), "dead_lettered");
    assert_eq!(attr(&delivery, "omale.attempts"), "3");

    let owner = sqlx::PgPool::connect(&app.database_url()).await?;
    let (stored,): (Option<String>,) =
        sqlx::query_as("SELECT traceparent FROM omale.dlq WHERE subject = $1")
            .bind("tracer.conformance.doomed")
            .fetch_one(&owner)
            .await?;
    assert_eq!(
        stored,
        Some(format!(
            "00-{}-{}-01",
            published.trace_id, published.span_id
        ))
    );
    Ok(())
}

/// Without an OpenTelemetry layer no trace context is staged.
#[tokio::test]
async fn untraced_work_stages_no_trace_context() -> anyhow::Result<()> {
    let app = app().await?;
    let mc = app.module_ctx::<Tracer>("tracer");
    let (status, _) = app.req("POST", "/tracer/doom", Some("alice"), None).await?;
    assert!(status.is_success(), "{status}");
    let staged: Vec<(Option<String>,)> =
        sqlx::query_as("SELECT traceparent FROM _omale_outbox ORDER BY seq")
            .fetch_all(mc.pool())
            .await?;
    assert_eq!(staged, [(None,)]);
    Ok(())
}

/// An outbound call: a client span naming the peer, its `traceparent` handed
/// to the request, no query string recorded, and a 5xx answer an error span.
#[tokio::test]
async fn an_outbound_http_call_is_a_client_span_that_propagates() -> anyhow::Result<()> {
    let capture = omale::testing::capture_traces();
    let mut sent = None;
    let status = omale::telemetry::http_call(
        "registry",
        "GET",
        "https://registry.example/v1/search?q=someone@example.com",
        |traceparent| {
            sent = traceparent;
            async { Ok::<_, std::convert::Infallible>(503u16) }
        },
        |s| *s,
    )
    .await?;
    assert_eq!(status, 503);

    let span = one(&capture.spans(), "GET registry");
    assert_eq!(span.kind, "client");
    assert!(span.error, "a 5xx answer is an error span");
    assert_eq!(attr(&span, "service.peer.name"), "registry");
    assert_eq!(attr(&span, "server.address"), "registry.example");
    assert_eq!(attr(&span, "server.port"), "443");
    assert_eq!(attr(&span, "url.path"), "/v1/search");
    assert_eq!(attr(&span, "http.response.status_code"), "503");
    assert!(
        !span.attributes.values().any(|v| v.contains("someone")),
        "no query string: {:?}",
        span.attributes
    );
    assert_eq!(
        sent,
        Some(format!("00-{}-{}-01", span.trace_id, span.span_id)),
        "the peer receives this span as its parent"
    );
    Ok(())
}
