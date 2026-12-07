#![cfg(feature = "ui")]
//! The tasks UI as the shell sees it through `/manifest.json`. The manifest
//! resolves each entry in the built bundle; this needs cargo feature `ui`
//! (Node 22 + pnpm). Needs the test Postgres on :5433.

use omale::testing::TestApp;
use omale::{DevAuthenticator, OpArgs, Open};
use serde_json::Value;

async fn spawn() -> anyhow::Result<TestApp> {
    let app = omale::testing::spawn(
        omale_example_basic::host()
            .operators(["ops"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    app.seed_membership("acme", "alice", "member").await?;
    app.seed_membership("globex", "bob", "member").await?;
    Ok(app)
}

/// The `tasks` module's nav entries as (path, state, icon).
fn tasks_nav(manifest: &Value) -> Vec<(String, String, String)> {
    let tasks = manifest["modules"]
        .as_array()
        .expect("modules")
        .iter()
        .find(|m| m["id"] == "tasks")
        .unwrap_or_else(|| panic!("tasks in {manifest}"));
    tasks["ui"]["nav"]
        .as_array()
        .expect("nav")
        .iter()
        .map(|n| {
            let s = |k: &str| n[k].as_str().unwrap_or_default().to_string();
            (s("path"), s("state"), s("icon"))
        })
        .collect()
}

async fn user_nav(
    app: &TestApp,
    org: &str,
    subject: &str,
) -> anyhow::Result<Vec<(String, String, String)>> {
    let (status, body) = app
        .req(
            "GET",
            &format!("/manifest.json?org={org}"),
            Some(subject),
            None,
        )
        .await?;
    assert_eq!(status, 200, "{body}");
    Ok(tasks_nav(&body))
}

fn entry(path: &str, state: &str, icon: &str) -> (String, String, String) {
    (path.into(), state.into(), icon.into())
}

#[tokio::test]
async fn the_report_page_is_locked_until_the_org_is_granted() -> anyhow::Result<()> {
    let app = spawn().await?;
    assert_eq!(
        user_nav(&app, "acme", "alice").await?,
        [
            entry("/ui/tasks", "enabled", "list-checks"),
            entry("/ui/report", "locked", "bar-chart-3"),
        ]
    );

    app.run_op(
        "licences",
        "grant",
        OpArgs::parse(&["org=acme".to_string()]),
    )
    .await?;
    app.drain().await?;

    assert_eq!(
        user_nav(&app, "acme", "alice").await?[1],
        entry("/ui/report", "enabled", "bar-chart-3")
    );
    assert_eq!(
        user_nav(&app, "globex", "bob").await?[1],
        entry("/ui/report", "locked", "bar-chart-3"),
        "the grant is acme's only"
    );
    Ok(())
}

#[tokio::test]
async fn the_operator_page_is_listed_only_on_the_operator_listener() -> anyhow::Result<()> {
    let app = spawn().await?;
    let (status, body) = app
        .operator_req("GET", "/manifest.json", Some("ops"), None)
        .await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        tasks_nav(&body),
        [entry("/ui/all-tasks", "enabled", "building")]
    );

    let paths: Vec<String> = user_nav(&app, "acme", "alice")
        .await?
        .into_iter()
        .map(|(p, ..)| p)
        .collect();
    assert!(!paths.contains(&"/ui/all-tasks".to_string()), "{paths:?}");

    // The operator bundle is served on its own listener only.
    let entry_url = body["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "tasks")
        .and_then(|m| m["ui"]["entry"].as_str())
        .expect("operator entry")
        .to_string();
    let (status, _, _) = app.operator_get_raw(&entry_url).await?;
    assert_eq!(status, 200, "{entry_url}");
    let (status, _, _) = app.get_raw(&entry_url).await?;
    assert_eq!(status, 404, "{entry_url} on the app listener");
    Ok(())
}
