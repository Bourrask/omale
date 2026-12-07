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

`req(method, path, subject, body)` sends the [subject](concepts.md#subject) as
`X-Debug-Subject`, so install `DevAuthenticator` explicitly. `seed_membership`
writes the host's membership table directly. The task's event waits in the
`tasks` [outbox](concepts.md#outbox-and-inbox) until `drain()` runs the
[relay](concepts.md#relay).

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

Before the grant, a member of `acme` gets `403 {"error":"entitlement"}` on
`/reports`. After it, the member gets 200 and a non-member still gets 403.
[`examples/basic/tests/route_gate.rs`](../examples/basic/tests/route_gate.rs) is
a complete test of the same pattern. `GrantSubject::Subject(..)` grants one
caller and `GrantSubject::Deployment` grants everyone. For a full `Grant`
(limits, `valid_until`), use `app.deliver("admin", &grant)`. An empty feature
list revokes.

## Testing event versions

An event's shape is a contract with every consumer and with rows already stored.
A breaking change bumps `SCHEMA_VERSION` and adds an `upcast` that rewrites
older payloads ([Events](events.md#changing-an-event)). Two tests guard it. A
schema snapshot catches a shape change without a bump. An injected old payload
proves the upcast.

```rust
use serde_json::{json, Value};

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct PriceSet {
    pub amount: i64,
    pub currency: String, // new in v2
}

impl Event for PriceSet {
    const NAME: &'static str = "price.set";
    const SCHEMA_VERSION: u16 = 2;

    fn upcast(from: u16, mut payload: Value) -> anyhow::Result<Value> {
        if from < 2 {
            payload["currency"] = json!("EUR"); // v1 amounts were euros
        }
        Ok(payload)
    }
}

#[test]
fn event_schemas_are_stable() -> anyhow::Result<()> {
    omale::testing::assert_event_schema::<PriceSet>("tests/event-schemas")
}

#[tokio::test]
async fn a_v1_price_still_delivers() -> anyhow::Result<()> {
    let app = omale::testing::spawn(host()).await?;
    let mut env = app.envelope::<PriceSet>(uuid::Uuid::new_v4(), "pricing");
    env.schema_version = 1;
    app.deliver_raw(&env, &json!({ "amount": 5 })).await?;
    assert!(app.dead_letters().await?.is_empty());
    let (_, body) = app.req("GET", "/pricing/last", Some("dev"), None).await?;
    assert_eq!(body["currency"], "EUR");
    Ok(())
}
```

`assert_event_schema` needs no database. Its first run writes
`tests/event-schemas/price.set.v2.json`. Commit it.
`envelope::<E>(event_id, source)` builds the [envelope](concepts.md#envelope)
`source` would publish. Set `schema_version` (or `org`) on it, then
`deliver_raw` hands it to every consumer.

## What can go wrong

| Symptom                                                       | Cause and fix                                                                                                                                    |
| ------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| A [replica](concepts.md#replica) never sees `seed_membership` | It writes the host's table only. Deliver `MembershipChanged` from a declared directory, e.g. `.module(StandIn("members")).directory("members")`. |
| Boot fails naming an authority                                | Compose `StandIn("<name>")` for it.                                                                                                              |
| `assert_event_schema` fails                                   | The shape changed with the same `SCHEMA_VERSION`. Bump it and add an `upcast`.                                                                   |
| An old payload dead-letters                                   | The `upcast` is missing. The dead letter names the error.                                                                                        |
| `as_module` fails on an org table                             | No org is bound. Use `as_module_org("tasks", "acme", sql)`.                                                                                      |
| Test databases pile up                                        | A process was killed. Run `just db-sweep`.                                                                                                       |

## Details

- **Throwaway databases.** Each `spawn` creates an `omale_test_<uuid>` database
  with its module roles. Both are dropped once the `TestApp` and everything
  derived from it are gone, also on panic. `OMALE_TEST_KEEP_DB=1` keeps them.
- **Two boots, one database.** For an upgrade or a module joining late, pass
  `first.database_url()` to `omale::testing::spawn_on(other_host, &url)`. Never
  create a database by hand in a test. The test host only drops what it created.
- **Schema snapshots.** A version bump snapshots to a new file and keeps the old
  one. For an additive change (a new `#[serde(default)]` field), delete the
  stale snapshot and rerun.
- **Inspecting state.** `staged::<E>()`, `dead_letters()`, `inbox(module)` and
  `outbox_len(module)`. `module_ctx::<Tasks>("tasks")` returns a module's
  context to call its functions directly.
- **SQL as a module.** `as_module("tasks", sql)` runs SQL as the module's own
  role, with no org bound. `as_module_org` binds one first.
- **Other requests.** `req_headers` sends any headers. `operator_req` targets
  the operator listener.
- **More.** `omale::testing::capture_traces()` (feature `otel`) records emitted
  spans. The fixtures in `crates/omale-conformance/src/` are small complete
  modules.
