//! `/metrics` is served on the operator listener only, outside the auth
//! chain since a scraper carries no session. HTTP metrics use route
//! templates, never raw paths: callers cannot grow the series count.

use std::time::{Duration, SystemTime};

use omale::metrics::{Counter, CounterVec, Gauge, Histogram, MetricKind};
use omale::{
    contract, get, Ack, ApiRouter, AppCtx, Consumes, DevAuthenticator, Host, Module, ModuleCtx,
    ModuleTx, Necessity, Open, Schedule,
};
use omale_conformance::{produce_ping, Mode, Pinger, Said};

/// A module exercising the module-facing metrics API: counters, labelled
/// counters, gauges, a histogram and a scrape-time collector; a failing
/// schedule; and an Optional edge nobody produces.
struct Gauged;

#[derive(Clone)]
struct Handles {
    hits: Counter,
    by_kind: CounterVec,
    latency: Histogram,
}

#[async_trait::async_trait]
impl Consumes<Said> for Gauged {
    const NECESSITY: Necessity = Necessity::Optional;
    async fn handle(&self, _ev: Said, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Module for Gauged {
    type Config = ();
    fn name(&self) -> &'static str {
        "gauged"
    }

    contract! {
        consumes: [Said],
    }

    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        let m = mc.metrics();
        let handles = Handles {
            hits: m.counter("hits", "Item reads"),
            by_kind: m.counter_vec("reads_by_kind", "Item reads by kind", &["kind"]),
            latency: m.histogram("lookup_seconds", "Lookup time", &[0.01, 0.1, 1.0]),
        };
        // Registering the same metric again hands back the same series.
        m.counter("hits", "Item reads").inc_by(0);
        let queue: Gauge = m.gauge("queue_depth", "Items waiting");
        m.on_collect(move || {
            let queue = queue.clone();
            async move {
                queue.set(7.0);
                Ok(())
            }
        });
        Some(
            ApiRouter::new().api_route(
                "/items/{id}",
                get(
                    |axum::Extension(h): axum::Extension<Handles>,
                     axum::extract::Path(id): axum::extract::Path<String>| async move {
                        h.hits.inc();
                        h.by_kind.with(&["plain"]).inc();
                        h.latency.observe(0.05);
                        axum::Json(serde_json::json!({ "id": id }))
                    },
                )
                .layer(axum::Extension(handles)),
            ),
        )
    }

    fn schedules(&self) -> Vec<Schedule<Self>> {
        vec![Schedule::every(
            "flaky",
            Duration::from_secs(3600),
            |_mc, _ctx| async move { anyhow::bail!("no luck") },
        )]
    }
}

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Gauged)
        .module(Pinger::new(Mode::AlwaysFail))
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

async fn scrape(app: &omale::testing::TestApp, token: Option<&str>) -> (u16, String, String) {
    let bearer = token.map(|t| format!("Bearer {t}"));
    let headers: Vec<(&str, &str)> = bearer
        .as_deref()
        .map(|b| vec![("authorization", b)])
        .unwrap_or_default();
    let (status, headers, body) = app
        .operator_get_raw_headers("/metrics", &headers)
        .await
        .expect("scrape");
    let ctype = headers
        .get(http::header::CONTENT_TYPE)
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    (
        status.as_u16(),
        ctype,
        String::from_utf8(body).expect("utf-8 exposition"),
    )
}

/// The value of the first sample line `series` (exact name + label text).
fn line_value(text: &str, series: &str) -> Option<f64> {
    text.lines().filter(|l| !l.starts_with('#')).find_map(|l| {
        let (name, value) = l.rsplit_once(' ')?;
        (name == series).then(|| value.parse().ok())?
    })
}

#[tokio::test]
async fn metrics_are_served_on_the_operator_listener_only_without_a_session() -> anyhow::Result<()>
{
    let app = omale::testing::spawn(host()).await?;

    let (status, _, _) = app.get_raw("/metrics").await?;
    assert_eq!(status, 404, "the app listener never serves /metrics");

    let (status, ctype, body) = scrape(&app, None).await;
    assert_eq!(status, 200, "{body}");
    assert!(
        ctype.starts_with("application/openmetrics-text"),
        "content type {ctype}"
    );
    assert!(body.trim_end().ends_with("# EOF"), "OpenMetrics terminator");
    for family in [
        "omale_build_info",
        "omale_uptime_seconds",
        "omale_db_up",
        "omale_db_size_bytes",
        "omale_db_pool_connections",
        "omale_module_storage_bytes",
        "omale_outbox_backlog",
        "omale_outbox_oldest_age_seconds",
        "omale_dlq_events",
        "process_resident_memory_bytes",
        "process_cpu_seconds",
        "process_open_fds",
    ] {
        assert!(
            body.contains(&format!("# TYPE {family} ")),
            "missing family {family}:\n{body}"
        );
    }
    assert_eq!(line_value(&body, "omale_db_up"), Some(1.0), "{body}");
    Ok(())
}

