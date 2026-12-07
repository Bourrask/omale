//! Route-level feature gates follow the same rules as module gates. A
//! subject-level route also passes for a membership in an entitled org, but a
//! grantless member (a "biller") gets nothing through the org.

use crate::support::{grant, paid, UI};
use std::collections::BTreeMap;

use omale::{
    get, org_scoped, requires, ApiRouter, AppCtx, Availability, DevAuthenticator, Frontend,
    GrantSubject, Host, MembershipChanged, Module, ModuleCtx, NavEntry, Open, OrgId, OrgScope,
    Requirements, Role, SubjectId, UiSurface,
};

/// One module, several features, each gating its own routes and nav entry.
struct Tools;

impl Module for Tools {
    type Config = ();
    fn name(&self) -> &'static str {
        "tools"
    }
    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(
            ApiRouter::new()
                .api_route(
                    "/reports",
                    get(|| async { "reports" }).route_layer(requires(paid("reports"))),
                )
                .api_route(
                    "/export",
                    get(|| async { "export" }).route_layer(requires(paid("export"))),
                )
                // Ungated sibling: the module itself declares no feature.
                .api_route("/free", get(|| async { "free" }))
                .api_route(
                    "/notes",
                    get(|| async { "notes" })
                        .post(|| async { "written" })
                        .route_layer(requires(paid("notes").when_denied(Availability::ReadOnly))),
                )
                // Inside org_scoped: the gate sees the guard's OrgScope.
                .merge(org_scoped(
                    ApiRouter::new().api_route(
                        "/reports",
                        get(|s: OrgScope| async move { s.org().0.clone() })
                            .route_layer(requires(paid("reports"))),
                    ),
                ))
                // Outside org_scoped (a sub-router layer): the gate resolves
                // the org from the `{org_id}` path parameter itself.
                .merge(
                    org_scoped(ApiRouter::new().api_route(
                        "/export",
                        get(|s: OrgScope| async move { s.org().0.clone() }),
                    ))
                    .route_layer(requires(paid("export"))),
                )
                // A layer OUTSIDE the gate reads its refusal (`GateRefused`)
                // off the response and answers it as the body.
                .merge(
                    org_scoped(ApiRouter::new().api_route("/audited", get(|| async { "audited" })))
                        .route_layer(requires(paid("export")))
                        .route_layer(axum::middleware::map_response(observe_refusal)),
                ),
        )
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(UiSurface {
                assets: &UI,
                entry: "src/main.ts",
                nav: &[
                    NavEntry {
                        label: "Home",
                        path: "/ui/tools",
                    },
                    NavEntry {
                        label: "Reports",
                        path: "/ui/tools/reports",
                    },
                    NavEntry {
                        label: "Export",
                        path: "/ui/tools/export",
                    },
                ],
            }),
            operator: None,
            shared: &[],
        })
    }
    fn nav_requires(&self) -> Vec<(&'static str, Requirements)> {
        vec![
            ("/ui/tools/reports", paid("reports")),
            ("/ui/tools/export", paid("export")),
        ]
    }
}

/// What a layer outside the gate sees of a refusal: the `GateRefused`
/// response extension, echoed as the body.
async fn observe_refusal(resp: axum::response::Response) -> axum::response::Response {
    use axum::response::IntoResponse;
    match resp.extensions().get::<omale::GateRefused>().cloned() {
        Some(r) => (
            resp.status(),
            axum::Json(serde_json::json!({ "feature": r.feature, "org_member": r.org_member })),
        )
            .into_response(),
        None => resp,
    }
}

/// A module-level gate on org-scoped routes: grantless applies here too.
struct Team;

impl Module for Team {
    type Config = ();
    fn name(&self) -> &'static str {
        "team"
    }
    fn requires(&self) -> Requirements {
        paid("team")
    }
    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(
            ApiRouter::new()
                .api_route("/me", get(|| async { "me" }))
                .merge(org_scoped(ApiRouter::new().api_route(
                    "/board",
                    get(|s: OrgScope| async move { s.org().0.clone() }),
                ))),
        )
    }
}

