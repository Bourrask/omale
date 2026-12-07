//! Declared resources across boots: the boot apply stays defensive since it
//! acts on whatever files the booting replica sees, defaults and adoption
//! survive restarts, and inspection boots write nothing.

use super::*;

fn boot_host(toml: &str) -> Host<omale::Gated> {
    host(&format!("[host]\napply_declared = \"boot\"\n{toml}"))
}

async fn managed_count(app: &omale::testing::TestApp, key: &str) -> anyhow::Result<i64> {
    let mc = app.module_ctx::<Shelf>("shelf");
    let mut tx = mc.tx().await?;
    let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM _omale_declared WHERE key = $1")
        .bind(key)
        .fetch_one(tx.conn())
        .await?;
    Ok(n)
}

/// A boot apply acts on whatever files the booting replica sees: an old pod
/// in a rolling deploy, a ConfigMap mounted at the wrong path. It never
/// deletes or orphans: removals wait for an explicit `op config apply`.
#[tokio::test]
async fn boot_apply_defers_removals() -> anyhow::Result<()> {
    let first = omale::testing::spawn(boot_host(&format!(
        "{BASE}\n[shelf.declared.tag.temp]\nlabel = \"Temp\"\nprune = true\n"
    )))
    .await?;
    assert_eq!(count(&first, "tags").await?, 3);
    let url = first.database_url();

    let second = omale::testing::spawn_on(boot_host(BASE), &url).await?;
    assert_eq!(
        count(&second, "tags").await?,
        3,
        "a boot apply never deletes"
    );
    assert_eq!(managed_count(&second, "temp").await?, 1, "nor orphans");
    let plan = second.app().declared_plan(None, None).await?;
    assert_eq!(
        actions(&plan),
        vec![("tag".into(), "temp".into(), Action::Delete)]
    );
    second.app().declared_apply(None).await?;
    assert_eq!(count(&second, "tags").await?, 2, "explicit apply removes");
    Ok(())
}

/// A missing config must not read as "delete everything managed": the boot
/// apply leaves such a module alone.
#[tokio::test]
async fn boot_apply_without_config_touches_nothing() -> anyhow::Result<()> {
    let first = omale::testing::spawn(host(BASE)).await?;
    first.app().declared_apply(None).await?;
    let url = first.database_url();
    let second = omale::testing::spawn_on(boot_host(""), &url).await?;
    assert_eq!(count(&second, "_omale_declared").await?, 3);
    assert_eq!(count(&second, "tags").await?, 2);
    Ok(())
}

/// Files older than the last applied ones never overwrite them (an old pod
/// restarting mid-rollout).
#[tokio::test]
async fn an_older_generation_never_overwrites_a_newer_one() -> anyhow::Result<()> {
    let at = |generation: u32, label: &str| {
        host(&format!(
            "[host]\napply_declared = \"boot\"\ndeclared_generation = {generation}\n\
             [shelf.declared.tag.urgent]\nlabel = \"{label}\"\n"
        ))
    };
    let first = omale::testing::spawn(at(2, "New")).await?;
    let url = first.database_url();
    let label = |app: &omale::testing::TestApp| {
        let mc = app.module_ctx::<Shelf>("shelf");
        async move {
            let mut tx = mc.tx().await?;
            let (l,): (String,) = sqlx::query_as("SELECT label FROM tags WHERE key = 'urgent'")
                .fetch_one(tx.conn())
                .await?;
            anyhow::Ok(l)
        }
    };
    let old = omale::testing::spawn_on(at(1, "Old"), &url).await?;
    assert_eq!(label(&old).await?, "New", "an older boot apply stands down");
    let err = old.app().declared_apply(None).await.expect_err("refused");
    assert!(
        err.to_string().contains("generation 1") && err.to_string().contains("generation 2"),
        "{err}"
    );
    let newer = omale::testing::spawn_on(at(3, "Newer"), &url).await?;
    assert_eq!(label(&newer).await?, "Newer");
    Ok(())
}

fn with_defaults(toml: &str, old_label: &str) -> Host<omale::Gated> {
    let tag = |l: &str| TagSpec {
        label: l.into(),
        color: None,
    };
    Host::new()
        .module(Shelf {
            default_tags: vec![("new".into(), tag("New")), ("old".into(), tag(old_label))],
        })
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
        .config_toml(toml)
}