#[tokio::test]
async fn a_configured_token_is_required_to_scrape() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host().metrics_token("s3cret")).await?;
    let (status, _, _) = scrape(&app, None).await;
    assert_eq!(status, 401);
    let (status, _, _) = scrape(&app, Some("wrong")).await;
    assert_eq!(status, 401);
    let (status, _, body) = scrape(&app, Some("s3cret")).await;
    assert_eq!(status, 200, "{body}");
    Ok(())
}

#[tokio::test]
async fn http_requests_are_counted_by_route_template() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    for id in ["a1", "b2", "c3"] {
        let (status, _) = app
            .req("GET", &format!("/gauged/items/{id}"), Some("alice"), None)
            .await?;
        assert_eq!(status, 200);
    }
    let (_, _, body) = scrape(&app, None).await;
    let series = r#"omale_http_requests_total{module="gauged",listener="app",method="GET",route="/gauged/items/{id}",status="200"}"#;
    assert_eq!(line_value(&body, series), Some(3.0), "{body}");
    assert!(
        !body.contains("/gauged/items/a1"),
        "raw paths never become labels"
    );
    assert!(
        body.contains(r#"omale_http_request_duration_seconds_count{module="gauged",listener="app",method="GET",route="/gauged/items/{id}"} 3"#),
        "{body}"
    );
    Ok(())
}

