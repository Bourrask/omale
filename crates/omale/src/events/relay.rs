//! The outbox relay. Each pass checks its lease epoch in the same transaction
//! that claims and retires the rows: a leader that lost its lease can never
//! publish. It stops at the first failure, keeping events in `seq` order.

use std::sync::Arc;

use tokio::time::{sleep, Instant};

use sqlx::PgPool;
use uuid::Uuid;

use super::lease::{release_lease, renew_lease, try_acquire_lease, LeaseLost, LeaseTiming};
use super::{published_name, row_actor, Envelope, Publisher};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelaySource {
    /// Delete-after-publish (the default): the outbox is a queue.
    Table,
    /// Checkpoint-after-publish: rows are **retained** (the outbox is a log)
    /// and a per-module checkpoint advances past published seqs. The
    /// framework never prunes the log.
    Log,
}

tokio::task_local! {
    /// The outbox row a publish comes from, for transports that dedup on a
    /// message id: a retry of the same row must dedup, while a dead-letter
    /// replay is a new row carrying the same event id and must not.
    pub(crate) static OUTBOX_SEQ: i64;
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
            subject: published_name(module, &self.subject),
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
    // picked up by a later tick.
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
        OUTBOX_SEQ
            .scope(
                row.seq,
                publisher.publish(&row.envelope(module), &row.payload),
            )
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
        OUTBOX_SEQ
            .scope(
                row.seq,
                publisher.publish(&row.envelope(module), &row.payload),
            )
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

/// A relay task's view of its own leadership between ticks.
struct Leadership {
    lease: Option<i64>,
    next_renew: Instant,
    delay: std::time::Duration,
}

/// `initial` is the lease epoch this instance already holds, if any.
pub(crate) fn spawn_relay(fleet: &RelayFleet, task: RelayTask, initial: Option<i64>) {
    let stop = fleet.stop.subscribe();
    let handle = crate::spawn(task.run(initial, stop));
    fleet.handles.lock().expect("relay fleet lock").push(handle);
}

impl RelayTask {
    async fn run(self, initial: Option<i64>, stop: tokio::sync::watch::Receiver<bool>) {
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
        let mut state = Leadership {
            lease: initial,
            next_renew: Instant::now() + self.timing.renew_every,
            delay: TICK_BUSY,
        };
        self.metrics
            .relay_active(self.module, state.lease.is_some());
        loop {
            let wait = match state.lease {
                None => self.timing.renew_every,
                Some(_) => state.delay.min(self.timing.renew_every),
            };
            tokio::select! {
                _ = sleep(wait) => {}
                _ = stopped() => break,
            }
            self.step(&mut state).await;
        }
        self.shut_down(state.lease).await;
    }

    /// A panic in a pass must not end the task: nothing restarts it, and the
    /// module's outbox would stall while its lease kept standbys away. The
    /// lease is released and the task stands by, as on any hand-over.
    async fn step(&self, state: &mut Leadership) {
        use futures::FutureExt;
        let pass = async {
            match state.lease {
                None => self.try_lead(state).await,
                Some(epoch) => self.lead(state, epoch).await,
            }
        };
        let Err(panic) = std::panic::AssertUnwindSafe(pass).catch_unwind().await else {
            return;
        };
        let module = self.module;
        tracing::error!(
            module,
            error = super::bus::panic_message(panic.as_ref()),
            "relay pass panicked; releasing the lease and standing by"
        );
        self.metrics.relay_error(module);
        if let Some(epoch) = state.lease.take() {
            self.release(epoch).await;
        }
        self.metrics.relay_active(module, false);
        state.delay = TICK_BUSY;
    }

    async fn try_lead(&self, state: &mut Leadership) {
        if let Some(epoch) = self.poll_lease().await {
            state.lease = Some(epoch);
            state.next_renew = Instant::now() + self.timing.renew_every;
            state.delay = TICK_BUSY;
        }
    }

    async fn lead(&self, state: &mut Leadership, epoch: i64) {
        if Instant::now() >= state.next_renew && !self.renew(state, epoch).await {
            return;
        }
        let module = self.module;
        match self.tick(epoch).await {
            Ok(n) if n > 0 => {
                self.metrics.relay_published(module, n);
                state.delay = TICK_BUSY;
            }
            Ok(_) => state.delay = (state.delay * 2).min(TICK_IDLE_MAX),
            Err(err) if err.downcast_ref::<LeaseLost>().is_some() => {
                self.stand_by("fenced: the lease epoch moved on", epoch);
                state.lease = None;
            }
            Err(err) => {
                tracing::error!(module, error = %err, "relay tick failed");
                self.metrics.relay_error(module);
                state.delay = TICK_BUSY;
            }
        }
    }

    /// `false` when the lease turned out to be taken: this instance stands by.
    async fn renew(&self, state: &mut Leadership, epoch: i64) -> bool {
        let (module, ttl) = (self.module, self.timing.ttl);
        match renew_lease(&self.host_pool, module, &self.holder, epoch, ttl).await {
            Ok(true) => {
                state.next_renew = Instant::now() + self.timing.renew_every;
                true
            }
            Ok(false) => {
                self.stand_by("renewal found the lease taken", epoch);
                state.lease = None;
                false
            }
            // Retried on the next tick; fencing keeps a takeover safe
            // meanwhile.
            Err(err) => {
                tracing::warn!(module, error = %err, "relay lease renewal failed");
                true
            }
        }
    }

    async fn shut_down(&self, lease: Option<i64>) {
        if let Some(epoch) = lease {
            self.release(epoch).await;
        }
        self.metrics.relay_active(self.module, false);
    }

    // Only log calls behind plain branches: the complexity lint counts tracing's macro expansion.
    #[allow(clippy::cognitive_complexity)]
    async fn release(&self, epoch: i64) {
        let module = self.module;
        match release_lease(&self.host_pool, module, &self.holder, epoch).await {
            Ok(()) => tracing::info!(module, epoch, "relay lease released"),
            Err(err) => tracing::warn!(module, error = %err, "relay lease release failed"),
        }
    }

    async fn poll_lease(&self) -> Option<i64> {
        let module = self.module;
        match try_acquire_lease(&self.host_pool, module, &self.holder, self.timing.ttl).await {
            Ok(Some(epoch)) => Some(self.took_lease(epoch)),
            Ok(None) => None,
            Err(err) => {
                tracing::warn!(module, error = %err, "relay lease poll failed");
                None
            }
        }
    }

    fn took_lease(&self, epoch: i64) -> i64 {
        tracing::info!(
            module = self.module,
            epoch,
            "relay lease taken: this instance relays"
        );
        self.metrics.relay_active(self.module, true);
        epoch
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
