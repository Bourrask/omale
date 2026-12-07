//! `contract!` reads the same whether or not the last group ends in a comma.

use omale::{contract, Ack, Consumes, DevAuthenticator, Host, Module, ModuleTx, Open, Produces};

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
struct Rang {
    n: i32,
}
impl omale::Event for Rang {
    const NAME: &'static str = "rang";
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
    const NAME: &'static str = "tolled";
}

struct BareSnapshot;
impl Produces<Tolled> for BareSnapshot {}
#[async_trait::async_trait]
impl omale::Snapshots<Tolled> for BareSnapshot {
    async fn snapshot(
        &self,
        _tx: &mut ModuleTx<'_, Self>,
    ) -> anyhow::Result<Vec<omale::Snapshot<Tolled>>> {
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

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
struct Missing {
    n: i32,
}
impl omale::Event for Missing {
    const NAME: &'static str = "missing";
}

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
struct Owned {
    n: i32,
}
impl omale::Event for Owned {
    const NAME: &'static str = "owned";
}

/// Required and optional edges in one list, next to a bare `snapshot:`.
struct Mixed;
impl Produces<Owned> for Mixed {}
#[async_trait::async_trait]
impl omale::Snapshots<Owned> for Mixed {
    async fn snapshot(
        &self,
        _tx: &mut ModuleTx<'_, Self>,
    ) -> anyhow::Result<Vec<omale::Snapshot<Owned>>> {
        Ok(Vec::new())
    }
}
#[async_trait::async_trait]
impl Consumes<Rang> for Mixed {
    async fn handle(&self, _ev: Rang, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        Ok(Ack::Done)
    }
}
#[async_trait::async_trait]
impl Consumes<Missing> for Mixed {
    async fn handle(&self, _ev: Missing, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        Ok(Ack::Done)
    }
}
#[async_trait::async_trait]
impl omale::Replicates<Tolled> for Mixed {
    async fn fold(&self, _ev: Tolled, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<()> {
        Ok(())
    }
}
#[async_trait::async_trait]
impl Module for Mixed {
    type Config = ();
    fn name(&self) -> &'static str {
        "mixed"
    }
    contract! {
        produces: [Owned],
        consumes: [Rang, optional Missing,],
        replicates: [optional Tolled],
        snapshot: Owned,
    }
}

#[tokio::test]
async fn optional_marks_only_its_own_edge() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Trailing)
            .module(Mixed)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let contracts = app.debug_source().contracts;
    let mixed = contracts.iter().find(|c| c.module == "mixed").unwrap();
    assert_eq!(mixed.consumes, ["rang", "missing"]);
    assert_eq!(mixed.replicates, ["tolled"]);
    assert_eq!(mixed.unwired, ["missing", "tolled"]);

    let err = match omale::testing::spawn(
        Host::new()
            .module(Mixed)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await
    {
        Ok(_) => panic!("the unmarked edge stays required"),
        Err(e) => e,
    };
    assert!(err.to_string().contains("consumes 'rang'"), "{err}");
    Ok(())
}
