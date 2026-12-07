# Gating

This page shows how to lock a route behind a feature and how a feature gets
unlocked for an org. You need it for plan tiers, paid add-ons, licence files and
rollout flags. See [feature gate](concepts.md#feature-gate) for the idea in
short.

A feature can be a rollout flag, an add-on unlocked by a licence file, a
capability an admin hands to one org, or a plan tier. The mechanism is the
same: a module requires `reports.export`, and some trusted module grants it.

## Choose a gate

`Host::run()` only exists once `.entitlement(...)` has been called. You must
pick one of two:

- `omale::Open` for a product without rules of its own. It has no opinion on any
  feature. Grants from [authorities](concepts.md#authority) still count on top
  of it.
- Your own [provider](concepts.md#provider), for rules such as a licence file
  ([Providers](#providers)).

## Require a feature

Put `omale::requires(...)` as a `route_layer` on the routes to lock. A
`route_layer` covers only the routes added before it. Here the export is
gated and the list is not:

```rust
// inside `impl Module for Notes`, a module mounted at the root
fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
    let export = ApiRouter::new()
        .api_route("/notes/export", get(export_notes))
        .route_layer(requires(
            Requirements::feature("notes.export").when_unclaimed(Access::None),
        ));
    Some(org_scoped(
        ApiRouter::new()
            .api_route("/notes", get(list_notes))
            .merge(export)
            .layer(Extension(mc.clone())),
    ))
}
```

> **Warning.** Without `.when_unclaimed(Access::None)`, the feature is open. The
> default is `Access::Full`: a declared feature stays open until a grant or
> provider says otherwise.

`when_unclaimed(Access::None)` means "locked unless something grants it". To
lock a whole module instead, return the same `Requirements` from
`fn requires(&self)`. The whole module, with a test that grants the feature and
sees the 403 turn into a 200, is
[`examples/basic/tests/route_gate.rs`](../examples/basic/tests/route_gate.rs).

## Grants

An [authority](concepts.md#authority) module unlocks a feature by emitting the
`omale::Grant` [event](concepts.md#event). Here an `admin` module enables a
feature for one org when an operator switches it on:

```rust
pub async fn enable_feature(
    mc: &ModuleCtx<Admin>,
    org: &str,
    feature: &str,
) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    // Record the switch in your own tables here, in the same transaction.
    enqueue(
        &mut tx,
        &Grant {
            subject: GrantSubject::Org(OrgId(org.into())),
            features: [feature.to_string()].into_iter().collect(),
            limits: [("tasks.max".to_string(), 500)].into_iter().collect(),
            valid_until: None,
            source: "admin".into(),
        },
    )
    .await?;
    tx.commit().await
}
```

Declare the module as an authority with `.authorities(["admin"])`. The host
believes `Grant` only from authorities
([record trust](events-in-depth.md#record-trust)); no other module can unlock
features. The same event serves other cases:

- a billing module granting a plan when a payment clears;
- a licence import;
- a `rollout` module granting a flag to everyone (`GrantSubject::Deployment`).

The host keeps a local copy of every grant. The issuing system being down never
blocks a request.

## Providers

For rules that don't arrive as events, such as a signed licence file or a kill
switch, implement `Entitlement`:

```rust
pub struct Licence {
    expired: bool,
}

#[async_trait::async_trait]
impl Entitlement for Licence {
    async fn check(&self, req: &Check) -> Verdict {
        if self.expired {
            Verdict::Cap(Level::ReadOnly)
        } else if req.feature.0.starts_with("reports.") {
            Verdict::Allow(Level::Full)
        } else {
            Verdict::Abstain
        }
    }
}
```

Pass it as `.entitlement(Licence { expired: false })`. Combine several with
`Providers::new().push(a).push(b)`.

## How a request is decided

1. The route names the feature it needs.
2. The host asks the built-in grants provider, then your provider. Each answers
   allow, cap (a ceiling), deny or no opinion.
3. Any deny refuses. Otherwise the best allow wins, lowered by any cap. With no
   allow at all, `when_unclaimed` applies, still capped.

For example, a grant (allow full) and an expired licence (cap read-only) give
read-only access. The exact rule is in
[Gating in depth](gating-in-depth.md#combining-verdicts).

## What can go wrong

| Symptom                                      | Cause and fix                                                                                              |
| -------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `run()` does not exist on `Host`             | No `.entitlement(...)` yet. Pass `Open` or a provider.                                                     |
| 403 `{"error":"entitlement","reason":"..."}` | No grant or provider allows the feature for this caller.                                                   |
| A feature is open to everyone                | `when_unclaimed` defaults to `Access::Full`. Set `Access::None`.                                           |
| A `Grant` changes nothing                    | Its producer is not in `.authorities([...])`.                                                              |
| Boot fails naming an authority               | A name in `.authorities`, `.essential` or `.directory` is not composed.                                    |
| A locked nav entry's page still loads data   | `nav_requires` is display only. Add the `requires` layer to the routes.                                    |
| 404 `{"error":"unwired"}`                    | A `requires_producer` edge has no producer in this product ([optional wiring](events.md#optional-wiring)). |

## Details

**Unclaimed and denied.** `when_unclaimed` sets the access when no provider has
an opinion. Its default is `Access::Full`: under `Open` with no grants every
declared feature is open. `when_denied` sets what a route does once access resolves to none:

- `when_denied(Availability::ReadOnly)` still lets `GET`/`HEAD`/`OPTIONS`
  through.
- `when_denied(Availability::Degraded)` lets everything through. The module
  reads its limits and degrades itself.

**Whose grants count.** On an `org_scoped` route:

- the org's grants count if the caller is a live member there;
- the caller's own grants count too;
- members with a role in `Host::grantless_roles(["auditor"])` don't receive the
  org's grants.

On any other route:

- the caller's own grants count;
- so does a membership in any org entitled to the feature.

Operators pass every feature check. Modules in `Host::essential([...])` are
never gated.

**Grant rules.** A grant is the current truth for its source and subject.
Emitting again replaces it. A grant with no features revokes. `valid_until` ends
it. `limits` are quotas the gate does not interpret. A module that enforces them
keeps a copy with `omale::replicas::grants` (`provision`, `fold`,
`granted_limit`), as in
[`crates/omale-conformance/src/grants.rs`](../crates/omale-conformance/src/grants.rs).

**More.** [Gating in depth](gating-in-depth.md) covers how verdicts combine, and
gating nav entries, widgets, schedules and wiring.

### Glossary

Provider, authority and operator are in [Concepts](concepts.md).

| Name              | What it is                                                                                                        |
| ----------------- | ----------------------------------------------------------------------------------------------------------------- |
| `Ungated`         | The `Host` builder's state before `.entitlement(...)`. It has no `run()`.                                         |
| `Open`            | The provider that has no opinion on any check, passed as `.entitlement(Open)`.                                    |
| `Verdict`         | A provider's answer to one check: `Allow(Level)`, `Cap(Level)` (a ceiling), `Deny(reason)` (a veto) or `Abstain`. |
| `Level`           | What a provider can allow or cap: `ReadOnly` or `Full`. "Nothing" is `Abstain` or `Deny`.                         |
| `Access`          | The resolved access for a request: `None`, `ReadOnly` or `Full`. Set in `when_unclaimed`.                         |
| `Availability`    | What a route does once access resolves to `None`: `Refuse`, `ReadOnly` or `Degraded`. Set in `when_denied`.       |
| `Grant`           | The event an authority emits to grant features (and limits) to a subject.                                         |
| `GrantSubject`    | Who a grant is for: `Deployment`, `Subject(..)` or `Org(..)`.                                                     |
| `GrantScope`      | A `GrantSubject` as a `(kind, id)` storage key, from `GrantSubject::scope()`. Used when keeping a grants replica. |
| `essential`       | `Host::essential([...])`: modules whose feature requirements are never checked. Wiring requirements still apply.  |
| `grantless_roles` | `Host::grantless_roles([...])`: member roles that don't receive their org's grants.                               |
