use std::collections::BTreeMap;
use std::sync::Arc;

use omale::{get, ApiRouter, AppCtx, Dir, Listener};
use serde::Serialize;

use crate::head::{with_page_head, with_translation_opt_out};
use crate::pages::{serve_html, serve_variant, PageVariants, Served};
use crate::{PageHead, ShellConfig};

/// The embedded build of a shell SPA made with `@omale/shell-kit/vite`.
/// [`Shell`](crate::Shell) is one; a product shell is a product-local module
/// that is `mount_at_root`, declares [`SHARED`](crate::SHARED) and serves
/// [`Bundle::router`] on both listeners.
///
/// Client pages live under `/ui/*`, where a hard reload never collides with a
/// `/<module-id>` API mount.
pub struct Bundle {
    dir: &'static Dir<'static>,
    base: &'static str,
    /// Bare specifier → absolute URL of its hashed vendor chunk.
    imports: BTreeMap<String, String>,
    main_entry_url: Option<String>,
}

impl Bundle {
    /// `base` must equal the kit plugin's `base`, e.g. `"/_web/"`. Entries
    /// are found by name (`main`, `vendor-<stem>`), not hashed file name:
    /// the build is free to rename chunks.
    pub fn new(dir: &'static Dir<'static>, base: &'static str) -> Self {
        let manifest: BTreeMap<String, serde_json::Value> = dir
            .get_file(".vite/manifest.json")
            .and_then(|f| serde_json::from_slice(f.contents()).ok())
            .unwrap_or_default();
        let url = |entry: &serde_json::Value| {
            let file = entry.get("file")?.as_str()?;
            dir.get_file(file)?;
            Some(format!("{base}{file}"))
        };
        let entries = || {
            manifest.values().filter_map(|e| {
                let is_entry = e.get("isEntry").and_then(|v| v.as_bool()) == Some(true);
                Some((e.get("name")?.as_str()?, e)).filter(|_| is_entry)
            })
        };
        let imports = entries()
            .filter_map(|(name, e)| {
                let stem = name.strip_prefix("vendor-")?;
                Some((vendor_specifier(stem).to_string(), url(e)?))
            })
            .collect();
        let main_entry_url = entries()
            .find(|(name, _)| *name == "main")
            .and_then(|(_, e)| url(e));
        Self {
            dir,
            base,
            imports,
            main_entry_url,
        }
    }

