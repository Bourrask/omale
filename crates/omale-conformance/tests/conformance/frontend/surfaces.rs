//! A module's embedded UI assets are served with the right caching, nothing
//! un-embedded is reachable, and its operator surface exists only on the
//! operator listener, behind the same auth chain and gate.

use crate::support::{free_addr, UI};
use std::collections::{BTreeMap, BTreeSet};

use omale::{
    get, Access, ApiRouter, AppCtx, AuthError, Authenticator, DevAuthenticator, Frontend, Grant,
    GrantSubject, Host, Module, ModuleCtx, NavEntry, Open, Requirements, Subject, SubjectId,
    UiSurface,
};

/// Frontend only — no API routes: the host still mounts the asset route.
struct Panel;

impl Module for Panel {
    type Config = ();
    fn name(&self) -> &'static str {
        "panel"
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(UiSurface {
                assets: &UI,
                entry: "src/main.ts",
                nav: &[NavEntry {
                    label: "Panel",
                    path: "/ui/panel",
                }],
            }),
            operator: None,
            shared: &[],
        })
    }
}

#[tokio::test]
async fn user_surface_assets_are_served_under_module_prefix() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Panel)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;

    let (status, headers, body) = app.get_raw("/panel/_ui/assets/entry-abc12345.js").await?;
    assert_eq!(status, 200);
    assert_eq!(headers["content-type"], "text/javascript");
    assert_eq!(
        headers["cache-control"],
        "public, max-age=31536000, immutable"
    );
    assert!(String::from_utf8(body)?.contains("omale"));

    let (status, headers, _) = app.get_raw("/panel/_ui/assets/style-def67890.css").await?;
    assert_eq!(status, 200);
    assert_eq!(headers["content-type"], "text/css");

    let (status, headers, _) = app.get_raw("/panel/_ui/index.html").await?;
    assert_eq!(status, 200);
    assert_eq!(headers["cache-control"], "no-cache");

    let (status, _, _) = app.get_raw("/panel/_ui/nope.js").await?;
    assert_eq!(status, 404);

    let (status, doc) = app.req("GET", "/openapi.json", None, None).await?;
    assert_eq!(status, 200);
    assert!(
        !doc["paths"].to_string().contains("_ui"),
        "asset routes stay out of the OpenAPI document: {}",
        doc["paths"]
    );
    Ok(())
}

/// A configurable UI-bearing fixture module: name, shared pins, and an
/// optional required feature (paid-only when unclaimed).
struct Ui {
    name: &'static str,
    shared: &'static [(&'static str, &'static str)],
    feature: Option<&'static str>,
}

impl Ui {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            shared: &[],
            feature: None,
        }
    }
}

impl Module for Ui {
    type Config = ();
    fn name(&self) -> &'static str {
        self.name
    }
    fn requires(&self) -> Requirements {
        match self.feature {
            Some(f) => Requirements::feature(f).when_unclaimed(Access::None),
            None => Requirements::none(),
        }
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(UiSurface {
                assets: &UI,
                entry: "src/main.ts",
                nav: &[],
            }),
            operator: None,
            shared: self.shared,
        })
    }
}

/// No frontend at all — still listed (presence), with `ui: null`.
struct Headless;

impl Module for Headless {
    type Config = ();
    fn name(&self) -> &'static str {
        "headless"
    }
}

fn ids(doc: &serde_json::Value) -> BTreeSet<String> {
    doc["modules"]
        .as_array()
        .expect("modules array")
        .iter()
        .map(|m| m["id"].as_str().expect("id").to_string())
        .collect()
}

fn module<'a>(doc: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    doc["modules"]
        .as_array()
        .expect("modules array")
        .iter()
        .find(|m| m["id"] == id)
        .unwrap_or_else(|| panic!("module '{id}' missing from {doc}"))
}