/// Product defaults are written by the host at boot (modules never seed
/// the framework's bookkeeping themselves), and a default dropped with
/// `defaults = false` stays dropped across restarts.
#[tokio::test]
async fn dropped_defaults_stay_dropped() -> anyhow::Result<()> {
    let first = omale::testing::spawn(with_defaults("", "Old")).await?;
    assert_eq!(count(&first, "tags").await?, 2, "defaults written at boot");
    let plan = first.app().declared_plan(None, None).await?;
    assert_eq!(plan.pending().count(), 0, "{}", plan.render());
    let url = first.database_url();

    let drop = "[shelf.declared.tag]\ndefaults = false\n";
    let second = omale::testing::spawn_on(with_defaults(drop, "Old"), &url).await?;
    let plan = second.app().declared_plan(None, None).await?;
    let mut got = actions(&plan);
    got.sort();
    assert_eq!(
        got,
        vec![
            ("tag".into(), "new".into(), Action::Delete),
            ("tag".into(), "old".into(), Action::Delete),
        ],
        "untouched defaults go without prune"
    );
    second.app().declared_apply(None).await?;
    assert_eq!(count(&second, "tags").await?, 0);

    let third = omale::testing::spawn_on(with_defaults(drop, "Old"), &url).await?;
    assert_eq!(count(&third, "tags").await?, 0, "no default comes back");
    let plan = third.app().declared_plan(None, None).await?;
    assert_eq!(plan.pending().count(), 0, "{}", plan.render());
    Ok(())
}

/// Inspection ops boot read-only: no migration, no `start()`, no default
/// written, and pending migrations are refused rather than run.
#[tokio::test]
async fn the_inspection_boot_writes_nothing() -> anyhow::Result<()> {
    let first = omale::testing::spawn(with_defaults("", "Old")).await?;
    assert_eq!(count(&first, "boots").await?, 1);
    let url = first.database_url();

    let inspect =
        omale::testing::spawn_on(with_defaults("", "Older").op_mode(true).inspect(true), &url)
            .await?;
    assert_eq!(count(&inspect, "boots").await?, 1, "no start()");
    let plan = inspect.app().declared_plan(None, None).await?;
    assert_eq!(
        actions(&plan),
        vec![("tag".into(), "old".into(), Action::Update)],
        "a changed default is planned, not written"
    );
    inspect.app().declared_export(None, None, true).await?;
    assert_eq!(count(&inspect, "boots").await?, 1);
    let mc = inspect.module_ctx::<Shelf>("shelf");
    assert!(
        sqlx::query("INSERT INTO boots DEFAULT VALUES")
            .execute(mc.pool())
            .await
            .is_err(),
        "the module's pool is read-only during an inspection"
    );

    let other = omale::testing::spawn(host(BASE)).await?;
    let owner = sqlx::PgPool::connect(&other.database_url()).await?;
    sqlx::query("DELETE FROM m_shelf._sqlx_migrations")
        .execute(&owner)
        .await?;
    owner.close().await;
    let err = omale::testing::spawn_on(
        host(BASE).op_mode(true).inspect(true),
        &other.database_url(),
    )
    .await
    .err()
    .expect("pending migrations refuse the inspection")
    .to_string();
    assert!(err.contains("shelf") && err.contains("migration"), "{err}");
    Ok(())
}

