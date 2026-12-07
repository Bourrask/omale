//! Declared resources: deployments declare module resources in config files,
//! `plan` changes nothing, `apply` reconciles idempotently through the
//! module's own events, managed resources refuse API edits, and bad
//! declarations fail the boot.

use omale::declared::{Action, Plan};
use omale::{DevAuthenticator, Host, OpArgs, Open};
use omale_conformance::declared::{Rack, Shelf, ShelfChanged, TagSpec};

const BASE: &str = r#"
[shelf.declared.tag.urgent]
label = "Urgent"

[shelf.declared.tag.later]
label = "Later"
color = "grey"

[shelf.declared.list.inbox]
name = "Inbox"
tags = ["shelf:tag/urgent", "shelf:tag/later"]
"#;

fn host(toml: &str) -> Host<omale::Gated> {
    Host::new()
        .module(Shelf::default())
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
        .config_toml(toml)
}

fn args(raw: &[&str]) -> OpArgs {
    let raw: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
    OpArgs::parse(&raw)
}

fn actions(plan: &Plan) -> Vec<(String, String, Action)> {
    plan.pending()
        .map(|c| (c.kind.clone(), c.key.clone(), c.action))
        .collect()
}

async fn count(app: &omale::testing::TestApp, table: &str) -> anyhow::Result<i64> {
    let mc = app.module_ctx::<Shelf>("shelf");
    let mut tx = mc.tx().await?;
    let (n,): (i64,) = sqlx::query_as(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(tx.conn())
        .await?;
    Ok(n)
}

/// `plan` lists every change and writes nothing: no module row, no
/// framework state, no event.
#[tokio::test]
async fn plan_changes_nothing() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host(BASE)).await?;
    let plan = app.app().declared_plan(None, None).await?;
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
    let inbox = plan.changes.iter().find(|c| c.key == "inbox").unwrap();
    assert!(
        inbox.notes.iter().any(|n| n == "would hold 2 tags"),
        "kind previews show in the plan: {:?}",
        inbox.notes
    );
    assert_eq!(count(&app, "tags").await?, 0);
    assert_eq!(count(&app, "lists").await?, 0);
    assert_eq!(count(&app, "_omale_declared").await?, 0);
    assert!(app.staged::<ShelfChanged>().await?.is_empty());

    app.run_op("config", "plan", args(&[])).await?;
    assert_eq!(count(&app, "tags").await?, 0);
    Ok(())
}

/// `apply` reconciles through the kinds (emitting the module's own events)
/// and is idempotent: a second plan is empty, a second apply emits nothing.
#[tokio::test]
async fn apply_is_idempotent_and_emits_module_events() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host(BASE)).await?;
    let applied = app.app().declared_apply(None).await?;
    assert_eq!(applied.pending().count(), 3);
    assert_eq!(count(&app, "tags").await?, 2);
    assert_eq!(count(&app, "lists").await?, 1);
    let events = app.staged::<ShelfChanged>().await?;
    assert_eq!(events.len(), 3);
    // Kinds apply in declaration order: tags before the list naming them.
    assert_eq!(events[2].kind, "list");

    let again = app.app().declared_plan(None, None).await?;
    assert_eq!(again.pending().count(), 0, "{}", again.render());
    app.run_op("config", "apply", args(&[])).await?;
    assert_eq!(
        app.staged::<ShelfChanged>().await?.len(),
        3,
        "no new events"
    );
    Ok(())
}

/// Managed resources refuse API edits; UI-made ones coexist and stay
/// editable.
#[tokio::test]
async fn managed_resources_refuse_api_edits() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host(BASE)).await?;
    app.app().declared_apply(None).await?;

    let (status, body) = app
        .req(
            "PUT",
            "/shelf/tags/urgent",
            Some("u"),
            Some(serde_json::json!({"label": "Edited"})),
        )
        .await?;
    assert_eq!(status, 409);
    assert_eq!(body["error"], "managed_by_config", "{body}");

    let (status, _) = app
        .req(
            "PUT",
            "/shelf/tags/handmade",
            Some("u"),
            Some(serde_json::json!({"label": "Mine"})),
        )
        .await?;
    assert_eq!(status, 200);

    let (_, rows) = app.req("GET", "/shelf/tags", Some("u"), None).await?;
    let managed: Vec<(String, bool)> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["key"].as_str().unwrap().to_string(),
                r["managed"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        managed,
        vec![
            ("handmade".into(), false),
            ("later".into(), true),
            ("urgent".into(), true)
        ]
    );
    let plan = app.app().declared_plan(None, None).await?;
    assert_eq!(plan.pending().count(), 0, "{}", plan.render());
    Ok(())
}