/// A client picks the method: an extension method (any token hyper
/// accepts) is counted as `other`; anonymous requests cannot add series.
#[tokio::test]
async fn unknown_http_methods_share_one_label() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    for m in ["ZZPROBEA", "ZZPROBEB", "PROPFIND"] {
        let _ = app.req(m, "/gauged/items/x", None, None).await?;
    }
    let (_, _, body) = scrape(&app, None).await;
    assert!(!body.contains("ZZPROBE"), "{body}");
    assert!(!body.contains("PROPFIND"), "{body}");
    assert!(body.contains(r#"method="other""#), "{body}");
    Ok(())
}

#[tokio::test]
async fn module_metrics_live_under_the_module_prefix() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    app.req("GET", "/gauged/items/x", Some("alice"), None)
        .await?;
    app.req("GET", "/gauged/items/y", Some("alice"), None)
        .await?;

    let (_, _, body) = scrape(&app, None).await;
    assert_eq!(line_value(&body, "gauged_hits_total"), Some(2.0), "{body}");
    assert_eq!(
        line_value(&body, r#"gauged_reads_by_kind_total{kind="plain"}"#),
        Some(2.0)
    );
    assert_eq!(line_value(&body, "gauged_lookup_seconds_count"), Some(2.0));
    assert_eq!(
        line_value(&body, "gauged_queue_depth"),
        Some(7.0),
        "a collector runs before each scrape"
    );

    let snap = app.ctx().metrics().snapshot().await?;
    let hits = snap.family("gauged_hits").expect("family");
    assert_eq!(hits.kind, MetricKind::Counter);
    assert_eq!(hits.module.as_deref(), Some("gauged"));
    assert_eq!(snap.value("gauged_hits_total", &[]), Some(2.0));
    assert_eq!(
        snap.value("gauged_reads_by_kind_total", &[("kind", "plain")]),
        Some(2.0)
    );
    assert_eq!(snap.value("gauged_queue_depth", &[]), Some(7.0));
    let framework = snap
        .family("omale_outbox_backlog")
        .expect("framework family");
    assert_eq!(framework.module, None);
    Ok(())
}

#[test]
fn bad_metric_names_are_refused() {
    for bad in ["", "Hits", "9lives", "with space", "dash-ed", "total_"] {
        assert!(
            omale::metrics::validate_name(bad).is_err(),
            "'{bad}' should be refused"
        );
    }
    for good in ["hits", "sent_total", "queue_depth2"] {
        assert!(omale::metrics::validate_name(good).is_ok(), "'{good}'");
    }
}

#[tokio::test]
async fn the_event_plane_shows_backlog_dlq_and_delivery_outcomes() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let pinger = app.module_ctx::<Pinger>("pinger");
    produce_ping(&pinger, 1).await?;
    produce_ping(&pinger, 2).await?;

    let (_, _, body) = scrape(&app, None).await;
    assert_eq!(
        line_value(&body, r#"omale_outbox_backlog{module="pinger"}"#),
        Some(2.0),
        "{body}"
    );
    let age = line_value(&body, r#"omale_outbox_oldest_age_seconds{module="pinger"}"#)
        .expect("relay lag");
    assert!(age >= 0.0);
    assert_eq!(
        line_value(&body, r#"omale_dlq_events{module="pinger"}"#),
        Some(0.0)
    );

    app.drain().await?;
    let (_, _, body) = scrape(&app, None).await;
    assert_eq!(
        line_value(&body, r#"omale_outbox_backlog{module="pinger"}"#),
        Some(0.0)
    );
    assert_eq!(
        line_value(&body, r#"omale_dlq_events{module="pinger"}"#),
        Some(2.0),
        "{body}"
    );
    assert_eq!(
        line_value(
            &body,
            r#"omale_deliveries_total{module="pinger",outcome="dead_lettered"}"#
        ),
        Some(2.0),
        "{body}"
    );
    assert_eq!(
        line_value(
            &body,
            r#"omale_deliveries_total{module="pinger",outcome="retried"}"#
        ),
        Some(4.0),
        "two retries per event before the dead letter:\n{body}"
    );
    Ok(())
}

#[tokio::test]
async fn rejections_are_counted() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Pinger::new(Mode::AlwaysReject))
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    produce_ping(&app.module_ctx::<Pinger>("pinger"), 1).await?;
    app.drain().await?;
    let snap = app.ctx().metrics().snapshot().await?;
    assert_eq!(
        snap.value(
            "omale_deliveries_total",
            &[("module", "pinger"), ("outcome", "rejected")]
        ),
        Some(1.0)
    );
    Ok(())
}

#[tokio::test]
async fn schedules_wiring_and_modules_are_described() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    // One claimed-and-failed run of the flaky schedule.
    let ran = app
        .tick_schedules(SystemTime::now() - Duration::from_secs(5))
        .await?;
    assert_eq!(ran.len(), 1);

    let snap = app.ctx().metrics().snapshot().await?;
    let sched = [("module", "gauged"), ("schedule", "flaky")];
    assert_eq!(snap.value("omale_schedule_failing", &sched), Some(1.0));
    assert_eq!(snap.value("omale_schedule_stuck", &sched), Some(0.0));
    assert!(snap
        .value("omale_schedule_last_run_timestamp_seconds", &sched)
        .is_some_and(|t| t > 0.0));

    // The Optional edge nobody produces.
    assert_eq!(
        snap.value(
            "omale_edge_wired",
            &[("module", "gauged"), ("subject", "conformance.said")]
        ),
        Some(0.0)
    );
    // A wired edge is labelled with the name on the wire, as dead letters,
    // logs and traces spell it.
    assert_eq!(
        snap.value(
            "omale_edge_wired",
            &[("module", "pinger"), ("subject", "pinger.conformance.ping")]
        ),
        Some(1.0)
    );
    for module in ["gauged", "pinger"] {
        assert_eq!(
            snap.value("omale_module_info", &[("module", module)]),
            Some(1.0),
            "{module}"
        );
    }
    Ok(())
}

#[test]
fn schedule_states_follow_the_claims() {
    use omale::metrics::{schedule_state, ScheduleClaim, ScheduleState};
    let hour = |h: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(h * 3600);
    // The caller allows a grace period before calling a slot due.
    let due = Some(hour(99));
    let boot = hour(90);
    let ok = ScheduleClaim {
        slot: hour(99),
        finished: true,
        failed: false,
        heartbeat_age: Duration::from_secs(10),
    };
    assert_eq!(schedule_state(due, boot, Some(&ok)), ScheduleState::Ok);
    // The last claim is two slots old: the 99h slot never ran.
    let old = ScheduleClaim {
        slot: hour(97),
        ..ok.clone()
    };
    assert_eq!(
        schedule_state(due, boot, Some(&old)),
        ScheduleState::Overdue
    );
    // A slot due before this host booted is not held against it.
    let late_boot = hour(99) + Duration::from_secs(1);
    assert_eq!(
        schedule_state(due, late_boot, Some(&old)),
        ScheduleState::Ok
    );
    // Never claimed, and a slot came due after boot.
    assert_eq!(schedule_state(due, boot, None), ScheduleState::Overdue);
    // Never claimed, nothing due since boot.
    assert_eq!(schedule_state(due, late_boot, None), ScheduleState::Ok);
    let failed = ScheduleClaim {
        failed: true,
        ..ok.clone()
    };
    assert_eq!(
        schedule_state(due, boot, Some(&failed)),
        ScheduleState::Failing
    );
    let running = ScheduleClaim {
        finished: false,
        ..ok.clone()
    };
    assert_eq!(
        schedule_state(due, boot, Some(&running)),
        ScheduleState::Running
    );
    let stuck = ScheduleClaim {
        finished: false,
        heartbeat_age: Duration::from_secs(600),
        ..ok.clone()
    };
    assert_eq!(
        schedule_state(due, boot, Some(&stuck)),
        ScheduleState::Stuck
    );
    // `off`: nothing is ever due.
    assert_eq!(schedule_state(None, boot, Some(&ok)), ScheduleState::Off);
}
