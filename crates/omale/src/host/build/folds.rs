//! The host's own folds, and the record-provenance check that guards them and
//! every module consumer alike.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sqlx::PgPool;

use crate::entitlement::{grants_fold, Grant};
use crate::events::{BoundConsumer, DeliverFn, DeliverFuture, Delivery, Envelope, Event, Trust};
use crate::module::ModuleId;
use crate::tenancy::{membership_fold, MembershipChanged};

/// Memberships and grants are the only host folds: a module wanting another
/// record (an org's profile, …) replicates it itself.
pub(super) fn subscribe(
    bus_subs: &mut HashMap<String, Vec<BoundConsumer>>,
    host_pool: &PgPool,
    directory: Option<ModuleId>,
    processors: HashSet<&'static str>,
) {
    bus_subs
        .entry(MembershipChanged::SUBJECT.to_string())
        .or_default()
        .push(BoundConsumer {
            module: "omale-host",
            deliver: membership_fold(host_pool.clone(), directory),
        });
    bus_subs
        .entry(Grant::SUBJECT.to_string())
        .or_default()
        .push(BoundConsumer {
            module: "omale-host",
            deliver: grants_fold(host_pool.clone(), processors),
        });
}

/// Applied to bus subscriptions and the snapshot-bootstrap path alike: the
/// declared trust holds on every route into a fold. Wiring reads the same
/// table; an untrusted producer's records are rejected here, and it wires
/// nothing.
pub(crate) fn wrap_record_provenance(
    trust: Trust,
    deliver: DeliverFn,
    directory: Option<ModuleId>,
    processors: &HashSet<&'static str>,
) -> DeliverFn {
    enum Believe {
        Directory(Option<ModuleId>),
        Processors(HashSet<&'static str>),
    }
    let believe = match trust {
        Trust::Processors => Believe::Processors(processors.clone()),
        Trust::Directory => Believe::Directory(directory),
        Trust::Any => return deliver,
    };
    Arc::new(move |env: Envelope, payload: serde_json::Value| {
        let reason = match &believe {
            Believe::Directory(dir) => {
                (*dir != Some(env.source.as_str())).then_some("not the declared directory")
            }
            Believe::Processors(set) => {
                (!set.contains(env.source.as_str())).then_some("not a declared processor")
            }
        };
        match reason {
            Some(reason) => {
                Box::pin(async move { Ok(Delivery::Rejected(reason)) }) as DeliverFuture
            }
            None => deliver(env, payload),
        }
    })
}