#[tokio::test]
async fn manifest_lists_exactly_the_composed_modules() -> anyhow::Result<()> {
    let a = omale::testing::spawn(
        Host::new()
            .module(Panel)
            .module(Headless)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let b = omale::testing::spawn(
        Host::new()
            .module(Panel)
            .module(Ui::new("extra"))
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;

    let (status, doc_a) = a.req("GET", "/manifest.json", Some("alice"), None).await?;
    assert_eq!(status, 200);
    let (status, doc_b) = b.req("GET", "/manifest.json", Some("alice"), None).await?;
    assert_eq!(status, 200);

    // A module not composed into this product is simply absent, so the shell
    // needs no hand-maintained module list.
    assert_eq!(
        ids(&doc_a),
        BTreeSet::from(["panel".into(), "headless".into()])
    );
    assert_eq!(
        ids(&doc_b),
        BTreeSet::from(["panel".into(), "extra".into()])
    );
    assert_eq!(
        ids(&doc_b).difference(&ids(&doc_a)).collect::<Vec<_>>(),
        vec!["extra"]
    );

    let panel = module(&doc_a, "panel");
    assert_eq!(panel["mount"], "/panel");
    assert_eq!(panel["ui"]["entry"], "/panel/_ui/assets/entry-abc12345.js");
    assert_eq!(panel["ui"]["nav"][0]["label"], "Panel");
    assert_eq!(panel["ui"]["nav"][0]["path"], "/ui/panel");
    assert_eq!(panel["ui"]["state"], "enabled");

    let entry = panel["ui"]["entry"].as_str().unwrap_or_default();
    assert_eq!(a.get_raw(entry).await?.0, 200);

    let headless = module(&doc_a, "headless");
    assert_eq!(headless["mount"], "/headless");
    assert!(headless["ui"].is_null(), "no frontend → ui: null");

    // Public contract: documented in OpenAPI.
    let (_, api) = a.req("GET", "/openapi.json", None, None).await?;
    assert!(
        api["paths"].get("/manifest.json").is_some(),
        "manifest is documented: {}",
        api["paths"]
    );
    Ok(())
}

#[tokio::test]
async fn manifest_state_follows_the_entitlement_gate() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Ui {
                feature: Some("gated.feature"),
                ..Ui::new("gated")
            })
            .module(Ui::new("free"))
            .module(omale::testing::StandIn("billing"))
            .authorities(["billing"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;

    let state = |doc: &serde_json::Value, id: &str| module(doc, id)["ui"]["state"].clone();

    // Locked exactly where the module's own routes 403.
    let (_, doc) = app
        .req("GET", "/manifest.json", Some("alice"), None)
        .await?;
    assert_eq!(state(&doc, "gated"), "locked");
    assert_eq!(state(&doc, "free"), "enabled", "no required feature");
    assert_eq!(
        app.get_raw("/gated/_ui/assets/entry-abc12345.js").await?.0,
        403
    );

    let (_, doc) = app
        .req_headers(
            "GET",
            "/manifest.json",
            &[("x-debug-subject", "alice"), ("x-debug-operator", "true")],
            None,
        )
        .await?;
    assert_eq!(state(&doc, "gated"), "enabled");

    app.deliver(
        "billing",
        &Grant {
            subject: GrantSubject::Subject(SubjectId("alice".into())),
            features: BTreeSet::from(["gated.feature".to_string()]),
            limits: BTreeMap::new(),
            valid_until: None,
            source: "billing".to_string(),
        },
    )
    .await?;
    let (_, doc) = app
        .req("GET", "/manifest.json", Some("alice"), None)
        .await?;
    assert_eq!(state(&doc, "gated"), "enabled");
    let (_, doc) = app.req("GET", "/manifest.json", Some("bob"), None).await?;
    assert_eq!(state(&doc, "gated"), "locked");
    Ok(())
}

#[tokio::test]
async fn conflicting_shared_pins_fail_boot() -> anyhow::Result<()> {
    let host = Host::new()
        .module(Ui {
            shared: &[("react", "19.1.0")],
            ..Ui::new("one")
        })
        .module(Ui {
            shared: &[("react", "18.3.1")],
            ..Ui::new("two")
        })
        .authenticator(DevAuthenticator::default())
        .entitlement(Open);
    let err = match omale::testing::spawn(host).await {
        Ok(_) => panic!("disagreeing shared singletons must fail the boot"),
        Err(err) => err.to_string(),
    };
    for needle in ["react", "'one'", "'two'", "19.1.0", "18.3.1"] {
        assert!(err.contains(needle), "error names {needle}: {err}");
    }

    // Agreement is fine, and becomes the manifest's `shared` map.
    let app = omale::testing::spawn(
        Host::new()
            .module(Ui {
                shared: &[("react", "19.1.0")],
                ..Ui::new("one")
            })
            .module(Ui {
                shared: &[("react", "19.1.0"), ("react-dom", "19.1.0")],
                ..Ui::new("two")
            })
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let (_, doc) = app.req("GET", "/manifest.json", None, None).await?;
    assert_eq!(
        doc["shared"],
        serde_json::json!({ "react": "19.1.0", "react-dom": "19.1.0" })
    );
    Ok(())
}

/// A module with one user route, one operator route and an operator UI surface
/// (no user surface), optionally behind a required feature.
struct Backoffice {
    feature: Option<&'static str>,
}

impl Module for Backoffice {
    type Config = ();
    fn name(&self) -> &'static str {
        "backoffice"
    }
    fn requires(&self) -> Requirements {
        match self.feature {
            Some(f) => Requirements::feature(f).when_unclaimed(Access::None),
            None => Requirements::none(),
        }
    }
    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(ApiRouter::new().api_route("/public", get(|s: Subject| async move { s.id.0 })))
    }
    fn operator_routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(ApiRouter::new().api_route(
            "/stats",
            get(|s: Subject| async move { format!("stats for {}", s.id.0) }),
        ))
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: None,
            operator: Some(UiSurface {
                assets: &UI,
                entry: "src/main.ts",
                nav: &[NavEntry {
                    label: "Backoffice",
                    path: "/ui/backoffice",
                }],
            }),
            shared: &[],
        })
    }
}

