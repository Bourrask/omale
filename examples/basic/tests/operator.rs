//! An operator route reading across orgs, as shown in
//! docs/tenancy-and-auth.md. Needs the test Postgres on :5433.

use omale::{DevAuthenticator, Open};

#[tokio::test]
async fn operators_see_every_orgs_counts_members_are_refused() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        omale_example_basic::host()
            .operators(["ops"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    app.seed_membership("acme", "alice", "owner").await?;
    app.seed_membership("globex", "bob", "owner").await?;
    for (org, subject) in [("acme", "alice"), ("acme", "alice"), ("globex", "bob")] {
        let (status, _) = app
            .req(
                "POST",
                &format!("/orgs/{org}/tasks"),
                Some(subject),
                Some(serde_json::json!({"title": "t"})),
            )
            .await?;
        assert_eq!(status, 201);
    }
    app.drain().await?;

    let (status, body) = app
        .operator_req("GET", "/stats/task-counts", Some("ops"), None)
        .await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        serde_json::json!([
            {"org_id": "acme", "created": 2},
            {"org_id": "globex", "created": 1},
        ])
    );

    let (status, body) = app
        .operator_req("GET", "/tasks/by-org", Some("ops"), None)
        .await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        serde_json::json!([
            {"org_id": "acme", "tasks": 2},
            {"org_id": "globex", "tasks": 1},
        ])
    );

    let (status, body) = app
        .operator_req("GET", "/stats/task-counts", Some("alice"), None)
        .await?;
    assert_eq!(status, 403, "an org owner is not an operator");
    assert_eq!(body["error"], "operator_required");

    let (status, _) = app
        .req("GET", "/stats/task-counts", Some("ops"), None)
        .await?;
    assert_eq!(status, 404, "the app listener never serves operator routes");
    Ok(())
}
