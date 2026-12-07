# Deploying

An omale product is one binary. The same binary serves traffic and runs
[ops](concepts.md#ops). The environment and config files decide everything else.
This page lists what a deployment sets. [Operations](operations.md) covers
backups, credentials, failover and upgrades.

## Minimum production setup

1. A Postgres database and an owner role with `CREATEROLE` that owns the
   database. It does not need superuser.
2. `OMALE_DATABASE_URL` pointing at that database as the owner.
3. `OMALE_AUTH=proxy` behind an auth proxy, unless the binary installs its own
   authenticator. A release build refuses to boot without one.
4. `OMALE_ADDR` for the app listener. Set `OMALE_OPERATOR_ADDR` too if you want
   the [operator](concepts.md#operator) pages and `/metrics`, and keep that port
   off the public ingress.
5. `OMALE_METRICS_TOKEN`. `/metrics` then requires it as a bearer token.
6. `my-product op host migrate` as a deploy step before each rollout.
7. Settings in TOML files under `OMALE_CONFIG_DIR`, secrets in env.
8. `max_connections` in Postgres large enough for every instance (see
   [Configuration](#configuration)).

On Kubernetes, [`charts/omale`](../charts/omale/README.md) covers items 2 to 7.
The database and its `max_connections` stay yours.

## Environment

| Variable                                                    | Meaning                                                                                                                                           |
| ----------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| `OMALE_DATABASE_URL`                                        | the owner connection (required)                                                                                                                   |
| `OMALE_ADDR`                                                | app listener, default `127.0.0.1:8080`                                                                                                            |
| `OMALE_OPERATOR_ADDR`                                       | operator listener; unset, operator pages are served nowhere                                                                                       |
| `OMALE_CONFIG_FILE`                                         | one TOML config file                                                                                                                              |
| `OMALE_CONFIG_DIR`                                          | config directories, `:`-separated (`;` on Windows); every `*.toml`, in name order                                                                 |
| `OMALE_CFG_<MODULE>__<KEY>`                                 | one config value, overriding the files                                                                                                            |
| `OMALE_AUTH`                                                | `dev` or `proxy`; required in release builds unless the binary installs an authenticator ([Tenancy and auth](tenancy-and-auth.md#authenticators)) |
| `OMALE_AUTH_USER_HEADER`                                    | proxy: subject header, default `X-Forwarded-Email`, else `X-Forwarded-User`                                                                       |
| `OMALE_AUTH_GROUPS_HEADER`                                  | proxy: groups header, default `X-Forwarded-Groups` (comma-separated)                                                                              |
| `OMALE_AUTH_OPERATOR_GROUP`                                 | proxy: members of this group are operators                                                                                                        |
| `OMALE_AUTH_TRUSTED_PEERS`                                  | proxy: comma-separated CIDRs allowed to send identity headers                                                                                     |
| `OMALE_AUTH_PROXY_SECRET`, `OMALE_AUTH_PROXY_SECRET_HEADER` | proxy: shared secret, header default `X-Omale-Proxy-Secret`                                                                                       |
| `OMALE_AUTH_OPERATORS`                                      | operator subject ids, comma-separated                                                                                                             |
| `OMALE_AUTH_OPERATOR_BY_LISTENER`                           | `true`: everyone authenticated on the operator listener is an operator                                                                            |
| `OMALE_MODULES`                                             | this instance's module slice, comma-separated (`--modules=` wins)                                                                                 |
| `OMALE_METRICS_TOKEN`                                       | bearer token required on `/metrics`                                                                                                               |
| `OMALE_CREDENTIAL_KEY`                                      | derive module role passwords instead of storing them                                                                                              |
| `RUST_LOG`                                                  | log filter, default `info`; logs go to stderr                                                                                                     |
| `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_*`                     | export spans and logs over OTLP/HTTP (needs omale with `features = ["otel"]`); unset, nothing leaves the process                                  |

A builder call such as `.database_url(...)` or `.addr(...)` beats its variable.

## Configuration

Each module reads its own section, for example `[tasks]`. Later sources win, and
objects merge key by key:

1. the config struct's `Default`;
2. `.config_value(module, json)` in the binary;
3. `OMALE_CONFIG_FILE` (or `.config_file`);
4. each `OMALE_CONFIG_DIR` directory (or `.config_dirs`), its `*.toml` in name
   order;
5. `.config_toml(...)` inline;
6. `OMALE_CFG_<MODULE>__<KEY>`: module id upper-cased with `-` as `_`, `__`
   between nested keys. Values parse as JSON scalars, else strings.

A section that fails to deserialize fails the boot. Reserved keys in a module
section: `schedules` (`[tasks.schedules] purge-stale = "@every 6h"` or
`"off"`) and `declared`. Put settings in TOML (a ConfigMap mounted as
`OMALE_CONFIG_DIR`) and secrets in env.

`[host]` configures the host (env: `OMALE_CFG_HOST__<KEY>`); out-of-range
values fail the boot:

| Key | Default | Range | Meaning |
| --- | --- | --- | --- |
| `apply_declared` | `"off"` | `"off"`, `"boot"` | apply declared resources at boot (below) |
| `declared_generation` | unset | integer | the config's generation (below) |
| `relay_lease_seconds` | 30 | 3 to 3600 | a crashed relay leader is replaced within about this long; renewed every third of it |
| `host_pool_size` | 10 | 1 to 1000 | the host's connections per instance |
| `module_pool_size` | 5 | 1 to 1000 | each module's connections per instance |

Connections per instance: `host_pool_size + module_pool_size × modules`
(defaults, 6 modules: 40). Size Postgres `max_connections` for every
instance plus ops.

## Ops

`my-product op` lists every op; `my-product op <module> <name> [key=value ...]`
runs one with the serving config and wiring, but no relay and no schedule.

| Op | Does |
| --- | --- |
| `op host migrate` | provision every module and run migrations, then exit (a deploy step before the rollout) |
| `op host run-schedule module=<id> name=<schedule>` | run one schedule now; serving instances relay what it stages |
| `op host rotate-credentials module=<id>` | new stored password for a module role; restart instances after |
| `op host nats-permissions` | print the NATS user permissions this instance's slice needs |
| `op config plan\|apply\|export` | declared resources, below |

## Declared resources

Modules can expose kinds of resources operators would otherwise create in a
UI (tags, lists, templates). A deployment declares them in config files:

```toml
[shelf.declared.tag.urgent]        # module shelf, kind tag, key urgent
label = "Urgent"
color = "red"

[shelf.declared.list.inbox]
name = "Inbox"
tags = ["shelf:tag/urgent"]         # reference: "module:kind/key"
```

- They are validated at boot: an unknown kind, a refused spec or a dangling
  reference fails it, naming the file and path.
- `op config plan` diffs files against the database and provisions nothing (a
  module without a schema yet plans every resource as a creation); `apply` reconciles
  through the module's own code, so its events are emitted; `export` prints
  UI-made resources as TOML to adopt them.
- Applied resources are managed: the API refuses edits (409
  `managed_by_config`) and the UI shows them read-only. Removed from the files,
  one is orphaned (editable again) unless `prune = true`.
- `[host] apply_declared = "boot"` applies at every boot instead; it never
  deletes, and with `declared_generation` set it stands down on older files.
- Writing a kind, and the ops in detail: [Declared resources](declared.md).

## HTTP surface, metrics, tracing

Both listeners serve `/health/live` (200 while serving), `/health/ready` (200
when the database answers within 2 s, else 503) and `/health/dependencies`
outside the auth chain, and `/openapi.json`, `/docs`, `/manifest.json` and
`/_omale/me` inside it. SIGTERM shuts down gracefully and releases relay
leases. Keep the operator listener off the public ingress.

`/metrics` (operator listener) serves OpenMetrics: HTTP traffic, outbox
backlog and relay lag, dead letters, schedules, declared-resource drift,
database and process figures. A module adds its own with
`mc.metrics().counter("created", "Tasks created")`. Call
`omale::telemetry::init()` at the top of `main` and keep the guard: a request,
the events it stages and every reaction share one trace.

## Scaling, Kubernetes, images

Any number of instances can serve one database: each module's relay has one
leader at a time (a fenced lease) and each schedule slot runs once. Module
slices that split a produce/consume edge need [NATS](events.md#nats).
Under [`RelaySource::Log`](events.md#relay-source) outbox tables grow without
bound: delete rows at or below the module's `omale.relay_checkpoint` seq on
your own schedule.

[`charts/omale`](../charts/omale/README.md) deploys a product on Kubernetes.
The root `Dockerfile` builds a static musl binary into a `scratch` image
(`docker/Dockerfile` is glibc); UI crates need Node and pnpm in the build
image.

## Embedded Postgres

For desktop and standalone installs, the separate `omale-embedded-pg` project
runs a Postgres the binary owns. Pass its URL to `.database_url(...)` and stop
with `app.serve_until(fut)`.

## Details: what lives in the database

Every boot creates each module's schema and role and runs its migrations. All
steps are idempotent; replicas can start together. Module role passwords are
generated on first boot and readable by the owner only. With
`OMALE_CREDENTIAL_KEY` they are derived from the key instead: changing the
key changes every password, and all instances must restart together.

Each module gets a schema `m_<module>` (lower-cased, other characters as `_`)
and a login role `om_<hash>` that reaches only that schema. Roles are
server-wide and outlive a dropped database. Each carries the comment
`omale module role of database <database>` to name its database. Beside the
module's own tables the framework keeps `_omale_outbox`, `_omale_inbox` and
`_omale_declared` there, plus `_omale_grants` for a grants replica.

The host's own tables live in schema `omale`:

| Table                | Holds                                                |
| -------------------- | ---------------------------------------------------- |
| `deployment`         | the deployment id minted on first boot               |
| `membership`         | who belongs to which org, folded from the directory  |
| `grants`             | entitlement grants, folded from the authorities      |
| `dlq`                | dead letters with their full envelope                |
| `relay_lease`        | each module relay's leader and fencing epoch         |
| `relay_checkpoint`   | each module's last relayed outbox seq (`Log` source) |
| `replica_bootstrap`  | which replicas were bootstrapped from a snapshot     |
| `schedule_runs`      | schedule slot claims, pruned by the framework        |
| `module_credentials` | stored module role passwords                         |

You may read any of these. Change them only through ops.
[Operations](operations.md#details-rows-you-must-not-delete) lists the rows you
must never delete and the one manual cleanup.
