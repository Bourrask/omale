//! `contract!` reads the same whether or not the last group ends in a comma.

use omale::{contract, Ack, Consumes, DevAuthenticator, Host, Module, ModuleTx, Open, Produces};

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
struct Rang {
    n: i32,
}
impl omale::Event for Rang {
    const SUBJECT: &'static str = "rang";
}

struct Trailing;
impl Produces<Rang> for Trailing {}
#[async_trait::async_trait]
impl Module for Trailing {
    type Config = ();
    fn name(&self) -> &'static str {
        "trailing"
    }
    contract! {
        produces: [Rang],
    }
}

struct Bare;
#[async_trait::async_trait]
impl Consumes<Rang> for Bare {
    async fn handle(&self, _ev: Rang, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        Ok(Ack::Done)
    }
}
#[async_trait::async_trait]
impl Module for Bare {
    type Config = ();
    fn name(&self) -> &'static str {
        "bare"
    }
    contract! {
        consumes: [Rang]
    }
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
struct Tolled {
    n: i32,
}
impl omale::Event for Tolled {
    const SUBJECT: &'static str = "tolled";
}

struct BareSnapshot;
impl Produces<Tolled> for BareSnapshot {}
#[async_trait::async_trait]
impl omale::Snapshots<Tolled> for BareSnapshot {
    async fn snapshot(&self, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Vec<Tolled>> {
        Ok(Vec::new())
    }
}
#[async_trait::async_trait]
impl Module for BareSnapshot {
    type Config = ();
    fn name(&self) -> &'static str {
        "bare-snapshot"
    }
    contract! {
        produces: [Tolled],
        snapshot: Tolled
    }
}

#[tokio::test]
async fn trailing_comma_is_optional() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Trailing)
            .module(Bare)
            .module(BareSnapshot)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let contracts = app.debug_source().contracts;
    let of = |m: &str| contracts.iter().find(|c| c.module == m).unwrap();
    assert_eq!(of("trailing").produces, ["rang"]);
    assert_eq!(of("bare").consumes, ["rang"]);
    assert_eq!(of("bare-snapshot").produces, ["tolled"]);
    Ok(())
}
