//! A consumer reads its module's resolved config through its transaction.

use omale::{DevAuthenticator, Host, Open};
use omale_conformance::{picked, produce_ping, Mode, Picky, Pinger};
use serde_json::json;

#[tokio::test]
async fn a_consumer_acts_on_its_config() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Pinger::new(Mode::Count))
            .module(Picky::default())
            .config_value("picky", json!({ "min": 10 }))
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let pinger = app.module_ctx::<Pinger>("pinger");
    produce_ping(&pinger, 5).await?;
    produce_ping(&pinger, 20).await?;
    app.drain().await?;

    assert_eq!(picked(&app.module_ctx::<Picky>("picky")).await?, vec![20]);
    let statuses: Vec<String> = app
        .inbox("picky")
        .await?
        .into_iter()
        .map(|(_, status, _)| status)
        .collect();
    assert_eq!(statuses, ["rejected", "done"]);
    Ok(())
}