fn base() -> Host {
    Host::new()
        .module(Tools)
        .module(Team)
        .module(omale::testing::StandIn("dir"))
        .directory("dir")
        .module(omale::testing::StandIn("billing"))
        .authorities(["billing"])
        .grantless_roles(["biller"])
        .authenticator(DevAuthenticator::default())
}

fn member(subject: &str, org: &str, role: &str) -> MembershipChanged {
    MembershipChanged {
        subject: SubjectId(subject.into()),
        org: OrgId(org.into()),
        role: Some(Role(role.into())),
    }
}

fn org(id: &str) -> GrantSubject {
    GrantSubject::Org(OrgId(id.into()))
}

/// acme holds reports + export + team; globex holds nothing.
/// alice: acme member (+ globex member). carol: acme biller (grantless).
/// bob: globex member. dave: in no org.
async fn seeded(host: Host<omale::Gated>) -> anyhow::Result<omale::testing::TestApp> {
    let app = omale::testing::spawn(host).await?;
    app.deliver("dir", &member("alice", "acme", "member"))
        .await?;
    app.deliver("dir", &member("alice", "globex", "member"))
        .await?;
    app.deliver("dir", &member("carol", "acme", "biller"))
        .await?;
    app.deliver("dir", &member("bob", "globex", "member"))
        .await?;
    app.deliver(
        "billing",
        &grant(org("acme"), &["reports", "export", "team"]),
    )
    .await?;
    Ok(app)
}

async fn status(app: &omale::testing::TestApp, path: &str, who: &str) -> u16 {
    app.req("GET", path, Some(who), None)
        .await
        .expect("request")
        .0
        .as_u16()
}

#[tokio::test]
async fn a_route_requires_its_own_feature() -> anyhow::Result<()> {
    let app = omale::testing::spawn(base().entitlement(Open)).await?;
    app.deliver(
        "billing",
        &grant(
            GrantSubject::Subject(SubjectId("erin".into())),
            &["reports"],
        ),
    )
    .await?;

    assert_eq!(status(&app, "/tools/reports", "erin").await, 200);
    assert_eq!(
        status(&app, "/tools/export", "erin").await,
        403,
        "export not held"
    );
    assert_eq!(status(&app, "/tools/free", "erin").await, 200);
    assert_eq!(status(&app, "/tools/reports", "frank").await, 403);
    assert_eq!(status(&app, "/tools/free", "frank").await, 200, "ungated");

    // The refusal is the module gate's shape.
    let (_, body) = app.req("GET", "/tools/export", Some("erin"), None).await?;
    assert_eq!(body["error"], "entitlement");

    assert_eq!(status(&app, "/tools/notes", "frank").await, 200);
    let (s, _) = app.req("POST", "/tools/notes", Some("frank"), None).await?;
    assert_eq!(s, 403);
    Ok(())
}

#[tokio::test]
async fn subject_routes_pass_through_a_membership_in_an_entitled_org() -> anyhow::Result<()> {
    let app = seeded(base().entitlement(Open)).await?;
    assert_eq!(
        status(&app, "/tools/reports", "alice").await,
        200,
        "alice is a member of acme"
    );
    assert_eq!(
        status(&app, "/tools/reports", "carol").await,
        403,
        "a biller receives no org grants"
    );
    assert_eq!(status(&app, "/tools/reports", "bob").await, 403, "globex");
    assert_eq!(status(&app, "/tools/reports", "dave").await, 403, "no org");
    // Module-level gate on a subject-level route: same rule.
    assert_eq!(status(&app, "/team/me", "alice").await, 200);
    assert_eq!(status(&app, "/team/me", "carol").await, 403);
    Ok(())
}

