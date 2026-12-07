//! The event plane: outbox relay, inbox dedup, replicas and snapshots,
//! provenance, schema evolution, event sourcing.

mod actor;
mod contract_macro;
mod event_sourcing;
mod grants_replica;
mod record_provenance;
mod relay;
mod relay_lease;
mod replicate;
mod schema_evolution;
mod snapshots;