    /// Call from the module's `start`: a missing entry or React vendor chunk
    /// would otherwise serve a blank page instead of failing boot.
    pub fn check(&self, module: &str) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.main_entry_url.is_some(),
            "{module}: embedded ui/dist has no resolvable 'main' entry in \
             .vite/manifest.json; rebuild its UI (with @omale/shell-kit/vite)"
        );
        for spec in [
            "react",
            "react-dom",
            "react-dom/client",
            "react/jsx-runtime",
        ] {
            anyhow::ensure!(
                self.imports.contains_key(spec),
                "{module}: embedded ui/dist has no vendor entry for '{spec}'; rebuild its UI \
                 (with @omale/shell-kit/vite)"
            );
        }
        Ok(())
    }

    /// The same bundle serves both listeners; the page learns which it is on
    /// from `window.__OMALE_SHELL__.listener`.
    pub fn router(&self, cfg: &ShellConfig, listener: Listener) -> ApiRouter<AppCtx> {
        self.router_with(cfg, listener, &BundleOptions::default())
    }

    /// A page path must not collide with a module API route: `/auth/login`
    /// next to a module mounted at `/auth` is fine as long as that module has
    /// no `/login` route; axum refuses an overlap at boot.
    pub fn router_with(
        &self,
        cfg: &ShellConfig,
        listener: Listener,
        opts: &BundleOptions,
    ) -> ApiRouter<AppCtx> {
        let html = self.index_html_with(cfg, listener, &opts.product);
        let page = |path: &str| -> Arc<str> {
            match opts.page_heads.get(path) {
                Some(head) => with_page_head(&html, head).into(),
                None => html.clone(),
            }
        };
        let variants = |path: &str| -> Option<Arc<Served>> {
            let v = opts.page_variants.get(path)?;
            Some(Arc::new(Served {
                default: page(path),
                docs: v
                    .heads
                    .iter()
                    .map(|(k, head)| (k.clone(), with_page_head(&html, head).into()))
                    .collect(),
                choose: v.choose.clone(),
                vary: v.vary,
            }))
        };
        let mut router = ApiRouter::new();
        let mut headed: Vec<&String> = opts
            .page_heads
            .keys()
            .chain(opts.page_variants.keys())
            .filter(|p| p.as_str() != "/" && !opts.pages.contains(p))
            .collect();
        headed.dedup();
        for path in opts.pages.iter().chain(headed) {
            router = match variants(path) {
                Some(v) => router.route(path, axum::routing::get(serve_variant(v))),
                None => router.route(path, axum::routing::get(serve_html(page(path)))),
            };
        }
        router = match variants("/") {
            Some(v) => router.api_route("/", get(serve_variant(v))),
            None => router.api_route("/", get(serve_html(page("/")))),
        };
        router = with_favicon(router, self.dir);
        router
            // Plain routes: the history fallback and assets don't belong in
            // the OpenAPI document.
            .route("/ui/{*rest}", axum::routing::get(serve_html(html.clone())))
            .route(
                &format!("{}{{*path}}", self.base),
                omale::frontend::serve_dir_route(self.dir),
            )
    }

    #[cfg(test)]
    fn index_html(&self, cfg: &ShellConfig, listener: Listener) -> Arc<str> {
        self.index_html_with(cfg, listener, &serde_json::Value::Null)
    }

    fn index_html_with(
        &self,
        cfg: &ShellConfig,
        listener: Listener,
        product: &serde_json::Value,
    ) -> Arc<str> {
        let raw = with_translation_opt_out(
            self.dir
                .get_file("index.html")
                .and_then(|f| f.contents_utf8())
                .unwrap_or(
                    "<!doctype html><html><head></head><body><div id=\"root\"></div></body></html>",
                ),
        );
        let importmap = inline_json(&serde_json::json!({ "imports": self.imports }));
        let runtime = inline_json(&RuntimeConfig {
            title: &cfg.title,
            remote_overrides: cfg
                .remote_overrides
                .iter()
                .filter_map(|(id, o)| Some((id.as_str(), o.for_listener(listener)?)))
                .collect(),
            listener: match listener {
                Listener::App => "app",
                Listener::Operator => "operator",
            },
            product,
        });
        let inject = format!(
            "<script type=\"importmap\">{importmap}</script>\
             <script>window.__OMALE_SHELL__ = {runtime};</script>"
        );
        // An import map only applies to module scripts that come after it.
        let at = raw
            .find("<head")
            .and_then(|i| raw[i..].find('>').map(|j| i + j + 1))
            .unwrap_or(0);
        let mut html = String::with_capacity(raw.len() + inject.len());
        html.push_str(&raw[..at]);
        html.push_str(&inject);
        html.push_str(&raw[at..]);
        html.into()
    }
}

/// Browsers ask for `/favicon.ico` on pages the SPA does not render (the API
/// docs, a JSON route opened in a tab): a bundle shipping `favicon.svg`
/// answers it there too; every current browser takes an SVG icon.
fn with_favicon(router: ApiRouter<AppCtx>, dir: &'static Dir<'static>) -> ApiRouter<AppCtx> {
    let Some(file) = dir.get_file("favicon.svg") else {
        return router;
    };
    let svg = file.contents();
    router.route(
        "/favicon.ico",
        axum::routing::get(move || async move {
            (
                [
                    (axum::http::header::CONTENT_TYPE, "image/svg+xml"),
                    (axum::http::header::CACHE_CONTROL, "public, max-age=86400"),
                ],
                svg,
            )
        }),
    )
}

/// A `/` can't live in an entry name; vendor entries spell subpath
/// specifiers with `-`: `react-dom-client` → `react-dom/client`. Other stems
/// map verbatim; a trailing extension is ignored.
pub fn vendor_specifier(file: &str) -> &str {
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    match stem {
        "react-dom-client" => "react-dom/client",
        "react-jsx-runtime" => "react/jsx-runtime",
        "react-jsx-dev-runtime" => "react/jsx-dev-runtime",
        other => other,
    }
}

/// Read by the SPA as `window.__OMALE_SHELL__`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeConfig<'a> {
    title: &'a str,
    /// Already resolved to this listener's surface.
    remote_overrides: BTreeMap<&'a str, &'a str>,
    listener: &'a str,
    #[serde(skip_serializing_if = "serde_json::Value::is_null")]
    product: &'a serde_json::Value,
}

