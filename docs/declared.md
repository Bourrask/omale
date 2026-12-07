# Declared resources

Some things operators create in a UI, such as labels or templates, must also be
reproducible and reviewed in git. This page shows how a module exposes them as a
_kind_, and how a deployment declares resources of that kind in config files
([the idea in short](concepts.md#declared-resources)).

Applying a declaration runs the module's own code, which emits its normal
events. Resources made in the UI keep working beside the declared ones.

## 1. Write the kind

A module `labels` has a table
`labels (key TEXT PRIMARY KEY, title TEXT NOT NULL, color TEXT)`. Its kind
`label` maps that table to a spec:

```rust
use omale::declared::{Kind, KindCx};
use omale::ModuleTx;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)] // a typo in a config file fails the boot
pub struct LabelSpec {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

type Cx<'a> = KindCx<'a, Labels>;
type Tx<'a> = ModuleTx<'a, Labels>;
type Res<T = ()> = anyhow::Result<T>;

pub struct LabelKind;

#[async_trait::async_trait]
impl Kind<Labels> for LabelKind {
    type Spec = LabelSpec;

    fn name(&self) -> &'static str {
        "label"
    }

    /// Every label in the database, managed or not, as the spec declaring it.
    async fn read(&self, _: &Cx<'_>, tx: &mut Tx<'_>) -> Res<Vec<(String, LabelSpec)>> {
        let rows: Vec<(String, String, Option<String>)> =
            sqlx::query_as("SELECT key, title, color FROM labels ORDER BY key")
                .fetch_all(tx.conn())
                .await?;
        let spec = |(key, title, color)| (key, LabelSpec { title, color });
        Ok(rows.into_iter().map(spec).collect())
    }

    async fn create(&self, _: &Cx<'_>, tx: &mut Tx<'_>, key: &str, spec: &LabelSpec) -> Res {
        save(tx, key, spec).await
    }

    async fn update(&self, _: &Cx<'_>, tx: &mut Tx<'_>, key: &str, spec: &LabelSpec) -> Res {
        save(tx, key, spec).await
    }

    async fn delete(&self, _: &Cx<'_>, tx: &mut Tx<'_>, key: &str) -> Res {
        let sql = "DELETE FROM labels WHERE key = $1";
        sqlx::query(sql).bind(key).execute(tx.conn()).await?;
        Ok(())
    }
}

pub async fn save(tx: &mut Tx<'_>, key: &str, spec: &LabelSpec) -> Res {
    let sql = "INSERT INTO labels (key, title, color) VALUES ($1, $2, $3) \
               ON CONFLICT (key) DO UPDATE SET title = $2, color = $3";
    let q = sqlx::query(sql).bind(key).bind(&spec.title).bind(&spec.color);
    q.execute(tx.conn()).await?;
    Ok(())
}
```

The kind has four jobs. `read` returns every row, managed or not, as the spec
that would declare it. `create`, `update` and `delete` change one row. All
methods but `read` run in the reconciling transaction and may `enqueue` events.

`read` must give back exactly what a declaration of the same resource gives. The
host compares both as JSON to find changes.

## 2. Register it

The module's `fn declared(&self) -> Vec<DeclaredKind<Self>>` returns
`vec![DeclaredKind::new(LabelKind)]`.

## 3. Declare resources

Each resource is one TOML table, `[<module>.declared.<kind>.<key>]`, in any file
under `OMALE_CONFIG_DIR`. Environment variables cannot declare resources.

```toml
[labels.declared.label.urgent]
title = "Urgent"
color = "red"
```

A field that names another resource holds `"module:kind/key"`, and the kind
returns it from `references`.

## 4. Refuse edits to managed resources

Once applied, a resource is _managed_. The config files own it; the module's
API and UI must not edit it. Call `refuse_managed` in the handler's transaction
before writing. Through `?` it answers `409 {"error":"managed_by_config"}`:

```rust
let mut tx = mc.tx().await?;
refuse_managed(&mut tx, "label", &key).await?;
save(&mut tx, &key, &spec).await?;
tx.commit().await?;
```

`managed_keys(&mut tx, "label")` returns the managed keys. List rows can then
carry `managed: bool`, and the UI shows "Managed by config", read-only.

## 5. Plan, apply, export

Say `urgent` changed from red to orange and `later` was removed from the files,
both applied before:

```text
$ my-product op config plan
update    labels:label/urgent  (config.d/50-labels.toml)
          color: "red" → "orange"
orphan    labels:label/later
0 to create, 1 to update, 0 to adopt, 1 to orphan, 0 to delete, 0 unchanged
```

- `op config plan [module] [kind]` shows the changes and makes none, not even on
  a fresh database.
- `op config apply [module]` makes the changes, one transaction per module, and
  prints the same report.
- `op config export [module] [kind]` prints UI-made resources as TOML. Paste
  them into a file and apply, and they become managed. `export all` adds the
  managed ones.

## What can go wrong

- **A typo, an unknown kind or a reference to nothing.** The boot stops and
  names the file and path, for example
  ``config.d/50-labels.toml: labels.declared.label.urgent: unknown field `titel` ``.
  Typos are caught only with `#[serde(deny_unknown_fields)]` on the spec.
- **`[drift]` in a plan.** Someone changed a managed row since the last apply.
  The next apply overwrites it with the declared spec.
- **`[fails]` in a plan.** That change would fail. Plan runs each change in a
  transaction it rolls back.
- **A removed resource is still there.** Removing a resource from the files
  _orphans_ it. It stays, and the UI can edit it again. See pruning below.

## Details

**Optional kind methods.** `prepare` validates or normalizes a spec at boot (an
`Err` stops the boot). `defaults` supplies product defaults. `references` lists
the resources a spec points at. `check_all` checks a rule over the whole kind.
`preview` adds a note to `plan`. The conformance fixture
[`crates/omale-conformance/src/declared.rs`](../crates/omale-conformance/src/declared.rs)
shows references and a file-backed body.

**Pruning.** To delete a resource instead of orphaning it, apply it once with
`prune = true` in its table before removing it. Or set `prune = true` on the
kind table (`[labels.declared.label]`) to delete every removed one.

### Applying at boot

`[host] apply_declared = "boot"` applies at every serving boot, in place of
`op config apply`. A boot apply never orphans or deletes. It leaves a module
alone when no config declares anything for it but it has resources managed from
files, which usually means a ConfigMap is not mounted.

Set `[host] declared_generation` and raise it with each config change. A boot
with a lower generation than the last apply stands down: an old instance
restarting mid-rollout cannot apply stale files.
