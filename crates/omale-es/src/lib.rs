//! Event sourcing on top of `ModuleTx<M>`: an append, its projection and
//! its outbox rows share one transaction and every framework guarantee still
//! holds. Version conflicts are retried through the decider rather than
//! surfaced to the caller.

use omale::{Module, ModuleCtx, ModuleTx, OrgId};
use serde::de::DeserializeOwned;
use serde::Serialize;

/// A stream identity, e.g. `org/<id>`. Split hot streams (`limits/<org>`
/// vs `usage/<org>`) rather than snapshotting one giant one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StreamId(pub String);

pub type Version = i64;

/// A pure fold over its own events.
pub trait Aggregate: Default + Send {
    type Event: Serialize + DeserializeOwned + Send + Sync;
    const KIND: &'static str;
    /// Stamped on every appended row; bump together with an
    /// [`Aggregate::upcast`] override when the event shape breaks. Purely
    /// additive changes (`#[serde(default)]`) keep the version.
    const SCHEMA_VERSION: u16 = 1;

    fn fold(&mut self, ev: &Self::Event);

    /// Rewrite a payload stored at an older version into the current shape:
    /// the store is forever, so chain internally (v1→v2→…→N). The default
    /// refuses: bumping `SCHEMA_VERSION` without an upcaster makes `load`
    /// fail loudly, never misparse. A stored version *newer* than this
    /// binary's is always a `load` error; old code must not guess.
    fn upcast(from: u16, _payload: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        anyhow::bail!(
            "aggregate '{}': no upcaster from v{from} to v{}",
            Self::KIND,
            Self::SCHEMA_VERSION
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EsError {
    #[error("version conflict on stream {0}")]
    VersionConflict(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

// A surfaced conflict (i.e. `exec`'s retries were exhausted) is the caller's
// 409; everything else is an opaque 500 via the anyhow mapping.
impl From<EsError> for omale::ApiError {
    fn from(e: EsError) -> Self {
        match e {
            EsError::VersionConflict(_) => omale::ApiError::conflict("version conflict"),
            EsError::Other(e) => omale::ApiError::from(e),
        }
    }
}

/// Call from `Module::start`.
pub async fn provision<M: Module>(mc: &ModuleCtx<M>) -> anyhow::Result<()> {
    // One implicit transaction under an advisory lock: replicas booting
    // together cannot race on the constraint swap. Versions are per
    // (kind, stream): two aggregate kinds may share a stream id. A table
    // created with the older (stream_id, version) key is widened in place;
    // its rows already satisfy the wider key.
    sqlx::raw_sql(
        r#"
        SELECT pg_advisory_xact_lock(hashtext(current_schema() || '._omale_events'));
        CREATE TABLE IF NOT EXISTS _omale_events (
            global_seq  BIGSERIAL PRIMARY KEY,
            stream_id   TEXT NOT NULL,
            version     BIGINT NOT NULL,
            kind        TEXT NOT NULL,
            schema_version SMALLINT NOT NULL DEFAULT 1,
            payload     JSONB NOT NULL,
            recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            CONSTRAINT _omale_events_kind_stream_version_key UNIQUE (kind, stream_id, version)
        );
        DO $$
        BEGIN
            IF NOT EXISTS (
                SELECT 1 FROM pg_constraint
                WHERE conrelid = '_omale_events'::regclass
                  AND conname = '_omale_events_kind_stream_version_key'
            ) THEN
                ALTER TABLE _omale_events
                    ADD CONSTRAINT _omale_events_kind_stream_version_key
                    UNIQUE (kind, stream_id, version);
            END IF;
            IF EXISTS (
                SELECT 1 FROM pg_constraint
                WHERE conrelid = '_omale_events'::regclass
                  AND conname = '_omale_events_stream_id_version_key'
            ) THEN
                ALTER TABLE _omale_events
                    DROP CONSTRAINT _omale_events_stream_id_version_key;
            END IF;
        END
        $$;
        "#,
    )
    .execute(mc.pool())
    .await?;
    Ok(())
}

/// Load a stream by folding its events, returning the aggregate and the
/// current version (0 = empty stream).
pub async fn load<A: Aggregate, M: Module>(
    tx: &mut ModuleTx<'_, M>,
    stream: &StreamId,
) -> Result<(A, Version), EsError> {
    let rows: Vec<(i64, i16, serde_json::Value)> = sqlx::query_as(
        "SELECT version, schema_version, payload FROM _omale_events \
         WHERE stream_id = $1 AND kind = $2 ORDER BY version",
    )
    .bind(&stream.0)
    .bind(A::KIND)
    .fetch_all(tx.conn())
    .await
    .map_err(anyhow::Error::from)?;

    let mut agg = A::default();
    let mut version = 0;
    for (v, stored, payload) in rows {
        use std::cmp::Ordering;
        let payload = match (stored as u16).cmp(&A::SCHEMA_VERSION) {
            Ordering::Equal => payload,
            Ordering::Less => A::upcast(stored as u16, payload)?,
            Ordering::Greater => {
                return Err(EsError::Other(anyhow::anyhow!(
                    "aggregate '{}' event stored at v{stored} is newer than this binary's v{}; \
                     refusing to load",
                    A::KIND,
                    A::SCHEMA_VERSION
                )))
            }
        };
        let ev: A::Event = serde_json::from_value(payload).map_err(anyhow::Error::from)?;
        agg.fold(&ev);
        version = v;
    }
    Ok((agg, version))
}

/// Expected-version append. A `VersionConflict` means someone else appended
/// first: retry through the decider (`exec` does).
pub async fn append<A: Aggregate, M: Module>(
    tx: &mut ModuleTx<'_, M>,
    stream: &StreamId,
    expected: Version,
    events: &[A::Event],
) -> Result<Version, EsError> {
    let mut version = expected;
    for ev in events {
        version += 1;
        let payload = serde_json::to_value(ev).map_err(anyhow::Error::from)?;
        let res = sqlx::query(
            "INSERT INTO _omale_events (stream_id, version, kind, schema_version, payload) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&stream.0)
        .bind(version)
        .bind(A::KIND)
        .bind(A::SCHEMA_VERSION as i16)
        .bind(payload)
        .execute(tx.conn())
        .await;
        match res {
            Ok(_) => {}
            Err(sqlx::Error::Database(db)) if db.is_unique_violation() => {
                return Err(EsError::VersionConflict(stream.0.clone()));
            }
            Err(e) => return Err(EsError::Other(e.into())),
        }
    }
    Ok(version)
}

const MAX_RETRIES: u32 = 5;

async fn begin<M: Module>(
    mc: &ModuleCtx<M>,
    org: Option<&OrgId>,
) -> anyhow::Result<ModuleTx<'static, M>> {
    match org {
        Some(org) => mc.tx_for_org(org).await,
        None => mc.tx().await,
    }
}

/// `Send`-explicit: `exec` callers inside axum handlers stay `Send`.
pub type ProjectFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>>;

/// Load → decide → append → project, one transaction per attempt; version
/// conflicts are retried (up to 5 attempts) and two concurrent appends both
/// succeed.
///
/// - `decide(&aggregate) -> events` is **pure**: it inspects the folded write
///   model and returns the events to append (empty = idempotent no-op; `Err`
///   = a domain rejection surfaced to the caller).
/// - `project(&mut tx, &events)` runs in the *winning* transaction, alongside
///   the append (update a read model, `enqueue` published events): the
///   state change, its projection and its outbox row commit together.
///
/// `project` returns a boxed future (`|tx, events| Box::pin(async move { … })`)
/// because a bare async closure can't be bounded `Send`, which axum handlers
/// need.
///
/// `org` binds each attempt's transaction: `Some(org)` for an aggregate that
/// belongs to an org (from an `OrgScope`, `Some(scope.org())`), and the
/// projection may touch org tables and every event it enqueues carries the
/// org to its consumers; `None` for a genuinely global aggregate, whose
/// events reach consumers unbound.
pub async fn exec<A, M, D, P>(
    mc: &ModuleCtx<M>,
    org: Option<&OrgId>,
    stream: &StreamId,
    decide: D,
    project: P,
) -> Result<Version, EsError>
where
    A: Aggregate,
    M: Module,
    D: Fn(&A) -> anyhow::Result<Vec<A::Event>>,
    P: for<'a> Fn(&'a mut ModuleTx<'static, M>, &'a [A::Event]) -> ProjectFuture<'a>,
{
    let mut attempt = 0;
    loop {
        attempt += 1;
        let mut tx = begin(mc, org).await.map_err(EsError::Other)?;
        let (agg, version) = load::<A, M>(&mut tx, stream).await?;
        let events = decide(&agg).map_err(EsError::Other)?;
        if events.is_empty() {
            tx.rollback().await.map_err(EsError::Other)?;
            return Ok(version);
        }
        match append::<A, M>(&mut tx, stream, version, &events).await {
            Ok(new_version) => {
                project(&mut tx, &events).await.map_err(EsError::Other)?;
                tx.commit().await.map_err(EsError::Other)?;
                return Ok(new_version);
            }
            Err(EsError::VersionConflict(s)) if attempt < MAX_RETRIES => {
                tracing::debug!(stream = %s, attempt, "version conflict, retrying decider");
                drop(tx);
                continue;
            }
            Err(e) => return Err(e),
        }
    }
}
