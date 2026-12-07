# omale

Large applications get hard to change when every part calls and queries every
other part. omale is a Rust framework that builds a product from modules which
only talk through events. No module calls another module's code or reads its
tables.

```
  POST /orgs/acme/tasks
          │
          ▼
  ┌─────────────── module tasks ───────────────┐
  │ one transaction:                           │
  │   INSERT the task      (tasks' own table)  │
  │   INSERT TaskCreated   (tasks' outbox)     │
  └────────────────────────────────────────────┘
          │
          ▼  relay: reads the outbox, hands the event on
  ┌─────────────── module stats ───────────────┐
  │ one transaction:                           │
  │   UPDATE the count     (stats' own table)  │
  │   INSERT event id      (stats' inbox)      │
  └────────────────────────────────────────────┘
```

New to the vocabulary? [Concepts](docs/concepts.md) defines host, module, event,
outbox, relay, org and the rest in a few lines each.

## What the framework guarantees

- **Modules only talk through events.** A module can emit only the events it
  declares. The host refuses to boot when a consumer it needs has no
  producer.
- **No event is lost or applied twice.** The event commits with the change that
  caused it, and each consumer records what it handled. A crash delays an event
  but never drops it or applies it twice to a module's data.
- **Each module's data is its own.** Every module has its own Postgres schema
  and Postgres role. The role has no privileges on any other module's schema.
- **Customers see only their own org.** Org routes refuse non-members before
  your handler runs. Postgres itself also filters org tables to the caller's org
  (row-level security). A query without an org filter returns only the
  caller's org's rows. A query in a transaction bound to no org raises an
  error.
- **Feature access is decided in one place.** Modules declare the features they
  need, and the host enforces them for every route. `Host::run()` does not
  exist until `.entitlement(...)` is called. Ungated is `.entitlement(Open)`.
- **Each module can ship its own UI.** A shell composes the module UIs into one
  frontend.

Also included: typed config per module, ops commands, module resources kept in
config files, OpenAPI from handler types, metrics, tracing and a Helm chart.

**Status: pre-1.0.** The API changes between releases. PostgreSQL only (tested
on 16).

## Quickstart

