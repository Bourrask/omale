# Events in depth

This page covers the event features most modules never touch. Read
[Events](events.md) first.

## Relay source

`Host::relay_source(...)` picks how [relays](concepts.md#relay) read outboxes:

- `RelaySource::Table` (the default) deletes published rows and keeps outboxes
  small.
- `RelaySource::Log` keeps published rows and remembers its position in
  `omale.relay_checkpoint`. You get an auditable history that nothing prunes.

Log mode publishes an event only once every older open transaction has finished:
a long transaction delays publishing.

## Replicas and snapshots

A [replica](concepts.md#replica) is a module's local copy of another module's
data. Here a module keeps its own table of tasks:

1. Implement `Replicates<TaskCreated>`. Its
   `async fn fold(&self, ev, tx) -> anyhow::Result<()>` upserts the event into
   the module's own table.
2. List it with `contract! { replicates: [TaskCreated], }`.

A module added to a product later has missed the earlier events. To serve it,
the producer also hands out its current data:

1. Implement `Snapshots<TaskCreated>`, returning its current data as a
   `Vec<Snapshot<TaskCreated>>`.
2. Add `snapshot: TaskCreated` to its contract.

The first time the consumer starts on a database, it receives the producer's
current data, then live events. Some may repeat, so make the fold idempotent
(safe to apply twice).

Each snapshot item says which org it belongs to:

- `Snapshot::for_org(org, ev)` is delivered bound to that org; the replica can
  be an org table.
- `Snapshot::global(ev)` or `ev.into()` is delivered bound to no org.

## Record trust

Some events decide who may do what, such as a grant or a membership change.
Their type sets `const TRUST: Trust`, and the host then believes them only from
certain modules:

| `TRUST`                | Believed only from                                              | Example                    |
| ---------------------- | --------------------------------------------------------------- | -------------------------- |
| `Trust::Any` (default) | any producer                                                    | most events                |
| `Trust::Authorities`   | `Host::authorities([...])` ([authority](concepts.md#authority)) | `omale::Grant`             |
| `Trust::Directory`     | `Host::directory(...)` ([directory](concepts.md#directory))     | `omale::MembershipChanged` |

The host checks the producer named on the [envelope](concepts.md#envelope),
never a field in the payload. It does so for live events and snapshots alike.
Two event types on one subject with different trust fail the boot.

## NATS

By default, the instance holding a module's relay lease delivers its events
inside its own process. To split one product across several deployments, use
NATS:

1. Enable the `nats` cargo feature.
2. Add `.nats("nats://nats:4222")` to the host.
3. Tell each deployment which modules it runs, with `--modules=tasks` or
   `OMALE_MODULES=tasks`.

Without NATS, a deployment that runs a consumer but not its required producer
refuses to boot.

The server needs JetStream (`nats-server -js`). How delivery works:

- Each instance uses one stream, named by `.nats_prefix(...)` (default `omale`).
- Instances that run the same set of modules share one read position per event
  type. A deployment that was down resumes where it stopped.
- The relay counts an outbox row as published once JetStream has stored it.
- A receiver acknowledges a message after its delivery transaction commits;
  the inbox absorbs any repeat.
- JetStream drops a second publish of the same outbox row within 120 seconds. A
  dead-letter replay is a new row and gets through.
- Order holds per event type.

A receiving instance believes the producer named in the NATS subject, so allow
each instance to publish only under its own modules' subjects.
`my-product op host nats-permissions` prints the NATS authorization block for
that.
