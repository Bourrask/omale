# Operations

This page is for running an omale product in production. It covers backups,
restores, credentials, failover, connections and upgrades. The settings and ops
it names are listed in [Deploying](deploying.md).

## Backup

Everything lives in one database. That includes module schemas, outboxes and
inboxes, dead letters, the deployment id and stored module passwords. Back it up
with `pg_dump`, run as the owner role:

```sh
PGOPTIONS='-c omale.org=*' pg_dump --enable-row-security -Fc -f backup.dump "$OMALE_DATABASE_URL"
```

Org tables use row-level security, which hides rows that belong to another
[org](concepts.md#org). The owner is subject to it too. A plain `pg_dump` by the
owner therefore stops with
`query would be affected by row-level security policy`. The two options above
let it read every org's rows.

The dump holds no roles, and needs none. Every boot and every `op host migrate`
creates the module roles, sets their passwords and grants their schemas again.
`OMALE_CREDENTIAL_KEY` does not need to travel with the backup either. Without a
key, though, the dump contains the module passwords
(`omale.module_credentials`), so protect it like a secret.

## Restore

1. On a new cluster, create the owner role (`LOGIN CREATEROLE`). Create an empty
   database owned by it, **under the same name** as before. Module role names
   are derived from the database name.
2. Restore as the owner. `--no-privileges` skips grants to roles that do not
   exist yet.
   ```sh
   pg_restore --no-privileges -d "$OMALE_DATABASE_URL" backup.dump
   ```
3. Run `my-product op host migrate` once. It recreates the module roles,
   passwords and grants.
4. Start the instances. Events still in the outboxes at backup time are
   delivered now. Consumers skip the ones their restored inbox already holds.

## Credentials

**Module roles.** Run `my-product op host rotate-credentials module=<id>`, then
restart every instance. A running instance keeps its open connections but cannot
open new ones. The op is refused when `OMALE_CREDENTIAL_KEY` is set.

**The credential key.** Passwords are derived from the key, the database name
and the role. To change the key, restart all instances together. The first one
to boot sets every module role to its new password. Instances still on the old
key fail on their next new connection. Switching between stored and derived
passwords works the same way.

**The owner.** The owner connection (`OMALE_DATABASE_URL`) creates schemas and
roles, runs migrations and backs the host's own work. To rotate it:

1. `ALTER ROLE <owner> PASSWORD '<new>'`, as the owner or a superuser.
2. Update `OMALE_DATABASE_URL` in the instances' secret.
3. Restart every instance right away. Until then each keeps its open owner
   connections but cannot open new ones. Idle ones close after 10 minutes.

Module roles are not affected.

## Failover

Each module's outbox has one [relay](concepts.md#relay) instance at a time. It
holds a lease, which it renews every third of `[host] relay_lease_seconds`
(default 30). Other instances check the lease at the same interval.

- On a graceful stop (SIGTERM) the leader releases its lease. Another instance
  takes over at its next check, within 10 s by default.
- On a crash the lease must run out first. Takeover comes within the lease plus
  one check, about 40 s by default.

No event is lost meanwhile. Events wait in the outboxes. A shorter lease means
faster takeover but more renewals. A leader cut off from the database for longer
than the lease loses it, and its next relay pass is refused. This is called
fencing.

## Connections

Each instance opens at most `host_pool_size + module_pool_size × modules`
connections, counting the modules in its slice (`OMALE_MODULES`). An `op` run
opens at most as many. With the defaults (10 and 5) and 6 modules that is 40 per
instance. Three instances plus a migrate job need 160, above Postgres' default
`max_connections` of 100. Raise `max_connections` or lower the pool sizes in
`[host]`.

## Upgrades

Each module's migrations run at boot under their own lock; instances that
start together run each migration once. To keep migrations out of the rollout,
run `my-product op host migrate` as a pre-upgrade job. In the chart that is an
[`ops` entry](../charts/omale/README.md#ops) with `hook: pre-upgrade`. It
migrates and exits without taking any relay lease.

During a rolling upgrade, old instances keep running on the new schema. Each
release's migrations must therefore stay compatible with the previous release.

You can roll the binary back. The previous release boots on a schema with newer
migrations and logs a warning. This works as long as all of its own migrations
are applied and every unknown one is newer than its latest. Any other mismatch
stops the boot.

An old binary also refuses events staged at a newer `SCHEMA_VERSION`. They
become dead letters. Once the new version runs again,
`op host dlq replay module=<consumer>` delivers them.

## Details: rows you must not delete

Never delete rows by hand from these tables:

- `_omale_inbox`. It records which events a module already handled; without its
  rows a redelivered event would run twice.
- `_omale_declared`, `_sqlx_migrations`, and anything in the `omale` schema.

Dead letters go through `op host dlq`. The one manual cleanup is under
[`RelaySource::Log`](events-in-depth.md#relay-source), where outbox tables grow
without bound. Rows at or below the module's `omale.relay_checkpoint` seq are
already published. Delete them on your own schedule.
