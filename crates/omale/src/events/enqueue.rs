use uuid::Uuid;

use super::{Event, Produces};
use crate::module::ModuleTx;

/// Stage an event in the module's outbox, in the caller's transaction: it is
/// published only if that transaction commits. `M: Produces<E>` makes forging
/// another module's events a type error, not a policy.
pub async fn enqueue<E: Event, M: Produces<E>>(
    tx: &mut ModuleTx<'_, M>,
    ev: &E,
) -> anyhow::Result<Uuid> {
    enqueue_with(tx, ev, None).await
}

/// `enqueue` with a correlation id, for request-reply over events.
pub async fn enqueue_with<E: Event, M: Produces<E>>(
    tx: &mut ModuleTx<'_, M>,
    ev: &E,
    correlation_id: Option<Uuid>,
) -> anyhow::Result<Uuid> {
    use tracing::Instrument;

    let payload = serde_json::to_value(ev)?;
    let org = match &tx.org {
        crate::module::OrgBinding::Org(o) => Some(o.clone()),
        _ => None,
    };
    let span = tracing::info_span!(
        "enqueue",
        otel.name = %format!("publish {}", E::SUBJECT),
        otel.kind = "producer",
        messaging.destination.name = E::SUBJECT,
        messaging.message.id = tracing::field::Empty,
        omale.module = tx.module,
    );
    let traceparent = crate::telemetry::traceparent_of(&span);
    let (id,): (Uuid,) = sqlx::query_as(
        "INSERT INTO _omale_outbox \
             (subject, schema_version, correlation_id, payload, org, actor, actor_operator, \
              traceparent) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING event_id",
    )
    .bind(E::SUBJECT)
    .bind(E::SCHEMA_VERSION as i16)
    .bind(correlation_id)
    .bind(payload)
    .bind(org)
    .bind(tx.actor.as_ref().map(|a| a.id.0.clone()))
    .bind(tx.actor.as_ref().is_some_and(|a| a.operator))
    .bind(traceparent)
    .fetch_one(tx.conn())
    .instrument(span.clone())
    .await?;
    span.record("messaging.message.id", tracing::field::display(id));
    Ok(id)
}