/// Everything a boot could leave behind in one database: schemas, tables and
/// their columns, row counts, and the database ACL a module role's CONNECT
/// grant rewrites.
async fn footprint(url: &str) -> anyhow::Result<String> {
    let pool = sqlx::PgPool::connect(url).await?;
    let mut out = String::new();
    let acl: (Option<String>,) =
        sqlx::query_as("SELECT datacl::text FROM pg_database WHERE datname = current_database()")
            .fetch_one(&pool)
            .await?;
    out.push_str(&format!("acl {:?}\n", acl.0));
    let schemas: Vec<(String,)> = sqlx::query_as(
        "SELECT nspname::text FROM pg_namespace \
         WHERE nspname NOT LIKE 'pg\\_%' AND nspname <> 'information_schema' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await?;
    for (s,) in schemas {
        out.push_str(&format!("schema {s}\n"));
    }
    let columns: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT table_schema::text, table_name::text, column_name::text \
         FROM information_schema.columns \
         WHERE table_schema NOT IN ('pg_catalog', 'information_schema') ORDER BY 1, 2, 3",
    )
    .fetch_all(&pool)
    .await?;
    let mut tables = std::collections::BTreeSet::new();
    for (s, t, c) in columns {
        out.push_str(&format!("column {s}.{t}.{c}\n"));
        tables.insert((s, t));
    }
    for (s, t) in tables {
        let (n,): (i64,) = sqlx::query_as(&format!(r#"SELECT count(*) FROM "{s}"."{t}""#))
            .fetch_one(&pool)
            .await?;
        out.push_str(&format!("rows {s}.{t} {n}\n"));
    }
    pool.close().await;
    Ok(out)
}

/// `op config plan` on a database nothing provisioned yet leaves it exactly as
/// it was and plans every declared resource as a creation; on a provisioned
/// database it leaves no trace either.
#[tokio::test]
async fn plan_on_a_fresh_database_provisions_nothing() -> anyhow::Result<()> {
    let fresh = omale::testing::spawn(host(BASE).op_mode(true).inspect(true)).await?;
    let url = fresh.database_url();
    let empty = footprint(&url).await?;
    assert_eq!(empty, "acl None\nschema public\n", "a fresh database");
    let plan = fresh.app().declared_plan(None, None).await?;
    let mut got = actions(&plan);
    got.sort();
    assert_eq!(
        got,
        vec![
            ("list".into(), "inbox".into(), Action::Create),
            ("tag".into(), "later".into(), Action::Create),
            ("tag".into(), "urgent".into(), Action::Create),
        ]
    );
    assert!(
        plan.render()
            .contains("shelf: not provisioned yet: all declared resources would be created"),
        "{}",
        plan.render()
    );
    fresh.run_op("config", "plan", args(&[])).await?;
    assert_eq!(fresh.app().declared_export(None, None, true).await?, "");
    assert_eq!(footprint(&url).await?, empty, "plan provisioned something");
    drop(fresh);

    let served = omale::testing::spawn_on(host(BASE), &url).await?;
    let before = footprint(&url).await?;
    let inspect = omale::testing::spawn_on(host(BASE).op_mode(true).inspect(true), &url).await?;
    assert_eq!(
        actions(&inspect.app().declared_plan(None, None).await?).len(),
        3
    );
    inspect.run_op("config", "plan", args(&[])).await?;
    assert_eq!(footprint(&url).await?, before);
    drop(served);
    Ok(())
}

/// Adopting goes through the kind even when the database already matches:
/// module-side flags (a "managed" bit of its own) get set, and the plan
/// right after is empty.
#[tokio::test]
async fn adopt_goes_through_the_kind() -> anyhow::Result<()> {
    let first = omale::testing::spawn(host("")).await?;
    first
        .req(
            "PUT",
            "/shelf/tags/handmade",
            Some("u"),
            Some(serde_json::json!({"label": "Mine"})),
        )
        .await?;
    let exported = first.app().declared_export(None, None, false).await?;
    let second = omale::testing::spawn_on(host(&exported), &first.database_url()).await?;
    second.app().declared_apply(None).await?;
    let events = second.staged::<ShelfChanged>().await?;
    assert!(
        events
            .iter()
            .any(|e| e.key == "handmade" && e.op == "update"),
        "{events:?}"
    );
    let plan = second.app().declared_plan(None, None).await?;
    assert_eq!(plan.pending().count(), 0, "{}", plan.render());
    Ok(())
}

/// A boot apply failing on database state rolls that module back and keeps
/// serving: a bad config cannot take the deployment down.
#[tokio::test]
async fn a_failing_boot_apply_keeps_serving() -> anyhow::Result<()> {
    let first = omale::testing::spawn(host("")).await?;
    let (status, _) = first
        .req(
            "PUT",
            "/shelf/tags/mine",
            Some("u"),
            Some(serde_json::json!({"label": "Urgent"})),
        )
        .await?;
    assert_eq!(status, 200);
    let url = first.database_url();

    let planned = omale::testing::spawn_on(host(BASE), &url).await?;
    let plan = planned.app().declared_plan(None, None).await?;
    let urgent = plan.changes.iter().find(|c| c.key == "urgent").unwrap();
    assert!(urgent.error.is_some(), "{}", plan.render());
    assert!(plan.render().contains("fails"), "{}", plan.render());

    let second = omale::testing::spawn_on(boot_host(BASE), &url).await?;
    assert_eq!(count(&second, "tags").await?, 1, "module rolled back");
    let snap = second.ctx().metrics().snapshot().await?;
    assert_eq!(
        snap.value("omale_declared_apply_failed", &[("module", "shelf")]),
        Some(1.0)
    );
    assert!(second.app().declared_apply(None).await.is_err());
    Ok(())
}
