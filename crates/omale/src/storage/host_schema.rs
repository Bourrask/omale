use sqlx::PgPool;

use super::locked_ddl_tx;

/// Returns the deployment id, minted on first boot and stable after.
pub(crate) async fn provision_host(owner: &PgPool) -> anyhow::Result<uuid::Uuid> {
    let mut tx = locked_ddl_tx(owner, "omale.host").await?;
    sqlx::raw_sql(
        r#"
        CREATE SCHEMA IF NOT EXISTS omale;
        CREATE TABLE IF NOT EXISTS omale.deployment (
            id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        );
        CREATE TABLE IF NOT EXISTS omale.membership (
            org        TEXT NOT NULL,
            subject    TEXT NOT NULL,
            role       TEXT,
            revoked    BOOLEAN NOT NULL DEFAULT false,
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            PRIMARY KEY (org, subject)
        );
        -- Lists one subject's orgs.
        CREATE INDEX IF NOT EXISTS membership_by_subject ON omale.membership (subject);
        CREATE TABLE IF NOT EXISTS omale.grants (
            source     TEXT NOT NULL,
            scope_kind TEXT NOT NULL,   -- 'deployment' | 'subject' | 'org'
            scope_id   TEXT NOT NULL,   -- '' for deployment
            features   JSONB NOT NULL DEFAULT '[]'::jsonb,
            limits     JSONB NOT NULL DEFAULT '{}'::jsonb,
            valid_until TIMESTAMPTZ,
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            PRIMARY KEY (source, scope_kind, scope_id)
        );
        CREATE INDEX IF NOT EXISTS grants_by_scope ON omale.grants (scope_kind, scope_id);
        -- The full envelope is kept so replay can re-stage the event into the
        -- producing module's outbox byte-faithfully.
        CREATE TABLE IF NOT EXISTS omale.dlq (
            id             BIGSERIAL PRIMARY KEY,
            event_id       UUID NOT NULL,
            module         TEXT NOT NULL,     -- the consumer that failed
            subject        TEXT NOT NULL,     -- namespaced
            source         TEXT NOT NULL DEFAULT '',  -- producing module
            schema_version SMALLINT NOT NULL DEFAULT 1,
            correlation_id UUID,
            payload        JSONB NOT NULL,
            error          TEXT NOT NULL,
            attempts       INT NOT NULL,
            created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
        );
        ALTER TABLE omale.dlq ADD COLUMN IF NOT EXISTS source TEXT NOT NULL DEFAULT '';
        ALTER TABLE omale.dlq ADD COLUMN IF NOT EXISTS schema_version SMALLINT NOT NULL DEFAULT 1;
        ALTER TABLE omale.dlq ADD COLUMN IF NOT EXISTS correlation_id UUID;
        ALTER TABLE omale.dlq ADD COLUMN IF NOT EXISTS org TEXT;
        ALTER TABLE omale.dlq ADD COLUMN IF NOT EXISTS actor TEXT;
        ALTER TABLE omale.dlq ADD COLUMN IF NOT EXISTS actor_operator BOOLEAN NOT NULL DEFAULT false;
        ALTER TABLE omale.dlq ADD COLUMN IF NOT EXISTS traceparent TEXT;
        CREATE TABLE IF NOT EXISTS omale.replica_bootstrap (
            module     TEXT NOT NULL,
            subject    TEXT NOT NULL,
            done_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
            PRIMARY KEY (module, subject)
        );
        -- A mark without a snapshot is fed later, once, by the first boot
        -- whose producer declares one. Defaulting to false costs at worst one
        -- idempotent re-feed.
        ALTER TABLE omale.replica_bootstrap
            ADD COLUMN IF NOT EXISTS snapshot_fed BOOLEAN NOT NULL DEFAULT false;
        CREATE TABLE IF NOT EXISTS omale.relay_lease (
            module     TEXT PRIMARY KEY,
            epoch      BIGINT NOT NULL DEFAULT 0,
            holder     TEXT,
            expires_at TIMESTAMPTZ
        );
        CREATE TABLE IF NOT EXISTS omale.relay_checkpoint (
            module     TEXT PRIMARY KEY,
            seq        BIGINT NOT NULL DEFAULT 0,
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        );
        -- Persisted so every boot re-applies the same password: a rolling
        -- restart or a racing instance must never invalidate the pools of an
        -- instance already running. Module roles have no USAGE on schema
        -- omale, so a module cannot read a sibling's credential.
        CREATE TABLE IF NOT EXISTS omale.module_credentials (
            role       TEXT PRIMARY KEY,
            password   TEXT NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        );
        "#,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::raw_sql(crate::schedule::DDL)
        .execute(&mut *tx)
        .await?;

    let existing: Option<(uuid::Uuid,)> = sqlx::query_as("SELECT id FROM omale.deployment LIMIT 1")
        .fetch_optional(&mut *tx)
        .await?;
    let id = match existing {
        Some((id,)) => id,
        None => {
            let (id,): (uuid::Uuid,) =
                sqlx::query_as("INSERT INTO omale.deployment DEFAULT VALUES RETURNING id")
                    .fetch_one(&mut *tx)
                    .await?;
            id
        }
    };
    tx.commit().await?;
    Ok(id)
}
