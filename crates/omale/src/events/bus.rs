//! The relay publishes through a `Publisher`; delivery (retry, dead-letter,
//! inbox dedup) always happens in the receiving instance's local `Bus`; a
//! transport only has to move envelopes.

use std::collections::HashMap;
use std::sync::Arc;

use sqlx::PgPool;

use super::{DeliverFn, Delivery, Envelope};

/// The wire between the relay and consumers. An `Err` aborts the relay tick
/// and the outbox keeps the event for a later pass; consumer failures are not
/// publish failures, since the receiving `Bus` retries and dead-letters them.
#[async_trait::async_trait]
pub trait Publisher: Send + Sync + 'static {
    async fn publish(&self, env: &Envelope, payload: &serde_json::Value) -> anyhow::Result<()>;
}

pub(crate) struct BusPublisher {
    pub(crate) bus: Arc<Bus>,
    pub(crate) host_pool: PgPool,
}

#[async_trait::async_trait]
impl Publisher for BusPublisher {
    async fn publish(&self, env: &Envelope, payload: &serde_json::Value) -> anyhow::Result<()> {
        self.bus.dispatch(&self.host_pool, env, payload).await
    }
}

pub(crate) struct BoundConsumer {
    pub module: &'static str,
    pub deliver: DeliverFn,
}

pub(crate) struct Bus {
    pub(crate) subs: HashMap<String, Vec<BoundConsumer>>,
    pub(crate) metrics: crate::metrics::HostMetrics,
}

const MAX_ATTEMPTS: u32 = 3;

impl Bus {
    /// Retries each consumer, then dead-letters: a poison consumer never
    /// blocks the producer. `Err` means an event could be neither delivered
    /// nor dead-lettered: the publish must fail, or the relay would delete
    /// the outbox row and lose the event.
    pub async fn dispatch(
        &self,
        host_pool: &PgPool,
        env: &Envelope,
        payload: &serde_json::Value,
    ) -> anyhow::Result<()> {
        let Some(consumers) = self.subs.get(&env.subject) else {
            return Ok(());
        };
        use tracing::Instrument;

        for c in consumers {
            // One span per (event, consumer), retries included, parented on
            // the producer span when the envelope carries one.
            let span = tracing::info_span!(
                parent: None,
                "deliver",
                otel.name = %format!("process {}", env.subject),
                otel.kind = "consumer",
                otel.status_code = tracing::field::Empty,
                messaging.destination.name = %env.subject,
                messaging.message.id = %env.event_id,
                omale.module = c.module,
                omale.source = %env.source,
                omale.org = env.org.as_deref().unwrap_or(""),
                omale.outcome = tracing::field::Empty,
                omale.attempts = tracing::field::Empty,
            );
            crate::telemetry::set_parent(&span, env.traceparent.as_deref());
            self.deliver_to(host_pool, c, env, payload)
                .instrument(span)
                .await?;
        }
        Ok(())
    }

