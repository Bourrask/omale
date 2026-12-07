//! Replica bootstrap: a replica edge seen for the first time on this database
//! is fed the producer's snapshot through its normal delivery path: a
//! module joining late starts from the producer's current truth rather than
//! from whatever the live flow happens to bring. A replica that joined before
//! its producer declared a snapshot is backfilled once the snapshot exists.

use std::collections::HashMap;

use sqlx::PgPool;

use super::bind::{ReplicaEdge, Snapshot};
use crate::events::Envelope;

pub(super) async fn replicas(
    host_pool: &PgPool,
    edges: Vec<ReplicaEdge>,
    snapshots: &HashMap<String, Snapshot>,
    declared_snapshot_of: &HashMap<String, &'static str>,
) -> anyhow::Result<()> {
    for edge in edges {
        let ReplicaEdge {
            consumer,
            subject: absolute,
            deliver,
        } = edge;
        let mark: Option<(bool,)> = sqlx::query_as(
            "SELECT snapshot_fed FROM omale.replica_bootstrap \
             WHERE module = $1 AND subject = $2",
        )
        .bind(consumer)
        .bind(&absolute)
        .fetch_optional(host_pool)
        .await?;
        match mark {
            Some((true,)) => continue,
            // Joined without a snapshot and there still is none here
            // (never declared, or the producer is deselected in this
            // instance): keep serving from the live flow.
            Some((false,)) if !snapshots.contains_key(&absolute) => continue,
            Some((false,)) => {}
            None => {
                // The producer declares a snapshot but is deselected here:
                // proceeding would mark the replica bootstrapped without its
                // snapshot feed.
                if !snapshots.contains_key(&absolute) {
                    if let Some(producer) = declared_snapshot_of.get(&absolute) {
                        anyhow::bail!(
                            "replica '{consumer}' of '{absolute}' needs a first-boot snapshot \
                             from '{producer}', which is not in this instance's module \
                             selection — boot an instance whose selection includes both \
                             '{producer}' and '{consumer}' once, then this subset can serve"
                        );
                    }
                }
            }
        }
        let fed = snapshots.contains_key(&absolute);
        if let Some(snapshot) = snapshots.get(&absolute) {
            feed(consumer, &absolute, snapshot, &deliver).await?;
        }
        sqlx::query(
            "INSERT INTO omale.replica_bootstrap (module, subject, snapshot_fed) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (module, subject) DO UPDATE SET snapshot_fed = EXCLUDED.snapshot_fed, \
               done_at = now()",
        )
        .bind(consumer)
        .bind(&absolute)
        .bind(fed)
        .execute(host_pool)
        .await?;
    }
    Ok(())
}

async fn feed(
    consumer: &'static str,
    absolute: &str,
    snapshot: &Snapshot,
    deliver: &crate::events::DeliverFn,
) -> anyhow::Result<()> {
    let Snapshot {
        producer,
        schema_version,
        snapshot: snap,
    } = snapshot;
    let span = tracing::info_span!(
        parent: None,
        "replica bootstrap",
        otel.name = %format!("bootstrap {consumer} {absolute}"),
        omale.module = consumer,
        omale.source = %producer,
        messaging.destination.name = %absolute,
    );
    let feed = async {
        let payloads = snap().await.map_err(|e| {
            anyhow::anyhow!("snapshot of '{absolute}' from '{producer}' failed: {e}")
        })?;
        let count = payloads.len();
        for payload in payloads {
            let env = Envelope {
                event_id: uuid::Uuid::new_v4(),
                subject: absolute.to_string(),
                schema_version: *schema_version,
                correlation_id: None,
                source: producer.to_string(),
                // Snapshot enumeration is cross-org and the payloads are opaque
                // here, so deliveries run unbound: a fold needing an org scope
                // raises rather than silently passing over the whole table.
                org: None,
                actor: None,
                traceparent: None,
            };
            deliver(env, payload).await.map_err(|e| {
                anyhow::anyhow!("bootstrapping replica '{consumer}' from '{absolute}' failed: {e}")
            })?;
        }
        tracing::info!(module = consumer, subject = %absolute, count,
        "replica bootstrapped from snapshot");
        Ok::<_, anyhow::Error>(())
    };
    tracing::Instrument::instrument(feed, span).await
}
