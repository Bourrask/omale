# Testing

This page shows how to test a module: boot it in a test host, send it requests,
and deliver its events when you choose. The test host is the same `Host` builder
a production binary uses.

```
omale::testing::spawn(host)
  -> creates a throwaway database, runs migrations, resolves config
  -> app.req(...)    requests in memory, no network
  -> app.drain()     delivers staged events; nothing moves until you ask
  -> drop            the database is dropped, also on panic
```

Add `omale = { ..., features = ["testing"] }` to `[dev-dependencies]`. Tests
need a Postgres they may create databases on. They read it from
`OMALE_TEST_DATABASE_URL`, default
`postgres://omale:omale@127.0.0.1:5433/postgres` (what `just db-up` starts).

## A first test

This one uses the modules of [`examples/basic`](../examples/basic/src/lib.rs):

```rust
use omale::{DevAuthenticator, Host, Open};
use omale_example_basic::{Stats, TaskCreated, Tasks};
use serde_json::json;

fn host() -> Host<omale::Gated> {
    Host::new()
        .module(Tasks)
        .module(Stats)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
}

#[tokio::test]
async fn creating_a_task_counts_it() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    app.seed_membership("acme", "alice", "owner").await?;

    let (status, body) = app
        .req("POST", "/orgs/acme/tasks", Some("alice"), Some(json!({"title": "hello"})))
        .await?;
    assert_eq!(status, 201, "{body}");

    // Committed with the insert, not delivered yet.
    assert_eq!(app.staged::<TaskCreated>().await?.len(), 1);

    app.drain().await?;
    let (_, body) = app.req("GET", "/stats/orgs/acme/tasks", Some("alice"), None).await?;
    assert_eq!(body["created"], 1);
    Ok(())
}
```

- `spawn` takes the same `Host<Gated>` as the binary, so contract
  validation, migrations and config resolution run as in production.
- Install `DevAuthenticator` explicitly. `req(method, path, subject, body)`
  sends the subject as `X-Debug-Subject`; `req_headers` sends any headers;
  `operator_req` targets the operator listener.
- `seed_membership(org, subject, role)` writes the host's membership table
  directly, so it needs no directory composed. Modules that replicate
  `MembershipChanged` never see it: deliver the record instead, from a
  declared directory (`.module(StandIn("members")).directory("members")`
  will do), since the host ignores it from any other module.

## Driving delivery

No event is relayed and no schedule runs until the test calls one of these. The
test host runs no background relay or scheduler.

| Call                             | Does                                                                                                         |
| -------------------------------- | ------------------------------------------------------------------------------------------------------------ |
| `app.drain()`                    | Relays every outbox until all are empty. Logs a warning for each [dead letter](concepts.md#relay) it caused. |
| `app.relay_once("tasks")`        | One relay pass for one module.                                                                               |
| `app.deliver("source", &event)`  | Delivers an event as if `source` had published it (`deliver_org` adds an org).                               |
| `app.run_op(module, name, args)` | Runs an [op](concepts.md#ops) once.                                                                          |
| `app.run_schedule(module, name)` | Runs a schedule once, now.                                                                                   |
| `app.replay_dlq(id)`             | Re-stages a dead letter, as `op host dlq replay` does.                                                       |

`deliver` tests a module without its producer. It also tests
[record trust](events-in-depth.md#record-trust): a `MembershipChanged` delivered
from a module that is not the declared [directory](concepts.md#directory) must
change nothing.

## Testing gated routes

A feature is granted by an [authority](concepts.md#authority) module
([Gating](gating.md#grants)). The host refuses to boot on an authority it does
not compose. A test that does not want the real one composes
`omale::testing::StandIn("admin")`, a module that only holds the name, and
grants through it:

```rust
let app = omale::testing::spawn(
    omale_example_basic::host()
        .module(omale::testing::StandIn("admin"))
        .authorities(["admin"])
        .authenticator(DevAuthenticator::default())
        .entitlement(Open),
)
.await?;
app.grant("admin", GrantSubject::Org(OrgId("acme".into())), &["reports.premium"])
    .await?;
```

`GrantSubject::Subject(..)` grants one caller, `GrantSubject::Deployment`
everyone. A refusal is `403 {"error":"entitlement","reason":"feature
'reports.premium' is not granted"}`. `app.deliver("admin", &grant)` sends a
full `Grant` (limits, `valid_until`); an empty feature list revokes.

## Throwaway databases

Each `spawn` creates an `omale_test_<uuid>` database and drops it once the
`TestApp` and everything derived from it are gone, also on panic.
`OMALE_TEST_KEEP_DB=1` keeps them. To boot twice on one database (an upgrade,
a module joining late), pass `first.database_url()` to
`omale::testing::spawn_on(other_host, &url)`. Never create a database by hand
in a test: the test host does not drop what it did not create.

## Event schema snapshots

An event's shape is a contract; snapshot its JSON schema in a plain test:

```rust
#[test]
fn event_schemas_are_stable() -> anyhow::Result<()> {
    omale::testing::assert_event_schema::<TaskCreated>("tests/event-schemas")
}
```

The first run writes `tests/event-schemas/task.created.v1.json`; commit it.
Later runs fail when the shape changes while `SCHEMA_VERSION` stays the same.
A breaking change bumps the version and adds an `upcast`
([Events](events.md#changing-an-event)), which snapshots to a new file. For an
additive change, delete the stale snapshot and rerun.

`omale::testing::capture_traces()` (feature `otel`) records emitted spans. The fixtures in
`crates/omale-conformance/src/` are small complete modules worth reading.
