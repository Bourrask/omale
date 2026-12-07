//! Built without feature `ui` there is no SPA to serve, and composing the
//! shell must fail boot instead of serving a blank page. Needs the test
//! Postgres on :5433.
#![cfg(not(feature = "ui"))]

use omale::{DevAuthenticator, Host, Open};
use omale_shell::Shell;

#[tokio::test]
async fn composing_the_shell_without_its_ui_fails_boot() {
    let host = Host::new()
        .module(Shell)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open);
    let err = match omale::testing::spawn(host).await {
        Ok(_) => panic!("booted without the shell UI"),
        Err(e) => format!("{e:#}"),
    };
    assert!(err.contains("feature `ui`"), "{err}");
    assert!(err.contains("features = [\"ui\"]"), "{err}");
}
