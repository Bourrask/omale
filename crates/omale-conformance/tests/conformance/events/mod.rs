//! The event plane: outbox relay, inbox dedup, replicas and snapshots,
//! provenance, schema evolution, event sourcing.

mod actor;
mod consumer_config;
mod consumer_panics;
mod contract_macro;
mod dead_letters;
mod event_names;
mod event_sourcing;
mod grants_replica;
mod org_snapshots;
mod record_provenance;
mod relay;
mod relay_lease;
mod replicate;
mod schema_evolution;
mod snapshots;
