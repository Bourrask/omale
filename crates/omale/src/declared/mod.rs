//! Declared resources: configuration as code for the things a module's
//! operators otherwise create by hand (lists, rules, templates, ...). A module
//! exposes typed [`Kind`]s; a deployment declares resources in its config files,
//! validated at boot and reconciled through the kind's own create/update/delete,
//! which emits the module's normal events. Applied resources are *managed*
//! (read-only in APIs and UIs); UI-made ones coexist untouched.

mod desired;
mod erase;
mod kind;
mod managed;
mod plan;
mod reconcile;
mod refs;
mod state;

pub(crate) use desired::{assemble, ModuleDesired, ModuleKinds, RawDeclared};
pub(crate) use erase::{erase, ErasedKinds};
pub use kind::{DeclaredKind, Kind, KindCx, PrepareCx};
pub use managed::{
    is_managed, managed_keys, refuse_managed, ManagedBody, Refused, MANAGED_BY_CONFIG,
};
pub use plan::{Action, Change, FieldChange, Plan};
pub(crate) use reconcile::Mode;
pub use refs::{check_key, slug, Ref};
pub(crate) use state::{DeclaredState, EnabledModule};

pub const DECLARED_KEY: &str = "declared";
/// The origin reported for resources from [`Kind::defaults`].
pub const ORIGIN_DEFAULTS: &str = "defaults";