    async fn deliver_to(
        &self,
        host_pool: &PgPool,
        c: &BoundConsumer,
        env: &Envelope,
        payload: &serde_json::Value,
    ) -> anyhow::Result<()> {
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let err = match attempt_delivery(c, env, payload).await {
                Ok(delivery) => {
                    self.settled(c, env, delivery, attempt);
                    return Ok(());
                }
                Err(err) => err,
            };
            if attempt >= MAX_ATTEMPTS {
                let failure = Failure {
                    module: c.module,
                    error: &err,
                    attempts: attempt,
                };
                return self.give_up(host_pool, env, payload, failure).await;
            }
            self.metrics.delivery(c.module, "retried");
            tracing::warn!(module = c.module, event = %env.event_id,
                error = %err, attempt, "consumer failed, retrying");
            tokio::time::sleep(std::time::Duration::from_millis(25 * attempt as u64)).await;
        }
    }

    async fn give_up(
        &self,
        host_pool: &PgPool,
        env: &Envelope,
        payload: &serde_json::Value,
        failure: Failure<'_>,
    ) -> anyhow::Result<()> {
        let (module, attempts) = (failure.module, failure.attempts);
        tracing::error!(module, subject = %env.subject, event = %env.event_id,
            error = %failure.error, "dead-lettering after retries");
        dead_letter(host_pool, env, payload, failure).await?;
        record_outcome("dead_lettered", attempts);
        self.metrics.delivery(module, "dead_lettered");
        Ok(())
    }

    fn settled(&self, c: &BoundConsumer, env: &Envelope, delivery: Delivery, attempt: u32) {
        match delivery {
            Delivery::Rejected(reason) => {
                self.metrics.delivery(c.module, "rejected");
                record_outcome("rejected", attempt);
                tracing::info!(module = c.module, subject = %env.subject,
                    event = %env.event_id, reason, "consumer rejected (domain no-op)");
            }
            Delivery::Duplicate => {
                self.metrics.delivery(c.module, "done");
                record_outcome("duplicate", attempt);
            }
            Delivery::Done => {
                self.metrics.delivery(c.module, "done");
                record_outcome("done", attempt);
            }
        }
    }
}

/// A panicking handler fails its attempt like one returning `Err`. Left to
/// unwind, it would kill the task running the dispatch (a relay or a NATS
/// edge), stranding every later event and never dead-lettering this one.
async fn attempt_delivery(
    c: &BoundConsumer,
    env: &Envelope,
    payload: &serde_json::Value,
) -> anyhow::Result<Delivery> {
    use futures::FutureExt;
    let delivery = (c.deliver)(env.clone(), payload.clone());
    match std::panic::AssertUnwindSafe(delivery).catch_unwind().await {
        Ok(outcome) => outcome,
        Err(panic) => Err(anyhow::anyhow!(
            "consumer panicked: {}",
            panic_message(panic.as_ref())
        )),
    }
}

pub(crate) fn panic_message(panic: &(dyn std::any::Any + Send)) -> &str {
    if let Some(s) = panic.downcast_ref::<&str>() {
        s
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s
    } else {
        "non-string panic payload"
    }
}

fn record_outcome(outcome: &str, attempt: u32) {
    let span = tracing::Span::current();
    span.record("omale.outcome", outcome);
    span.record("omale.attempts", attempt);
    if outcome == "dead_lettered" {
        span.record("otel.status_code", "ERROR");
    }
}

/// Why a consumer gave up on an event, as recorded in the dead-letter queue.
struct Failure<'a> {
    module: &'static str,
    error: &'a anyhow::Error,
    attempts: u32,
}

async fn dead_letter(
    host_pool: &PgPool,
    env: &Envelope,
    payload: &serde_json::Value,
    failure: Failure<'_>,
) -> anyhow::Result<()> {
    let Failure {
        module,
        error,
        attempts,
    } = failure;
    sqlx::query(
        "INSERT INTO omale.dlq (event_id, module, subject, source, \
                 schema_version, correlation_id, payload, org, error, attempts, \
                 actor, actor_operator, traceparent) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
    )
    .bind(env.event_id)
    .bind(module)
    .bind(&env.subject)
    .bind(&env.source)
    .bind(env.schema_version as i16)
    .bind(env.correlation_id)
    .bind(payload)
    .bind(&env.org)
    .bind(error.to_string())
    .bind(attempts as i32)
    .bind(env.actor.as_ref().map(|a| a.id.0.clone()))
    .bind(env.actor.as_ref().is_some_and(|a| a.operator))
    .bind(&env.traceparent)
    .execute(host_pool)
    .await
    .map_err(|dlq_err| {
        anyhow::anyhow!(
            "could not dead-letter event {} for '{}' ({dlq_err}); \
             failing the publish so the outbox keeps it",
            env.event_id,
            module
        )
    })?;
    Ok(())
}
