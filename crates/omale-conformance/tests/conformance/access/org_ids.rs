//! `*` is the row-level-security value for "every org": an org id that
//! reads as it (or as nothing) must never reach a binding: not through a
//! membership record, not through a route, not through `tx_for_org`.

use omale::{
    get, org_scoped, ApiRouter, AppCtx, DevAuthenticator, Host, MembershipChanged, Module,
    ModuleCtx, Open, OrgId, OrgScope, Role, SubjectId,
};

/// An org table behind an org-scoped route.
struct Notes;

impl Module for Notes {
    type Config = ();
    fn name(&self) -> &'static str {
        "notes"
    }
    fn migrator(&self) -> Option<sqlx::migrate::Migrator> {
        Some(sqlx::migrate!("./migrations_vault"))
    }
    fn org_tables(&self) -> &'static [&'static str] {
        &["secrets"]
    }
    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        let mc = mc.clone();
        Some(org_scoped(ApiRouter::new().api_route(
            "/notes",
            get(move |scope: OrgScope| async move {
                let mut tx = scope.tx(&mc).await.expect("bind");
                let rows: Vec<String> =
                    sqlx::query_scalar("SELECT value FROM secrets ORDER BY value")
                        .fetch_all(tx.conn())
                        .await
                        .expect("read");
                axum::Json(rows)
            }),
        )))
    }
}

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Notes)
        .module(omale::testing::StandIn("dir"))
        .directory("dir")
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn member(subject: &str, org: &str) -> MembershipChanged {
    MembershipChanged {
        subject: SubjectId(subject.into()),
        org: OrgId(org.into()),
        role: Some(Role("member".into())),
    }
}

async fn spawn_with_notes() -> anyhow::Result<omale::testing::TestApp> {
    let app = omale::testing::spawn(host()).await?;
    for org in ["acme", "globex"] {
        app.as_module_org(
            "notes",
            org,
            &format!("INSERT INTO secrets (org_id, value) VALUES ('{org}', '{org} secret')"),
        )
        .await?;
    }
    Ok(app)
}

#[tokio::test]
async fn a_membership_in_org_star_reads_nothing() -> anyhow::Result<()> {
    let app = spawn_with_notes().await?;
    app.deliver("dir", &member("mallory", "*")).await?;

    for path in ["/notes/orgs/*/notes", "/notes/orgs/%2A/notes"] {
        let (status, body) = app.req("GET", path, Some("mallory"), None).await?;
        assert_eq!(status.as_u16(), 403, "{path}: {body:?}");
    }
    let folded: i64 = sqlx::query_scalar("SELECT count(*) FROM omale.membership WHERE org = '*'")
        .fetch_one(&app.debug_source().host_pool)
        .await?;
    assert_eq!(folded, 0, "the record was folded");
    Ok(())
}

#[tokio::test]
async fn invalid_org_ids_never_bind() -> anyhow::Result<()> {
    let app = spawn_with_notes().await?;
    let mc = app.module_ctx::<Notes>("notes");
    for bad in ["*", "", "   ", "acme*", "acme\n", "\t"] {
        assert!(
            mc.tx_for_org(&OrgId(bad.into())).await.is_err(),
            "{bad:?} was bound"
        );
        app.deliver("dir", &member("mallory", bad)).await?;
    }
    let folded: i64 = sqlx::query_scalar("SELECT count(*) FROM omale.membership")
        .fetch_one(&app.debug_source().host_pool)
        .await?;
    assert_eq!(folded, 0, "an invalid org id was folded");
    Ok(())
}

#[tokio::test]
async fn legitimate_org_ids_keep_working() -> anyhow::Result<()> {
    let app = spawn_with_notes().await?;
    let uuid = "3f2b8c1e-9a4d-4e6f-8b2a-1c3d5e7f9a0b";
    for org in [uuid, "acme co", "org-a", "org_1", "Acme.Inc"] {
        app.as_module_org(
            "notes",
            org,
            &format!("INSERT INTO secrets (org_id, value) VALUES ('{org}', '{org} secret')"),
        )
        .await?;
        app.deliver("dir", &member("alice", org)).await?;
        let path = format!("/notes/orgs/{}/notes", org.replace(' ', "%20"));
        let (status, body) = app.req("GET", &path, Some("alice"), None).await?;
        assert_eq!(status.as_u16(), 200, "{org}: {body:?}");
        assert_eq!(body, serde_json::json!([format!("{org} secret")]), "{org}");
    }
    app.deliver("dir", &member("alice", "acme")).await?;
    let (status, body) = app
        .req("GET", "/notes/orgs/acme/notes", Some("alice"), None)
        .await?;
    assert_eq!(status.as_u16(), 200);
    assert_eq!(body, serde_json::json!(["acme secret"]));
    Ok(())
}
