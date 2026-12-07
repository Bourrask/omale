//! JetStream transport, for running a product's modules across several
//! instances. Publishes await the stream's ack and messages are acked only
//! after the local transactional dispatch: no hop between outbox and inbox
//! can drop an event. The producing module travels in the wire subject, the
//! one part server-side authorization can police.

use std::sync::Arc;
use std::time::Duration;

use async_nats::jetstream::{self, consumer::PullConsumer, AckKind};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tracing::Instrument;
use uuid::Uuid;

use crate::events::{Bus, Envelope, Publisher};

const TRACEPARENT: &str = "traceparent";

/// `subject` and `source` ride in the wire subject, not here: a payload field
/// would be forgeable by anyone holding any publish permission.
#[derive(Serialize, Deserialize)]
struct WireEvent {
    event_id: Uuid,
    schema_version: u16,
    correlation_id: Option<Uuid>,
    #[serde(default)]
    org: Option<String>,
    #[serde(default)]
    actor: Option<crate::tenancy::Actor>,
    payload: serde_json::Value,
}

/// `<prefix>.<source>.<subject>`. A namespaced domain subject already starts
/// with its producing module; only `omale.*` subjects get the source
/// inserted.
fn wire_subject(prefix: &str, env: &Envelope) -> String {
    if env.subject.starts_with("omale.") {
        format!("{prefix}.{}.{}", env.source, env.subject)
    } else {
        format!("{prefix}.{}", env.subject)
    }
}

pub struct NatsTransport {
    context: jetstream::Context,
    prefix: String,
}

impl NatsTransport {
    pub async fn connect(url: &str, prefix: &str) -> anyhow::Result<Self> {
        let client = async_nats::connect(url)
            .await
            .map_err(|e| anyhow::anyhow!("cannot reach NATS at {url}: {e}"))?;
        Ok(Self {
            context: jetstream::new(client),
            prefix: prefix.to_string(),
        })
    }

    /// Every instance calls this with an identical config: racing boots
    /// converge and a consumer can bind its durables before any producer
    /// instance has booted.
    pub(crate) async fn ensure_stream(&self) -> anyhow::Result<()> {
        self.context
            .get_or_create_stream(jetstream::stream::Config {
                name: self.prefix.clone(),
                subjects: vec![format!("{}.>", self.prefix)],
                // A relay crash between publish and checkpoint republishes
                // the same event id; inside this window that is a no-op.
                duplicate_window: Duration::from_secs(120),
                ..Default::default()
            })
            .await
            .map_err(|e| anyhow::anyhow!("cannot provision stream '{}': {e}", self.prefix))?;
        Ok(())
    }

    pub(crate) fn context(&self) -> jetstream::Context {
        self.context.clone()
    }
}

#[async_trait::async_trait]
impl Publisher for NatsTransport {
    async fn publish(&self, env: &Envelope, payload: &serde_json::Value) -> anyhow::Result<()> {
        let wire = serde_json::to_vec(&WireEvent {
            event_id: env.event_id,
            schema_version: env.schema_version,
            correlation_id: env.correlation_id,
            org: env.org.clone(),
            actor: env.actor.clone(),
            payload: payload.clone(),
        })?;
        let mut headers = async_nats::HeaderMap::new();
        headers.insert(
            async_nats::header::NATS_MESSAGE_ID,
            env.event_id.to_string().as_str(),
        );
        let subject = wire_subject(&self.prefix, env);
        let span = tracing::info_span!(
            parent: None,
            "nats.send",
            otel.name = %format!("send {}", env.subject),
            otel.kind = "producer",
            otel.status_code = tracing::field::Empty,
            messaging.system = "nats",
            messaging.operation.type = "send",
            messaging.destination.name = %subject,
            messaging.message.id = %env.event_id,
            omale.module = %env.source,
        );
        crate::telemetry::set_parent(&span, env.traceparent.as_deref());
        if let Some(tp) =
            crate::telemetry::traceparent_of(&span).or_else(|| env.traceparent.clone())
        {
            headers.insert(TRACEPARENT, tp.as_str());
        }
        let sent = self
            .send(subject, headers, wire)
            .instrument(span.clone())
            .await;
        if sent.is_err() {
            span.record("otel.status_code", "ERROR");
        }
        sent
    }
}

impl NatsTransport {
    async fn send(
        &self,
        subject: String,
        headers: async_nats::HeaderMap,
        wire: Vec<u8>,
    ) -> anyhow::Result<()> {
        // The relay retires the outbox row on Ok: Ok must mean "durably in
        // the stream", not "on the socket".
        let acked = self
            .context
            .publish_with_headers(subject, headers, wire.into())
            .await
            .map_err(|e| anyhow::anyhow!("jetstream publish failed: {e}"))?;
        acked
            .await
            .map_err(|e| anyhow::anyhow!("jetstream publish not acked: {e}"))?;
        Ok(())
    }
}

