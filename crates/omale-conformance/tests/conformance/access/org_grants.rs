//! An org grant unlocks a feature-gated module's org-scoped routes for the
//! org's members and never for anyone else; the manifest answers the same
//! question per org.

use crate::support::UI;
use std::collections::{BTreeMap, BTreeSet};

use omale::{
    get, org_scoped, Access, ApiRouter, AppCtx, DevAuthenticator, Frontend, Grant, GrantSubject,
    Host, MembershipChanged, Module, ModuleCtx, Open, OrgId, OrgScope, Requirements, Role,
    SubjectId, UiSurface,
};

/// A paid-only module whose routes are org-scoped, plus a user UI surface.
struct Teamwork;

impl Module for Teamwork {
    type Config = ();
    fn name(&self) -> &'static str {
        "teamwork"
    }
    fn requires(&self) -> Requirements {
        Requirements::feature("team.feature").when_unclaimed(Access::None)
    }
    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(org_scoped(ApiRouter::new().api_route(
            "/board",
            get(|s: OrgScope| async move { s.org().0.clone() }),
        )))
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(UiSurface {
                assets: &UI,
                entry: "src/main.ts",
                nav: &[],
            }),
            operator: None,
            shared: &[],
        })
    }
}

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Teamwork)
        .module(omale::testing::StandIn("dir"))
        .directory("dir")
        .module(omale::testing::StandIn("billing"))
        .authorities(["billing"])
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn membership(subject: &str, org: &str) -> MembershipChanged {
    MembershipChanged {
        subject: SubjectId(subject.into()),
        org: OrgId(org.into()),
        role: Some(Role("member".into())),
    }
}

fn org_grant(org: &str) -> Grant {
    Grant {
        subject: GrantSubject::Org(OrgId(org.into())),
        features: BTreeSet::from(["team.feature".to_string()]),
        limits: BTreeMap::new(),
        valid_until: None,
        source: "billing".to_string(),
    }
}

async fn seeded() -> anyhow::Result<omale::testing::TestApp> {
    let app = omale::testing::spawn(host()).await?;
    app.deliver("dir", &membership("alice", "acme")).await?;
    app.deliver("dir", &membership("bob", "globex")).await?;
    Ok(app)
}

#[tokio::test]
async fn an_org_grant_unlocks_org_scoped_routes_for_its_members_only() -> anyhow::Result<()> {
    let app = seeded().await?;

    let (status, _) = app
        .req("GET", "/teamwork/orgs/acme/board", Some("alice"), None)
        .await?;
    assert_eq!(status, 403, "team.feature is not free");

    app.deliver("billing", &org_grant("acme")).await?;

    let (status, body) = app
        .req("GET", "/teamwork/orgs/acme/board", Some("alice"), None)
        .await?;
    assert_eq!(
        status, 200,
        "acme's grant unlocks teamwork for alice: {body}"
    );
    assert_eq!(body, "acme");

    let (status, _) = app
        .req("GET", "/teamwork/orgs/globex/board", Some("bob"), None)
        .await?;
    assert_eq!(status, 403, "globex has no grant");

    let (status, _) = app
        .req("GET", "/teamwork/orgs/acme/board", Some("bob"), None)
        .await?;
    assert_eq!(status, 403, "bob is not in acme");
    Ok(())
}

#[tokio::test]
async fn a_revoked_member_loses_the_org_grant() -> anyhow::Result<()> {
    let app = seeded().await?;
    app.deliver("billing", &org_grant("acme")).await?;
    assert_eq!(
        app.req("GET", "/teamwork/orgs/acme/board", Some("alice"), None)
            .await?
            .0,
        200
    );
    app.deliver(
        "dir",
        &MembershipChanged {
            subject: SubjectId("alice".into()),
            org: OrgId("acme".into()),
            role: None,
        },
    )
    .await?;
    assert_eq!(
        app.req("GET", "/teamwork/orgs/acme/board", Some("alice"), None)
            .await?
            .0,
        403
    );
    Ok(())
}

fn state(doc: &serde_json::Value) -> serde_json::Value {
    doc["modules"]
        .as_array()
        .expect("modules array")
        .iter()
        .find(|m| m["id"] == "teamwork")
        .expect("teamwork listed")["ui"]["state"]
        .clone()
}

#[tokio::test]
async fn manifest_evaluates_the_gate_per_org() -> anyhow::Result<()> {
    let app = seeded().await?;
    app.deliver("billing", &org_grant("acme")).await?;

    // No org context: per subject — alice holds no grant of her own, but a
    // membership in an entitled org counts on subject-level gates (route_gates.rs);
    // bob's only org holds nothing.
    let (status, doc) = app
        .req("GET", "/manifest.json", Some("alice"), None)
        .await?;
    assert_eq!(status, 200);
    assert_eq!(state(&doc), "enabled");
    let (_, doc) = app.req("GET", "/manifest.json", Some("bob"), None).await?;
    assert_eq!(state(&doc), "locked");

    let (status, doc) = app
        .req("GET", "/manifest.json?org=acme", Some("alice"), None)
        .await?;
    assert_eq!(status, 200);
    assert_eq!(state(&doc), "enabled");

    let (_, doc) = app
        .req("GET", "/manifest.json?org=globex", Some("bob"), None)
        .await?;
    assert_eq!(state(&doc), "locked");

    // A non-member cannot borrow an org's context.
    let (status, _) = app
        .req("GET", "/manifest.json?org=acme", Some("bob"), None)
        .await?;
    assert_eq!(status, 403, "not a member of acme");
    Ok(())
}
