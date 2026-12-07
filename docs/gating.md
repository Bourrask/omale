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

and pass it as `.entitlement(Licence { expired: false })`. A verdict is
`Allow(level)`, `Cap(level)` (a ceiling), `Deny(reason)` (a veto) or
`Abstain`. Any `Deny` denies; otherwise the most permissive `Allow`, bounded
by the most restrictive `Cap`; with no `Allow`, `when_unclaimed` applies,
still capped. `Providers::new().push(a).push(b)` combines several the same
way.

## Nav, widgets, schedules and wiring

`nav_requires`, `Nav::requires` and `Widget::requires` take the same
`Requirements`; `/manifest.json` then shows refused entries as `locked`. This
is display only: always pair it with the `requires` layer on the routes
behind it.

`Requirements::requires_producer::<E>()` stands a feature down when the
product composes no producer of `E` ([optional wiring](events.md#optional-wiring)).
It is checked before entitlement and for everyone, operators and essential
modules included, and chains with a feature:
`Requirements::feature("reports.premium").requires_producer::<TaskCreated>()`.
Unwired, routes answer `404 {"error":"unwired",...}` and nav entries and
widgets drop out of the manifest. Schedules have no caller, so they take only
the wiring requirement.

## Glossary

| Name | What it is |
| --- | --- |
| `Ungated` | The `Host` builder's state before `.entitlement(...)`: no `run()` yet. A type, not a posture. |
| `Open` | A posture: the provider that abstains on every check, passed as `.entitlement(Open)`. |
| `Verdict` | A provider's answer to one check: `Allow(Level)`, `Cap(Level)`, `Deny(reason)` or `Abstain`. Met when implementing `Entitlement`. |
| `Level` | What a provider can allow or cap: `ReadOnly` or `Full`. No "none": that is `Abstain` or `Deny`. |
| `Access` | The resolved access for a request: `None`, `ReadOnly` or `Full`. Met in `when_unclaimed`. |
| `Availability` | What a route does once access resolves to `None`: `Refuse`, `ReadOnly` or `Degraded`. Met in `when_denied`. |
| `Grant` | The event an authority emits to grant features (and limits) to a subject. |
| `GrantSubject` | Who a grant is for: `Deployment`, `Subject(..)` or `Org(..)`. |
| `GrantScope` | A `GrantSubject` as a `(kind, id)` storage key, from `GrantSubject::scope()`; used when keeping a grants replica. |
| `essential` | `Host::essential([...])`: modules whose feature requirements are never checked. Wiring requirements still apply. |
| `authorities` | `Host::authorities([...])`: the only modules whose `Grant`s are believed. |
| `grantless_roles` | `Host::grantless_roles([...])`: member roles that don't receive their org's grants. |