/// Instances of one slice share a durable cursor per subject, so work is
/// distributed; another slice has a different local consumer set and so gets
/// its own full cursor. Renaming a slice replays the retained stream once,
/// absorbed by inbox dedup and idempotent folds.
pub(crate) fn spawn_consumers(
    context: jetstream::Context,
    prefix: String,
    slice: String,
    subjects: Vec<String>,
    bus: Arc<Bus>,
    host_pool: PgPool,
) {
    for canonical in subjects {
        let context = context.clone();
        let prefix = prefix.clone();
        let bus = bus.clone();
        let host_pool = host_pool.clone();
        let slice = slice.clone();
        crate::spawn(async move {
            let record = canonical.starts_with("omale.");
            let filter = if record {
                format!("{prefix}.*.{canonical}")
            } else {
                format!("{prefix}.{canonical}")
            };
            let durable = format!("{slice}__{}", canonical.replace('.', "_"));
            // A failed subscribe must never silently kill the edge.
            loop {
                let consumer = match bind_consumer(&context, &prefix, &durable, &filter).await {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::error!(subject = %canonical, error = %e,
                            "cannot bind durable consumer; retrying");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                };
                let mut messages = match consumer.messages().await {
                    Ok(m) => m,
                    Err(e) => {
                        tracing::error!(subject = %canonical, error = %e,
                            "cannot open message stream; retrying");
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        continue;
                    }
                };
                while let Some(next) = messages.next().await {
                    let msg = match next {
                        Ok(m) => m,
                        Err(e) => {
                            tracing::warn!(subject = %canonical, error = %e,
                                "message stream error; re-binding");
                            break;
                        }
                    };
                    deliver_wire(&prefix, &canonical, record, &bus, &host_pool, msg).await;
                }
                tracing::warn!(subject = %canonical, "message stream ended; re-binding");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }
}

async fn bind_consumer(
    context: &jetstream::Context,
    stream: &str,
    durable: &str,
    filter: &str,
) -> anyhow::Result<PullConsumer> {
    let stream = context.get_stream(stream).await?;
    let consumer = stream
        .get_or_create_consumer(
            durable,
            jetstream::consumer::pull::Config {
                durable_name: Some(durable.to_string()),
                filter_subject: filter.to_string(),
                ..Default::default()
            },
        )
        .await?;
    Ok(consumer)
}

async fn deliver_wire(
    prefix: &str,
    canonical: &str,
    record: bool,
    bus: &Bus,
    host_pool: &PgPool,
    msg: jetstream::Message,
) {
    // `source` comes from the wire subject, the part server authorization
    // polices, never from the payload. A malformed one is terminated:
    // redelivery cannot fix its shape.
    let subject = msg.subject.as_str().to_string();
    let source = match subject.strip_prefix(&format!("{prefix}.")) {
        Some(rest) => {
            let source = rest.split('.').next().unwrap_or_default().to_string();
            let shape_ok = if record {
                rest == format!("{source}.{canonical}")
            } else {
                rest == canonical
            };
            if !shape_ok || source.is_empty() {
                tracing::error!(%subject, canonical, "malformed wire subject dropped");
                msg.ack_with(AckKind::Term).await.ok();
                return;
            }
            source
        }
        None => {
            tracing::error!(%subject, canonical, "wire subject outside prefix dropped");
            msg.ack_with(AckKind::Term).await.ok();
            return;
        }
    };
    let wire: WireEvent = match serde_json::from_slice(&msg.payload) {
        Ok(w) => w,
        Err(e) => {
            tracing::error!(%subject, error = %e, "undecodable wire event dropped");
            msg.ack_with(AckKind::Term).await.ok();
            return;
        }
    };
    let env = Envelope {
        event_id: wire.event_id,
        subject: canonical.to_string(),
        schema_version: wire.schema_version,
        correlation_id: wire.correlation_id,
        source,
        org: wire.org,
        actor: wire.actor,
        traceparent: msg
            .headers
            .as_ref()
            .and_then(|h| h.get(TRACEPARENT))
            .map(|v| v.as_str().to_string()),
    };
    match bus.dispatch(host_pool, &env, &wire.payload).await {
        Ok(()) => {
            if let Err(e) = msg.ack().await {
                // The redelivery is absorbed by inbox dedup.
                tracing::warn!(event = %env.event_id, error = %e, "ack failed");
            }
        }
        // Neither delivered nor dead-lettered (e.g. the database is down):
        // consumers that already committed dedup the redelivery.
        Err(e) => {
            tracing::error!(event = %env.event_id, error = %e,
                "dispatch failed past retries AND dead-lettering; NAK for redelivery");
            msg.ack_with(AckKind::Nak(Some(Duration::from_secs(5))))
                .await
                .ok();
        }
    }
}