/// Removing a resource from the files orphans it by default: a file edit
/// never silently destroys data. `prune = true` deletes instead.
#[tokio::test]
async fn removal_orphans_by_default_and_prunes_on_request() -> anyhow::Result<()> {
    let first = omale::testing::spawn(host(&format!(
        "{BASE}\n[shelf.declared.tag.temp]\nlabel = \"Temp\"\nprune = true\n"
    )))
    .await?;
    first.app().declared_apply(None).await?;
    let url = first.database_url();

    let second = omale::testing::spawn_on(
        host(
            r#"
[shelf.declared.tag.urgent]
label = "Urgent"
[shelf.declared.list.inbox]
name = "Inbox"
tags = ["shelf:tag/urgent"]
"#,
        ),
        &url,
    )
    .await?;
    let plan = second.app().declared_plan(None, None).await?;
    let mut got = actions(&plan);
    got.sort();
    assert_eq!(
        got,
        vec![
            ("list".into(), "inbox".into(), Action::Update),
            ("tag".into(), "later".into(), Action::Orphan),
            ("tag".into(), "temp".into(), Action::Delete),
        ]
    );
    second.app().declared_apply(None).await?;
    let (status, _) = second
        .req(
            "PUT",
            "/shelf/tags/later",
            Some("u"),
            Some(serde_json::json!({"label": "Now mine"})),
        )
        .await?;
    assert_eq!(status, 200, "an orphan is UI-editable");
    let mc = second.module_ctx::<Shelf>("shelf");
    let mut tx = mc.tx().await?;
    let keys: Vec<(String,)> = sqlx::query_as("SELECT key FROM tags ORDER BY key")
        .fetch_all(tx.conn())
        .await?;
    drop(tx);
    assert_eq!(
        keys.into_iter().map(|(k,)| k).collect::<Vec<_>>(),
        vec!["later".to_string(), "urgent".to_string()],
        "orphan kept, pruned resource deleted"
    );

    // Prune never touches UI-made resources.
    let third = omale::testing::spawn_on(
        host("[shelf.declared.tag]\nprune = true\n[shelf.declared.list.inbox]\nname = \"Inbox\"\n"),
        &url,
    )
    .await?;
    let plan = third.app().declared_plan(None, None).await?;
    let mut got = actions(&plan);
    got.sort();
    assert_eq!(
        got,
        vec![
            ("list".into(), "inbox".into(), Action::Update),
            ("tag".into(), "urgent".into(), Action::Delete),
        ]
    );
    Ok(())
}

async fn boot_err(toml: &str) -> String {
    omale::testing::spawn(host(toml))
        .await
        .err()
        .expect("boot must fail")
        .to_string()
}

