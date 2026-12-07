use std::sync::{Arc, OnceLock};

use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, PgConnection, PgPool};

use super::{derive_password, locked_ddl_tx, role_for, schema_for, PoolSizing};
use crate::module::ModuleRuntime;

async fn create_framework_tables(conn: &mut PgConnection, schema: &str) -> anyhow::Result<()> {
    let ddl = format!(
        r#"
        CREATE TABLE IF NOT EXISTS "{schema}"._omale_outbox (
            seq            BIGSERIAL PRIMARY KEY,
            event_id       UUID NOT NULL DEFAULT gen_random_uuid(),
            txid           xid8 NOT NULL DEFAULT pg_current_xact_id(),
            subject        TEXT NOT NULL,
            schema_version SMALLINT NOT NULL DEFAULT 1,
            correlation_id UUID,
            payload        JSONB NOT NULL,
            org            TEXT,
            actor          TEXT,
            actor_operator BOOLEAN NOT NULL DEFAULT false,
            traceparent    TEXT,
            created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
        );
        ALTER TABLE "{schema}"._omale_outbox ADD COLUMN IF NOT EXISTS org TEXT;
        ALTER TABLE "{schema}"._omale_outbox ADD COLUMN IF NOT EXISTS actor TEXT;
        ALTER TABLE "{schema}"._omale_outbox
            ADD COLUMN IF NOT EXISTS actor_operator BOOLEAN NOT NULL DEFAULT false;
        ALTER TABLE "{schema}"._omale_outbox ADD COLUMN IF NOT EXISTS traceparent TEXT;
        -- A row means managed by config; `spec` is the declaration at its
        -- last apply, the baseline drift is measured against.
        CREATE TABLE IF NOT EXISTS "{schema}"._omale_declared (
            kind       TEXT NOT NULL,
            key        TEXT NOT NULL,
            spec       JSONB NOT NULL,
            prune      BOOLEAN NOT NULL DEFAULT false,
            origin     TEXT NOT NULL,
            applied_at TIMESTAMPTZ NOT NULL DEFAULT now(),
            PRIMARY KEY (kind, key)
        );
        -- So older config files never overwrite newer ones.
        CREATE TABLE IF NOT EXISTS "{schema}"._omale_declared_generation (
            id         BOOLEAN PRIMARY KEY DEFAULT true CHECK (id),
            generation BIGINT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS "{schema}"._omale_inbox (
            event_id UUID PRIMARY KEY,
            status   TEXT NOT NULL,
            reason   TEXT,
            seen_at  TIMESTAMPTZ NOT NULL DEFAULT now()
        );
        -- Unbound raises rather than returning no rows: a consumer missing
        -- its binding must fail its delivery, never commit a no-op. '*' is
        -- the deliberate cross-org sentinel.
        CREATE OR REPLACE FUNCTION "{schema}"._omale_current_org() RETURNS text
        LANGUAGE plpgsql STABLE AS $fn$
        DECLARE v text := current_setting('omale.org', true);
        BEGIN
            IF v IS NULL OR v = '' THEN
                RAISE EXCEPTION 'org-scoped table touched by an unbound transaction '
                                '(bind via OrgScope::tx, tx_for_org, or tx_cross_org)';
            END IF;
            RETURN v;
        END $fn$;
        "#
    );
    sqlx::raw_sql(&ddl).execute(conn).await?;
    Ok(())
}

/// Lets the previous release boot after a newer one migrated (a deployment
/// rollback), but only when the unknown migrations are all newer than
/// everything this binary ships and all of its own are applied: anything
/// else is a different migration line and refuses the boot. `Ok(None)` when
/// nothing is unknown.
async fn rollback_migrator(
    conn: &mut PgConnection,
    schema: &str,
    name: &str,
    migrator: &sqlx::migrate::Migrator,
) -> anyhow::Result<Option<sqlx::migrate::Migrator>> {
    let table: Option<String> = sqlx::query_scalar("SELECT to_regclass($1)::text")
        .bind(format!("\"{schema}\"._sqlx_migrations"))
        .fetch_one(&mut *conn)
        .await?;
    if table.is_none() {
        return Ok(None);
    }
    let applied: Vec<(i64, String)> = sqlx::query_as(&format!(
        r#"SELECT version, description FROM "{schema}"._sqlx_migrations ORDER BY version"#
    ))
    .fetch_all(&mut *conn)
    .await?;
    let known: Vec<i64> = migrator
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
        .map(|m| m.version)
        .collect();
    let unknown: Vec<&(i64, String)> = applied.iter().filter(|(v, _)| !known.contains(v)).collect();
    if unknown.is_empty() {
        return Ok(None);
    }
    let list = |ms: &[&(i64, String)]| {
        ms.iter()
            .map(|(v, d)| format!("{v} {d}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let latest = known.iter().copied().max().unwrap_or(i64::MIN);
    let older: Vec<&(i64, String)> = unknown
        .iter()
        .copied()
        .filter(|(v, _)| *v <= latest)
        .collect();
    anyhow::ensure!(
        older.is_empty(),
        "module '{name}': the database has applied migration(s) this binary does not know \
         at or below its latest ({latest}): {}, not a rollback of this binary's line; refusing",
        list(&older)
    );
    let pending: Vec<i64> = known
        .iter()
        .copied()
        .filter(|v| !applied.iter().any(|(a, _)| a == v))
        .collect();
    anyhow::ensure!(
        pending.is_empty(),
        "module '{name}': the database has applied newer migration(s) ({}) while this \
         binary's {pending:?} are still pending; refusing to apply them out of order",
        list(&unknown)
    );
    tracing::warn!(
        module = name,
        newer = %list(&unknown),
        "database carries migrations newer than this binary (a rollback); booting on them"
    );
    Ok(Some(sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(migrator.migrations.to_vec()),
        ignore_missing: true,
        locking: migrator.locking,
        no_tx: migrator.no_tx,
    }))
}

/// What every module of one boot is provisioned with.
#[derive(Clone, Copy)]
pub(crate) struct Provisioning<'a> {
    pub(crate) owner: &'a PgPool,
    pub(crate) database_url: &'a str,
    pub(crate) sizing: PoolSizing,
    pub(crate) inspect: bool,
}

pub(crate) struct ModuleSpec<'a> {
    pub(crate) name: &'static str,
    pub(crate) migrator: Option<&'a sqlx::migrate::Migrator>,
    pub(crate) org_tables: &'a [&'static str],
}

