//! Grants from declared authorities drive the entitlement gate; grants from
//! anyone else are ignored.

use omale::{DevAuthenticator, Grant, GrantSubject, Host, Open, SubjectId};
use omale_conformance::Premium;
use std::collections::{BTreeMap, BTreeSet};

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Premium)
        .module(omale::testing::StandIn("billing"))
        .authorities(["billing"])
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn grant(subject: GrantSubject, feature: &str) -> Grant {
    Grant {
        subject,
        features: BTreeSet::from([feature.to_string()]),
        limits: BTreeMap::new(),
        valid_until: None,
        source: "billing".to_string(),
    }
}

#[tokio::test]
async fn a_per_subject_grant_unlocks_only_that_subject() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;

    let (status, body) = app.req("GET", "/premium", Some("alice"), None).await?;
    assert_eq!(status, 403, "premium is not free");
    assert_eq!(
        body,
        serde_json::json!({
            "error": "entitlement",
            "reason": "feature 'premium.feature' is not granted",
        })
    );

    app.deliver(
        "billing",
        &grant(
            GrantSubject::Subject(SubjectId("alice".into())),
            "premium.feature",
        ),
    )
    .await?;
    let (status, _) = app.req("GET", "/premium", Some("alice"), None).await?;
    assert_eq!(status, 200, "alice's grant unlocks premium");
    let (status, _) = app.req("GET", "/premium", Some("bob"), None).await?;
    assert_eq!(status, 403, "bob has no grant");

    Ok(())
}

#[tokio::test]
async fn a_deployment_grant_unlocks_everyone() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    app.deliver(
        "billing",
        &grant(GrantSubject::Deployment, "premium.feature"),
    )
    .await?;
    for who in ["alice", "bob", "carol"] {
        let (status, _) = app.req("GET", "/premium", Some(who), None).await?;
        assert_eq!(status, 200, "deployment grant unlocks {who}");
    }
    Ok(())
}

#[tokio::test]
async fn a_grant_from_a_non_authority_is_ignored() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    app.deliver("rogue", &grant(GrantSubject::Deployment, "premium.feature"))
        .await?;
    let (status, _) = app.req("GET", "/premium", Some("alice"), None).await?;
    assert_eq!(status, 403, "a forged grant must not unlock anything");
    Ok(())
}

#[tokio::test]
async fn revoking_a_grant_re_locks() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    app.deliver(
        "billing",
        &grant(
            GrantSubject::Subject(SubjectId("alice".into())),
            "premium.feature",
        ),
    )
    .await?;
    assert_eq!(
        app.req("GET", "/premium", Some("alice"), None).await?.0,
        200
    );

    // Grants are current truth: an empty grant from the same source and
    // scope revokes.
    app.deliver(
        "billing",
        &Grant {
            subject: GrantSubject::Subject(SubjectId("alice".into())),
            features: BTreeSet::new(),
            limits: BTreeMap::new(),
            valid_until: None,
            source: "billing".to_string(),
        },
    )
    .await?;
    assert_eq!(
        app.req("GET", "/premium", Some("alice"), None).await?.0,
        403,
        "revoked"
    );
    Ok(())
}

/// The gate fails closed: when the grants read errors, no module falls back
/// to its `when_unclaimed`, not even the default `Full`.
#[tokio::test]
async fn a_grants_lookup_failure_refuses_rather_than_falls_open() -> anyhow::Result<()> {
    struct Soft;
    impl omale::Module for Soft {
        type Config = ();
        fn name(&self) -> &'static str {
            "soft"
        }
        fn requires(&self) -> omale::Requirements {
            omale::Requirements::feature("soft")
        }
        fn routes(&self, _mc: &omale::ModuleCtx<Self>) -> Option<omale::ApiRouter<omale::AppCtx>> {
            Some(omale::ApiRouter::new().api_route("/", omale::get(|| async { "soft" })))
        }
    }
    let app = omale::testing::spawn(
        Host::new()
            .module(Soft)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let (status, _) = app.req("GET", "/soft", Some("alice"), None).await?;
    assert_eq!(status, 200, "unclaimed ⇒ Full");

    // Break the grants read.
    let pool = sqlx::PgPool::connect(&app.database_url()).await?;
    sqlx::query("ALTER TABLE omale.grants RENAME TO grants_gone")
        .execute(&pool)
        .await?;
    let (status, _) = app.req("GET", "/soft", Some("alice"), None).await?;
    assert_ne!(status, 200, "a failed lookup must not open the gate");
    Ok(())
}