You need Rust 1.95 (`rust-toolchain.toml` pins it), Docker, and
[`just`](https://github.com/casey/just). Node 22 and pnpm are only needed for
the bundled shell and debug-console UIs (cargo feature `ui`).

```sh
git clone <this repository> omale && cd omale
just db-up          # Postgres 16 in a container named omale-pg, on :5433
just run-example    # builds and serves examples/basic on 127.0.0.1:8080
```

When the log shows `omale host listening addr=127.0.0.1:8080`:

```sh
$ curl -X POST localhost:8080/orgs/acme/tasks \
    -H 'content-type: application/json' -d '{"title":"hello"}'
{"id":"2a00151d-a7ea-491f-b9e4-748ece2fc42e"}
$ sleep 1; curl localhost:8080/stats/orgs/acme/tasks
{"created":1}
$ curl localhost:8081/stats/task-counts
[{"org_id":"acme","created":1}]
$ curl localhost:8080/reports
{"error":"entitlement","reason":"feature 'reports.premium' is not granted"}
```

- In a debug build with `OMALE_AUTH` unset, every request acts as the
  subject `dev`, which the example's directory module makes an owner of
  `acme`. Any other org answers `403 {"error":"not_a_member"}`.
- The create wrote the task and a `TaskCreated` event in one transaction.
  The `stats` module counted it from that event: it never reads the `tasks`
  table, and `tasks` does not know it exists. Delivery is asynchronous,
  so the count reads `0` until the relay hands the event over a moment later.
- `:8081` is the operator listener: `/stats/task-counts` reads every org's
  count and answers only operators (under `dev`, the default subject is one
  there). The app listener never serves it.
- `/reports` needs the feature `reports.premium`, which nobody holds.

The API reference is at <http://localhost:8080/docs>. Each `just run-example`
starts on a fresh `omale_example` database, so it answers as above every
time. Stop with Ctrl-C and `just db-down`; set `OMALE_ADDR` and
`OMALE_OPERATOR_ADDR` (e.g. `OMALE_ADDR=127.0.0.1:18080 just run-example`) if
port 8080 or 8081 is taken.

## A module and a host

Two modules: `greeter` produces an event, `audit` consumes it. Neither knows
the other exists; only `main` lists both.

```rust
use axum::extract::{Extension, Json};
use omale::{
    contract, enqueue, post, Ack, ApiError, ApiRouter, AppCtx, Consumes, Event, Module,
    ModuleCtx, ModuleTx, Produces,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Greeted {
    pub name: String,
}

impl Event for Greeted {
    const NAME: &'static str = "greeted"; // published as `greeter.greeted`
}

pub struct Greeter;

impl Produces<Greeted> for Greeter {}

#[async_trait::async_trait]
impl Module for Greeter {
    type Config = ();
    fn name(&self) -> &'static str {
        "greeter"
    }

    // Mounted under /greeter: POST /greeter/hello
    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(
            ApiRouter::new()
                .api_route("/hello", post(hello))
                .layer(Extension(mc.clone())),
        )
    }

    contract! { produces: [Greeted], }
}

async fn hello(
    Extension(mc): Extension<ModuleCtx<Greeter>>,
    Json(body): Json<Greeted>,
) -> Result<&'static str, ApiError> {
    let mut tx = mc.tx().await?;
    enqueue(&mut tx, &body).await?;
    tx.commit().await?; // the event exists only if this commits
    Ok("queued")
}

pub struct Audit;

#[async_trait::async_trait]
impl Consumes<Greeted> for Audit {
    // Runs in audit's own transaction; a redelivered event is skipped.
    async fn handle(&self, ev: Greeted, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        tracing::info!(name = %ev.name, "greeted");
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Module for Audit {
    type Config = ();
    fn name(&self) -> &'static str {
        "audit"
    }

    contract! { consumes: [Greeted], }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _telemetry = omale::telemetry::init()?;
    omale::Host::new()
        .module(Greeter)
        .module(Audit)
        .entitlement(omale::Open) // `run()` does not exist until a gate is chosen
        .run()
        .await
}
```

`just db-down` stops and removes the `omale-pg` container, with every database
on it. `just db-up` starts an empty one.

## Crates

| Crate               | What it is                                                                                                                                                                                                       |
| ------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `omale`             | The framework: `Host`, `Module`, events and relay, tenancy, entitlement, config, ops, metrics, telemetry, test host (feature `testing`), NATS transport (feature `nats`), OpenTelemetry export (feature `otel`). |
| `omale-es`          | Event-sourced modules: aggregate store, expected-version append, conflict retry, projections in the same transaction.                                                                                            |
| `omale-shell`       | The default frontend shell, and `@omale/shell-kit` to build your own.                                                                                                                                            |
| `omale-ui-build`    | Build-script helper: builds a crate's UI with pnpm into `OUT_DIR` for embedding.                                                                                                                                 |
| `omale-debug`       | Dev-only console over outboxes, inboxes and dead letters, served on the operator listener.                                                                                                                       |
| `omale-conformance` | The guarantee suite, including compile-fail tests for misuse that must not compile.                                                                                                                              |
| `examples/basic`    | The quickstart example: a migration, an org-scoped route, an event loop, a directory, an operator route, a gated module.                                                                                         |

Related project: `omale-embedded-pg` (separate) runs a Postgres the binary owns,
for desktop and standalone installs
([Deploying](docs/deploying.md#scaling-and-images)).

## Guides

- [Concepts](docs/concepts.md): the vocabulary, one short entry per term.
- [Writing a module](docs/first-module.md): routes, migrations, config, ops.
- [Events](docs/events.md): produce and consume events; failures; changing an
  event.
- [Events in depth](docs/events-in-depth.md): relay source, replicas and
  snapshots, record trust, NATS.
- [Tenancy and auth](docs/tenancy-and-auth.md): orgs, row-level security,
  authenticators, operators.
- [Gating](docs/gating.md): features, grants, providers.
- [Gating in depth](docs/gating-in-depth.md): combining verdicts; nav, widgets,
  schedules and wiring.
- [Testing](docs/testing.md): the test host and driven delivery.
- [Deploying](docs/deploying.md): environment, config, ops, metrics.
- [Declared resources](docs/declared.md): config as code for module resources.
- [Operations](docs/operations.md): backup and restore, credentials, failover,
  upgrades.
- [Frontends](docs/frontends.md): module UIs and the shell.
- [Helm chart](charts/omale/README.md): values for Kubernetes.

API reference: `cargo doc -p omale --open`.

## Contributing and license

See [CONTRIBUTING.md](CONTRIBUTING.md). Licensed under either of
[Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at
your option.
