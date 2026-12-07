//! The outbox relay. Each pass checks its lease epoch in the same transaction
//! that claims and retires the rows: a leader that lost its lease can never
//! publish. It stops at the first failure, keeping events in `seq` order.

use std::sync::Arc;

use sqlx::PgPool;
use uuid::Uuid;

use super::lease::{release_lease, renew_lease, try_acquire_lease, LeaseLost, LeaseTiming};
use super::{resolve_subject, row_actor, Envelope, Publisher};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelaySource {
    /// Delete-after-publish (the default): the outbox is a queue.
    Table,
    /// Checkpoint-after-publish: rows are **retained** (the outbox is a log)
    /// and a per-module checkpoint advances past published seqs. The
    /// framework never prunes the log.
    Log,
}

#[derive(sqlx::FromRow)]
struct OutboxRow {
    seq: i64,
    event_id: Uuid,
    subject: String,
    schema_version: i16,
    correlation_id: Option<Uuid>,
    payload: serde_json::Value,
    org: Option<String>,
    actor: Option<String>,
    actor_operator: bool,
    traceparent: Option<String>,
}

impl OutboxRow {
    /// The outbox stores the relative subject; the wire carries the
    /// namespaced one.
    fn envelope(&self, module: &str) -> Envelope {
        Envelope {
            event_id: self.event_id,
            subject: resolve_subject(module, &self.subject),
            schema_version: self.schema_version as u16,
            correlation_id: self.correlation_id,
            source: module.to_string(),
            org: self.org.clone(),
            actor: row_actor(self.actor.as_deref(), self.actor_operator),
            traceparent: self.traceparent.clone(),
        }
    }
}

/// Fails with [`LeaseLost`] when another instance took the lease over. The
/// `FOR SHARE` lock holds off a takeover until `tx` ends.
async fn check_epoch(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    module: &'static str,
    epoch: i64,
) -> anyhow::Result<()> {
    let current: Option<(i64,)> =
        sqlx::query_as("SELECT epoch FROM omale.relay_lease WHERE module = $1 FOR SHARE")
            .bind(module)
            .fetch_optional(&mut **tx)
            .await?;
    if current.map(|(e,)| e) != Some(epoch) {
        return Err(LeaseLost(module).into());
    }
    Ok(())
}

/// Returns the published count. A crash mid-pass leaves the rows in place:
/// they are redelivered and the consumers' inbox dedup absorbs the repeat.
pub(crate) async fn relay_tick(
    host_pool: &PgPool,
    publisher: &dyn Publisher,
    module: &'static str,
    schema: &str,
    epoch: i64,
) -> anyhow::Result<usize> {
    let mut tx = host_pool.begin().await?;
    check_epoch(&mut tx, module, epoch).await?;

    // No commit-visibility fence needed here: an in-flight producer's rows
    // are not yet visible, and with no checkpoint to move past them they are
    // simply picked up by a later tick.
    let rows: Vec<OutboxRow> = sqlx::query_as(&format!(
        "SELECT o.seq, o.event_id, o.subject, o.schema_version, o.correlation_id, o.payload, \
                o.org, o.actor, o.actor_operator, o.traceparent \
         FROM \"{schema}\"._omale_outbox o \
         ORDER BY o.seq \
         LIMIT 64 \
         FOR UPDATE OF o SKIP LOCKED"
    ))
    .fetch_all(&mut *tx)
    .await?;

    if rows.is_empty() {
        tx.rollback().await.ok();
        return Ok(0);
    }

    let mut published: Vec<i64> = Vec::with_capacity(rows.len());
    for row in &rows {
        publisher
            .publish(&row.envelope(module), &row.payload)
            .await?;
        published.push(row.seq);
    }

    sqlx::query(&format!(
        "DELETE FROM \"{schema}\"._omale_outbox WHERE seq = ANY($1)"
    ))
    .bind(&published)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(published.len())
}