/// The module's pool connects as its own non-superuser role, which is what
/// makes row-level security apply: superusers and table owners bypass
/// policies.
pub(crate) async fn provision_module(
    env: &Provisioning<'_>,
    spec: ModuleSpec<'_>,
    wiring: Arc<crate::events::wiring::Wiring>,
    metrics: crate::metrics::HostMetrics,
) -> anyhow::Result<Arc<ModuleRuntime>> {
    let ModuleSpec {
        name,
        migrator,
        org_tables,
    } = spec;
    let Provisioning {
        owner,
        database_url,
        sizing,
        inspect,
    } = *env;
    let schema = schema_for(name);
    let owner_opts: PgConnectOptions = database_url.parse()?;
    let database = owner_opts.get_database().unwrap_or("postgres").to_string();
    let role = role_for(&database, &schema);
    let (password, provisioned) = if inspect {
        match existing_login(owner, &database, &schema, name, migrator).await? {
            Some(password) => (password, true),
            // Never connects: the role does not exist, and the declared
            // plan diffs such a module against nothing without a query.
            None => (uuid::Uuid::new_v4().simple().to_string(), false),
        }
    } else {
        let password = module_password(owner, &database, &role).await?;
        create_role(owner, &database, &role, &password).await?;
        create_schema(owner, &schema).await?;
        if let Some(migrator) = migrator {
            run_migrations(owner, &schema, name, migrator).await?;
        }
        grant_schema(owner, &schema, &role, org_tables).await?;
        (password, true)
    };
    let login = owner_opts.clone().username(&role).password(&password);
    let sizing = PoolSizing {
        lazy_modules: sizing.lazy_modules || !provisioned,
        ..sizing
    };
    let pool = module_pool(login, &schema, sizing, inspect).await?;
    Ok(Arc::new(ModuleRuntime {
        name,
        schema,
        pool,
        provisioned,
        config: OnceLock::new(),
        wiring,
        metrics,
    }))
}

/// An inspection provisions nothing and only reads what an earlier boot
/// left: `None` when the module's schema does not exist yet.
async fn existing_login(
    owner: &PgPool,
    database: &str,
    schema: &str,
    name: &str,
    migrator: Option<&sqlx::migrate::Migrator>,
) -> anyhow::Result<Option<String>> {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = $1)")
            .bind(schema)
            .fetch_one(owner)
            .await?;
    if !exists {
        return Ok(None);
    }
    if let Some(migrator) = migrator {
        refuse_pending(owner, schema, name, migrator).await?;
    }
    let role = role_for(database, schema);
    let password = stored_password(owner, database, &role)
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "module '{name}': schema {schema} exists but its role has no stored \
                 credential; provision first (`op host migrate`)"
            )
        })?;
    Ok(Some(password))
}

