//! A feature gate on one route of an org-scoped router, as shown in
//! docs/gating.md. Needs the test Postgres on :5433.

use axum::extract::Extension;
use omale::testing::StandIn;
use omale::{
    get, org_scoped, requires, Access, ApiError, ApiRouter, AppCtx, DevAuthenticator, GrantSubject,
    Host, Module, ModuleCtx, Open, OrgId, OrgScope, Requirements,
};

pub struct Notes;

#[async_trait::async_trait]
impl Module for Notes {
    type Config = ();
    fn name(&self) -> &'static str {
        "notes"
    }

    fn mount_at_root(&self) -> bool {
        true
    }

    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        // `route_layer` covers only the routes added before it: the gate
        // stays on the export and the list stays free.
        let export = ApiRouter::new()
            .api_route("/notes/export", get(export_notes))
            .route_layer(requires(
                Requirements::feature("notes.export").when_unclaimed(Access::None),
            ));
        Some(org_scoped(
            ApiRouter::new()
                .api_route("/notes", get(list_notes))
                .merge(export)
                .layer(Extension(mc.clone())),
        ))
    }
}

async fn list_notes(scope: OrgScope) -> String {
    format!("notes of {}", scope.org().0)
}

async fn export_notes(
    scope: OrgScope,
    Extension(mc): Extension<ModuleCtx<Notes>>,
) -> Result<String, ApiError> {
    let tx = scope.tx(&mc).await?;
    tx.commit().await?;
    Ok(format!("export of {}", scope.org().0))
}

#[tokio::test]
async fn the_export_needs_the_feature_the_list_does_not() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Notes)
            // Stand-ins only occupy the names the host must see composed.
            .module(StandIn("members"))
            .module(StandIn("admin"))
            .directory("members")
            .authorities(["admin"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    app.seed_membership("acme", "alice", "member").await?;

    let (status, _) = app
        .req("GET", "/orgs/acme/notes", Some("alice"), None)
        .await?;
    assert_eq!(status, 200);
    let (status, body) = app
        .req("GET", "/orgs/acme/notes/export", Some("alice"), None)
        .await?;
    assert_eq!(status, 403);
    assert_eq!(body["error"], "entitlement");

    app.grant(
        "admin",
        GrantSubject::Org(OrgId("acme".into())),
        &["notes.export"],
    )
    .await?;
    let (status, _) = app
        .req("GET", "/orgs/acme/notes/export", Some("alice"), None)
        .await?;
    assert_eq!(status, 200);
    Ok(())
}
