//! Events in the test host: deliver, stage, relay and drain by hand (background
//! relays are off), inspect outbox, inbox and DLQ; the schema-evolution guard.

use uuid::Uuid;

use super::TestApp;
use crate::events::{relay_tick, relay_tick_log, Envelope, Event, RelayLease, RelaySource};

/// Snapshot `E`'s JSON schema as `<dir>/<name>.v<N>.json` and fail when the
/// shape drifts at an unchanged `SCHEMA_VERSION`: a breaking payload change
/// cannot ship without a version bump. The first run writes the snapshot (commit
/// it); a new version snapshots to a new file, keeping the old one as a record.
/// Needs no database.
pub fn assert_event_schema<E: Event>(dir: impl AsRef<std::path::Path>) -> anyhow::Result<()> {
    let dir = dir.as_ref();
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}.v{}.json", E::NAME, E::SCHEMA_VERSION));
    let current = serde_json::to_value(schemars::schema_for!(E))?;
    match std::fs::read(&path) {
        Ok(bytes) => {
            let committed: serde_json::Value = serde_json::from_slice(&bytes)?;
            if committed != current {
                anyhow::bail!(
                    "schema of event '{}' changed but SCHEMA_VERSION is still {}.\n\
                     A breaking change must bump SCHEMA_VERSION and override Event::upcast; \
                     a purely additive change (new optional field with #[serde(default)]) may \
                     keep the version; delete {} and rerun to re-bless.",
                    E::NAME,
                    E::SCHEMA_VERSION,
                    path.display()
                );
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut pretty = serde_json::to_string_pretty(&current)?;
            pretty.push('\n');
            std::fs::write(&path, pretty)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

impl TestApp {
    /// Inject an event as if published by `source`: runs every subscribed
    /// consumer transactionally (inbox dedup included). The published name is
    /// resolved to `source`'s namespace, matching the relay. The
    /// envelope carries no org; see [`Self::deliver_org`] for the
    /// org-stamped shape an org-bound producer emits.
    pub async fn deliver<E: Event>(&self, source: &str, ev: &E) -> anyhow::Result<()> {
        self.deliver_org(source, None, ev).await
    }

    /// [`Self::deliver`] with an explicit envelope org: what a
    /// producer bound via `OrgScope::tx` / `tx_for_org` stamps. Deliveries
    /// bind it: consumers write under that org's RLS scope.
    pub async fn deliver_org<E: Event>(
        &self,
        source: &str,
        org: Option<&str>,
        ev: &E,
    ) -> anyhow::Result<()> {
        let env = Envelope {
            event_id: Uuid::new_v4(),
            subject: crate::events::published_name(source, E::NAME),
            schema_version: E::SCHEMA_VERSION,
            correlation_id: None,
            source: source.to_string(),
            org: org.map(str::to_string),
            actor: None,
            traceparent: None,
        };
        let payload = serde_json::to_value(ev)?;
        self.app
            .bus
            .dispatch(&self.app.host_pool, &env, &payload)
            .await
    }

    /// Events currently staged in module outboxes for `E`'s name;
    /// assert against the outbox, not side effects.
    pub async fn staged<E: Event>(&self) -> anyhow::Result<Vec<E>> {
        let mut out = Vec::new();
        for RelayLease { schema, .. } in &self.app.relays {
            let rows: Vec<(serde_json::Value,)> = sqlx::query_as(&format!(
                "SELECT payload FROM \"{schema}\"._omale_outbox WHERE subject = $1 ORDER BY seq"
            ))
            .bind(E::NAME)
            .fetch_all(&self.app.host_pool)
            .await?;
            for (payload,) in rows {
                out.push(serde_json::from_value(payload)?);
            }
        }
        Ok(out)
    }

    /// One relay tick honoring the host's declared relay source + transport.
    async fn tick(&self, module: &'static str, schema: &str, epoch: i64) -> anyhow::Result<usize> {
        let publisher = self.app.publisher.as_ref();
        match self.app.relay_source {
            RelaySource::Table => {
                relay_tick(&self.app.host_pool, publisher, module, schema, epoch).await
            }
            RelaySource::Log => {
                relay_tick_log(&self.app.host_pool, publisher, module, schema, epoch).await
            }
        }
    }

    /// Rows a relay pass could still publish: outbox size for the delete
    /// posture, rows past the checkpoint for the log posture.
    async fn unpublished(&self, module: &str, schema: &str) -> anyhow::Result<i64> {
        let n: i64 = match self.app.relay_source {
            RelaySource::Table => {
                sqlx::query_scalar(&format!("SELECT count(*) FROM \"{schema}\"._omale_outbox"))
                    .fetch_one(&self.app.host_pool)
                    .await?
            }
            RelaySource::Log => {
                sqlx::query_scalar(&format!(
                    "SELECT count(*) FROM \"{schema}\"._omale_outbox WHERE seq > \
                 COALESCE((SELECT seq FROM omale.relay_checkpoint WHERE module = $1), 0)"
                ))
                .bind(module)
                .fetch_one(&self.app.host_pool)
                .await?
            }
        };
        Ok(n)
    }

    /// Run relay passes until every outbox is fully published (bounded): the
    /// deterministic alternative to waiting on the background relays.
    /// Warns about events dead-lettered during the drain, since a test that
    /// only asserts on the happy path would otherwise pass silently.
    pub async fn drain(&self) -> anyhow::Result<()> {
        let mark: i64 = sqlx::query_scalar("SELECT COALESCE(max(id), 0) FROM omale.dlq")
            .fetch_one(&self.app.host_pool)
            .await?;
        self.drain_outboxes().await?;
        let fresh: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT module, subject, error FROM omale.dlq WHERE id > $1 ORDER BY id",
        )
        .bind(mark)
        .fetch_all(&self.app.host_pool)
        .await?;
        for (module, subject, error) in fresh {
            tracing::warn!(%module, %subject, %error, "dead-lettered during drain");
        }
        Ok(())
    }

    async fn drain_outboxes(&self) -> anyhow::Result<()> {
        for _ in 0..100 {
            let mut published = 0usize;
            for RelayLease {
                module,
                schema,
                epoch,
            } in &self.app.relays
            {
                published += self.tick(module, schema, *epoch).await?;
            }
            if published == 0 {
                // The txid visibility fence can defer rows staged a moment
                // ago; check emptiness before declaring done.
                let mut remaining = 0i64;
                for RelayLease { module, schema, .. } in &self.app.relays {
                    remaining += self.unpublished(module, schema).await?;
                }
                if remaining == 0 {
                    return Ok(());
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
        anyhow::bail!("drain did not settle: outbox rows still pending after 100 passes")
    }

    /// Deliver a fully-formed envelope (control the event_id, source, etc.),
    /// for dedup / exactly-once tests. `Err` means the event could be neither
    /// delivered nor dead-lettered.
    pub async fn deliver_raw(
        &self,
        env: &Envelope,
        payload: &serde_json::Value,
    ) -> anyhow::Result<()> {
        self.app
            .bus
            .dispatch(&self.app.host_pool, env, payload)
            .await
    }

    /// Build an envelope for `E` with a chosen event_id and source. The
    /// name is resolved to `source`'s namespace.
    pub fn envelope<E: Event>(&self, event_id: Uuid, source: &str) -> Envelope {
        Envelope {
            event_id,
            subject: crate::events::published_name(source, E::NAME),
            schema_version: E::SCHEMA_VERSION,
            correlation_id: None,
            source: source.to_string(),
            org: None,
            actor: None,
            traceparent: None,
        }
    }

    /// Stage a raw event directly into a module's outbox, controlling subject
    /// and payload, for relay ordering / DLQ tests.
    pub async fn stage_raw(
        &self,
        module: &str,
        subject: &str,
        payload: &serde_json::Value,
    ) -> anyhow::Result<()> {
        let rt = self.runtime(module);
        sqlx::query(&format!(
            "INSERT INTO \"{}\"._omale_outbox (subject, payload) VALUES ($1, $2)",
            rt.schema()
        ))
        .bind(subject)
        .bind(payload)
        .execute(rt.pool())
        .await?;
        Ok(())
    }

    /// One relay pass for a module, at its real lease epoch and the host's
    /// relay source. Returns published count.
    pub async fn relay_once(&self, module: &str) -> anyhow::Result<usize> {
        let relay = self.relay(module);
        self.tick(relay.module, &relay.schema, relay.epoch).await
    }

    /// One relay pass with a caller-chosen epoch; pass a stale one to prove
    /// the fencing check refuses it.
    pub async fn relay_once_with_epoch(&self, module: &str, epoch: i64) -> anyhow::Result<usize> {
        let relay = self.relay(module);
        self.tick(relay.module, &relay.schema, epoch).await
    }

    /// The log-source relay checkpoint for a module (0 if never published).
    pub async fn relay_checkpoint(&self, module: &str) -> anyhow::Result<i64> {
        let n: i64 = sqlx::query_scalar(
            "SELECT COALESCE((SELECT seq FROM omale.relay_checkpoint WHERE module = $1), 0)",
        )
        .bind(module)
        .fetch_one(&self.app.host_pool)
        .await?;
        Ok(n)
    }

    /// The module's current relay lease epoch.
    pub fn relay_epoch(&self, module: &str) -> i64 {
        self.app
            .relays
            .iter()
            .find(|r| r.module == module)
            .expect("no such module")
            .epoch
    }

    fn relay(&self, module: &str) -> &RelayLease {
        self.app
            .relays
            .iter()
            .find(|r| r.module == module)
            .expect("no such module relay")
    }

    /// Dead letters, oldest first, with the ids [`replay_dlq`](Self::replay_dlq)
    /// takes.
    pub async fn dead_letters(&self) -> anyhow::Result<Vec<crate::events::dlq::DeadLetter>> {
        Ok(crate::events::dlq::list(&self.app.host_pool, None).await?)
    }

    /// Re-stages a dead letter as `op host dlq replay id=<n>` does; `drain()`
    /// then delivers it.
    pub async fn replay_dlq(&self, id: i64) -> anyhow::Result<()> {
        let schema_of = |m: &str| self.app.schema_of(m);
        crate::events::dlq::replay(&self.app.host_pool, &schema_of, id).await?;
        Ok(())
    }

    /// Inbox rows for a module (event_id, status, reason).
    pub async fn inbox(&self, module: &str) -> anyhow::Result<Vec<(Uuid, String, Option<String>)>> {
        let rt = self.runtime(module);
        let rows = sqlx::query_as(&format!(
            "SELECT event_id, status, reason FROM \"{}\"._omale_inbox ORDER BY seen_at",
            rt.schema()
        ))
        .fetch_all(rt.pool())
        .await?;
        Ok(rows)
    }

    /// Count rows in a module outbox: assert the relay drained it.
    pub async fn outbox_len(&self, module: &str) -> anyhow::Result<i64> {
        let rt = self.runtime(module);
        let (n,): (i64,) = sqlx::query_as(&format!(
            "SELECT count(*) FROM \"{}\"._omale_outbox",
            rt.schema()
        ))
        .fetch_one(rt.pool())
        .await?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use crate::events::{
        spawn_relay, Envelope, LeaseTiming, Publisher, RelayFleet, RelaySource, RelayTask,
    };
    use crate::testing::{spawn, StandIn};
    use crate::{DevAuthenticator, Host, Open};

    /// Panics on its first publish, then publishes normally.
    #[derive(Default)]
    struct PanicsOnce {
        calls: AtomicUsize,
        published: Mutex<Vec<uuid::Uuid>>,
    }

    #[async_trait::async_trait]
    impl Publisher for PanicsOnce {
        async fn publish(&self, env: &Envelope, _: &serde_json::Value) -> anyhow::Result<()> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("transport bug");
            }
            self.published.lock().unwrap().push(env.event_id);
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_relay_pass_that_panics_does_not_end_the_relay() -> anyhow::Result<()> {
        let app = spawn(
            Host::new()
                .module(StandIn("src"))
                .authenticator(DevAuthenticator::default())
                .entitlement(Open),
        )
        .await?;
        app.stage_raw("src", "thing.happened", &serde_json::json!({}))
            .await?;

        let publisher = Arc::new(PanicsOnce::default());
        let fleet = RelayFleet::default();
        let task = RelayTask {
            host_pool: app.app.host_pool.clone(),
            publisher: publisher.clone(),
            module: "src",
            schema: app.runtime("src").schema().to_string(),
            holder: "supervision-test".into(),
            timing: LeaseTiming::from_ttl(Duration::from_millis(600)),
            source: RelaySource::Table,
            metrics: app.app.bus.metrics.clone(),
        };
        spawn_relay(&fleet, task, None);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while app.outbox_len("src").await? > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        fleet.stop().await;
        assert_eq!(
            app.outbox_len("src").await?,
            0,
            "the relay died with the panic"
        );
        assert_eq!(publisher.published.lock().unwrap().len(), 1);
        Ok(())
    }
}
