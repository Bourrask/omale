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

Replay re-stages the event into the producer's outbox with the same event
id, and the serving instances' relays publish it. Consumers that already
processed it skip it (inbox dedup); every consumer that has not gets a fresh
delivery, so the replay clears all dead letters of that event, and a new
failure dead-letters again. The `omale_dlq_events` metric counts what is
waiting.

## Relay source

`Host::relay_source(...)` picks how relays read every module's outbox:

- `RelaySource::Table` (default): published rows are deleted, so the outbox
  is a queue and stays small. Pick it unless you need the history.
- `RelaySource::Log`: rows are kept and a per-module checkpoint
  (`omale.relay_checkpoint`) advances past published ones, so the outbox is
  an event history you can audit (the debug console shows it). The
  relay waits for every older transaction still open in the database, so a
  long one delays publishing. Nothing prunes the log.

## Replicas and snapshots

A module that needs another's data to answer its own queries keeps a copy in
its own schema: `impl Replicates<TaskCreated> for Search` with an
`async fn fold(&self, ev, tx) -> anyhow::Result<()>` that upserts into its own
table, and `contract! { replicates: [TaskCreated], }`.

A module added to a running product has missed the history, so the producer
implements `Snapshots<TaskCreated>` (its current truth as a
`Vec<Snapshot<TaskCreated>>`) and adds `snapshot: TaskCreated` to its
`contract!`. The first time a replica edge boots on a database, the host
feeds it the snapshot, then live events. The two can overlap: `fold` must be
idempotent.

Each item names its org: `Snapshot::for_org(org, ev)` is delivered bound to
that org, like a live event, so the replica can be an org table (listed in
`org_tables`). `Snapshot::global(ev)`, or `ev.into()`, is delivered unbound.

## Optional wiring

A consumer that can live without the event marks the edge in its contract:
`contract! { consumes: [optional TaskCreated], }` (the same in
`replicates:`). The product may then omit the producer, and the dependent
feature stands down declaratively: routes behind
`.route_layer(omale::requires_producer::<TaskCreated>())` answer
`404 {"error":"unwired","missing":[...]}`; the same requirement on
`Requirements` drops nav entries and widgets from `/manifest.json`, and on a
`Schedule` leaves it unregistered. In `Module::requires` it covers the whole
module, schedules included. `mc.wired::<TaskCreated>()` answers for anything
else, fixed for the life of the process.

Events produced outside the product are declared so required consumers still
validate: `Host::external("crm", &["contact.updated"])`.

## Record trust

Records that decide who may do what declare `const TRUST: Trust` on the type:
`Trust::Authorities` (only from `Host::authorities([...])`, e.g. `omale::Grant`),
`Trust::Directory` (only from `Host::directory(...)`, e.g.
`omale::MembershipChanged`) or `Trust::Any` (the default). The host checks the
producer recorded on the envelope, never a payload field, on live delivery and
snapshot bootstrap. Two types sharing a subject with different trust fail the
boot.

## Changing an event

Additive changes (a new field with `#[serde(default)]`) keep the version. A
breaking change bumps `const SCHEMA_VERSION: u16` and implements
`fn upcast(from, payload)` to rewrite older JSON, so rows already in outboxes
and dead-letter tables still decode. A bump without `upcast` dead-letters old
events with a named error; a payload newer than the binary is refused. Guard
shapes with [schema snapshots](testing.md#testing-event-versions).

## NATS

By default delivery is in-process: the instance holding a module's relay
lease delivers to consumers in its own process. To split one product across
deployments, enable the `nats` feature, add `.nats("nats://nats:4222")` to the
host, and run each deployment with its slice (`--modules=tasks`, or
`OMALE_MODULES=tasks`). The relay retires an outbox row only once JetStream
has it; each slice has a durable consumer per subject and catches up after
downtime. A selection that splits a required edge refuses to boot without
NATS. The receiver derives the producer from the wire subject, so restrict
each instance to publishing under its own prefixes:
`my-product op host nats-permissions` prints the stanza.
