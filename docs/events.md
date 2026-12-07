# Events

This page gives the `tasks` module from [Writing a module](first-module.md) an
[event](concepts.md#event), `TaskCreated`, and adds a `digest` module that
counts tasks per day from it. Use events whenever one module needs to react to
what another did.

## Declaring and producing

Step 1. Declare the event type:

```rust
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskCreated {
    pub org_id: String,
    pub task_id: Uuid,
    pub title: String,
}

impl Event for TaskCreated {
    const NAME: &'static str = "task.created";
}
```

Step 2. Let `tasks` [produce](concepts.md#producer-and-consumer) it. This takes
two declarations:

- `impl Produces<TaskCreated> for Tasks {}` lets the module call `enqueue` for
  `TaskCreated`. The compiler checks it.
- `contract! { produces: [TaskCreated], }` in its `Module` impl tells the host
  at boot, which checks that every consumer has a producer.

Then, in `create_task`, between the insert and the commit:

```rust
enqueue(
    &mut tx,
    &TaskCreated { org_id: scope.org().0.clone(), task_id: id, title: body.title.clone() },
)
.await?;
```

`enqueue` writes the event into the module's
[outbox](concepts.md#outbox-and-inbox) in the same transaction as the insert.
Both commit or neither does. The [relay](concepts.md#relay) then publishes it as
`tasks.task.created`.

## Consuming

Step 3. Write the consumer:

```rust
pub struct Digest;

#[async_trait::async_trait]
impl Consumes<TaskCreated> for Digest {
    async fn handle(&self, ev: TaskCreated, tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        sqlx::query(
            "INSERT INTO daily (org_id, day, created) VALUES ($1, current_date, 1) \
             ON CONFLICT (org_id, day) DO UPDATE SET created = daily.created + 1",
        )
        .bind(&ev.org_id)
        .execute(tx.conn())
        .await?;
        Ok(Ack::Done)
    }
}
```

`Digest`'s `Module` impl lists `contract! { consumes: [TaskCreated], }`. The
handler's transaction also records the event id in the module's inbox, so a
redelivered event is skipped. It is bound to the org the producer was bound
to, so the consumer writes under that org's row-level security. A consumer
whose event nothing in the product produces is a boot error.

`tx.config()` reads the module's resolved config, the same value as
`mc.config()`.

## Delivery guarantees

- **At least once, effect once.** The outbox survives crashes; the inbox
  absorbs duplicates. Side effects outside the database (an email, an HTTP
  call) can still repeat: make them idempotent or record them first.
- **Order.** One module's events are published in outbox order, and the relay
  stops at the first failure instead of skipping ahead. Over NATS, order holds
  per subject, not across subjects.
- **Failures.** A handler returning `Err` is retried, then dead-lettered
  ([Failures](#failures)).
- **Rejections.** `Ok(Ack::Rejected("reason"))` records a domain no-op; it is
  never retried or dead-lettered.
- **Who did it.** `tx.actor()` is carried along reaction chains. An event a
  handler emits names the same actor as the event it handled.

**Naming.** The host prefixes `NAME` with the producer's id. `omale.` names are
a shared vocabulary and keep no prefix. Put events other modules consume in a
small crate of their own, so consumers depend on the record, not on the
producer.

**Envelope.** Each event travels with an [envelope](concepts.md#envelope): its
id, producer, org and actor. The host fills it in.

### Optional wiring

An edge is one module's dependency on another module's event. By default an edge
is required, and boot fails without a producer. Mark it optional with
`contract! { consumes: [optional TaskCreated], }` (or in `replicates:`). The
product can then leave the producer out, and the feature that needs it stands
down:

- A route behind `.route_layer(omale::requires_producer::<TaskCreated>())`
  answers `404 {"error":"unwired","missing":[...]}`.
- The same requirement on a nav entry's or widget's `Requirements` drops it from
  `/manifest.json`.
- On a `Schedule`, it leaves the schedule unregistered.
- In `Module::requires`, it covers the whole module.

A handler returning `Err` is retried (three attempts, short backoff), then
the event is dead-lettered into `omale.dlq` with the error and the full
envelope. If even that write fails, the event stays in the outbox.

An external event is one produced outside the product, for example by a CRM.
Declare it with `Host::external("crm", &["contact.updated"])`, so its consumers
boot without a producer in the host.

### Failures

A handler or [replica](concepts.md#replica) fold that returns `Err` or panics is
retried three times with a short backoff. Then the event goes to the dead-letter
table `omale.dlq` with the error and the full envelope. If that write fails, the
event stays in the outbox. Fix the cause, then from any instance:

```sh
<binary> op host dlq list [module=<consumer>]   # id, module, event, attempts, age, error
<binary> op host dlq show id=<n>                 # one in full: org, actor, error, payload
<binary> op host dlq replay id=<n>
<binary> op host dlq replay module=<consumer>    # each of its dead events once
<binary> op host dlq discard id=<n>              # dropped for good, logged
```

Replay puts the event back in the producer's outbox with the same id. Consumers
that handled it skip it, and the others get it again. One replay clears every
dead letter of that event. The `omale_dlq_events` metric counts what is waiting.

### Changing an event

A new field with `#[serde(default)]` keeps the version. A breaking change bumps
`const SCHEMA_VERSION: u16` and implements `fn upcast(from, payload)`. Events
already in outboxes and dead-letter tables then still decode. Without `upcast`,
old events dead-letter with a named error. A payload newer than the binary is
refused. Guard shapes with
[schema snapshots](testing.md#testing-event-versions).

### More

[Events in depth](events-in-depth.md) covers the rest:

- [Relay source](events-in-depth.md#relay-source): delete published events, or
  keep them as an audit log.
- [Replicas and snapshots](events-in-depth.md#replicas-and-snapshots): keep a
  local copy of another module's data. The first start receives the producer's
  current data, then live events.
- [Record trust](events-in-depth.md#record-trust): events only some modules may
  emit.
- [NATS](events-in-depth.md#nats): split one product across deployments.
