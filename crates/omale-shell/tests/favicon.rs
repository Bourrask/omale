#![cfg(feature = "ui")]
//! Needs the test Postgres on :5433.

use omale::{DevAuthenticator, Host, Open};
use omale_shell::Shell;

#[tokio::test]
async fn the_page_links_an_icon_and_favicon_ico_answers_on_both_listeners() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Shell)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;

    let (_, _, html) = app.get_raw("/").await?;
    let html = String::from_utf8(html.to_vec())?;
    assert!(
        html.contains("<link rel=\"icon\" href=\"/_shell/favicon.svg\" />"),
        "{html}"
    );
    let (status, _, _) = app.get_raw("/_shell/favicon.svg").await?;
    assert_eq!(status, 200);

    // Pages the shell does not render (the API docs, a JSON route opened in
    // a tab) still make browsers ask for /favicon.ico.
    for (status, headers, body) in [
        app.get_raw("/favicon.ico").await?,
        app.operator_get_raw("/favicon.ico").await?,
    ] {
        assert_eq!(status, 200);
        assert_eq!(headers[http::header::CONTENT_TYPE], "image/svg+xml");
        assert!(body.starts_with(b"<svg"));
    }
    Ok(())
}
