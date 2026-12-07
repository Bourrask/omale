//! Needs the test Postgres on :5433.

use std::sync::{Arc, OnceLock};

use omale::__include_dir::{Dir, DirEntry, File};
use omale::{ApiRouter, AppCtx, DevAuthenticator, Host, Listener, Module, ModuleCtx, Open};
use omale_shell::{Bundle, BundleOptions, PageHead, PageVariants, ShellConfig};

static UI: Dir<'static> = Dir::new(
    "",
    &[DirEntry::File(File::new(
        "index.html",
        b"<!doctype html><html><head><title>Product</title>\
          <meta name=\"description\" content=\"Generic\" /></head>\
          <body><div id=\"root\"></div></body></html>",
    ))],
);

fn bundle() -> &'static Bundle {
    static B: OnceLock<Bundle> = OnceLock::new();
    B.get_or_init(|| Bundle::new(&UI, "/_p/"))
}

fn head(title: &str, body: &str) -> PageHead {
    PageHead {
        lang: Some("fr".into()),
        title: Some(title.into()),
        description: Some(format!("{title}, described")),
        canonical: Some(format!("https://example.test/{title}")),
        head: String::new(),
        body: body.into(),
    }
}

struct ProductShell;

impl Module for ProductShell {
    type Config = ShellConfig;

    fn name(&self) -> &'static str {
        "product-shell"
    }

    fn mount_at_root(&self) -> bool {
        true
    }

    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        let opts = BundleOptions {
            pages: vec!["/about".into(), "/legal/{*rest}".into()],
            page_heads: [
                ("/".to_string(), head("Home", "<h1>Home</h1>")),
                ("/about".to_string(), head("About", "<p>About us</p>")),
                // Not in `pages`: served as a page too.
                ("/pricing".to_string(), head("Pricing", "<p>Plans</p>")),
            ]
            .into(),
            // `/` and `/about` in English too, on an `x-lang: en` request.
            page_variants: ["/", "/about"]
                .into_iter()
                .map(|path| {
                    let title = if path == "/" {
                        "Home (en)"
                    } else {
                        "About (en)"
                    };
                    let variants = PageVariants {
                        heads: [("en".to_string(), head(title, "<p>In English</p>"))].into(),
                        choose: Arc::new(|p: &http::request::Parts| {
                            let en = p.headers.get("x-lang").and_then(|v| v.to_str().ok())
                                == Some("en")
                                || p.extensions
                                    .get::<omale::Subject>()
                                    .is_some_and(|s| s.id.0 == "ada");
                            Box::pin(async move { en.then(|| "en".to_string()) })
                        }),
                        vary: "x-lang",
                    };
                    (path.to_string(), variants)
                })
                .collect(),
            ..BundleOptions::default()
        };
        Some(bundle().router_with(mc.config(), Listener::App, &opts))
    }
}

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(ProductShell)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

#[tokio::test]
async fn headed_pages_carry_their_own_head_and_start() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let get = |path: &'static str| {
        let app = &app;
        async move {
            let (status, headers, body) = app.get_raw(path).await?;
            assert_eq!(status, 200, "{path}");
            assert_eq!(headers[http::header::CACHE_CONTROL], "no-cache", "{path}");
            anyhow::Ok(String::from_utf8(body.to_vec())?)
        }
    };

    for (path, title, body) in [
        ("/", "Home", "<h1>Home</h1>"),
        ("/about", "About", "<p>About us</p>"),
        ("/pricing", "Pricing", "<p>Plans</p>"),
    ] {
        let html = get(path).await?;
        assert!(
            html.contains(&format!("<title>{title}</title>")),
            "{path}: {html}"
        );
        assert!(
            html.contains(&format!(
                "<meta name=\"description\" content=\"{title}, described\" />"
            )),
            "{path}: {html}"
        );
        assert!(
            html.contains(&format!(
                "<link rel=\"canonical\" href=\"https://example.test/{title}\" />"
            )),
            "{path}: {html}"
        );
        assert!(
            html.contains(&format!("<div id=\"root\">{body}</div>")),
            "{path}: {html}"
        );
        assert!(html.contains("lang=\"fr\""), "{path}: {html}");
        assert!(html.contains("window.__OMALE_SHELL__ = "), "{path}: {html}");
    }

    // Unheaded pages keep the template's head and an empty root.
    for path in ["/ui/anything", "/legal/terms"] {
        let html = get(path).await?;
        assert!(html.contains("<title>Product</title>"), "{path}: {html}");
    }
    Ok(())
}

#[tokio::test]
async fn a_page_in_variants_answers_the_one_the_product_chooses() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    for (path, en, other) in [
        ("/", "Home (en)", "Home"),
        ("/about", "About (en)", "About"),
    ] {
        for (headers, title) in [
            (vec![("x-lang", "en")], en),
            (vec![("x-debug-subject", "ada")], en),
            (vec![("x-debug-subject", "bob")], other),
            (vec![("x-lang", "de")], other),
            (vec![], other),
        ] {
            let (status, h, body) = app.get_raw_headers(path, &headers).await?;
            assert_eq!(status, 200, "{path} {headers:?}");
            assert_eq!(h[http::header::CACHE_CONTROL], "no-cache");
            assert!(
                varies_on(&h, "x-lang"),
                "{path}: a cache keys on what the choice reads"
            );
            let html = String::from_utf8(body.to_vec())?;
            assert!(
                html.contains(&format!("<title>{title}</title>")),
                "{path} {headers:?}: {html}"
            );
            assert!(
                html.contains("window.__OMALE_SHELL__ = "),
                "still the shell document"
            );
        }
    }
    // A page without variants does not vary on what a chooser reads (the
    // compression layer may still name Accept-Encoding).
    let (_, h, _) = app.get_raw_headers("/pricing", &[("x-lang", "en")]).await?;
    assert!(!varies_on(&h, "x-lang"));
    Ok(())
}

#[tokio::test]
async fn unheaded_pages_keep_the_template() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let get = |path: &'static str| {
        let app = &app;
        async move {
            let (_, _, body) = app.get_raw(path).await?;
            anyhow::Ok(String::from_utf8(body.to_vec())?)
        }
    };
    for path in ["/ui/anything", "/legal/terms"] {
        let html = get(path).await?;
        assert!(html.contains("<title>Product</title>"), "{path}: {html}");
        assert!(html.contains("content=\"Generic\""), "{path}: {html}");
        assert!(!html.contains("canonical"), "{path}: {html}");
        assert!(html.contains("<div id=\"root\"></div>"), "{path}: {html}");
    }
    Ok(())
}

fn varies_on(h: &http::HeaderMap, name: &str) -> bool {
    h.get_all(http::header::VARY).iter().any(|v| {
        v.to_str()
            .unwrap_or_default()
            .split(',')
            .any(|n| n.trim().eq_ignore_ascii_case(name))
    })
}
