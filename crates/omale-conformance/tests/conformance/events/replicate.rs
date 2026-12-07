//! A replica joining a database where its producer already has state is fed
//! the producer's snapshot before serving, exactly once.

use omale::{DevAuthenticator, Host, Open};
use omale_conformance::{mirror_rows, set_name, Mirror, Registry};

fn both() -> Host<omale::Gated> {
    Host::new()
        .module(Registry)
        .module(Mirror)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

#[tokio::test]
async fn replica_folds_the_live_flow() -> anyhow::Result<()> {
    let app = omale::testing::spawn(both()).await?;

    set_name(&app.module_ctx("registry"), "greeting", "hello").await?;
    set_name(&app.module_ctx("registry"), "farewell", "bye").await?;
    app.drain().await?;

    let rows = mirror_rows(&app.module_ctx("mirror")).await?;
    assert_eq!(
        rows,
        vec![
            ("farewell".to_string(), "bye".to_string()),
            ("greeting".to_string(), "hello".to_string()),
        ],
        "the generated consumer folded both events"
    );

    // An update replaces, never appends.
    set_name(&app.module_ctx("registry"), "greeting", "hi").await?;
    app.drain().await?;
    let rows = mirror_rows(&app.module_ctx("mirror")).await?;
    assert_eq!(rows[1], ("greeting".to_string(), "hi".to_string()));
    Ok(())
}

#[tokio::test]
async fn late_joining_replica_bootstraps_from_the_snapshot() -> anyhow::Result<()> {
    // Boot 1: the producer alone; its relayed outbox rows are gone by the
    // time the mirror joins.
    let first = omale::testing::spawn(
        Host::new()
            .module(Registry)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    set_name(&first.module_ctx("registry"), "greeting", "hello").await?;
    set_name(&first.module_ctx("registry"), "farewell", "bye").await?;
    first.drain().await?;
    assert_eq!(first.outbox_len("registry").await?, 0, "events are gone");
    let url = first.database_url();
    drop(first);

    let second = omale::testing::spawn_on(both(), &url).await?;
    let rows = mirror_rows(&second.module_ctx("mirror")).await?;
    assert_eq!(
        rows,
        vec![
            ("farewell".to_string(), "bye".to_string()),
            ("greeting".to_string(), "hello".to_string()),
        ],
        "the replica was bootstrapped from the producer's current truth"
    );

    set_name(&second.module_ctx("registry"), "motto", "compose").await?;
    second.drain().await?;
    assert_eq!(mirror_rows(&second.module_ctx("mirror")).await?.len(), 3);
    drop(second);

    let third = omale::testing::spawn_on(both(), &url).await?;
    assert_eq!(mirror_rows(&third.module_ctx("mirror")).await?.len(), 3);
    let inbox = third.inbox("mirror").await?;
    assert_eq!(
        inbox.len(),
        3,
        "2 bootstrap deliveries + 1 live delivery, none repeated: {inbox:?}"
    );
    Ok(())
}
