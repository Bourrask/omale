use std::sync::Arc;

use super::{decode_event, Ack, Consumes, Delivery, Envelope, Event, Replicates};
use crate::module::{ModuleCtx, ModuleRuntime};

pub(super) async fn deliver_replica<E: Event, M: Replicates<E>>(
    module: Arc<M>,
    rt: Arc<ModuleRuntime>,
    env: Envelope,
    payload: serde_json::Value,
) -> anyhow::Result<Delivery> {
    let ev: E = decode_event(env.schema_version, payload)?;
    let mc = ModuleCtx::<M>::__from_runtime(rt);
    let mut tx = mc.tx().await?;
    // Events staged by this delivery name the original cause, never the
    // delivering task.
    tx.actor = env.actor.clone();
    if let Some(org) = &env.org {
        tx.bind_org(org).await?;
    }

    let inserted = sqlx::query(
        "INSERT INTO _omale_inbox (event_id, status) VALUES ($1, 'done') \
         ON CONFLICT (event_id) DO NOTHING",
    )
    .bind(env.event_id)
    .execute(tx.conn())
    .await?;
    if inserted.rows_affected() == 0 {
        tx.rollback().await.ok();
        return Ok(Delivery::Duplicate);
    }

    module.fold(ev, &mut tx).await?;
    tx.commit().await?;
    Ok(Delivery::Done)
}

pub(super) async fn deliver_one<E: Event, M: Consumes<E>>(
    module: Arc<M>,
    rt: Arc<ModuleRuntime>,
    env: Envelope,
    payload: serde_json::Value,
) -> anyhow::Result<Delivery> {
    let ev: E = decode_event(env.schema_version, payload)?;
    let mc = ModuleCtx::<M>::__from_runtime(rt);
    let mut tx = mc.tx().await?;
    // Events staged by this delivery name the original cause, never the
    // delivering task.
    tx.actor = env.actor.clone();
    if let Some(org) = &env.org {
        tx.bind_org(org).await?;
    }

    let inserted = sqlx::query(
        "INSERT INTO _omale_inbox (event_id, status) VALUES ($1, 'done') \
         ON CONFLICT (event_id) DO NOTHING",
    )
    .bind(env.event_id)
    .execute(tx.conn())
    .await?;
    if inserted.rows_affected() == 0 {
        tx.rollback().await.ok();
        return Ok(Delivery::Duplicate);
    }

    match module.handle(ev, &mut tx).await? {
        Ack::Done => {
            tx.commit().await?;
            Ok(Delivery::Done)
        }
        Ack::Rejected(reason) => {
            sqlx::query(
                "UPDATE _omale_inbox SET status = 'rejected', reason = $2 WHERE event_id = $1",
            )
            .bind(env.event_id)
            .bind(reason)
            .execute(tx.conn())
            .await?;
            tx.commit().await?;
            Ok(Delivery::Rejected(reason))
        }
    }
}
