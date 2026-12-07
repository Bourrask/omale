//! A module uses another module's events when the product composes a
//! trusted producer this instance can receive, and stands its dependent
//! routes, UI and schedules down otherwise.

use omale::{DevAuthenticator, Grant, Host, Open};
use omale_conformance::optional_wiring::{Addon, Payments, People, Reports};

fn reports_only() -> Host<omale::Gated> {
    Host::new()
        .module(Reports)
        .module(Addon)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn full() -> Host<omale::Gated> {
    Host::new()
        .module(Payments)
        .module(People)
        .module(Reports)
        .module(Addon)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn module<'a>(doc: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    doc["modules"]
        .as_array()
        .expect("modules")
        .iter()
        .find(|m| m["id"] == id)
        .unwrap_or_else(|| panic!("{id} listed: {doc}"))
}

fn nav_paths(doc: &serde_json::Value, id: &str) -> Vec<String> {
    module(doc, id)["ui"]["nav"]
        .as_array()
        .unwrap_or_else(|| panic!("{id} nav: {doc}"))
        .iter()
        .map(|n| n["path"].as_str().unwrap().to_string())
        .collect()
}

fn widget_names(doc: &serde_json::Value, id: &str) -> Vec<String> {
    module(doc, id)["ui"]["widgets"]
        .as_array()
        .map(|ws| {
            ws.iter()
                .map(|w| w["name"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn with_producers_everything_is_wired() -> anyhow::Result<()> {
    let app = omale::testing::spawn(full()).await?;

    let (s, body) = app
        .req("GET", "/reports/wired", Some("alice"), None)
        .await?;
    assert_eq!(s, 200, "{body}");
    assert_eq!(body, serde_json::json!({"paid": true, "joined": true}));

    let (s, _) = app
        .req("GET", "/reports/revenue", Some("alice"), None)
        .await?;
    assert_eq!(s, 200, "wired: the route serves");
    let (s, _) = app
        .operator_req("GET", "/reports/revenue", None, None)
        .await?;
    assert_eq!(s, 200, "wired: the operator route serves");
    let (s, _) = app.req("GET", "/addon", Some("alice"), None).await?;
    assert_eq!(s, 200, "wired: the whole module serves");

    let (s, doc) = app
        .req("GET", "/manifest.json", Some("alice"), None)
        .await?;
    assert_eq!(s, 200, "{doc}");
    assert_eq!(nav_paths(&doc, "reports"), ["/ui/deals", "/ui/revenue"]);
    assert_eq!(
        widget_names(&doc, "reports"),
        ["deals-card", "revenue-card"]
    );
    assert_eq!(
        module(&doc, "reports")["wired"],
        serde_json::json!({"optional.paid": true, "optional.joined": true}),
        "{doc}"
    );
    assert!(module(&doc, "addon")["ui"].is_object(), "{doc}");
    assert!(
        module(&doc, "payments").get("wired").is_none(),
        "a module reading nothing carries no `wired` key: {doc}"
    );

    app.run_schedule("reports", "sync-revenue").await?;
    app.run_schedule("reports", "digest").await?;
    app.run_schedule("addon", "refresh").await?;

    let contracts = app.debug_source().contracts;
    let reports = contracts.iter().find(|c| c.module == "reports").unwrap();
    assert!(reports.unwired.is_empty(), "{:?}", reports.unwired);
    Ok(())
}

#[tokio::test]
async fn without_a_producer_the_dependent_features_stand_down() -> anyhow::Result<()> {
    let app = omale::testing::spawn(reports_only()).await?;

    let (s, body) = app
        .req("GET", "/reports/wired", Some("alice"), None)
        .await?;
    assert_eq!(s, 200, "{body}");
    assert_eq!(body, serde_json::json!({"paid": false, "joined": false}));

    let (s, _) = app
        .req("GET", "/reports/deals", Some("alice"), None)
        .await?;
    assert_eq!(s, 200);

    // A typed 404, not empty data nor an entitlement refusal: callers
    // can tell "not composed" from "not allowed"; operators included.
    let (s, body) = app
        .req("GET", "/reports/revenue", Some("alice"), None)
        .await?;
    assert_eq!(s, 404, "{body}");
    assert_eq!(
        body,
        serde_json::json!({"error": "unwired", "missing": ["optional.paid"]})
    );
    let (s, body) = app
        .operator_req("GET", "/reports/revenue", None, None)
        .await?;
    assert_eq!(s, 404, "operators pass entitlement, not wiring: {body}");
    assert_eq!(body["error"], "unwired");
    let (s, body) = app.req("GET", "/addon", Some("alice"), None).await?;
    assert_eq!(s, 404, "a module-level producer requirement: {body}");
    assert_eq!(body["error"], "unwired");

    let (s, doc) = app
        .req("GET", "/manifest.json", Some("alice"), None)
        .await?;
    assert_eq!(s, 200, "{doc}");
    assert_eq!(nav_paths(&doc, "reports"), ["/ui/deals"]);
    assert_eq!(widget_names(&doc, "reports"), ["deals-card"]);
    assert_eq!(
        module(&doc, "reports")["wired"],
        serde_json::json!({"optional.paid": false, "optional.joined": false}),
        "{doc}"
    );
    assert!(
        module(&doc, "addon")["ui"].is_null(),
        "a stood-down module lists no UI: {doc}"
    );

    let err = app
        .run_schedule("reports", "sync-revenue")
        .await
        .expect_err("an unwired schedule is not registered");
    assert!(err.to_string().contains("sync-revenue"), "{err}");
    app.run_schedule("reports", "digest").await?;
    let err = app
        .run_schedule("addon", "refresh")
        .await
        .expect_err("a module standing down takes its schedules with it");
    assert!(err.to_string().contains("refresh"), "{err}");
    let err = app
        .run_op(
            "host",
            "run-schedule",
            omale::OpArgs::parse(&[
                "module=reports".to_string(),
                "name=sync-revenue".to_string(),
            ]),
        )
        .await
        .expect_err("not registered for the op either");
    assert!(err.to_string().contains("not wired"), "names why: {err}");
    let ran = app
        .tick_schedules(std::time::SystemTime::now() + std::time::Duration::from_secs(7200))
        .await?;
    assert!(
        ran.iter().all(|(_, name, _)| name != "sync-revenue"),
        "{ran:?}"
    );

    // The debug console's contract view names the unwired edges.
    let contracts = app.debug_source().contracts;
    let reports = contracts.iter().find(|c| c.module == "reports").unwrap();
    assert_eq!(reports.unwired, ["optional.paid", "optional.joined"]);
    Ok(())
}

#[tokio::test]
async fn a_declared_external_source_wires_the_edge() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Reports)
            .external("ledger", &["optional.paid"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let (_, body) = app
        .req("GET", "/reports/wired", Some("alice"), None)
        .await?;
    assert_eq!(body, serde_json::json!({"paid": true, "joined": false}));
    let (s, _) = app
        .req("GET", "/reports/revenue", Some("alice"), None)
        .await?;
    assert_eq!(s, 200);
    Ok(())
}

/// A producer deselected here reaches this instance only over a wire.
/// Without NATS the edge is unwired; the NATS half is in `tests/nats.rs`.
#[tokio::test]
async fn a_deselected_producer_without_a_wire_is_unwired_here() -> anyhow::Result<()> {
    let app = omale::testing::spawn(full().enabled_modules(["reports", "people"])).await?;
    let (_, body) = app
        .req("GET", "/reports/wired", Some("alice"), None)
        .await?;
    assert_eq!(body, serde_json::json!({"paid": false, "joined": true}));
    let (s, _) = app
        .req("GET", "/reports/revenue", Some("alice"), None)
        .await?;
    assert_eq!(s, 404);
    Ok(())
}

/// A producer whose records the host rejects (a grant producer that is not
/// a declared authority) does not wire the edge.
#[tokio::test]
async fn an_untrusted_record_producer_does_not_wire() -> anyhow::Result<()> {
    use omale_conformance::{Biller, Premium};
    let untrusted = omale::testing::spawn(
        Host::new()
            .module(Biller)
            .module(Premium)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let mc = untrusted.module_ctx::<Premium>("premium");
    assert!(!mc.wired::<Grant>(), "biller is not a declared authority");

    let trusted = omale::testing::spawn(
        Host::new()
            .module(Biller)
            .module(Premium)
            .authorities(["biller"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let mc = trusted.module_ctx::<Premium>("premium");
    assert!(mc.wired::<Grant>());
    Ok(())
}
