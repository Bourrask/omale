# omale chart

This chart deploys one omale product binary on Kubernetes 1.30 or later. It sets
only the variables the framework reads ([below](#the-runtime-contract)). The
product brings its image, its module settings and its secrets.

```sh
helm install acme charts/omale \
  --set image.repository=registry.example.com/acme/app --set image.tag=1.4.2 \
  --set database.existingSecret.name=pgsql-acme-app
```

The chart has **no database**. Point it at a CNPG cluster or a managed Postgres.

## What it renders

Each instance (one by default) gets a Deployment with probes on `/health/live`
and `/health/ready`. It also gets a Service `<name>` for the app listener and a
Service `<name>-operator` for the [operator](../../docs/concepts.md#operator)
listener (operator pages and `/metrics`). A PodDisruptionBudget and an
autoscaler follow when more than one pod can run.

Once per release, each one opt-in: the app Ingress, an operator Ingress, the
config ConfigMap, a NetworkPolicy, a ServiceMonitor, a PrometheusRule, a Grafana
dashboard ConfigMap, and op Jobs.

## The runtime contract

| The binary reads                    | The chart sets it from                                                                                                |
| ----------------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| `OMALE_ADDR`, `OMALE_OPERATOR_ADDR` | `ports.app`, `ports.operator` (`operator.enabled`)                                                                    |
| `OMALE_DATABASE_URL`                | `database.existingSecret` (key `uri`, what CNPG's `<cluster>-app` Secret holds) or `database.url`                     |
| `OMALE_CONFIG_DIR`                  | `config`: every `*.toml` of the ConfigMap, name order                                                                 |
| `OMALE_CONFIG_FILE`                 | `config` with `mode: file`: the ConfigMap's `00-values.toml` only; `OMALE_CONFIG_DIR` stays the image's               |
| `OMALE_MODULES`                     | `modules`, or each entry of `instances`                                                                               |
| `OMALE_METRICS_TOKEN`               | `metrics.token.existingSecret`                                                                                        |
| `OMALE_CREDENTIAL_KEY`              | `credentialKey.existingSecret`                                                                                        |
| `OMALE_CFG_<MODULE>__<KEY>`         | `secretEnv`, `envFrom`, `env`; env beats the TOML files                                                               |
| `OMALE_AUTH*`                       | `env`, required (`OMALE_AUTH=proxy`) unless the binary fixes its own authenticator (setting one is then a boot error) |

[docs/deploying.md](../../docs/deploying.md) explains each variable.

The database user is the owner connection. It needs `CREATEROLE` and ownership
of the database, not superuser. With CNPG, that is a `bootstrap.initdb.owner`
given `CREATEROLE` through `managed.roles`. With a managed service, it is the
main user.

Pods run as uid 65534 with a read-only root filesystem (`/tmp` is an emptyDir),
no capabilities and no service-account token.

## Configuration

Put module settings in TOML and secrets in env:

```yaml
config:
  settings: # → 00-values.toml via toToml
    reports:
      schedules:
        weekly: "0 7 * * MON"
  files: # raw files, read after 00-values.toml
    10-declared.toml: |
      [tasks.declared.label.urgent]
      color = "red"
secretEnv:
  OMALE_CFG_MAILER__API_KEY: { name: acme-mailer, key: api_key }
envFrom:
  - secretRef: { name: acme-config } # keys named OMALE_CFG_…
```

- Helm reads numbers as floats. `settings` writes whole numbers as TOML integers
  (`page_size = 50`, not `50.0`). Float settings accept those too.
- If the image ships its own config dir (`ENV OMALE_CONFIG_DIR=…`), set
  `config.mode: file`. The chart then sets only `OMALE_CONFIG_FILE`, and both
  load: the file, then the image's directory, then env. Keep settings out of the
  image's directory.
- A changed ConfigMap or chart-managed Secret restarts the pods. Secrets
  referenced by name belong to the cluster. `secret.create` is for dev and test
  only.

## Examples

`ci/` holds complete values files. They are also the chart-testing inputs.

[`single-values.yaml`](ci/single-values.yaml) is one instance with Ingress, TLS,
config, alerts, a dashboard, a NetworkPolicy and a `migrate` op.
[`split-values.yaml`](ci/split-values.yaml) and
[`operator-proxy-values.yaml`](ci/operator-proxy-values.yaml) show the two
setups below.

**Split deployments.** Each entry of `instances` (`name`, `modules`, `routes`)
becomes a Deployment `<release>-<name>` with its own Services. Per-instance keys
(`replicaCount`, `resources`, `autoscaling`, `podDisruptionBudget`, scheduling,
pod labels and annotations) override the top-level ones, and `env` is appended.
`routes` maps Ingress paths to the instance. Modules mount under `/<module-id>`.
If a slice splits a required produce/consume edge, it refuses to boot unless the
binary uses NATS.

**Operator listener.** The product Ingress never routes it. Reach it with
`kubectl port-forward svc/<release>-operator 8081`. Or give it its own host with
`operatorIngress` behind an auth proxy, with `OMALE_AUTH=proxy` and its header
variables in `env`. `/metrics` stays off that Ingress
(`operatorIngress.blockedPaths`). When the binary trusts forwarded identity
headers, only the proxy may reach the pods. Enable `networkPolicy` so only the
ingress controller gets through, or set `OMALE_AUTH_TRUSTED_PEERS` or
`OMALE_AUTH_PROXY_SECRET`.

**Internal endpoints**, such as a webhook a sibling service posts to. List the
path in `ingress.blockedPaths`, so the Ingress answers it with 503. Admit the
caller with `networkPolicy.app.internalCallers`. NetworkPolicy works at L4 and
only adds access. It admits a peer to the whole port, and narrows nothing if
another policy already admits that peer. Keep the path's own secret, and pair
this with a namespace default deny.

### Ops

```yaml
ops:
  - name: migrate
    module: host # built-ins: host migrate | run-schedule | rotate-credentials …
    op: migrate
    hook: pre-upgrade # Helm hook; Argo CD maps it to PreSync
  - name: weekly-now
    module: host
    op: run-schedule
    args: { module: reports, name: weekly }
```

Each entry is a Job running `<entrypoint> op <module> <op> [k=v…]`
([ops](../../docs/concepts.md#ops)) with the server's image, env and config. Set
`command` when the binary is not the entrypoint, and `instance` to use an
instance's module slice. A Job is safe beside live pods.

- A plain Job (`hook: ""`) cannot be changed. Delete it before running it again.
- Avoid `pre-install` hooks for anything that reads the chart's ConfigMap. It
  does not exist yet at that point.

### Metrics, alerts, dashboard

`metrics.serviceMonitor` scrapes `/metrics` on every operator Service, with the
token Secret. `metrics.prometheusRule` alerts on database down, dead letters,
relay lag (`outboxLagSeconds`), and failing or stuck schedules, plus your
`extraRules`. Relay lag is the age of the oldest event not yet published.
`dashboards` ships [`dashboards/omale.json`](dashboards/omale.json) as a
ConfigMap for a Grafana sidecar (`grafana_dashboard: "1"`).

## Values

| Key                                                                             | Default                                           | Description                                                                                                                                                                                 |
| ------------------------------------------------------------------------------- | ------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `image.repository`                                                              | `""`                                              | Product image. Required.                                                                                                                                                                    |
| `image.tag`                                                                     | chart `appVersion`                                | Product release tag.                                                                                                                                                                        |
| `image.digest`                                                                  | `""`                                              | `sha256:…`; wins over `tag`.                                                                                                                                                                |
| `image.pullPolicy`                                                              | `IfNotPresent`                                    |                                                                                                                                                                                             |
| `imagePullSecrets`                                                              | `[]`                                              |                                                                                                                                                                                             |
| `command` / `args`                                                              | `[]`                                              | Container command/args; empty uses the image entrypoint. Op Jobs reuse `command`.                                                                                                           |
| `ports.app` / `ports.operator`                                                  | `8080` / `8081`                                   | Listener ports in the pod.                                                                                                                                                                  |
| `modules`                                                                       | `[]`                                              | `OMALE_MODULES` of the single instance; empty = all registered.                                                                                                                             |
| `routes`                                                                        | `["/"]`                                           | App Ingress paths of the single instance.                                                                                                                                                   |
| `instances`                                                                     | `[]`                                              | Split deployments: `name`, `modules` (required), `routes`, `env` + per-instance overrides.                                                                                                  |
| `replicaCount`                                                                  | `1`                                               |                                                                                                                                                                                             |
| `database.existingSecret.name` / `.key`                                         | `""` / `uri`                                      | Secret holding `OMALE_DATABASE_URL`.                                                                                                                                                        |
| `database.url`                                                                  | `""`                                              | Plain URL (dev/test).                                                                                                                                                                       |
| `credentialKey.existingSecret`                                                  | unset                                             | `OMALE_CREDENTIAL_KEY` (derived module-role passwords).                                                                                                                                     |
| `secretEnv`                                                                     | `{}`                                              | `ENV_NAME: {name, key, optional?}` from Secrets.                                                                                                                                            |
| `envFrom`                                                                       | `[]`                                              | Whole Secrets/ConfigMaps as env.                                                                                                                                                            |
| `env`                                                                           | `[]`                                              | Plain env, after the chart's own.                                                                                                                                                           |
| `secret.create` / `.stringData`                                                 | `false` / `{}`                                    | Chart-managed Secret as envFrom (dev/test only).                                                                                                                                            |
| `config.enabled`                                                                | `true`                                            | Mount a config dir and set `OMALE_CONFIG_DIR`.                                                                                                                                              |
| `config.mountPath`                                                              | `/etc/omale/config.d`                             |                                                                                                                                                                                             |
| `config.mode`                                                                   | `dir`                                             | `dir`: `OMALE_CONFIG_DIR`. `file`: `OMALE_CONFIG_FILE` (`settings` only), for an image shipping its own config dir.                                                                         |
| `config.settings`                                                               | `{}`                                              | Rendered with `toToml` into `00-values.toml`.                                                                                                                                               |
| `config.files`                                                                  | `{}`                                              | Raw `*.toml` files by name.                                                                                                                                                                 |
| `config.existingConfigMap`                                                      | `""`                                              | Mount this ConfigMap instead.                                                                                                                                                               |
| `operator.enabled`                                                              | `true`                                            | Serve the operator listener (and `/metrics`).                                                                                                                                               |
| `service.type` / `.port` / `.annotations`                                       | `ClusterIP` / `8080` / `{}`                       | App Service.                                                                                                                                                                                |
| `operatorService.type` / `.port` / `.annotations`                               | `ClusterIP` / `8081` / `{}`                       | Operator Service.                                                                                                                                                                           |
| `ingress.enabled`                                                               | `false`                                           | Product Ingress (app Services only).                                                                                                                                                        |
| `ingress.className` / `.annotations` / `.hosts` / `.tls`                        |                                                   |                                                                                                                                                                                             |
| `ingress.blockedPaths`                                                          | `[]`                                              | Paths answered 503 at the Ingress (internal endpoints).                                                                                                                                     |
| `operatorIngress.enabled`                                                       | `false`                                           | Operator listener on its own Ingress.                                                                                                                                                       |
| `operatorIngress.instance`                                                      | `""`                                              | Target instance (default the first).                                                                                                                                                        |
| `operatorIngress.className` / `.annotations` / `.hosts` / `.tls`                |                                                   |                                                                                                                                                                                             |
| `operatorIngress.blockedPaths`                                                  | `["/metrics"]`                                    |                                                                                                                                                                                             |
| `serviceAccount.create` / `.name` / `.annotations`                              | `true` / `""` / `{}`                              |                                                                                                                                                                                             |
| `serviceAccount.automountServiceAccountToken`                                   | `false`                                           |                                                                                                                                                                                             |
| `podAnnotations` / `podLabels`                                                  | `{}`                                              |                                                                                                                                                                                             |
| `podSecurityContext`                                                            | non-root 65534, RuntimeDefault seccomp            |                                                                                                                                                                                             |
| `securityContext`                                                               | read-only root, no privilege escalation, drop ALL |                                                                                                                                                                                             |
| `resources`                                                                     | 50m / 64Mi requests, 512Mi limit                  |                                                                                                                                                                                             |
| `probes.startup` / `.liveness` / `.readiness`                                   | `/health/live`, `/health/live`, `/health/ready`   | Startup allows 5 min for migrations.                                                                                                                                                        |
| `terminationGracePeriodSeconds`                                                 | `30`                                              |                                                                                                                                                                                             |
| `autoscaling.enabled`                                                           | `false`                                           | HPA; `minReplicas` 2, `maxReplicas` 5, CPU 75%, memory off.                                                                                                                                 |
| `podDisruptionBudget.enabled` / `.minAvailable` / `.maxUnavailable`             | `true` / `1` / `""`                               | Rendered only when more than one pod runs.                                                                                                                                                  |
| `nodeSelector` / `tolerations` / `affinity` / `topologySpreadConstraints`       | empty                                             |                                                                                                                                                                                             |
| `extraVolumes` / `extraVolumeMounts`                                            | `[]`                                              | e.g. a key file from a Secret.                                                                                                                                                              |
| `metrics.token.existingSecret`                                                  | unset                                             | `OMALE_METRICS_TOKEN`. Without it `/metrics` answers anyone reaching the operator port.                                                                                                     |
| `metrics.serviceMonitor.enabled`                                                | `false`                                           | Needs the Prometheus-operator CRDs (or a compatible operator).                                                                                                                              |
| `metrics.serviceMonitor.namespace` / `.labels` / `.interval` / `.scrapeTimeout` | `""` / `{}` / `30s` / `10s`                       |                                                                                                                                                                                             |
| `metrics.serviceMonitor.tokenField`                                             | `authorization`                                   | or `bearerTokenSecret`.                                                                                                                                                                     |
| `metrics.prometheusRule.enabled`                                                | `false`                                           |                                                                                                                                                                                             |
| `metrics.prometheusRule.namespace` / `.labels`                                  | `""` / `{}`                                       |                                                                                                                                                                                             |
| `metrics.prometheusRule.defaultRules` / `.outboxLagSeconds` / `.extraRules`     | `true` / `300` / `[]`                             |                                                                                                                                                                                             |
| `dashboards.enabled`                                                            | `false`                                           | Grafana dashboard ConfigMap.                                                                                                                                                                |
| `dashboards.namespace` / `.labels` / `.annotations`                             | `""` / `grafana_dashboard: "1"` / `{}`            |                                                                                                                                                                                             |
| `dashboards.uid` / `.title`                                                     | release full name                                 |                                                                                                                                                                                             |
| `networkPolicy.enabled`                                                         | `false`                                           |                                                                                                                                                                                             |
| `networkPolicy.app.from`                                                        | ingress-nginx namespace                           | Peers on the app port.                                                                                                                                                                      |
| `networkPolicy.app.internalCallers`                                             | `[]`                                              | Extra peers on the app port (internal endpoints).                                                                                                                                           |
| `networkPolicy.operator.from`                                                   | `[]`                                              | Peers on the operator port (scraper, auth proxy's ingress).                                                                                                                                 |
| `networkPolicy.egress.enabled` / `.to`                                          | `false` / `[]`                                    | When on: DNS + `to` only.                                                                                                                                                                   |
| `ops`                                                                           | `[]`                                              | Op Jobs: `name`, `module`, `op`, `args`, `instance`, `hook`, `hookWeight`, `hookDeletePolicy`, `backoffLimit` (1), `activeDeadlineSeconds`, `ttlSecondsAfterFinished` (86400), `resources`. |

`values.schema.json` types all of it and rejects unknown keys.

## Tests

```sh
just chart-lint     # helm lint (every ci/ values file) + kubeconform --strict, k8s 1.30 and 1.33
just chart-test     # helm unittest (tests/)
just chart-e2e      # kind: examples/basic image, throwaway Postgres, ingress-nginx
```

`chart-e2e` (`charts/test/e2e-kind.sh`) installs the chart and checks readiness,
probes, `/metrics` auth, blocked paths, the NetworkPolicy and an op Job, then
deletes the cluster (`KEEP_CLUSTER=1` keeps it).