/// Bad declarations fail the boot with a precise message.
#[tokio::test]
async fn bad_declarations_fail_the_boot() {
    let err =
        boot_err("[shelf.declared.list.inbox]\nname = \"I\"\ntags = [\"shelf:tag/nope\"]\n").await;
    assert!(
        err.contains("shelf.declared.list.inbox") && err.contains("shelf:tag/nope"),
        "{err}"
    );
    let err =
        boot_err("[shelf.declared.list.inbox]\nname = \"I\"\ntags = [\"shelf:shelfie/x\"]\n").await;
    assert!(err.contains("shelfie"), "{err}");
    let err = boot_err("[shelf.declared.list.inbox]\nname = \"I\"\ntags = [\"not a ref\"]\n").await;
    assert!(err.contains("shelf.declared.list.inbox"), "{err}");

    let err = boot_err("[shelf.declared.shelves.x]\nname = \"I\"\n").await;
    assert!(
        err.contains("shelves") && err.contains("tag, list"),
        "{err}"
    );

    let err = boot_err("[shelf.declared.tag.x]\nlabel = \"L\"\nshade = 3\n").await;
    assert!(
        err.contains("shelf.declared.tag.x") && err.contains("shade"),
        "{err}"
    );

    let err = boot_err("[shelf.declared.tag.x]\nlabel = \" \"\n").await;
    assert!(err.contains("label: must not be empty"), "{err}");

    let err = boot_err("[shelf.declared.tag.\"Bad Key\"]\nlabel = \"L\"\n").await;
    assert!(err.contains("Bad Key"), "{err}");

    let err = boot_err("[shelf.declared.tag]\npurge = true\n").await;
    assert!(err.contains("purge"), "{err}");
}

/// A reference into a module the product does not compose stands down
/// instead of failing.
#[tokio::test]
async fn a_reference_to_an_uncomposed_module_stands_down() -> anyhow::Result<()> {
    let toml = r#"
[rack.declared.slot.a]
list = "shelf:list/inbox"
"#;
    let app = omale::testing::spawn(
        Host::new()
            .module(Rack)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .config_toml(toml),
    )
    .await?;
    let plan = app.app().declared_plan(None, None).await?;
    let slot = &plan.changes[0];
    assert!(
        slot.notes.iter().any(|n| n.contains("shelf:list/inbox")),
        "{:?}",
        slot.notes
    );
    app.app().declared_apply(None).await?;
    let mc = app.module_ctx::<Rack>("rack");
    let mut tx = mc.tx().await?;
    let (wired,): (bool,) = sqlx::query_as("SELECT wired FROM slots")
        .fetch_one(tx.conn())
        .await?;
    assert!(!wired);

    // Composed, the same reference is checked: a dangling key fails.
    let err = omale::testing::spawn(
        Host::new()
            .module(Shelf::default())
            .module(Rack)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .config_toml(toml),
    )
    .await
    .err()
    .expect("boot must fail")
    .to_string();
    assert!(err.contains("rack.declared.slot.a"), "{err}");

    let app = omale::testing::spawn(
        Host::new()
            .module(Shelf::default())
            .module(Rack)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .config_toml(format!("{BASE}{toml}")),
    )
    .await?;
    app.app().declared_apply(None).await?;
    let mc = app.module_ctx::<Rack>("rack");
    let mut tx = mc.tx().await?;
    let (wired,): (bool,) = sqlx::query_as("SELECT wired FROM slots")
        .fetch_one(tx.conn())
        .await?;
    assert!(wired);
    Ok(())
}

/// A managed resource changed in the database anyway is drift: the plan
/// flags it, the metric counts it, apply restores the declared state.
#[tokio::test]
async fn drift_is_planned_and_measured() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host(BASE)).await?;
    app.app().declared_apply(None).await?;
    let mc = app.module_ctx::<Shelf>("shelf");
    let mut tx = mc.tx().await?;
    sqlx::query("UPDATE tags SET label = 'Hacked' WHERE key = 'urgent'")
        .execute(tx.conn())
        .await?;
    tx.commit().await?;

    let plan = app.app().declared_plan(None, None).await?;
    let change = plan.pending().next().expect("one change");
    assert_eq!(
        (change.key.as_str(), change.action, change.drift),
        ("urgent", Action::Update, true)
    );
    let snap = app.ctx().metrics().snapshot().await?;
    let labels = [("module", "shelf"), ("kind", "tag")];
    assert_eq!(snap.value("omale_declared_drift", &labels), Some(1.0));
    assert_eq!(snap.value("omale_declared_managed", &labels), Some(2.0));
    assert_eq!(snap.value("omale_declared_pending", &labels), Some(1.0));

    app.app().declared_apply(None).await?;
    let snap = app.ctx().metrics().snapshot().await?;
    assert_eq!(snap.value("omale_declared_drift", &labels), Some(0.0));
    Ok(())
}

