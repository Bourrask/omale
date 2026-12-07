# Concepts

The words the other pages use, each in a few sentences. Read this page once
before the guides.

## Host

The host is your product's `main`. It lists the modules, checks at boot that
they fit together, and serves them as one binary. It is the only code that knows
every module exists.

```
  omale::Host::new()
      .module(Tasks)      ┐
      .module(Stats)      ├─ one binary, one Postgres
      .module(Members)    ┘
      .entitlement(Open)  ── the feature gate, see below
      .run()
```

## Module

A module is one part of the product: its tables, its HTTP routes, its config
section and its commands. Each module gets its own Postgres schema and its own
database role, and that role has no privileges on another module's schema.

## Event

An event is a small typed record a module publishes when something happened,
such as `TaskCreated`. Other modules react to it in their own code. This is the
only way modules work together: no module calls another or reads its tables.

## Producer and consumer

The producer is the module that emits an event. A consumer is a module that
handles it. A module can be both, and one event can have many consumers.

## Envelope

The envelope is the metadata the host wraps around every event. It holds the
event id, the producing module, the org the producing transaction was bound to,
and the actor (the subject whose request caused the event). The host fills it
in; a module cannot forge it.

## Outbox and inbox

The outbox is a table in the producer's schema. The producer writes its change
and the event to it in one transaction. The inbox is a table in the consumer's
schema that records which events it has handled; a redelivered event is
skipped. The consumer's change and its inbox row also commit together.

```
  producer transaction          consumer transaction
  ┌────────────────────┐        ┌────────────────────┐
  │ INSERT INTO tasks  │        │ UPDATE counts      │
  │ INSERT INTO outbox │        │ INSERT INTO inbox  │
  └────────────────────┘        └────────────────────┘
```

## Relay

The relay is the background loop that moves events from outboxes to consumers.
It runs on one instance per module at a time (it holds a lease), publishes in
order, and stops at a failure instead of skipping ahead. A handler that keeps
failing has its event set aside in a dead-letter table, where an operator can
inspect and replay it.

## Replica

A replica is a module's local copy of another module's data, kept in its own
schema. It is built from the producer's events. The first time it starts, it
also receives a snapshot of the producer's current data. The module then reads
its own tables instead of asking the producer.

## Org

An org is a tenant: a customer account that owns its own data. Routes wrapped in
`org_scoped` live under `/orgs/{org_id}/...` and refuse anyone who is not a
member before your handler runs. Tables a module marks as org tables get
Postgres row-level security: a query only sees rows of the org the
transaction is bound to.

## Subject

The subject is the caller's identity: the user or service making the request. An
authenticator, such as a login proxy, turns the request's credentials into a
subject before any route runs.

## Directory

The directory is the module that says who belongs to which org, and with which
role. You name it with `Host::directory(...)`. The host believes membership
events only from it; no other module can add members.

## Feature gate

The feature gate decides, per request, whether the caller may use a feature (a
rollout flag, a licence add-on, a plan tier). Modules declare the features their
routes need, and the host checks them. A host cannot start until you pick a
gate, even if that choice is `omale::Open` (no gate).

## Provider

A provider is an entitlement source the host asks on each feature check: a
licence file, a kill switch, a plan table. It answers allow, cap, deny or no
opinion. The host always runs a built-in provider that reads grants.

## Authority

An authority is a module allowed to issue grants. A grant is an event that
unlocks features for an org, a user or the whole deployment. You name
authorities with `Host::authorities([...])`, and the host ignores grants from
any other module.

## Operator

An operator is a member of the staff running the deployment, not a customer.
Operator routes and pages are served on a second port, the operator listener,
which can sit behind a stricter proxy than the product. The app listener,
which customers reach, never serves them.

## Declared resources

Some resources operators usually make in a UI (labels, templates, lists) can
also be written in config files and kept in git. The module applies them through
its own code and emits its normal events. Its API refuses to edit them,
and its UI marks them "Managed by config".

## Ops

An op is a command a module offers, run from the same binary:
`my-product op tasks purge-done org=acme`. It uses the same database and config
as a serving instance but starts no relay and never disturbs one that is
running. The host has its own ops too, for example to replay dead letters.

## Schedule

A schedule is a recurring job a module declares, by cron expression or fixed
interval. Each firing runs once across all instances of the product. If its
instance dies mid-run, the run restarts on another one.
