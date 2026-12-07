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
Consumers read the module's config from their transaction: `tx.config()` is
the same value as `mc.config()`.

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