const ASSET: &str = "/backoffice/_ui/assets/entry-abc12345.js";

#[tokio::test]
async fn operator_surface_is_served_only_on_the_operator_listener() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Backoffice { feature: None })
            .module(Panel)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;

    let (status, _) = app
        .req("GET", "/backoffice/stats", Some("alice"), None)
        .await?;
    assert_eq!(
        status, 404,
        "operator route must not exist on the app listener"
    );
    assert_eq!(app.get_raw(ASSET).await?.0, 404);
    let (status, body) = app
        .req("GET", "/backoffice/public", Some("alice"), None)
        .await?;
    assert_eq!((status.as_u16(), body.as_str()), (200, Some("alice")));
    assert_eq!(
        app.get_raw("/panel/_ui/assets/entry-abc12345.js").await?.0,
        200
    );

    let (status, body) = app
        .operator_req("GET", "/backoffice/stats", Some("alice"), None)
        .await?;
    assert_eq!(status, 200);
    assert_eq!(body, "stats for alice");
    let (status, headers, _) = app.operator_get_raw(ASSET).await?;
    assert_eq!(status, 200);
    assert_eq!(headers["content-type"], "text/javascript");
    let (status, _) = app
        .operator_req("GET", "/backoffice/public", Some("alice"), None)
        .await?;
    assert_eq!(
        status, 404,
        "user routes are absent from the operator listener"
    );
    assert_eq!(
        app.operator_get_raw("/panel/_ui/assets/entry-abc12345.js")
            .await?
            .0,
        404,
        "user surfaces are absent from the operator listener"
    );

    let (_, doc) = app
        .req("GET", "/manifest.json", Some("alice"), None)
        .await?;
    assert!(module(&doc, "backoffice")["ui"].is_null());
    assert!(
        !doc.to_string().contains("Backoffice"),
        "operator nav leaks into the app manifest: {doc}"
    );
    assert_eq!(module(&doc, "panel")["ui"]["state"], "enabled");
    let (status, doc) = app
        .operator_req("GET", "/manifest.json", Some("alice"), None)
        .await?;
    assert_eq!(status, 200);
    let bo = module(&doc, "backoffice");
    assert_eq!(bo["mount"], "/backoffice");
    assert_eq!(bo["ui"]["entry"], ASSET);
    assert_eq!(bo["ui"]["nav"][0]["label"], "Backoffice");
    assert_eq!(bo["ui"]["state"], "enabled");
    assert!(module(&doc, "panel")["ui"].is_null());

    let (_, api) = app.req("GET", "/openapi.json", None, None).await?;
    assert_eq!(api["info"]["title"], "omale");
    assert!(api["paths"].get("/backoffice/public").is_some());
    assert!(api["paths"].get("/backoffice/stats").is_none());
    let (status, api) = app.operator_req("GET", "/openapi.json", None, None).await?;
    assert_eq!(status, 200);
    assert_eq!(api["info"]["title"], "omale operator");
    assert!(api["paths"].get("/backoffice/stats").is_some());
    assert!(api["paths"].get("/backoffice/public").is_none());
    assert!(api["paths"].get("/manifest.json").is_some());
    assert_eq!(app.operator_get_raw("/docs").await?.0, 200);
    Ok(())
}

