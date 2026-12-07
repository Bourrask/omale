//! omale is a framework for composing SaaS and on-prem products from modules
//! that integrate only through events. A product is a [`Host`] composing
//! [`Module`]s: each module owns its Postgres schema and role, publishes into
//! its own transactional outbox ([`enqueue`]), and consumes other modules'
//! events with inbox deduplication in its own transaction. The binary is the
//! only place that knows every module exists.
//!
//! # Reading order
//!
//! 1. [`module`] — the [`Module`] trait, [`ModuleCtx`], [`ModuleTx`], ops;
//! 2. [`events`] — [`Event`], `contract!`, [`enqueue`], the outbox relay;
//! 3. [`host`] — [`Host`] and the built [`App`];
//! 4. [`tenancy`] — [`Subject`], [`OrgScope`]; [`entitlement`] — gates and
//!    [`Requirements`];
//! 5. [`frontend`] — module UIs and the per-subject manifest;
//! 6. then by need: [`declared`], [`schedule`], [`metrics`], [`telemetry`],
//!    [`billing`], [`import`], [`testing`].

pub mod billing;
mod config;
pub mod declared;
pub mod entitlement;
pub mod error;
pub mod events;
pub mod frontend;
pub mod host;
pub mod import;
mod macros;
pub mod metrics;
pub mod module;
pub mod schedule;
mod storage;
mod task;
pub mod telemetry;
pub mod tenancy;
#[cfg(feature = "testing")]
pub mod testing;

pub use host::{
    App, AppCtx, ContractSummary, DebugSource, Gated, Host, NoGate, HEALTH_DEPENDENCIES,
    HEALTH_LIVE, HEALTH_READY,
};
pub use module::{
    op_invocation_from_env, Module, ModuleCtx, ModuleId, ModuleTx, Op, OpArgs, OpInvocation,
};
pub use schedule::Schedule;
pub use task::{spawn, spawn_blocking};

#[cfg(feature = "nats")]
pub use events::nats;
#[cfg(feature = "nats")]
pub use events::nats::NatsTransport;
pub use events::{
    enqueue, enqueue_with, Ack, Consumes, Contract, Envelope, Event, Necessity, Produces,
    Publisher, RelaySource, Replicates, Snapshots, Trust,
};

// omale defines a record only when the host itself folds it (grants behind the
// entitlement gate, memberships behind the tenancy guard); records modules
// share for their own domains belong outside the framework.
pub use entitlement::{Grant, GrantScope, GrantSubject};
pub use tenancy::MembershipChanged;

pub use entitlement::replicas;
pub use entitlement::{
    requires, requires_producer, Access, Availability, Check, CheckSubject, Entitlement, FeatureId,
    GateRefused, GrantedLimit, Level, Open, Providers, Requirements, RequiresLayer,
    RequiresService, StatusLine, Verdict,
};
pub use tenancy::{
    org_scoped, Actor, AuthError, Authenticator, DevAuthenticator, Listener,
    Oauth2ProxyAuthenticator, Operator, OrgId, OrgScope, Role, SingleTenant, Subject, SubjectId,
};

pub use frontend::{
    BadgeTone, Frontend, ManifestDoc, ManifestModule, ManifestNav, ManifestUi, ManifestWidget,
    MeDoc, MeOrg, Nav, NavBadge, NavEntry, SurfaceKind, UiState, UiSurface, Widget,
};

pub use billing::{Commerce, Entry, Ledger, Meter, PgLedger, PgMeter, TenantId, Window};
pub use error::ApiError;

// Modules use this re-export, never `aide` directly: the host derives one
// OpenAPI document from every module's handler types, which only works when
// they all share omale's `aide`.
pub use aide::axum::routing::{delete, get, get_with, patch, post, post_with, put};
pub use aide::axum::ApiRouter;
pub use aide::operation::{OperationInput, OperationOutput};
#[doc(hidden)]
pub use include_dir as __include_dir;
pub use include_dir::Dir;
