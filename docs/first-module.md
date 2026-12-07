# Writing a module

A module is a type implementing `omale::Module`. It owns a Postgres schema,
an HTTP surface, a config section and a set of ops. This page builds a small
`tasks` module; [`examples/basic`](../examples/basic/src/lib.rs) is a
complete product built the same way.

Dependencies: `omale`, `anyhow`, `async-trait`, `axum` 0.8, `schemars` 0.9,
`serde`, `sqlx` 0.8 (`postgres`, `macros`, `migrate`), `tokio`. Route with
omale's re-exports (`omale::{get, post, ApiRouter}`), never with `aide`
directly, or the routes miss the merged OpenAPI document.

## 1. Declare the module

```rust
use axum::{extract::Extension, http::StatusCode, Json};
use omale::{
    org_scoped, post, ApiError, ApiRouter, AppCtx, Module, ModuleCtx, Op, OrgId, OrgScope, Schedule,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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

`sqlx::migrate!("./migrations")` embeds plain SQL files, here a
`0001_tasks.sql` creating `tasks (id, org_id TEXT NOT NULL, title, done,
created_at)` with unqualified names. At boot the host creates the module's
schema and a role pinned to it, then runs the migrations as that role under
an advisory lock, so replicas apply them once. A binary boots on newer
migrations than its own (a rollback: expand before you contract), but refuses
an unknown one below its latest. `org_tables` gets row-level security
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
    let (id,): (i64,) =
        sqlx::query_as("INSERT INTO tasks (org_id, title) VALUES ($1, $2) RETURNING id")
            .bind(&scope.org().0)
            .bind(&body.title)
            .fetch_one(tx.conn())
            .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(Task { id, title: body.title, done: false })))
}
```

- `NewTask` and `Task` are serde types deriving `JsonSchema`; the OpenAPI
  document at `/docs` is generated from them.
- Routes mount under `/<module-id>`. This one mounts at the root because
  `org_scoped` already namespaces it: `/orgs/{org_id}/tasks`.

  For a route declared as `.api_route("/tasks", ...)`:

  | Module id | `mount_at_root` | wrapped in `org_scoped` | Final URL |
  | --- | --- | --- | --- |
  | `tasks` | `false` (default) | no | `/tasks/tasks` |
  | `tasks` | `false` (default) | yes | `/tasks/orgs/{org_id}/tasks` |
  | `tasks` | `true` | no | `/tasks` |
  | `tasks` | `true` | yes | `/orgs/{org_id}/tasks` |

  Root-mounted modules share one path space, so pick their paths with each
  other in mind.
- `ApiError` renders `{"error": "<code>"}`; an `anyhow` or `sqlx` error
  becomes an opaque, logged 500. An uncommitted transaction rolls back.

## Typed config

`type Config` is a `Deserialize + Default` struct, here `TasksConfig {
max_title_len: usize }` with `#[serde(default, deny_unknown_fields)]`. The
host resolves the `[tasks]` section (TOML files, then
`OMALE_CFG_TASKS__MAX_TITLE_LEN=80`) and hands it over as `mc.config()`. A
module never reads files or the environment; a section that does not
deserialize fails the boot. Layering: [Deploying](deploying.md#configuration).

## Ops and schedules

`fn ops()` returns `Op::new("purge-done", "help", |mc, ctx, args| async move
{ ... })` entries, run as `my-product op tasks purge-done org=acme`
(`my-product op` lists them). An op has the same database, config and wiring
as a serving instance but starts no relay and no schedule, so it never
disturbs a live one. It reads `args.require("org")` and opens
`mc.tx_for_org(&org)`.

`fn schedules()` returns `Schedule::cron("purge-stale", "0 3 * * *", f)` or
`Schedule::every(name, Duration, f)` entries. Each firing runs once across
all instances; a run whose instance dies is restarted elsewhere, so keep
handlers idempotent. `[tasks.schedules] purge-stale = "off"` disables one.

## Composing it

The binary lists modules:
`omale::Host::new().module(Tasks).entitlement(omale::Open).run().await`
([README](../README.md#a-module-and-a-host)). `run()` exists only after
`.entitlement(...)` ([Gating](gating.md)); it serves, or runs an op when the
command line starts with `op`. `dev` is a member of no org yet, so
`/orgs/acme/tasks` answers 403 until a directory grants memberships
([Tenancy and auth](tenancy-and-auth.md#memberships)); the test host can seed
them ([Testing](testing.md)). Next: [events](events.md).
