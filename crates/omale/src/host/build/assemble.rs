//! The two listeners' routers and the metrics topology.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::bind::Bound;
use crate::declared::DeclaredState;
use crate::events::RelaySource;
use crate::frontend::ManifestState;
use crate::host::app_ctx::AppCtx;
use crate::host::http::{assemble_router, Assembled};
use crate::metrics::{ModuleTopology, ReadEdge, ScheduleTopology, Topology};
use crate::tenancy::{AuthChain, Listener};

/// Both routers come from the same function over the same auth chain, and
/// nothing operator is ever on the app router: the operator listener is the
/// only place it exists.
pub(super) fn routers(
    bound: &mut Bound,
    mut auth_chain: AuthChain,
    ctx: &AppCtx,
    shared: BTreeMap<String, String>,
    seatless: &Arc<BTreeSet<String>>,
) -> (axum::Router, Assembled) {
    auth_chain.ctx = Some(ctx.clone());
    let chain: Arc<AuthChain> = Arc::new(auth_chain);
    let router = assemble_router(
        std::mem::take(&mut bound.routers),
        ManifestState {
            shared: shared.clone(),
            modules: std::mem::take(&mut bound.manifest_slots),
            seatless: seatless.clone(),
        },
        "omale",
        chain.clone(),
        ctx,
        Listener::App,
    )
    .finish(None);
    let operator_router = assemble_router(
        std::mem::take(&mut bound.operator_routers),
        ManifestState {
            shared,
            modules: std::mem::take(&mut bound.operator_manifest_slots),
            seatless: seatless.clone(),
        },
        "omale operator",
        chain,
        ctx,
        Listener::Operator,
    );
    (router, operator_router)
}

/// Read by the metrics registry at scrape time.
pub(super) fn topology(
    bound: &Bound,
    relay_source: RelaySource,
    edges: Vec<ReadEdge>,
    declared: &Arc<DeclaredState>,
) -> Topology {
    Topology {
        modules: bound
            .runtimes
            .iter()
            .map(|rt| ModuleTopology {
                name: rt.module_name(),
                schema: rt.schema().to_string(),
                pool: rt.pool.clone(),
            })
            .collect(),
        relay_source,
        schedules: bound
            .schedules
            .iter()
            .map(|s| ScheduleTopology {
                module: s.module,
                name: s.name,
                timing: s.timing.clone(),
            })
            .collect(),
        unwired_schedules: bound.unwired_schedules.clone(),
        edges,
        declared: Some(declared.clone()),
    }
}