#[derive(Clone, Debug, Default)]
pub struct BundleOptions {
    /// Client routes outside `/ui/*` that must answer `index.html` on a hard
    /// load, such as public pages an external party links to (axum path
    /// syntax).
    pub pages: Vec<String>,
    /// Inlined as `window.__OMALE_SHELL__.product` (`null` = absent). Served
    /// to anonymous visitors: never put a secret here.
    pub product: serde_json::Value,
    /// Route path → that page's own head. A path not in `pages` is served as
    /// a page too.
    pub page_heads: BTreeMap<String, PageHead>,
    /// Route path → variants chosen per request, falling back to the
    /// `page_heads` entry (or the template) when none is chosen.
    pub page_variants: BTreeMap<String, PageVariants>,
}

/// Escapes every `<`: no `</script>` or `<!--` can appear; `<` only occurs
/// inside JSON strings, where `<` is equivalent.
fn inline_json(value: &impl Serialize) -> String {
    serde_json::to_string(value)
        .expect("serializable")
        .replace('<', "\\u003c")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle;

    #[test]
    fn vendor_specifiers() {
        assert_eq!(vendor_specifier("react"), "react");
        assert_eq!(vendor_specifier("react.ts"), "react");
        assert_eq!(vendor_specifier("react-dom"), "react-dom");
        assert_eq!(vendor_specifier("react-dom-client"), "react-dom/client");
        assert_eq!(vendor_specifier("react-jsx-runtime"), "react/jsx-runtime");
    }

    #[test]
    fn inline_json_cannot_close_script() {
        let s = inline_json(&serde_json::json!({ "x": "</script><!--" }));
        assert!(!s.contains('<'), "{s}");
        let back: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(back["x"], "</script><!--");
    }

    #[test]
    fn injection_precedes_every_module_script_and_names_the_listener() {
        for (listener, name) in [(Listener::App, "app"), (Listener::Operator, "operator")] {
            let html = bundle().index_html(&ShellConfig::default(), listener);
            let map = html.find("type=\"importmap\"").expect("importmap");
            let head = html.find("<head").unwrap();
            assert!(head < map);
            if let Some(module) = html.find("type=\"module\"") {
                assert!(map < module, "{html}");
            }
            assert!(html.contains(&format!("\"listener\":\"{name}\"")), "{html}");
        }
    }

    #[test]
    fn served_html_opts_out_of_machine_translation() {
        static EMPTY: Dir<'static> = Dir::new("", &[]);
        let fallback = Bundle::new(&EMPTY, "/_x/");
        let old_template = "<!doctype html><html lang=\"en\"><head><title>t</title></head>\
                            <body><div id=\"root\"></div></body></html>";
        let rewritten = with_translation_opt_out(old_template);
        for html in [
            bundle().index_html(&ShellConfig::default(), Listener::App),
            fallback.index_html(&ShellConfig::default(), Listener::App),
            rewritten.as_str().into(),
        ] {
            let tag = &html[html.find("<html").expect("html tag")..];
            let tag = &tag[..tag.find('>').unwrap()];
            assert!(tag.contains("translate=\"no\""), "{html}");
            assert_eq!(html.matches("translate=\"no\"").count(), 1, "{html}");
            assert_eq!(
                html.matches("<meta name=\"google\" content=\"notranslate\"")
                    .count(),
                1,
                "{html}"
            );
        }
        for html in [
            bundle().index_html(&ShellConfig::default(), Listener::App),
            fallback.index_html(&ShellConfig::default(), Listener::App),
        ] {
            assert!(
                !html.contains("lang=\"en\""),
                "no static language claim: {html}"
            );
        }
        assert_eq!(with_translation_opt_out(&rewritten), rewritten);
    }

    #[test]
    fn product_config_is_inlined_only_when_set() {
        let plain = bundle().index_html(&ShellConfig::default(), Listener::App);
        assert!(!plain.contains("\"product\""), "{plain}");
        let html = bundle().index_html_with(
            &ShellConfig::default(),
            Listener::App,
            &serde_json::json!({ "idp": "</script>" }),
        );
        assert!(
            html.contains(concat!(r#""product":{"idp":""#, "\\u003c", r#"/script>"}"#)),
            "{html}"
        );
    }

    #[cfg(feature = "ui")]
    #[test]
    fn the_embedded_bundle_resolves_by_entry_name() {
        use crate::{ASSET_PREFIX, ID, UI};
        let b = bundle();
        b.check(ID).expect("complete bundle");
        let main = b.main_entry_url.as_deref().unwrap();
        assert!(main.starts_with(ASSET_PREFIX));
        assert!(UI.get_file(&main[ASSET_PREFIX.len()..]).is_some());
        for spec in ["react/jsx-dev-runtime", "react-dom/client"] {
            assert!(b.imports[spec].starts_with(ASSET_PREFIX), "{spec}");
        }
    }
}