/// Rejects any request carrying `x-bad-token` — an authenticator that
/// answers `Invalid` rather than passing.
struct RejectBadToken;

#[async_trait::async_trait]
impl Authenticator for RejectBadToken {
    async fn authenticate(
        &self,
        parts: &http::request::Parts,
    ) -> Result<Option<Subject>, AuthError> {
        match parts.headers.get("x-bad-token") {
            Some(_) => Err(AuthError::Invalid("bad token".into())),
            None => Ok(None),
        }
    }
}

#[tokio::test]
async fn operator_listener_runs_the_same_auth_chain_and_gate() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Backoffice {
                feature: Some("backoffice.feature"),
            })
            .authenticator(RejectBadToken)
            .authenticator(DevAuthenticator {
                default_subject: None,
                ..Default::default()
            })
            .entitlement(Open),
    )
    .await?;
    let operator = [("x-debug-subject", "root"), ("x-debug-operator", "true")];

    let rejected = [("x-bad-token", "x"), operator[0], operator[1]];
    // Same answers on both listeners: no subject is refused by the module
    // gate (403), a rejected token by the auth chain before routing (401).
    for (headers, expected) in [(&[][..], 403), (&rejected[..], 401)] {
        let (app_status, app_body) = app
            .req_headers("GET", "/backoffice/public", headers, None)
            .await?;
        let (operator_status, operator_body) = app
            .operator_req_headers("GET", "/backoffice/stats", headers, None)
            .await?;
        assert_eq!(app_status, expected, "{headers:?}");
        assert_eq!(
            (operator_status, operator_body),
            (app_status, app_body),
            "{headers:?}"
        );
    }

    let (status, _) = app
        .operator_req("GET", "/backoffice/stats", Some("alice"), None)
        .await?;
    assert_eq!(status, 403);
    assert_eq!(app.operator_get_raw(ASSET).await?.0, 403);
    let (status, _) = app
        .operator_req_headers("GET", "/backoffice/stats", &operator, None)
        .await?;
    assert_eq!(status, 200);

    let (_, doc) = app
        .operator_req("GET", "/manifest.json", Some("alice"), None)
        .await?;
    assert_eq!(module(&doc, "backoffice")["ui"]["state"], "locked");
    let (_, doc) = app
        .operator_req_headers("GET", "/manifest.json", &operator, None)
        .await?;
    assert_eq!(module(&doc, "backoffice")["ui"]["state"], "enabled");
    Ok(())
}

