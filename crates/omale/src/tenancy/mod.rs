//! Authentication and tenancy are host concerns no module can skip:
//! the host runs the authenticator chain on every request, and a module only
//! reaches org data through an `OrgScope` the membership guard issued.

mod auth;
mod chain;
mod identity;
mod membership;
mod org_scope;

pub use auth::{
    AuthError, Authenticator, DevAuthenticator, Oauth2ProxyAuthenticator, SingleTenant,
};
pub(crate) use chain::{auth_mw, resolve_chain, AuthChain, OperatorPolicy};
pub(crate) use identity::{
    check_org_id, current_actor, operator_mw, valid_org_id, with_actor, with_actor_sync,
};
pub use identity::{Actor, Listener, Operator, OrgId, Role, Subject, SubjectId};
pub(crate) use membership::membership_fold;
pub use membership::MembershipChanged;
pub use org_scope::{org_scoped, OrgScope};