#[tokio::test]
async fn org_routes_check_the_path_org_only() -> anyhow::Result<()> {
    let app = seeded(base().entitlement(Open)).await?;
    for path in ["/tools/orgs/acme/reports", "/tools/orgs/acme/export"] {
        assert_eq!(status(&app, path, "alice").await, 200, "{path}");
        assert_eq!(status(&app, path, "carol").await, 403, "biller: {path}");
        assert_eq!(status(&app, path, "bob").await, 403, "non-member: {path}");
    }
    // alice's acme membership confers nothing while acting in globex.
    for path in ["/tools/orgs/globex/reports", "/tools/orgs/globex/export"] {
        assert_eq!(status(&app, path, "alice").await, 403, "{path}");
    }
    // Module-level gate on an org route: the biller is refused too.
    assert_eq!(status(&app, "/team/orgs/acme/board", "alice").await, 200);
    assert_eq!(status(&app, "/team/orgs/acme/board", "carol").await, 403);
    Ok(())
}

#[tokio::test]
async fn a_refusal_names_its_feature_and_the_membership_to_outer_layers() -> anyhow::Result<()> {
    let app = seeded(base().entitlement(Open)).await?;
    let refusal = |org: &'static str, who: &'static str| {
        let app = &app;
        async move {
            app.req(
                "GET",
                &format!("/tools/orgs/{org}/audited"),
                Some(who),
                None,
            )
            .await
            .expect("request")
        }
    };
    let (s, body) = refusal("acme", "alice").await;
    assert_eq!((s.as_u16(), body.as_str()), (200, Some("audited")));
    // A member of an org lacking the feature: the org's refusal.
    let (s, body) = refusal("globex", "alice").await;
    assert_eq!(s, 403);
    assert_eq!(
        body,
        serde_json::json!({ "feature": "export", "org_member": true })
    );
    // Not a receiving member: a grantless member, a non-member.
    for (org, who) in [("acme", "carol"), ("acme", "bob"), ("acme", "dave")] {
        let (s, body) = refusal(org, who).await;
        assert_eq!(s, 403, "{who}");
        assert_eq!(
            body,
            serde_json::json!({ "feature": "export", "org_member": false }),
            "{who}"
        );
    }
    Ok(())
}

fn nav(doc: &serde_json::Value) -> BTreeMap<String, (serde_json::Value, serde_json::Value)> {
    doc["modules"]
        .as_array()
        .expect("modules")
        .iter()
        .find(|m| m["id"] == "tools")
        .expect("tools listed")["ui"]["nav"]
        .as_array()
        .expect("nav")
        .iter()
        .map(|n| {
            (
                n["path"].as_str().unwrap().to_string(),
                (n["feature"].clone(), n["state"].clone()),
            )
        })
        .collect()
}

#[tokio::test]
async fn manifest_reflects_nav_requirements() -> anyhow::Result<()> {
    let app = seeded(base().entitlement(Open)).await?;
    app.deliver(
        "billing",
        &grant(
            GrantSubject::Subject(SubjectId("dave".into())),
            &["reports"],
        ),
    )
    .await?;

    let get = |who: &'static str, q: &'static str| {
        let app = &app;
        async move {
            let (s, doc) = app
                .req("GET", &format!("/manifest.json{q}"), Some(who), None)
                .await
                .expect("manifest");
            assert_eq!(s, 200, "{who}{q}: {doc}");
            nav(&doc)
        }
    };

    let dave = get("dave", "").await;
    assert_eq!(
        dave["/ui/tools"],
        (serde_json::Value::Null, "enabled".into())
    );
    assert_eq!(
        dave["/ui/tools/reports"],
        ("reports".into(), "enabled".into())
    );
    assert_eq!(dave["/ui/tools/export"], ("export".into(), "locked".into()));

    let alice = get("alice", "").await;
    assert_eq!(alice["/ui/tools/export"].1, "enabled", "member of acme");
    let alice_globex = get("alice", "?org=globex").await;
    assert_eq!(
        alice_globex["/ui/tools/export"].1, "locked",
        "globex holds nothing"
    );
    // Pinned: the manifest does not know which routes a nav entry's page
    // calls; in globex it shows locked a page whose subject-level route
    // alice's acme membership still serves.
    assert_eq!(
        status(&app, "/tools/orgs/globex/export", "alice").await,
        403
    );
    assert_eq!(status(&app, "/tools/export", "alice").await, 200);

    let carol = get("carol", "").await;
    assert_eq!(carol["/ui/tools/export"].1, "locked", "biller");
    let carol_acme = get("carol", "?org=acme").await;
    assert_eq!(carol_acme["/ui/tools/export"].1, "locked", "biller in acme");
    Ok(())
}