async fn stored_password(
    owner: &PgPool,
    database: &str,
    role: &str,
) -> anyhow::Result<Option<String>> {
    if let Ok(key) = std::env::var("OMALE_CREDENTIAL_KEY") {
        if !key.is_empty() {
            return Ok(Some(derive_password(&key, database, role)));
        }
    }
    let table: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('omale.module_credentials')::text")
            .fetch_one(owner)
            .await?;
    if table.is_none() {
        return Ok(None);
    }
    Ok(
        sqlx::query_scalar("SELECT password FROM omale.module_credentials WHERE role = $1")
            .bind(role)
            .fetch_optional(owner)
            .await?,
    )
}

/// Every boot must re-apply the same password, or a restart would invalidate
/// a running instance's pools. With `OMALE_CREDENTIAL_KEY` it is derived and
/// nothing secret is stored; otherwise it is generated once and stored where
/// only the owner role can read it.
async fn module_password(owner: &PgPool, database: &str, role: &str) -> anyhow::Result<String> {
    if let Ok(key) = std::env::var("OMALE_CREDENTIAL_KEY") {
        if !key.is_empty() {
            return Ok(derive_password(&key, database, role));
        }
    }
    let candidate = uuid::Uuid::new_v4().simple().to_string();
    sqlx::query(
        "INSERT INTO omale.module_credentials (role, password) VALUES ($1, $2) \
         ON CONFLICT (role) DO NOTHING",
    )
    .bind(role)
    .bind(&candidate)
    .execute(owner)
    .await?;
    let (stored,): (String,) =
        sqlx::query_as("SELECT password FROM omale.module_credentials WHERE role = $1")
            .bind(role)
            .fetch_one(owner)
            .await?;
    Ok(stored)
}

