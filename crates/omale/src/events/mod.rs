//! The event plane: modules integrate only through events. A module writes
//! events to its own outbox in its own transaction (`enqueue`), one leased
//! relay per module publishes them (`relay`, `lease`), and each consumer
//! receives them in a transaction that also records the inbox-dedup mark
//! (`deliver`): a state change and its event never diverge.

mod bus;
mod contract;
mod deliver;
pub mod dlq;
mod enqueue;
mod event;
mod lease;
#[cfg(feature = "nats")]
pub mod nats;
mod relay;
pub(crate) mod wiring;

pub use bus::Publisher;
pub(crate) use bus::{BoundConsumer, Bus, BusPublisher};
pub use contract::{ConsumerDecl, Contract, SnapshotDecl};
pub(crate) use contract::{DeliverFn, DeliverFuture, Delivery, SnapshotFn};
pub use enqueue::enqueue;
pub(crate) use event::{decode_event, published_name, row_actor};
pub use event::{
    Ack, Consumes, Envelope, Event, Necessity, Produces, Replicates, Snapshot, Snapshots, Trust,
};
pub(crate) use lease::{take_lease_unrelayed, try_acquire_lease, LeaseTiming, RelayLease};
pub use relay::RelaySource;
#[cfg(feature = "testing")]
pub(crate) use relay::{relay_tick, relay_tick_log};
pub(crate) use relay::{spawn_relay, RelayFleet, RelayTask};
