//! Consumers subscribe to `<producer>.<name>`: a name produced by two
//! modules would leave one producer's events unheard. Shared `omale.*`
//! records are not namespaced and may have several producers.

use omale::{
    contract, Ack, Consumes, DevAuthenticator, Event, Grant, Host, Module, ModuleTx, Open, Produces,
};

#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
struct Created {
    n: i32,
}
impl Event for Created {
    const NAME: &'static str = "dup.created";
}

struct Alpha;
impl Produces<Created> for Alpha {}
#[async_trait::async_trait]
impl Module for Alpha {
    type Config = ();
    fn name(&self) -> &'static str {
        "alpha"
    }
    contract! { produces: [Created] }
}

struct Beta;
impl Produces<Created> for Beta {}
#[async_trait::async_trait]
impl Module for Beta {
    type Config = ();
    fn name(&self) -> &'static str {
        "beta"
    }
    contract! { produces: [Created] }
}

struct Watcher;
#[async_trait::async_trait]
impl Consumes<Created> for Watcher {
    async fn handle(&self, _ev: Created, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        Ok(Ack::Done)
    }
}
#[async_trait::async_trait]
impl Module for Watcher {
    type Config = ();
    fn name(&self) -> &'static str {
        "watcher"
    }
    contract! { consumes: [Created] }
}

#[tokio::test]
async fn two_producers_of_one_name_fail_the_boot() {
    let host = Host::new()
        .module(Beta)
        .module(Alpha)
        .module(Watcher)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open);
    let err = match omale::testing::spawn(host).await {
        Ok(_) => panic!("must refuse to start"),
        Err(e) => e,
    };
    assert_eq!(
        err.to_string(),
        "event name 'dup.created' is produced by both 'alpha' and 'beta': event names must \
         be unique in a host (rename one, e.g. 'book.created')"
    );
}

struct BillerA;
impl Produces<Grant> for BillerA {}
#[async_trait::async_trait]
impl Module for BillerA {
    type Config = ();
    fn name(&self) -> &'static str {
        "biller-a"
    }
    contract! { produces: [Grant] }
}

struct BillerB;
impl Produces<Grant> for BillerB {}
#[async_trait::async_trait]
impl Module for BillerB {
    type Config = ();
    fn name(&self) -> &'static str {
        "biller-b"
    }
    contract! { produces: [Grant] }
}

#[tokio::test]
async fn shared_records_may_have_several_producers() -> anyhow::Result<()> {
    omale::testing::spawn(
        Host::new()
            .module(BillerA)
            .module(BillerB)
            .authorities(["biller-a", "biller-b"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    Ok(())
}
