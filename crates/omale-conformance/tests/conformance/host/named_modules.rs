//! `.authorities`, `.essential` and `.directory` name modules; a name the
//! product does not compose fails the boot; a typo cannot silently drop
//! every grant or leave a module gated.

use omale::{DevAuthenticator, GrantSubject, Host, Open, SubjectId};
use omale_conformance::{Biller, Premium};

async fn boot_err(host: Host<omale::Gated>) -> String {
    match omale::testing::spawn(host).await {
        Ok(_) => panic!("a name the product does not compose must fail the boot"),
        Err(err) => format!("{err:#}"),
    }
}

#[tokio::test]
async fn an_authority_that_is_not_composed_fails_boot() {
    let err = boot_err(
        Host::new()
            .module(Biller)
            .module(Premium)
            .authorities(["biler"])
            .entitlement(Open),
    )
    .await;
    for part in [".authorities", "'biler'", "biller", "premium"] {
        assert!(err.contains(part), "{part:?} missing from: {err}");
    }
}

#[tokio::test]
async fn an_essential_module_that_is_not_composed_fails_boot() {
    let err = boot_err(
        Host::new()
            .module(Premium)
            .essential(["premuim"])
            .entitlement(Open),
    )
    .await;
    for part in [".essential", "'premuim'", "premium"] {
        assert!(err.contains(part), "{part:?} missing from: {err}");
    }
}

#[tokio::test]
async fn a_directory_that_is_not_composed_fails_boot() {
    let err = boot_err(
        Host::new()
            .module(Premium)
            .directory("members")
            .entitlement(Open),
    )
    .await;
    for part in [".directory", "'members'", "premium"] {
        assert!(err.contains(part), "{part:?} missing from: {err}");
    }
}

/// Module selection may leave the authority to another instance: it is still
/// composed, and this instance boots.
#[tokio::test]
async fn a_composed_but_deselected_authority_boots() -> anyhow::Result<()> {
    omale::testing::spawn(
        Host::new()
            .module(Biller)
            .module(Premium)
            .authorities(["biller"])
            .enabled_modules(["premium"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    Ok(())
}

/// A test stands an authority in by name and grants through it, without
/// composing the real module.
#[tokio::test]
async fn a_stand_in_authority_grants_in_tests() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Premium)
            .module(omale::testing::StandIn("admin"))
            .authorities(["admin"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let (status, _) = app.req("GET", "/premium", Some("alice"), None).await?;
    assert_eq!(status, 403);
    app.grant(
        "admin",
        GrantSubject::Subject(SubjectId("alice".into())),
        &["premium.feature"],
    )
    .await?;
    let (status, _) = app.req("GET", "/premium", Some("alice"), None).await?;
    assert_eq!(status, 200);
    Ok(())
}
