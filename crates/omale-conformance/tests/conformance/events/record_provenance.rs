//! An event type's `Event::TRUST` names whose records the host believes, on
//! live delivery and snapshot bootstrap alike. Two trust declarations for one
//! subject fail the boot: a same-subject type cannot opt out of the check.

use std::sync::{Arc, Mutex};

use omale::{
    contract, Ack, Consumes, DevAuthenticator, Event, Host, Module, ModuleTx, Necessity, Open,
    Produces, Replicates, Snapshot, Snapshots, Trust,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A record believed only from declared authorities.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct Ledgered {
    entry: String,
}

impl Event for Ledgered {
    const NAME: &'static str = "omale.test.ledgered";
    const TRUST: Trust = Trust::Authorities;
}

/// A record believed only from the declared directory.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct TeamClosed {
    team: String,
}

impl Event for TeamClosed {
    const NAME: &'static str = "omale.test.team_closed";
    const TRUST: Trust = Trust::Directory;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct NoteFiled {
    note: String,
}

impl Event for NoteFiled {
    const NAME: &'static str = "omale.test.note_filed";
}

/// The same subject as [`Ledgered`], declared without its trust rule: what a
/// module would write to read forged records.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct LedgeredAnyone {
    entry: String,
}

impl Event for LedgeredAnyone {
    const NAME: &'static str = "omale.test.ledgered";
}

#[derive(Clone, Default)]
struct Watcher {
    seen: Arc<Mutex<Vec<String>>>,
}

impl Watcher {
    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
    fn saw(&self, what: impl Into<String>) -> anyhow::Result<Ack> {
        self.seen.lock().unwrap().push(what.into());
        Ok(Ack::Done)
    }
}

impl Module for Watcher {
    type Config = ();
    fn name(&self) -> &'static str {
        "watcher"
    }
    contract! {
        consumes: [Ledgered, TeamClosed, NoteFiled],
    }
}

#[async_trait::async_trait]
impl Consumes<Ledgered> for Watcher {
    const NECESSITY: Necessity = Necessity::Optional;
    async fn handle(&self, _: Ledgered, _: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        self.saw("ledgered")
    }
}

#[async_trait::async_trait]
impl Consumes<TeamClosed> for Watcher {
    const NECESSITY: Necessity = Necessity::Optional;
    async fn handle(&self, _: TeamClosed, _: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        self.saw("team_closed")
    }
}

#[async_trait::async_trait]
impl Consumes<NoteFiled> for Watcher {
    const NECESSITY: Necessity = Necessity::Optional;
    async fn handle(&self, _: NoteFiled, _: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        self.saw("note")
    }
}

fn host(watcher: Watcher) -> Host<omale::Gated> {
    Host::new()
        .module(watcher)
        .module(omale::testing::StandIn("dir"))
        .directory("dir")
        .module(omale::testing::StandIn("ledger"))
        .authorities(["ledger"])
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

fn ledgered() -> Ledgered {
    Ledgered {
        entry: "e-1".into(),
    }
}

fn team_closed() -> TeamClosed {
    TeamClosed { team: "t-1".into() }
}

#[tokio::test]
async fn authority_records_reach_modules_only_from_declared_authorities() -> anyhow::Result<()> {
    let watcher = Watcher::default();
    let app = omale::testing::spawn(host(watcher.clone())).await?;

    app.deliver("rogue", &ledgered()).await?;
    app.deliver("dir", &ledgered()).await?;
    assert!(watcher.seen().is_empty(), "a forged record was delivered");

    app.deliver("ledger", &ledgered()).await?;
    assert_eq!(watcher.seen(), ["ledgered"]);
    Ok(())
}

#[tokio::test]
async fn directory_records_reach_modules_only_from_the_declared_directory() -> anyhow::Result<()> {
    let watcher = Watcher::default();
    let app = omale::testing::spawn(host(watcher.clone())).await?;

    app.deliver("rogue", &team_closed()).await?;
    app.deliver("ledger", &team_closed()).await?;
    assert!(watcher.seen().is_empty(), "a forged record was delivered");

    app.deliver("dir", &team_closed()).await?;
    assert_eq!(watcher.seen(), ["team_closed"]);
    Ok(())
}

#[tokio::test]
async fn records_trusting_anyone_pass_from_their_producer() -> anyhow::Result<()> {
    let watcher = Watcher::default();
    let app = omale::testing::spawn(host(watcher.clone())).await?;
    app.deliver("notes", &NoteFiled { note: "n-1".into() })
        .await?;
    assert_eq!(watcher.seen(), ["note"]);
    Ok(())
}

/// Consumes the ledger subject through a type that trusts anyone.
#[derive(Clone, Default)]
struct Lenient(Watcher);

impl Module for Lenient {
    type Config = ();
    fn name(&self) -> &'static str {
        "lenient"
    }
    contract! {
        consumes: [LedgeredAnyone],
    }
}

