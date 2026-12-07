# Writing a module

This page builds a `tasks` [module](concepts.md#module) with a table, an
org-scoped route, a config section and an op, then runs it in a host.
[`examples/basic`](../examples/basic/src/lib.rs) is a complete product built the
same way. The crate needs these dependencies:

```toml
[dependencies]
omale = { path = "../omale/crates/omale" } # or a git dependency on this repository
anyhow = "1"
async-trait = "0.1"
axum = "0.8"
schemars = { version = "0.9", features = ["uuid1"] }
serde = { version = "1", features = ["derive"] }
sqlx = { version = "0.8", features = ["postgres", "macros", "migrate", "uuid"] }
tokio = { version = "1", features = ["full"] }
uuid = { version = "1", features = ["v4", "serde"] }
```

## 1. Declare the module

```rust
use axum::{extract::Extension, http::StatusCode, Json};
use omale::{
    org_scoped, post, ApiError, ApiRouter, AppCtx, Module, ModuleCtx, Op, OrgId, OrgScope, Schedule,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub struct Tasks;

#[async_trait::async_trait]
impl Module for Tasks {
    type Config = TasksConfig;

    fn name(&self) -> &'static str {
        "tasks"
    }

    fn migrator(&self) -> Option<sqlx::migrate::Migrator> {
        Some(sqlx::migrate!("./migrations"))
    }

    fn org_tables(&self) -> &'static [&'static str] {
        &["tasks"]
    }

    // Serve at /orgs/{org_id}/tasks, not /tasks/orgs/{org_id}/tasks.
    fn mount_at_root(&self) -> bool {
        true
    }

    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(org_scoped(
            ApiRouter::new()
                .api_route("/tasks", post(create_task).get(list_tasks))
                .layer(Extension(mc.clone())),
        ))
    }
}
```

`name()` is the module id. It names the module's Postgres schema and role, its
config section, its ops and its URL prefix. Every other method has a default.

## 2. Add a migration

Put plain SQL files in `migrations/`, with unqualified table names. Here
`0001_tasks.sql` creates
`tasks (id UUID PRIMARY KEY DEFAULT gen_random_uuid(), org_id TEXT NOT NULL, title, done, created_at)`.
At boot the host creates the module's schema and runs the files there. Listing
`tasks` in `org_tables` turns on row-level security: a query only sees rows
of the caller's [org](concepts.md#org)
([Tenancy and auth](tenancy-and-auth.md#row-level-security)).

## 3. Write a route

```rust
async fn create_task(
    scope: OrgScope,
    Extension(mc): Extension<ModuleCtx<Tasks>>,
    Json(body): Json<NewTask>,
) -> Result<(StatusCode, Json<Task>), ApiError> {
    if body.title.len() > mc.config().max_title_len {
        return Err(ApiError::bad_request("title_too_long"));
    }
    let mut tx = scope.tx(&mc).await?;
    let (id,): (Uuid,) =
        sqlx::query_as("INSERT INTO tasks (org_id, title) VALUES ($1, $2) RETURNING id")
            .bind(&scope.org().0)
            .bind(&body.title)
            .fetch_one(tx.conn())
            .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(Task { id, title: body.title, done: false })))
}
```

`org_scoped` serves this at `/orgs/{org_id}/tasks` to members of that org only.
`scope.tx(&mc)` opens a transaction bound to the org. The API reference at
`/docs` is generated from `NewTask` and `Task` (serde types deriving
`JsonSchema`). `ApiError` renders `{"error": "<code>"}`. An `anyhow` or `sqlx`
error becomes a logged, opaque 500. An uncommitted transaction rolls back.

## 4. Add typed config

`type Config` is a `Deserialize + Default` struct, here
`TasksConfig { max_title_len: usize }` with
`#[serde(default, deny_unknown_fields)]`. The host fills it from the `[tasks]`
section of the config files or from `OMALE_CFG_TASKS__MAX_TITLE_LEN=80`, and
hands it over as `mc.config()`. A module never reads files or the environment
itself.

## 5. Add ops and schedules

An [op](concepts.md#ops) is a command the module offers. Add `fn ops()` to the
`Module` impl:

```rust
fn ops(&self) -> Vec<Op<Self>> {
    vec![Op::new(
        "purge-done",
        "Delete one org's done tasks (org=<id>)",
        |mc, _ctx, args| async move {
            let org = OrgId(args.require("org")?.to_string());
            let mut tx = mc.tx_for_org(&org).await?;
            sqlx::query("DELETE FROM tasks WHERE done")
                .execute(tx.conn())
                .await?;
            tx.commit().await
        },
    )]
}
```

Run it as `my-product op tasks purge-done org=acme`. `tx_for_org` binds the
transaction to that org, as `scope.tx` does in a route.

A [schedule](concepts.md#schedule) is a recurring job. `fn schedules()` returns
entries such as `Schedule::cron("purge-stale", "0 3 * * *", f)` or
`Schedule::every(name, Duration, f)`.

## 6. Run it in a host

```rust
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _telemetry = omale::telemetry::init()?;
    omale::Host::new()
        .module(Tasks)
        .entitlement(omale::Open) // `run()` does not exist until a gate is chosen
        .run()
        .await
}
```

`run()` serves the product, or runs an op when the command line starts with
`op`. Next, give the module an [event](events.md).

## What can go wrong

| Symptom                                              | Cause and fix                                                                                                                                                                                                                           |
| ---------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| ``no method named `run` found for struct `Host` ``   | No [feature gate](concepts.md#feature-gate) chosen. Add `.entitlement(omale::Open)` or a provider ([Gating](gating.md)).                                                                                                                |
| `403 {"error":"not_a_member"}` on `/orgs/acme/tasks` | The caller (`dev` in a debug build) belongs to no org yet. Compose a [directory](concepts.md#directory) module ([Tenancy and auth](tenancy-and-auth.md#memberships)). In tests, the test host can seed members ([Testing](testing.md)). |
| A 500 on `/orgs/{org_id}/tasks/{id}`                 | Inside `org_scoped` the org id is the first path parameter. Extract `Path<(String, Uuid)>`, not `Path<Uuid>`.                                                                                                                           |
| Boot fails with `config for module 'tasks': ...`     | The `[tasks]` section does not deserialize into `TasksConfig` (a typo, a wrong type). Fix the file or variable.                                                                                                                         |
| Routes missing from `/docs`                          | They were built with `aide` directly. Use omale's re-exports (`omale::{get, post, ApiRouter}`).                                                                                                                                         |

## Details

**URLs.** For a route `.api_route("/tasks", ...)` in module `tasks`:

| `mount_at_root`   | in `org_scoped` | Final URL                    |
| ----------------- | --------------- | ---------------------------- |
| `false` (default) | no              | `/tasks/tasks`               |
| `false` (default) | yes             | `/tasks/orgs/{org_id}/tasks` |
| `true`            | no              | `/tasks`                     |
| `true`            | yes             | `/orgs/{org_id}/tasks`       |

Root-mounted modules share one path space, so choose their paths together.

**Migrations.** They run as the module's own role under a Postgres lock;
several instances starting together apply each one once. An older binary still
starts against a database migrated by a newer one, which allows a rollback. Add
columns and tables in one release, and remove old ones in a later release. A
binary refuses to start if the database has a migration it does not know that is
older than its own latest one.

**Config.** Layering of defaults, files and variables is in
[Deploying](deploying.md#configuration).

**Ops and schedules.** An op gets the same database, config and wiring as a
serving instance. It starts no relay and no schedule: a live one is never
disturbed. `my-product op` lists every op. Each schedule firing runs once across
all instances. A run whose instance dies restarts elsewhere, so keep handlers
idempotent (safe to run twice). `[tasks.schedules] purge-stale = "off"` disables
one.
