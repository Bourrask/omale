#![cfg(feature = "ui")]
//! Needs the test Postgres on :5433. Its own binary: one test sets an
//! `OMALE_CFG_*` env var, which is process-wide and read by every boot.

use omale::{DevAuthenticator, Host, Open};
use omale_shell::Shell;
use serde_json::{json, Value};

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Shell)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn runtime(body: &[u8]) -> Value {
    let html = std::str::from_utf8(body).expect("utf-8");
    let start =
        html.find("window.__OMALE_SHELL__ = ").unwrap() + "window.__OMALE_SHELL__ = ".len();
    let len = html[start..].find(";</script>").unwrap();
    serde_json::from_str(&html[start..start + len]).expect("runtime json")
}

/// An override replaces one surface's entry: the operator listener never
/// loads a user entry pointed at a dev server, nor the reverse.
#[tokio::test]
async fn each_listener_reads_only_its_own_surface_override() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host().config_value(
        omale_shell::ID,
        json!({
            "remote_overrides": {
                "notes": "http://127.0.0.1:5180/src/user.tsx",
                "tasks": {
                    "user": "http://127.0.0.1:5181/src/user.tsx",
                    "operator": "http://127.0.0.1:5182/src/operator.tsx",
                },
                "audit": { "operator": "http://127.0.0.1:5183/src/operator.tsx" },
            },
        }),
    ))
    .await?;

    // Key by key: the env test in this binary may add one of its own.
    let (_, _, user) = app.get_raw("/").await?;
    let user = &runtime(&user)["remoteOverrides"];
    assert_eq!(user["notes"], "http://127.0.0.1:5180/src/user.tsx");
    assert_eq!(user["tasks"], "http://127.0.0.1:5181/src/user.tsx");
    assert!(user["audit"].is_null(), "{user}");

    let (_, _, operator) = app.operator_get_raw("/").await?;
    let operator = &runtime(&operator)["remoteOverrides"];
    assert!(operator["notes"].is_null(), "{operator}");
    assert_eq!(operator["tasks"], "http://127.0.0.1:5182/src/operator.tsx");
    assert_eq!(operator["audit"], "http://127.0.0.1:5183/src/operator.tsx");
    Ok(())
}

#[tokio::test]
async fn an_unknown_surface_fails_the_boot() {
    let err = omale::testing::spawn(host().config_value(
        omale_shell::ID,
        json!({ "remote_overrides": { "notes": { "admin": "http://127.0.0.1:5180/x.tsx" } } }),
    ))
    .await
    .err()
    .expect("boot refused");
    assert!(format!("{err:#}").contains("remote_overrides"), "{err:#}");
}

#[tokio::test]
async fn a_surface_override_can_come_from_env() -> anyhow::Result<()> {
    // Removed right after the boot, before any other test can observe it.
    std::env::set_var(
        "OMALE_CFG_SHELL__REMOTE_OVERRIDES__ENVNOTES__OPERATOR",
        "http://127.0.0.1:5190/src/operator.tsx",
    );
    let spawned = omale::testing::spawn(host()).await;
    std::env::remove_var("OMALE_CFG_SHELL__REMOTE_OVERRIDES__ENVNOTES__OPERATOR");
    let app = spawned?;

    let (_, _, operator) = app.operator_get_raw("/").await?;
    assert_eq!(
        runtime(&operator)["remoteOverrides"]["envnotes"],
        "http://127.0.0.1:5190/src/operator.tsx"
    );
    let (_, _, user) = app.get_raw("/").await?;
    assert!(runtime(&user)["remoteOverrides"]["envnotes"].is_null());
    Ok(())
}
