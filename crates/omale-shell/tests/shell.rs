#![cfg(feature = "ui")]
//! Needs the test Postgres on :5433.

use omale::{DevAuthenticator, Host, Open};
use omale_shell::Shell;

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Shell)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn text(body: &[u8]) -> String {
    String::from_utf8(body.to_vec()).expect("utf-8")
}

fn entry_src(html: &str) -> &str {
    let start = html.find("src=\"/_shell/").expect("entry script") + "src=\"".len();
    let len = html[start..].find('"').unwrap();
    &html[start..start + len]
}

#[tokio::test]
async fn index_injects_importmap_and_runtime_config() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;

    let (status, headers, body) = app.get_raw("/").await?;
    assert_eq!(status, 200);
    assert!(headers[http::header::CONTENT_TYPE]
        .to_str()?
        .starts_with("text/html"));
    assert_eq!(headers[http::header::CACHE_CONTROL], "no-cache");
    let html = text(&body);
    assert!(html.contains("<script type=\"importmap\">"), "{html}");
    assert!(html.contains("window.__OMALE_SHELL__ = "), "{html}");
    assert!(html.contains("\"title\":\"omale\""), "{html}");

    // Client routes under /ui/* get the same document (history fallback).
    let (status, _, again) = app.get_raw("/ui/todos/42").await?;
    assert_eq!(status, 200);
    assert_eq!(text(&again), html);

    // The entry the page loads is served as immutable JS.
    let (status, headers, js) = app.get_raw(entry_src(&html)).await?;
    assert_eq!(status, 200);
    assert_eq!(headers[http::header::CONTENT_TYPE], "text/javascript");
    assert!(headers[http::header::CACHE_CONTROL]
        .to_str()?
        .contains("immutable"));
    assert!(!js.is_empty());

    // The import map resolves every shared singleton to a served chunk.
    let start =
        html.find("<script type=\"importmap\">").unwrap() + "<script type=\"importmap\">".len();
    let len = html[start..].find("</script>").unwrap();
    let map: serde_json::Value = serde_json::from_str(&html[start..start + len])?;
    for spec in [
        "react",
        "react-dom",
        "react-dom/client",
        "react/jsx-runtime",
        "react/jsx-dev-runtime",
    ] {
        let url = map["imports"][spec]
            .as_str()
            .unwrap_or_else(|| panic!("{spec} missing from import map: {map}"));
        let (status, _, _) = app.get_raw(url).await?;
        assert_eq!(status, 200, "{spec} -> {url}");
    }

    let (status, _, _) = app.get_raw("/_shell/assets/nope.js").await?;
    assert_eq!(status, 404);
    Ok(())
}

#[tokio::test]
async fn operator_listener_serves_the_same_bundle() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let (_, _, user) = app.get_raw("/").await?;
    let (status, _, operator) = app.operator_get_raw("/").await?;
    assert_eq!(status, 200);
    // One bundle: the pages differ only in the listener the runtime names.
    let (user, operator) = (text(&user), text(&operator));
    assert!(user.contains("\"listener\":\"app\""), "{user}");
    assert!(operator.contains("\"listener\":\"operator\""), "{operator}");
    assert_eq!(
        operator.replace("\"listener\":\"operator\"", "\"listener\":\"app\""),
        user
    );
    let (status, _, _) = app.operator_get_raw("/ui/settings").await?;
    assert_eq!(status, 200);
    let html = operator;
    let (status, _, _) = app.operator_get_raw(entry_src(&html)).await?;
    assert_eq!(status, 200);
    Ok(())
}

#[tokio::test]
async fn config_reaches_the_runtime_json() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host().config_value(
        omale_shell::ID,
        serde_json::json!({
            "title": "Todo </script> Pro",
            "remote_overrides": { "todos": "http://127.0.0.1:5174/src/main.ts" },
        }),
    ))
    .await?;
    let (_, _, body) = app.get_raw("/").await?;
    let html = text(&body);

    let start = html.find("window.__OMALE_SHELL__ = ").unwrap() + "window.__OMALE_SHELL__ = ".len();
    let len = html[start..].find(";</script>").unwrap();
    let cfg: serde_json::Value = serde_json::from_str(&html[start..start + len])?;
    assert_eq!(
        cfg["remoteOverrides"]["todos"],
        "http://127.0.0.1:5174/src/main.ts"
    );
    // Escaped: the title can't close the script element early.
    assert_eq!(cfg["title"], "Todo </script> Pro");
    assert!(!html.contains("Todo </script>"));
    Ok(())
}

#[tokio::test]
async fn shell_pins_are_the_manifest_shared_versions() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let (status, doc) = app.req("GET", "/manifest.json", None, None).await?;
    assert_eq!(status, 200, "{doc}");
    assert_eq!(doc["shared"]["react"], omale_shell::REACT_VERSION);
    assert_eq!(doc["shared"]["react-dom"], omale_shell::REACT_VERSION);
    Ok(())
}