/// Best effort: a listener still down after two seconds shows up as the
/// request failing next.
async fn wait_listening(target: std::net::SocketAddr) {
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(target).await.is_ok() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

async fn http_status(addr: std::net::SocketAddr, path: &str) -> anyhow::Result<u16> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await?;
    stream
        .write_all(
            format!(
                "GET {path} HTTP/1.1\r\nHost: t\r\nX-Debug-Subject: alice\r\n\
                 Connection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await?;
    let mut response = String::new();
    stream.read_to_string(&mut response).await?;
    let status = response
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("no status line in {response:?}"))?;
    Ok(status.parse()?)
}

/// Over real sockets: without an operator address the operator surface is
/// served nowhere, never on the app listener.
#[tokio::test]
async fn serve_binds_the_operator_surface_only_on_the_operator_address() -> anyhow::Result<()> {
    let first = omale::testing::spawn(
        Host::new()
            .module(Backoffice { feature: None })
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let url = first.database_url();

    let serve = |operator: Option<std::net::SocketAddr>| {
        let url = url.clone();
        async move {
            let addr = free_addr()?;
            let mut host = Host::new()
                .module(Backoffice { feature: None })
                .authenticator(DevAuthenticator::default())
                .entitlement(Open)
                .database_url(url)
                .spawn_relays(false)
                .addr(addr);
            if let Some(a) = operator {
                host = host.operator_addr(a);
            }
            let app = host.build().await?;
            let task = omale::spawn(app.serve());
            for target in std::iter::once(addr).chain(operator) {
                wait_listening(target).await;
            }
            anyhow::Ok((addr, task))
        }
    };

    let operator = free_addr()?;
    let (addr, task) = serve(Some(operator)).await?;
    assert_eq!(http_status(addr, "/backoffice/public").await?, 200);
    assert_eq!(http_status(addr, "/backoffice/stats").await?, 404);
    assert_eq!(http_status(addr, ASSET).await?, 404);
    assert_eq!(http_status(operator, "/backoffice/stats").await?, 200);
    assert_eq!(http_status(operator, ASSET).await?, 200);
    assert_eq!(http_status(operator, "/backoffice/public").await?, 404);
    task.abort();

    let (addr, task) = serve(None).await?;
    assert_eq!(http_status(addr, "/backoffice/public").await?, 200);
    assert_eq!(http_status(addr, "/backoffice/stats").await?, 404);
    assert_eq!(http_status(addr, ASSET).await?, 404);
    task.abort();
    Ok(())
}

/// Root-mounted routes, UI and operator UI: a remote is built for one base,
/// `/<module-id>/_ui/`, whatever the module's route mount.
struct AtRoot(&'static str);

impl Module for AtRoot {
    type Config = ();
    fn name(&self) -> &'static str {
        self.0
    }
    fn mount_at_root(&self) -> bool {
        true
    }
    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        let path: &'static str = Box::leak(format!("/{}-api", self.0).into_boxed_str());
        Some(ApiRouter::new().api_route(path, get(|| async { "ok" })))
    }
    fn frontend(&self) -> Option<Frontend> {
        let surface = || UiSurface {
            assets: &UI,
            entry: "src/main.ts",
            nav: &[],
        };
        Some(Frontend {
            user: Some(surface()),
            operator: Some(surface()),
            shared: &[],
        })
    }
}

#[tokio::test]
async fn root_mounted_module_ui_is_served_under_its_module_prefix() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(AtRoot("first"))
            .module(AtRoot("second"))
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;

    for id in ["first", "second"] {
        let asset = format!("/{id}/_ui/assets/entry-abc12345.js");
        let (_, doc) = app
            .req("GET", "/manifest.json", Some("alice"), None)
            .await?;
        assert_eq!(module(&doc, id)["mount"], "/");
        assert_eq!(module(&doc, id)["ui"]["entry"], asset.as_str());
        let (status, headers, _) = app.get_raw(&asset).await?;
        assert_eq!(status, 200, "{asset} on the app listener");
        assert_eq!(headers["content-type"], "text/javascript");
        // Chunks the entry imports resolve against the same base.
        assert_eq!(
            app.get_raw(&format!("/{id}/_ui/assets/style-def67890.css"))
                .await?
                .0,
            200
        );

        let (_, doc) = app
            .operator_req("GET", "/manifest.json", Some("alice"), None)
            .await?;
        assert_eq!(module(&doc, id)["ui"]["entry"], asset.as_str());
        assert_eq!(app.operator_get_raw(&asset).await?.0, 200);

        let (status, body) = app
            .req("GET", &format!("/{id}-api"), Some("alice"), None)
            .await?;
        assert_eq!((status.as_u16(), body.as_str()), (200, Some("ok")));
    }
    assert_eq!(app.get_raw("/_ui/assets/entry-abc12345.js").await?.0, 404);
    Ok(())
}