pub(crate) async fn relay_tick_log(
    host_pool: &PgPool,
    publisher: &dyn Publisher,
    module: &'static str,
    schema: &str,
    epoch: i64,
) -> anyhow::Result<usize> {
    let mut tx = host_pool.begin().await?;
    check_epoch(&mut tx, module, epoch).await?;

    let checkpoint: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT seq FROM omale.relay_checkpoint WHERE module = $1), 0)",
    )
    .bind(module)
    .fetch_one(&mut *tx)
    .await?;

    #[derive(sqlx::FromRow)]
    struct LogRow {
        #[sqlx(flatten)]
        row: OutboxRow,
        fenced: bool,
    }

    // Fence on the snapshot xmin: a lower-seq row from a still-open
    // transaction would otherwise be checkpointed past and skipped forever.
    let rows: Vec<LogRow> = sqlx::query_as(&format!(
        "SELECT o.seq, o.event_id, o.subject, o.schema_version, o.correlation_id, \
                o.payload, o.org, o.actor, o.actor_operator, o.traceparent, \
                (o.txid >= pg_snapshot_xmin(pg_current_snapshot())) AS fenced \
         FROM \"{schema}\"._omale_outbox o \
         WHERE o.seq > $1 \
         ORDER BY o.seq \
         LIMIT 64"
    ))
    .bind(checkpoint)
    .fetch_all(&mut *tx)
    .await?;

    let mut last_published: Option<i64> = None;
    let mut published = 0usize;
    for LogRow { row, fenced } in rows {
        if fenced {
            break;
        }
        publisher
            .publish(&row.envelope(module), &row.payload)
            .await?;
        last_published = Some(row.seq);
        published += 1;
    }

    if let Some(seq) = last_published {
        sqlx::query(
            "INSERT INTO omale.relay_checkpoint (module, seq) VALUES ($1, $2) \
             ON CONFLICT (module) DO UPDATE SET seq = $2, updated_at = now()",
        )
        .bind(module)
        .bind(seq)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    } else {
        tx.rollback().await.ok();
    }
    Ok(published)
}

/// Idle ticks back off from `TICK_BUSY`, doubling up to `TICK_IDLE_MAX`; an
/// idle fleet does not poll every outbox ten times a second.
const TICK_BUSY: std::time::Duration = std::time::Duration::from_millis(100);
const TICK_IDLE_MAX: std::time::Duration = std::time::Duration::from_millis(500);