/// Declaring the TOML `export` dumps adopts UI-made resources as managed.
#[tokio::test]
async fn export_then_adopt() -> anyhow::Result<()> {
    let first = omale::testing::spawn(host("")).await?;
    first
        .req(
            "PUT",
            "/shelf/tags/handmade",
            Some("u"),
            Some(serde_json::json!({"label": "Mine"})),
        )
        .await?;
    let exported = first
        .app()
        .declared_export(Some("shelf"), None, false)
        .await?;
    assert!(
        exported.contains("[shelf.declared.tag.handmade]"),
        "{exported}"
    );
    first
        .run_op("config", "export", args(&["shelf", "tag"]))
        .await?;

    let url = first.database_url();
    let second = omale::testing::spawn_on(host(&exported), &url).await?;
    let plan = second.app().declared_plan(None, None).await?;
    assert_eq!(
        actions(&plan),
        vec![("tag".into(), "handmade".into(), Action::Adopt)]
    );
    second.app().declared_apply(None).await?;
    let (status, _) = second
        .req(
            "PUT",
            "/shelf/tags/handmade",
            Some("u"),
            Some(serde_json::json!({"label": "x"})),
        )
        .await?;
    assert_eq!(status, 409, "adopted resources are managed");
    assert!(second
        .app()
        .declared_export(Some("shelf"), None, false)
        .await?
        .trim()
        .is_empty());
    Ok(())
}

/// `apply_declared = "boot"` reconciles on every boot: a config change
/// rolled out as a restart applies itself.
#[tokio::test]
async fn apply_at_boot() -> anyhow::Result<()> {
    let app =
        omale::testing::spawn(host(&format!("[host]\napply_declared = \"boot\"\n{BASE}"))).await?;
    assert_eq!(count(&app, "tags").await?, 2);
    let url = app.database_url();
    let again = omale::testing::spawn_on(
        host(&format!("[host]\napply_declared = \"boot\"\n{BASE}")),
        &url,
    )
    .await?;
    assert_eq!(again.staged::<ShelfChanged>().await?.len(), 3, "idempotent");
    Ok(())
}

