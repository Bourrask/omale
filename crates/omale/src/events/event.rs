use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::Serialize;
use uuid::Uuid;

use crate::module::Module;
use crate::module::ModuleTx;

/// Which producers of an event the host believes, declared by the event type
/// ([`Event::TRUST`]). The host checks the producing module (the envelope's
/// `source`, never the payload) on live delivery and snapshot bootstrap.
/// Two types of one event name declaring different trust fail the boot: a
/// look-alike type cannot opt out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Trust {
    #[default]
    Any,
    /// Declared authorities only ([`Host::authorities`](crate::Host::authorities)):
    /// records that decide or report on what an account is entitled to.
    Authorities,
    /// The declared directory only ([`Host::directory`](crate::Host::directory)):
    /// records about orgs and their members.
    Directory,
}

/// A published event type. `NAME` is the event's name, relative: the host
/// publishes it as `<module id>.<NAME>`; `"task.created"` produced by
/// module `tasks` goes out as `tasks.task.created`. Leave the module id out of `NAME`.
/// `omale.*` names are the exception: a vocabulary shared across modules,
/// published as written.
pub trait Event: Serialize + DeserializeOwned + JsonSchema + Send + Sync + 'static {
    const NAME: &'static str;
    /// Every type with the same name must declare the same trust.
    const TRUST: Trust = Trust::Any;
    /// Bump together with an [`Event::upcast`] override on a breaking shape
    /// change. Additive changes (a new `#[serde(default)]` field) keep the
    /// version.
    const SCHEMA_VERSION: u16 = 1;

    /// Rewrite a payload stored at version `from < SCHEMA_VERSION` into the
    /// current shape; chain internally (v1→v2→…→N) to keep the oldest rows
    /// readable. The default errors: bumping `SCHEMA_VERSION` without an
    /// upcaster is a delivery failure (retry, then DLQ), never a misparse.
    fn upcast(from: u16, _payload: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        anyhow::bail!(
            "event '{}': no upcaster from v{from} to v{}",
            Self::NAME,
            Self::SCHEMA_VERSION
        )
    }
}

/// A payload *newer* than this binary is an error: old code must never guess
/// at future shapes.
pub(crate) fn decode_event<E: Event>(
    stored_version: u16,
    payload: serde_json::Value,
) -> anyhow::Result<E> {
    use std::cmp::Ordering;
    let value = match stored_version.cmp(&E::SCHEMA_VERSION) {
        Ordering::Equal => payload,
        Ordering::Less => E::upcast(stored_version, payload)?,
        Ordering::Greater => anyhow::bail!(
            "event '{}' stored at v{stored_version} is newer than this binary's v{}; refusing \
             to deliver",
            E::NAME,
            E::SCHEMA_VERSION
        ),
    };
    Ok(serde_json::from_value(value)?)
}

/// Stamped by the framework on every event; modules never set it.
#[derive(Debug, Clone)]
pub struct Envelope {
    pub event_id: Uuid,
    pub subject: String,
    pub schema_version: u16,
    pub correlation_id: Option<Uuid>,
    /// Producing module, set by the host: the basis of [`Trust`] checks.
    pub source: String,
    /// The org the producing transaction was bound to, re-bound on the
    /// delivery transaction, where a consumer writes under that org's RLS scope
    /// by construction. `None` delivers unbound, where org tables raise.
    pub org: Option<String>,
    /// Who caused the event, for audit: the request's subject, carried along
    /// reaction chains to keep naming the person who started them.
    /// `None` for work no subject caused (ops, timers, snapshot bootstrap).
    pub actor: Option<crate::tenancy::Actor>,
    /// The producer span's W3C `traceparent`, parent of every delivery span:
    /// a reaction chain is one trace.
    pub traceparent: Option<String>,
}

pub(crate) fn row_actor(id: Option<&str>, operator: bool) -> Option<crate::tenancy::Actor> {
    id.map(|id| crate::tenancy::Actor {
        id: crate::tenancy::SubjectId(id.to_string()),
        operator,
    })
}

/// `Rejected` is a processed domain no-op, recorded with the reason and never
/// dead-lettered; an `Err` from a handler retries, then dead-letters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ack {
    Done,
    Rejected(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Necessity {
    Required,
    Optional,
}

/// Required by `enqueue`: a module cannot publish an event its contract
/// does not declare.
pub trait Produces<E: Event>: Module {}

/// The handler runs in the module's own transaction and the inbox-dedup mark
/// commits with it: effectively-once delivery.
#[async_trait::async_trait]
pub trait Consumes<E: Event>: Module + Sized {
    const NECESSITY: Necessity = Necessity::Required;
    async fn handle(&self, ev: E, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack>;
}

/// A local state copy folded from `E`, not a business reaction. When the
/// module joins an existing deployment the replica is bootstrapped from the
/// producer's snapshot, which may overlap live delivery: `fold` must be an
/// **idempotent upsert**.
#[async_trait::async_trait]
pub trait Replicates<E: Event>: Module + Sized {
    const NECESSITY: Necessity = Necessity::Required;
    async fn fold(&self, ev: E, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<()>;
}

/// Current truth as events, for bootstrapping a late-joining replica
/// without retaining the event history.
#[async_trait::async_trait]
pub trait Snapshots<E: Event>: Module + Sized {
    async fn snapshot(&self, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Vec<Snapshot<E>>>;
}

/// One item of current truth and the org it belongs to. Bootstrap binds that
/// org on the replica's transaction, as live delivery binds the producer's;
/// a replica can live in an org table.
#[derive(Debug, Clone)]
pub struct Snapshot<E> {
    pub(crate) org: Option<crate::tenancy::OrgId>,
    pub(crate) event: E,
}

impl<E> Snapshot<E> {
    pub fn for_org(org: crate::tenancy::OrgId, event: E) -> Self {
        Self {
            org: Some(org),
            event,
        }
    }

    /// Delivered unbound: a fold touching an org table raises.
    pub fn global(event: E) -> Self {
        Self { org: None, event }
    }
}

impl<E: Event> From<E> for Snapshot<E> {
    fn from(event: E) -> Self {
        Self::global(event)
    }
}

/// `omale.*` names are a vocabulary shared across modules and are not
/// namespaced.
pub(crate) fn published_name(module: &str, name: &str) -> String {
    if name.starts_with("omale.") {
        name.to_string()
    } else {
        format!("{module}.{name}")
    }
}
