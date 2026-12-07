//! Quota and grace periods with no application vocabulary: this crate owns
//! the state machine, the application owns what the states mean. The decision
//! is ternary because a `bool` has nowhere to put "yes, but conditionally".
//! A scheduled evaluator drives the pure [`step`] machine from measured usage
//! and stores one row per tenant and resource, so the request-path [`QuotaStore::gate`]
//! reads that row and never queries a meter or the network.

mod evaluator;
mod machine;

pub use evaluator::{evaluate, waive, Measurement, QuotaStore, Reconciler, Waiver};
pub use machine::{
    decision, step, Decision, Effect, Grace, GracePolicy, Input, Policy, SoftPolicy, State,
};