/// A config directory is read in name order, paths resolve against the
/// declaring file, and a key declared in two files fails the boot.
#[tokio::test]
async fn config_dir_files_and_duplicates() -> anyhow::Result<()> {
    let dir = std::env::temp_dir().join(format!("omale-declared-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("bodies"))?;
    std::fs::write(
        dir.join("10-tags.toml"),
        "[shelf.declared.tag.urgent]\nlabel = \"U\"\n",
    )?;
    std::fs::write(
        dir.join("20-lists.toml"),
        "[shelf.declared.list.inbox]\nname = \"I\"\ntags = [\"shelf:tag/urgent\"]\nbody_file = \"bodies/inbox.txt\"\n",
    )?;
    std::fs::write(dir.join("bodies/inbox.txt"), "hello")?;
    std::fs::write(dir.join("README.md"), "not config")?;

    let app = omale::testing::spawn(
        Host::new()
            .module(Shelf::default())
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .config_dir(&dir),
    )
    .await?;
    let plan = app.app().declared_plan(None, None).await?;
    let inbox = plan.changes.iter().find(|c| c.key == "inbox").unwrap();
    assert!(
        inbox
            .origin
            .as_deref()
            .unwrap_or("")
            .ends_with("20-lists.toml"),
        "{:?}",
        inbox.origin
    );
    app.app().declared_apply(None).await?;
    let mc = app.module_ctx::<Shelf>("shelf");
    let mut tx = mc.tx().await?;
    let (body,): (Option<String>,) = sqlx::query_as("SELECT body FROM lists")
        .fetch_one(tx.conn())
        .await?;
    assert_eq!(body.as_deref(), Some("hello"));

    std::fs::write(
        dir.join("30-dup.toml"),
        "[shelf.declared.tag.urgent]\nlabel = \"V\"\n",
    )?;
    let err = omale::testing::spawn(
        Host::new()
            .module(Shelf::default())
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .config_dir(&dir),
    )
    .await
    .err()
    .expect("boot must fail")
    .to_string();
    assert!(
        err.contains("10-tags.toml") && err.contains("30-dup.toml"),
        "{err}"
    );
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

/// Several config directories are layers: a later one adds resources and
/// overlays earlier ones field by field, while a key twice within one
/// directory still fails the boot.
#[tokio::test]
async fn later_config_dirs_overlay_earlier_ones() -> anyhow::Result<()> {
    let root = std::env::temp_dir().join(format!("omale-declared-{}", uuid::Uuid::new_v4()));
    let (a, b) = (root.join("a"), root.join("b"));
    std::fs::create_dir_all(&a)?;
    std::fs::create_dir_all(b.join("bodies"))?;
    std::fs::write(
        a.join("10-tags.toml"),
        "[shelf.declared.tag.urgent]\nlabel = \"U\"\n\n[shelf.declared.tag.later]\nlabel = \"L\"\n",
    )?;
    // Sorts before `a`'s file by name: directories still read in order.
    std::fs::write(
        b.join("05-lists.toml"),
        "[shelf.declared.list.inbox]\nname = \"I\"\ntags = [\"shelf:tag/urgent\"]\nbody_file = \"bodies/inbox.txt\"\n",
    )?;
    std::fs::write(b.join("bodies/inbox.txt"), "from b")?;
    // Amends `a`'s tag: one field added, the other kept.
    std::fs::write(
        b.join("06-amend.toml"),
        "[shelf.declared.tag.urgent]\ncolor = \"red\"\n",
    )?;
    let host = |dirs: Vec<std::path::PathBuf>| {
        Host::new()
            .module(Shelf::default())
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .config_dirs(dirs)
    };
    let app = omale::testing::spawn(host(vec![a.clone(), b.clone()])).await?;
    let plan = app.app().declared_plan(None, None).await?;
    let origin = |key: &str| {
        plan.changes
            .iter()
            .find(|c| c.key == key)
            .and_then(|c| c.origin.clone())
            .unwrap_or_default()
    };
    assert!(
        origin("urgent").contains("10-tags.toml") && origin("urgent").contains("06-amend.toml"),
        "the plan names both layers: {}",
        plan.render()
    );
    assert!(
        origin("later").ends_with("10-tags.toml"),
        "{}",
        plan.render()
    );
    assert!(
        origin("inbox").ends_with("05-lists.toml"),
        "{}",
        plan.render()
    );
    app.app().declared_apply(None).await?;
    let mc = app.module_ctx::<Shelf>("shelf");
    let mut tx = mc.tx().await?;
    let (label, color): (String, Option<String>) =
        sqlx::query_as("SELECT label, color FROM tags WHERE key = 'urgent'")
            .fetch_one(tx.conn())
            .await?;
    let (body,): (Option<String>,) = sqlx::query_as("SELECT body FROM lists")
        .fetch_one(tx.conn())
        .await?;
    tx.commit().await?;
    assert_eq!((label.as_str(), color.as_deref()), ("U", Some("red")));
    assert_eq!(body.as_deref(), Some("from b"));
    let exported = app.app().declared_export(None, None, true).await?;
    assert!(
        exported.contains("color = \"red\"") && exported.contains("label = \"U\""),
        "{exported}"
    );

    std::fs::write(
        b.join("07-dup.toml"),
        "[shelf.declared.tag.fresh]\nlabel = \"F\"\n",
    )?;
    std::fs::write(
        b.join("08-dup.toml"),
        "[shelf.declared.tag.fresh]\nlabel = \"G\"\n",
    )?;
    let err = omale::testing::spawn(host(vec![a.clone(), b.clone()]))
        .await
        .err()
        .expect("boot must fail")
        .to_string();
    assert!(
        err.contains("07-dup.toml") && err.contains("08-dup.toml"),
        "{err}"
    );
    std::fs::remove_dir_all(&root)?;
    Ok(())
}

/// A kind's product defaults are declared resources too: a file entry with
/// the same key replaces one, `defaults = false` drops them all.
#[tokio::test]
async fn kind_defaults_are_overridable() -> anyhow::Result<()> {
    let shelf = || Shelf {
        default_tags: vec![
            (
                "new".into(),
                TagSpec {
                    label: "New".into(),
                    color: None,
                },
            ),
            (
                "old".into(),
                TagSpec {
                    label: "Old".into(),
                    color: None,
                },
            ),
        ],
    };
    let boot = |toml: &'static str| {
        Host::new()
            .module(shelf())
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .config_toml(toml)
    };
    let app = omale::testing::spawn(boot("[shelf.declared.tag.new]\nlabel = \"Fresh\"\n")).await?;
    let plan = app.app().declared_plan(None, None).await?;
    let new = plan.changes.iter().find(|c| c.key == "new").unwrap();
    assert!(
        new.origin.as_deref() != Some("defaults"),
        "{:?}",
        new.origin
    );
    let old = plan.changes.iter().find(|c| c.key == "old").unwrap();
    assert_eq!(old.origin.as_deref(), Some("defaults"));

    let app = omale::testing::spawn(boot("[shelf.declared.tag]\ndefaults = false\n")).await?;
    let plan = app.app().declared_plan(None, None).await?;
    assert_eq!(plan.pending().count(), 0, "{}", plan.render());
    Ok(())
}

/// A module cannot claim the built-in `config` op namespace.
#[tokio::test]
async fn config_ops_are_built_in() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host("")).await?;
    let ops: Vec<(&str, &str)> = app.op_list().iter().map(|(m, n, _)| (*m, *n)).collect();
    for op in ["plan", "apply", "export"] {
        assert!(ops.contains(&("config", op)), "{ops:?}");
    }
    assert!(app.run_op("config", "nope", args(&[])).await.is_err());

    struct Impostor;
    impl omale::Module for Impostor {
        type Config = ();
        fn name(&self) -> &'static str {
            "config"
        }
    }
    let err = omale::testing::spawn(
        Host::new()
            .module(Impostor)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await
    .err()
    .expect("boot must fail");
    assert!(err.to_string().contains("reserved"), "{err}");
    Ok(())
}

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