#[derive(Clone)]
pub(crate) struct RelayFleet {
    stop: Arc<tokio::sync::watch::Sender<bool>>,
    handles: Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl Default for RelayFleet {
    fn default() -> Self {
        Self {
            stop: Arc::new(tokio::sync::watch::channel(false).0),
            handles: Arc::default(),
        }
    }
}

impl RelayFleet {
    /// Each task releases the lease it holds. Idempotent.
    pub(crate) async fn stop(&self) {
        self.stop.send_replace(true);
        let handles = std::mem::take(&mut *self.handles.lock().expect("relay fleet lock"));
        for h in handles {
            let _ = h.await;
        }
    }
}

/// One module's relay on one instance: leader while it holds the lease,
/// standby otherwise. Losing the lease is a hand-over, not a failure: the
/// task stands by again.
pub(crate) struct RelayTask {
    pub(crate) host_pool: PgPool,
    pub(crate) publisher: Arc<dyn Publisher>,
    pub(crate) module: &'static str,
    pub(crate) schema: String,
    pub(crate) holder: String,
    pub(crate) timing: LeaseTiming,
    pub(crate) source: RelaySource,
    pub(crate) metrics: crate::metrics::HostMetrics,
}

/// `initial` is the lease epoch this instance already holds, if any.
pub(crate) fn spawn_relay(fleet: &RelayFleet, task: RelayTask, initial: Option<i64>) {
    let stop = fleet.stop.subscribe();
    let handle = crate::spawn(task.run(initial, stop));
    fleet.handles.lock().expect("relay fleet lock").push(handle);
}

impl RelayTask {
    async fn run(self, initial: Option<i64>, stop: tokio::sync::watch::Receiver<bool>) {
        use tokio::time::{sleep, Instant};

        let (module, timing) = (self.module, self.timing);
        // Never resolves when the fleet is dropped without a stop: a main may
        // drop its `App` and keep serving its router.
        let stopped = move || {
            let mut rx = stop.clone();
            async move {
                if rx.wait_for(|s| *s).await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        let mut lease = initial;
        self.metrics.relay_active(module, lease.is_some());
        let mut next_renew = Instant::now() + timing.renew_every;
        let mut delay = TICK_BUSY;
        loop {
            let Some(epoch) = lease else {
                tokio::select! {
                    _ = sleep(timing.renew_every) => {}
                    _ = stopped() => break,
                }
                if let Some(epoch) = self.poll_lease().await {
                    lease = Some(epoch);
                    next_renew = Instant::now() + timing.renew_every;
                    delay = TICK_BUSY;
                }
                continue;
            };

            tokio::select! {
                _ = sleep(delay.min(timing.renew_every)) => {}
                _ = stopped() => break,
            }
            if Instant::now() >= next_renew {
                match renew_lease(&self.host_pool, module, &self.holder, epoch, timing.ttl).await {
                    Ok(true) => next_renew = Instant::now() + timing.renew_every,
                    Ok(false) => {
                        self.stand_by("renewal found the lease taken", epoch);
                        lease = None;
                        continue;
                    }
                    // Retried on the next tick; fencing keeps a takeover safe
                    // meanwhile.
                    Err(err) => tracing::warn!(module, error = %err, "relay lease renewal failed"),
                }
            }
            match self.tick(epoch).await {
                Ok(n) if n > 0 => {
                    self.metrics.relay_published(module, n);
                    delay = TICK_BUSY;
                }
                Ok(_) => delay = (delay * 2).min(TICK_IDLE_MAX),
                Err(err) if err.downcast_ref::<LeaseLost>().is_some() => {
                    self.stand_by("fenced: the lease epoch moved on", epoch);
                    lease = None;
                }
                Err(err) => {
                    tracing::error!(module, error = %err, "relay tick failed");
                    self.metrics.relay_error(module);
                    delay = TICK_BUSY;
                }
            }
        }
        if let Some(epoch) = lease {
            match release_lease(&self.host_pool, module, &self.holder, epoch).await {
                Ok(()) => tracing::info!(module, epoch, "relay lease released"),
                Err(err) => tracing::warn!(module, error = %err, "relay lease release failed"),
            }
        }
        self.metrics.relay_active(module, false);
    }

    async fn poll_lease(&self) -> Option<i64> {
        let module = self.module;
        match try_acquire_lease(&self.host_pool, module, &self.holder, self.timing.ttl).await {
            Ok(Some(epoch)) => {
                tracing::info!(module, epoch, "relay lease taken: this instance relays");
                self.metrics.relay_active(module, true);
                Some(epoch)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(module, error = %err, "relay lease poll failed");
                None
            }
        }
    }

    fn stand_by(&self, why: &str, epoch: i64) {
        tracing::warn!(
            module = self.module,
            epoch,
            reason = why,
            "relay lease handed over: another instance relays now, this one stands by"
        );
        self.metrics.relay_active(self.module, false);
    }

    async fn tick(&self, epoch: i64) -> anyhow::Result<usize> {
        let (pool, publisher) = (&self.host_pool, self.publisher.as_ref());
        match self.source {
            RelaySource::Table => {
                relay_tick(pool, publisher, self.module, &self.schema, epoch).await
            }
            RelaySource::Log => {
                relay_tick_log(pool, publisher, self.module, &self.schema, epoch).await
            }
        }
    }
}
