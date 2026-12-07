//! A module reads grants through a declared replica in its own schema, fed
//! only by declared authorities and bootstrapped from a snapshot when it
//! joins late.

use omale::{DevAuthenticator, Grant, GrantSubject, GrantedLimit, Host, Open, SubjectId};
use omale_conformance::{grant_cap, metered_limit, Biller, Metered, RES_CAP};

fn both() -> Host<omale::Gated> {
    Host::new()
        .module(Biller)
        .module(Metered)
        .authorities(["biller"])
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

#[tokio::test]
async fn the_replica_folds_grants_and_reads_limits() -> anyhow::Result<()> {
    let app = omale::testing::spawn(both()).await?;
    let biller = app.module_ctx::<Biller>("biller");
    let metered = app.module_ctx::<Metered>("metered");

    grant_cap(&biller, "alice", 5).await?;
    app.drain().await?;
    assert_eq!(
        metered_limit(&metered, "alice").await?,
        GrantedLimit::Bounded(5),
        "the grant folded into the module's own replica"
    );
    assert_eq!(
        metered_limit(&metered, "bob").await?,
        GrantedLimit::NoGrant,
        "an ungranted subject reads NoGrant"
    );

    // Re-emitting replaces; negative means unlimited.
    grant_cap(&biller, "alice", -1).await?;
    app.drain().await?;
    assert_eq!(
        metered_limit(&metered, "alice").await?,
        GrantedLimit::Unlimited
    );
    Ok(())
}

#[tokio::test]
async fn a_grant_from_a_non_authority_never_reaches_the_fold() -> anyhow::Result<()> {
    let app = omale::testing::spawn(both()).await?;
    let metered = app.module_ctx::<Metered>("metered");

    // The payload claims the biller, but provenance is the envelope source.
    app.deliver(
        "rogue",
        &Grant {
            subject: GrantSubject::Subject(SubjectId("alice".into())),
            features: Default::default(),
            limits: [(RES_CAP.to_string(), 99)].into_iter().collect(),
            valid_until: None,
            source: "biller".to_string(),
        },
    )
    .await?;
    assert_eq!(
        metered_limit(&metered, "alice").await?,
        GrantedLimit::NoGrant,
        "a forged grant must not fold into the module replica"
    );
    Ok(())
}

#[tokio::test]
async fn a_late_joining_replica_bootstraps_from_the_authority_snapshot() -> anyhow::Result<()> {
    // Boot 1: the authority alone; its relayed outbox rows are gone by
    // the time the replica joins.
    let first = omale::testing::spawn(
        Host::new()
            .module(Biller)
            .authorities(["biller"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    grant_cap(&first.module_ctx::<Biller>("biller"), "alice", 7).await?;
    first.drain().await?;
    assert_eq!(first.outbox_len("biller").await?, 0, "events are gone");
    let url = first.database_url();
    drop(first);

    let second = omale::testing::spawn_on(both(), &url).await?;
    assert_eq!(
        metered_limit(&second.module_ctx::<Metered>("metered"), "alice").await?,
        GrantedLimit::Bounded(7),
        "the replica was bootstrapped from the authority's current truth"
    );
    Ok(())
}