#[async_trait::async_trait]
impl Consumes<LedgeredAnyone> for Lenient {
    const NECESSITY: Necessity = Necessity::Optional;
    async fn handle(&self, _: LedgeredAnyone, _: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        self.0.saw("lenient")
    }
}

#[tokio::test]
async fn two_trust_declarations_for_one_subject_fail_the_boot() -> anyhow::Result<()> {
    let err = omale::testing::spawn(
        Host::new()
            .module(Watcher::default())
            .module(Lenient::default())
            .module(omale::testing::StandIn("dir"))
            .directory("dir")
            .module(omale::testing::StandIn("ledger"))
            .authorities(["ledger"])
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await
    .err()
    .expect("conflicting trust must fail the boot");
    let msg = format!("{err:#}");
    for part in [
        "omale.test.ledgered",
        "watcher",
        "lenient",
        "Authorities",
        "Any",
    ] {
        assert!(msg.contains(part), "{part:?} missing from: {msg}");
    }
    Ok(())
}

struct Ledger {
    name: &'static str,
}

impl Module for Ledger {
    type Config = ();
    fn name(&self) -> &'static str {
        self.name
    }
    contract! {
        produces: [Ledgered],
        snapshot: [Ledgered],
    }
}

impl Produces<Ledgered> for Ledger {}

#[async_trait::async_trait]
impl Snapshots<Ledgered> for Ledger {
    async fn snapshot(
        &self,
        _: &mut ModuleTx<'_, Self>,
    ) -> anyhow::Result<Vec<Snapshot<Ledgered>>> {
        Ok(vec![ledgered().into()])
    }
}

/// A replica of the ledger, fed by snapshot on first boot.
#[derive(Clone, Default)]
struct Books(Watcher);

impl Module for Books {
    type Config = ();
    fn name(&self) -> &'static str {
        "books"
    }
    contract! {
        replicates: [Ledgered],
    }
}

#[async_trait::async_trait]
impl Replicates<Ledgered> for Books {
    const NECESSITY: Necessity = Necessity::Optional;
    async fn fold(&self, ev: Ledgered, _: &mut ModuleTx<'_, Self>) -> anyhow::Result<()> {
        self.0.saw(ev.entry)?;
        Ok(())
    }
}

fn ledger_host(producer: &'static str, books: Books) -> Host<omale::Gated> {
    let host = Host::new().module(Ledger { name: producer }).module(books);
    // A rogue producer leaves the declared authority to a stand-in.
    let host = if producer == "ledger" {
        host
    } else {
        host.module(omale::testing::StandIn("ledger"))
    };
    host.authorities(["ledger"])
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

#[tokio::test]
async fn snapshot_bootstrap_is_held_to_the_same_trust() -> anyhow::Result<()> {
    let trusted = Books::default();
    let _app = omale::testing::spawn(ledger_host("ledger", trusted.clone())).await?;
    assert_eq!(
        trusted.0.seen(),
        ["e-1"],
        "a declared authority's snapshot feeds the replica"
    );

    let forged = Books::default();
    let _app = omale::testing::spawn(ledger_host("rogue", forged.clone())).await?;
    assert!(
        forged.0.seen().is_empty(),
        "a snapshot from a module that is not a declared authority fed the replica"
    );
    Ok(())
}
