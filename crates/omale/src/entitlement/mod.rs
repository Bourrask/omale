//! Feature gating is applied by the host, never by module code: every
//! module answers "is this allowed?" through one reviewable rule. The
//! framework ships no provider beyond the grants one: grants come from the
//! product's authorities as events, and `Open` is an explicit no-gate posture.

mod gate;
mod grant;
mod layer;
mod provider;
pub mod replicas;

pub(crate) use gate::{
    gate_decision, org_context, requires_mw, GateEnv, GateError, OrgContext, RequiresState,
};
pub use gate::{Availability, GateRefused, Requirements};
pub(crate) use grant::{grants_fold, GrantProvider};
pub use grant::{Grant, GrantScope, GrantSubject};
pub use layer::{requires, requires_producer, RequiresLayer, RequiresService};
pub(crate) use provider::resolve;
pub use provider::{
    Access, Check, CheckSubject, Entitlement, FeatureId, Level, Open, Providers, StatusLine,
    Verdict,
};
pub use replicas::GrantedLimit;
