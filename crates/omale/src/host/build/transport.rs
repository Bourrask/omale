//! The event plane's transport: the publisher the relays publish through, the
//! relay fleet with its leases, and the NATS permissions this slice needs.

use std::sync::Arc;

use sqlx::PgPool;

use super::bind::ModuleRelay;
use super::settings::Selection;
use crate::events::{
    spawn_relay, take_lease_unrelayed, try_acquire_lease, Bus, BusPublisher, Publisher, RelayFleet,
    RelayLease, RelayTask,
};
use crate::host::{Gated, Host};
use crate::metrics::HostMetrics;
use crate::module::ModuleRuntime;

/// Publishing only its own modules' prefixes is what makes the `source`
/// derived from the wire subject trustworthy.
pub(super) fn nats_permissions(prefix: &str, runtimes: &[Arc<ModuleRuntime>], bus: &Bus) -> String {
    let mut publish: Vec<String> = runtimes
        .iter()
        .map(|rt| format!("\"{prefix}.{}.>\"", rt.module_name()))
        .collect();
    publish.push("\"$JS.API.>\"".to_string());
    let mut subscribe: Vec<String> = bus
        .subs
        .keys()
        .map(|c| {
            if c.starts_with("omale.") {
                format!("\"{prefix}.*.{c}\"")
            } else {
                format!("\"{prefix}.{c}\"")
            }
        })
        .collect();
    subscribe.push("\"_INBOX.>\"".to_string());
    format!(
        "permissions {{\n  publish = [{}]\n  subscribe = [{}]\n}}",
        publish.join(", "),
        subscribe.join(", ")
    )
}

/// Over NATS the instance's durable consumers still feed the local bus:
/// delivery policy is identical to the in-process transport.
#[cfg_attr(not(feature = "nats"), allow(unused_variables))]
pub(super) async fn publisher(
    host: &Host<Gated>,
    selection: &Selection,
    bus: &Arc<Bus>,
    host_pool: &PgPool,
) -> anyhow::Result<Arc<dyn Publisher>> {
    #[cfg(feature = "nats")]
    if let Some(url) = host.nats_url.as_ref().filter(|_| !host.op_mode) {
        let transport = crate::events::nats::NatsTransport::connect(url, &host.nats_prefix).await?;
        transport.ensure_stream().await?;
        crate::events::nats::spawn_consumers(
            transport.context(),
            host.nats_prefix.clone(),
            selection.slice_identity(),
            bus.subs.keys().cloned().collect(),
            bus.clone(),
            host_pool.clone(),
        );
        return Ok(Arc::new(transport));
    }
    Ok(Arc::new(BusPublisher {
        bus: bus.clone(),
        host_pool: host_pool.clone(),
    }))
}

/// The random suffix keeps two instances from ever sharing a holder id, even
/// two containers that are both pid 1 or two hosts built in one process.
pub(super) fn instance_holder() -> String {
    let name = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "instance".to_string());
    format!("{name}-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

/// One lease and one relay task per module on every serving instance; next to
/// a live leader a booting instance stands by. Without relay tasks (the test
/// host) every lease is still taken (fencing epochs are real) but left
/// expired. An op-mode build takes no lease at all: bumping the epoch would
/// fence out a live instance's relays.
pub(super) async fn relay_fleet(
    host: &Host<Gated>,
    relays: Vec<ModuleRelay>,
    host_pool: &PgPool,
    publisher: &Arc<dyn Publisher>,
    holder: &str,
    metrics: &HostMetrics,
) -> anyhow::Result<(Vec<RelayLease>, RelayFleet)> {
    let relay_fleet = RelayFleet::default();
    let mut leased = Vec::with_capacity(relays.len());
    if host.op_mode {
        return Ok((leased, relay_fleet));
    }
    for ModuleRelay { module, schema } in relays {
        let epoch = if host.spawn_relays {
            let epoch = try_acquire_lease(host_pool, module, holder, host.relay_lease.ttl).await?;
            if epoch.is_none() {
                tracing::info!(module, "relay lease held elsewhere: standing by");
            }
            spawn_relay(
                &relay_fleet,
                RelayTask {
                    host_pool: host_pool.clone(),
                    publisher: publisher.clone(),
                    module,
                    schema: schema.clone(),
                    holder: holder.to_string(),
                    timing: host.relay_lease,
                    source: host.relay_source,
                    metrics: metrics.clone(),
                },
                epoch,
            );
            epoch.unwrap_or(0)
        } else {
            take_lease_unrelayed(host_pool, module, holder).await?
        };
        leased.push(RelayLease {
            module,
            schema,
            epoch,
        });
    }
    Ok((leased, relay_fleet))
}