#[tokio::test]
async fn operators_and_essential_modules_bypass_route_gates() -> anyhow::Result<()> {
    let app = seeded(base().entitlement(Open)).await?;
    let op = [("x-debug-subject", "root"), ("x-debug-operator", "true")];
    // (Org routes still need membership: the tenancy guard is not a gate.)
    for path in ["/tools/reports", "/tools/export", "/team/me"] {
        let (s, _) = app.req_headers("GET", path, &op, None).await?;
        assert_eq!(s, 200, "operator: {path}");
    }
    let (s, _) = app.req_headers("POST", "/tools/notes", &op, None).await?;
    assert_eq!(s, 200);
    let (_, doc) = app.req_headers("GET", "/manifest.json", &op, None).await?;
    assert!(nav(&doc).values().all(|(_, st)| st == "enabled"), "{doc}");

    let app = seeded(base().essential(["tools"]).entitlement(Open)).await?;
    assert_eq!(status(&app, "/tools/export", "dave").await, 200);
    assert_eq!(status(&app, "/tools/orgs/globex/export", "bob").await, 200);
    let (_, doc) = app.req("GET", "/manifest.json", Some("dave"), None).await?;
    assert!(nav(&doc).values().all(|(_, st)| st == "enabled"), "{doc}");
    Ok(())
}

#[tokio::test]
async fn a_nav_requirement_naming_no_nav_entry_fails_boot() {
    struct Stray;
    impl Module for Stray {
        type Config = ();
        fn name(&self) -> &'static str {
            "stray"
        }
        fn frontend(&self) -> Option<Frontend> {
            Tools.frontend()
        }
        fn nav_requires(&self) -> Vec<(&'static str, Requirements)> {
            vec![("/ui/nowhere", paid("reports"))]
        }
    }
    let host = Host::new()
        .module(Stray)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open);
    let err = omale::testing::spawn(host)
        .await
        .err()
        .expect("boot must fail");
    assert!(err.to_string().contains("/ui/nowhere"), "{err}");
}

/// A veto aimed at the subject is final on a subject-level gate: a membership
/// in an entitled org must not undo it, on the route or in the manifest.
#[tokio::test]
async fn a_subject_deny_is_not_undone_by_an_org_membership() -> anyhow::Result<()> {
    /// Suspends alice (subject checks only); abstains on everything else.
    struct Suspended;
    #[async_trait::async_trait]
    impl omale::Entitlement for Suspended {
        async fn check(&self, req: &omale::Check) -> omale::Verdict {
            match &req.subject {
                omale::CheckSubject::Subject(s) if s.0 == "alice" => {
                    omale::Verdict::Deny("access suspended".into())
                }
                _ => omale::Verdict::Abstain,
            }
        }
    }
    let app = seeded(base().entitlement(Suspended)).await?;
    assert_eq!(status(&app, "/tools/reports", "alice").await, 403, "vetoed");
    let (_, body) = app
        .req("GET", "/tools/reports", Some("alice"), None)
        .await?;
    assert!(body.to_string().contains("access suspended"), "{body}");
    assert_eq!(status(&app, "/team/me", "alice").await, 403, "module gate");
    let (_, doc) = app
        .req("GET", "/manifest.json", Some("alice"), None)
        .await?;
    assert_eq!(nav(&doc)["/ui/tools/reports"].1, "locked", "{doc}");
    // The veto names the subject only: acting in acme is an org check.
    assert_eq!(status(&app, "/tools/orgs/acme/reports", "alice").await, 200);
    Ok(())
}