/// A boot apply acts on whatever files the booting replica sees — an old pod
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

    let other = omale::testing::spawn(
        Host::new()
            .module(Rack)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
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

/// A reference into an absent module is standing down only for the modules
/// its kind names optional; any other module name is a typo.
#[tokio::test]
async fn a_typo_in_a_reference_module_fails_the_boot() {
    let err = omale::testing::spawn(
        Host::new()
            .module(Rack)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open)
            .config_toml("[rack.declared.slot.a]\nlist = \"shlef:list/inbox\"\n"),
    )
    .await
    .err()
    .expect("boot must fail")
    .to_string();
    assert!(
        err.contains("rack.declared.slot.a") && err.contains("shlef"),
        "{err}"
    );
}

#[tokio::test]
async fn a_rule_over_the_set_fails_the_boot() {
    let err = boot_err(
        "[shelf.declared.tag.a]\nlabel = \"A\"\ncolor = \"gold\"\n\
         [shelf.declared.tag.b]\nlabel = \"B\"\ncolor = \"gold\"\n",
    )
    .await;
    assert!(err.contains("at most one gold tag"), "{err}");
}

#[tokio::test]
async fn plan_shows_field_changes() -> anyhow::Result<()> {
    let first = omale::testing::spawn(host(BASE)).await?;
    first.app().declared_apply(None).await?;
    let second = omale::testing::spawn_on(
        host(&BASE.replace("name = \"Inbox\"", "name = \"Inbox 2\"")),
        &first.database_url(),
    )
    .await?;
    let plan = second.app().declared_plan(None, None).await?;
    let inbox = plan.pending().next().expect("one change");
    assert_eq!(inbox.diff.len(), 1, "{:?}", inbox.diff);
    assert_eq!(inbox.diff[0].path, "name");
    assert!(
        plan.render().contains(r#"name: "Inbox" → "Inbox 2""#),
        "{}",
        plan.render()
    );
    Ok(())
}
