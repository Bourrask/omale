//! One product binary, several deployments each running a slice of its
//! modules: a subset mounts only itself, a typo or an unwired split edge
//! fails the boot, and a selection can lose features but never gain them.

use omale::{DevAuthenticator, Host, Open};
use omale_conformance::widgets_a::WidgetsA;
use omale_conformance::widgets_b::WidgetsB;
use omale_conformance::{Mirror, Premium, Registry};

/// `expect_err` needs `Debug`, which `TestApp` is not.
async fn boot_err(host: Host<omale::Gated>, why: &str) -> anyhow::Error {
    match omale::testing::spawn(host).await {
        Ok(_) => panic!("{why}"),
        Err(err) => err,
    }
}

#[tokio::test]
async fn a_subset_mounts_only_selected_modules() -> anyhow::Result<()> {
    let host = Host::new()
        .module(WidgetsA)
        .module(WidgetsB)
        .enabled_modules(["widgets-a"])
        .entitlement(Open);
    let app = omale::testing::spawn(host).await?;

    let (status, _) = app.req("GET", "/widgets-a", None, None).await?;
    assert_eq!(status, 200, "the selected module serves");
    let (status, _) = app.req("GET", "/widgets-b", None, None).await?;
    assert_eq!(status, 404, "the deselected module is not mounted");
    Ok(())
}

#[tokio::test]
async fn an_unknown_module_in_the_selection_fails_boot() {
    let host = Host::new()
        .module(WidgetsA)
        .enabled_modules(["widgets-a", "wigdets-b"]) // typo on purpose
        .entitlement(Open);
    let err = boot_err(host, "a typo must fail the boot, not silently run a subset").await;
    assert!(
        err.to_string().contains("unknown module 'wigdets-b'"),
        "names the typo: {err}"
    );
}

#[tokio::test]
async fn an_empty_selection_fails_boot() {
    let host = Host::new()
        .module(WidgetsA)
        .enabled_modules(Vec::<String>::new())
        .entitlement(Open);
    let err = boot_err(host, "an instance running nothing is a mistake, not a mode").await;
    assert!(err.to_string().contains("empty module selection"), "{err}");
}

/// Selecting only the mirror splits a required edge across instances, which
/// the in-process bus cannot carry: without NATS the boot must refuse.
#[tokio::test]
async fn a_split_required_edge_without_a_wire_fails_boot() {
    let host = Host::new()
        .module(Registry)
        .module(Mirror)
        .enabled_modules(["mirror"])
        .entitlement(Open);
    let err = boot_err(
        host,
        "a silently event-less replica would be data loss, not a deployment",
    )
    .await;
    let msg = err.to_string();
    assert!(
        msg.contains("not in this instance's module selection") && msg.contains("NATS"),
        "names the split edge and the fix: {msg}"
    );
}

/// The gate posture is typestate, not a module; no selection can drop it:
/// every selection that mounts a paid module still gates it.
#[tokio::test]
async fn selection_cannot_unlock_a_gated_module() -> anyhow::Result<()> {
    let host = Host::new()
        .module(Premium)
        .module(WidgetsA)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open);
    let app = omale::testing::spawn(host).await?;
    let (status, _) = app.req("GET", "/premium", Some("alice"), None).await?;
    assert_eq!(status, 403, "premium is not free in the full composition");

    for selection in [vec!["premium"], vec!["premium", "widgets-a"]] {
        let host = Host::new()
            .module(Premium)
            .module(WidgetsA)
            .enabled_modules(selection.clone())
            .authenticator(DevAuthenticator::default())
            .entitlement(Open);
        let app = omale::testing::spawn(host).await?;
        let (status, _) = app.req("GET", "/premium", Some("alice"), None).await?;
        assert_eq!(
            status, 403,
            "selection {selection:?} must not weaken the gate"
        );
    }
    Ok(())
}
