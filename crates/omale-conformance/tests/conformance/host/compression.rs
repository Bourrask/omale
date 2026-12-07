//! Both listeners compress when the client accepts it; hash-named assets keep
//! their immutable caching; tiny bodies, already-compressed types and
//! server-sent events go as they are; nothing is encoded twice.

use crate::support::UI;
use std::io::Read;

use axum::http::header;
use axum::response::IntoResponse;
use omale::{
    get, ApiRouter, AppCtx, DevAuthenticator, Frontend, Host, Module, ModuleCtx, NavEntry, Open,
    UiSurface,
};

fn text() -> String {
    "omale compresses what it serves. ".repeat(200)
}

struct Zip;

impl Module for Zip {
    type Config = ();
    fn name(&self) -> &'static str {
        "zip"
    }
    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(
            ApiRouter::new()
                .route("/text", axum::routing::get(|| async { text() }))
                .route("/tiny", axum::routing::get(|| async { "ok" }))
                .route(
                    "/events",
                    axum::routing::get(|| async {
                        (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            format!("data: {}\n\n", text()),
                        )
                    }),
                )
                .route(
                    "/image",
                    axum::routing::get(|| async {
                        ([(header::CONTENT_TYPE, "image/png")], text()).into_response()
                    }),
                )
                .route(
                    "/encoded",
                    axum::routing::get(|| async {
                        (
                            [
                                (header::CONTENT_ENCODING, "gzip"),
                                (header::CONTENT_TYPE, "text/plain"),
                            ],
                            text(),
                        )
                    }),
                ),
        )
    }
    fn operator_routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(ApiRouter::new().api_route("/report", get(|| async { text() })))
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(UiSurface {
                assets: &UI,
                entry: "src/main.ts",
                nav: &[NavEntry {
                    label: "Zip",
                    path: "/ui/zip",
                }],
            }),
            operator: None,
            shared: &[],
        })
    }
}

fn gunzip(b: &[u8]) -> String {
    let mut out = String::new();
    flate2::read::GzDecoder::new(b)
        .read_to_string(&mut out)
        .unwrap();
    out
}

fn unbrotli(b: &[u8]) -> String {
    let mut out = String::new();
    brotli::Decompressor::new(b, 4096)
        .read_to_string(&mut out)
        .unwrap();
    out
}

#[tokio::test]
async fn both_listeners_compress_when_the_client_accepts_it() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Zip)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let br = [("accept-encoding", "br, gzip")];
    let gz = [("accept-encoding", "gzip")];

    let (s, h, b) = app.get_raw_headers("/zip/text", &br).await?;
    assert_eq!(s, 200);
    assert_eq!(h[header::CONTENT_ENCODING], "br");
    assert!(b.len() < text().len() / 4, "{} bytes", b.len());
    assert_eq!(unbrotli(&b), text());
    let (_, h, b) = app.get_raw_headers("/zip/text", &gz).await?;
    assert_eq!(h[header::CONTENT_ENCODING], "gzip");
    assert_eq!(gunzip(&b), text());
    let (_, h, b) = app.get_raw("/zip/text").await?;
    assert!(h.get(header::CONTENT_ENCODING).is_none());
    assert_eq!(String::from_utf8(b)?, text());

    let (s, h, b) = app
        .operator_get_raw_headers("/zip/report", &[("accept-encoding", "gzip")])
        .await?;
    assert_eq!(s, 200, "{}", String::from_utf8_lossy(&b));
    assert_eq!(h[header::CONTENT_ENCODING], "gzip");
    assert_eq!(gunzip(&b), text());
    Ok(())
}

#[tokio::test]
async fn assets_keep_their_caching_and_small_or_streamed_bodies_go_as_they_are(
) -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Zip)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let br = [("accept-encoding", "br")];

    let (s, h, b) = app
        .get_raw_headers("/zip/_ui/assets/big-0123abcd.js", &br)
        .await?;
    assert_eq!(s, 200);
    assert_eq!(h[header::CONTENT_ENCODING], "br");
    assert_eq!(
        h[header::CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    assert_eq!(h[header::CONTENT_TYPE], "text/javascript");
    assert!(
        h.get_all(header::VARY).iter().any(|v| v
            .to_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("accept-encoding")),
        "{h:?}"
    );
    assert!(unbrotli(&b).contains("omale compresses what it serves"));

    for path in ["/zip/tiny", "/zip/events", "/zip/image"] {
        let (s, h, _) = app.get_raw_headers(path, &br).await?;
        assert_eq!(s, 200, "{path}");
        assert!(h.get(header::CONTENT_ENCODING).is_none(), "{path}: {h:?}");
    }
    let (_, h, b) = app.get_raw_headers("/zip/encoded", &br).await?;
    assert_eq!(h[header::CONTENT_ENCODING], "gzip");
    assert_eq!(String::from_utf8(b)?, text());
    Ok(())
}
