//! `GET /_omale/me` sits inside the same auth chain as module routes on both
//! listeners: a shell's "who am I" can never disagree with what the
//! routes see.

use omale::{DevAuthenticator, Host, Open};

fn host() -> Host<omale::Gated> {
    Host::new()
        .authenticator(DevAuthenticator {
            default_subject: None,
            promote_on_operator_listener: true,
        })
        .operators(["root"])
        .entitlement(Open)
}

#[tokio::test]
async fn me_answers_subject_operator_and_live_memberships() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    app.seed_membership("acme", "alice", "owner").await?;
    app.seed_membership("globex", "alice", "member").await?;
    app.seed_membership("acme", "bob", "member").await?;
    app.seed_membership("initech", "alice", "member").await?;
    let owner = sqlx::PgPool::connect(&app.database_url()).await?;
    sqlx::query(
        "UPDATE omale.membership SET revoked = true WHERE org = 'initech' AND subject = 'alice'",
    )
    .execute(&owner)
    .await?;

    let (status, me) = app.req("GET", "/_omale/me", Some("alice"), None).await?;
    assert_eq!(status, 200, "{me}");
    assert_eq!(me["subject"], "alice");
    assert_eq!(me["operator"], false);
    assert_eq!(
        me["orgs"],
        serde_json::json!([
            { "org": "acme", "role": "owner" },
            { "org": "globex", "role": "member" },
        ]),
        "sorted by org, only alice's, no tombstones"
    );

    // A subject with no memberships: an empty list, not an error.
    let (status, me) = app.req("GET", "/_omale/me", Some("carol"), None).await?;
    assert_eq!(status, 200);
    assert_eq!(me["orgs"], serde_json::json!([]));

    // Marked by the operator policy, after the auth chain.
    let (_, me) = app.req("GET", "/_omale/me", Some("root"), None).await?;
    assert_eq!(me["operator"], true);
    Ok(())
}

#[tokio::test]
async fn me_is_inside_the_auth_chain_on_both_listeners() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;

    // A 200: a shell's session check logs no error for every visitor.
    let anonymous = serde_json::json!({ "subject": null, "operator": false, "orgs": [] });
    let (status, me) = app.req("GET", "/_omale/me", None, None).await?;
    assert_eq!((status.as_u16(), me), (200, anonymous.clone()));
    let (status, me) = app.operator_req("GET", "/_omale/me", None, None).await?;
    assert_eq!((status.as_u16(), me), (200, anonymous));

    // The operator listener answers too, with its own listener-scoped marking.
    let (status, me) = app
        .operator_req_headers(
            "GET",
            "/_omale/me",
            &[("x-debug-subject", "bob"), ("x-debug-operator", "true")],
            None,
        )
        .await?;
    assert_eq!(status, 200, "{me}");
    assert_eq!(me["subject"], "bob");
    assert_eq!(me["operator"], true);
    Ok(())
}

#[tokio::test]
async fn me_is_documented() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let (_, api) = app.req("GET", "/openapi.json", None, None).await?;
    let op = &api["paths"]["/_omale/me"]["get"];
    assert!(op.is_object(), "documented: {}", api["paths"]);
    Ok(())
}