/// Runs before any DDL. A module creates tables at runtime under its own
/// role; the owner's migrations and grants touch objects the module role
/// owns, and the owner (CREATEROLE, not superuser) must be a member of it.
/// Since PostgreSQL 16 creating a role grants no such access, hence the
/// explicit grant. Membership runs owner -> module only: a module role
/// gains nothing.
async fn create_role(
    owner: &PgPool,
    database: &str,
    role: &str,
    password: &str,
) -> anyhow::Result<()> {
    let setup_role = format!(
        r#"
        DO $$ BEGIN
            -- Create-then-fallback is race-safe where check-then-create is
            -- not.
            CREATE ROLE "{role}" LOGIN PASSWORD '{password}';
        EXCEPTION WHEN duplicate_object THEN
            ALTER ROLE "{role}" WITH LOGIN PASSWORD '{password}';
        END $$;
        DO $$ BEGIN
            IF current_setting('server_version_num')::int >= 160000 THEN
                EXECUTE 'GRANT "{role}" TO CURRENT_USER WITH INHERIT TRUE, SET TRUE';
            ELSE
                -- PG <= 15: a CREATEROLE role may grant any non-superuser
                -- role; inheritance follows the owner's (default) INHERIT.
                EXECUTE 'GRANT "{role}" TO CURRENT_USER';
            END IF;
        END $$;
        GRANT CONNECT ON DATABASE "{database}" TO "{role}";
        COMMENT ON ROLE "{role}" IS '{comment}';
        "#,
        comment = super::module_role_comment(database).replace('\'', "''"),
    );
    // One key for every module: `GRANT CONNECT ON DATABASE` rewrites the
    // database's ACL row, which two modules' boots would race on (and the
    // owner's membership rows likewise).
    let mut tx = locked_ddl_tx(owner, "omale.roles").await?;
    sqlx::raw_sql(&setup_role).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn create_schema(owner: &PgPool, schema: &str) -> anyhow::Result<()> {
    let mut tx = locked_ddl_tx(owner, schema).await?;
    sqlx::query(&format!(r#"CREATE SCHEMA IF NOT EXISTS "{schema}""#))
        .execute(&mut *tx)
        .await?;
    create_framework_tables(&mut tx, schema).await?;
    tx.commit().await?;
    Ok(())
}

/// A read-only inspection runs no migration and can only inspect a
/// migrated database.
async fn refuse_pending(
    owner: &PgPool,
    schema: &str,
    name: &str,
    migrator: &sqlx::migrate::Migrator,
) -> anyhow::Result<()> {
    let applied: Vec<i64> =
        match sqlx::query_scalar::<_, Option<String>>("SELECT to_regclass($1)::text")
            .bind(format!("\"{schema}\"._sqlx_migrations"))
            .fetch_one(owner)
            .await?
        {
            Some(_) => {
                sqlx::query_scalar(&format!(
                    r#"SELECT version FROM "{schema}"._sqlx_migrations WHERE success"#
                ))
                .fetch_all(owner)
                .await?
            }
            None => Vec::new(),
        };
    let pending: Vec<String> = migrator
        .iter()
        .filter(|m| !m.migration_type.is_down_migration() && !applied.contains(&m.version))
        .map(|m| format!("{} {}", m.version, m.description))
        .collect();
    anyhow::ensure!(
        pending.is_empty(),
        "module '{name}' has {} pending migration(s) ({}); this read-only command \
         inspects a migrated database and runs none; migrate first (`op host migrate`)",
        pending.len(),
        pending.join(", ")
    );
    Ok(())
}

/// Under a per-module advisory lock: racing instances queue.
async fn run_migrations(
    owner: &PgPool,
    schema: &str,
    name: &str,
    migrator: &sqlx::migrate::Migrator,
) -> anyhow::Result<()> {
    let mut conn = owner.acquire().await?;
    sqlx::query(&format!(r#"SET search_path TO "{schema}", public"#))
        .execute(&mut *conn)
        .await?;
    // A data backfill touches every org's rows and FORCE RLS applies to the
    // owner too: migrations run under the cross-org sentinel.
    sqlx::query("SELECT set_config('omale.org', '*', false)")
        .execute(&mut *conn)
        .await?;
    sqlx::query("SELECT pg_advisory_lock(hashtext($1)::bigint)")
        .bind(schema)
        .execute(&mut *conn)
        .await?;
    // Under the lock: the applied set read is the one `run` sees.
    let ran = match rollback_migrator(&mut conn, schema, name, migrator).await {
        Ok(Some(tolerant)) => tolerant.run(&mut *conn).await.map_err(Into::into),
        Ok(None) => migrator.run(&mut *conn).await.map_err(Into::into),
        Err(e) => Err(e),
    };
    sqlx::query("SELECT pg_advisory_unlock(hashtext($1)::bigint)")
        .bind(schema)
        .execute(&mut *conn)
        .await?;
    sqlx::query("SELECT set_config('omale.org', '', false)")
        .execute(&mut *conn)
        .await?;
    sqlx::query("SET search_path TO public")
        .execute(&mut *conn)
        .await?;
    ran
}

async fn grant_schema(
    owner: &PgPool,
    schema: &str,
    role: &str,
    org_tables: &[&str],
) -> anyhow::Result<()> {
    let grant_schema = format!(
        r#"
        -- A module may create tables at runtime, but only in its own schema.
        GRANT USAGE, CREATE ON SCHEMA "{schema}" TO "{role}";
        GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA "{schema}" TO "{role}";
        GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA "{schema}" TO "{role}";
        ALTER DEFAULT PRIVILEGES IN SCHEMA "{schema}"
            GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO "{role}";
        ALTER DEFAULT PRIVILEGES IN SCHEMA "{schema}"
            GRANT USAGE, SELECT ON SEQUENCES TO "{role}";
        "#
    );
    let mut tx = locked_ddl_tx(owner, "omale.roles").await?;
    sqlx::raw_sql(&grant_schema).execute(&mut *tx).await?;

    // Fail-closed: a missing org binding is a failed query, never an empty
    // read or an every-org read.
    for table in org_tables {
        let t = format!("\"{schema}\".\"{table}\"");
        let ddl = format!(
            r#"
            ALTER TABLE {t} ENABLE ROW LEVEL SECURITY;
            ALTER TABLE {t} FORCE ROW LEVEL SECURITY;
            DROP POLICY IF EXISTS omale_org ON {t};
            CREATE POLICY omale_org ON {t}
                USING ("{schema}"._omale_current_org() = '*'
                       OR org_id::text = "{schema}"._omale_current_org())
                WITH CHECK ("{schema}"._omale_current_org() = '*'
                       OR org_id::text = "{schema}"._omale_current_org());
            "#
        );
        sqlx::raw_sql(&ddl).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn module_pool(
    login: PgConnectOptions,
    schema: &str,
    sizing: PoolSizing,
    inspect: bool,
) -> anyhow::Result<PgPool> {
    let opts = login.options([
        ("search_path", format!("\"{schema}\",public").as_str()),
        ("client_min_messages", "warning"),
    ]);
    // An inspection writes nothing through a module; only the reconciler's
    // rolled-back plan transaction opts back in.
    let opts = if inspect {
        opts.options([("default_transaction_read_only", "on")])
    } else {
        opts
    };
    let opts = opts.disable_statement_logging();
    Ok(if sizing.lazy_modules {
        sizing.options(sizing.module_max).connect_lazy_with(opts)
    } else {
        sizing.options(sizing.module_max).connect_with(opts).await?
    })
}
