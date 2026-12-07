# Gating

This page shows how to lock a route behind a feature and how a feature gets
unlocked for an org. You need it for plan tiers, paid add-ons, licence files and
rollout flags. See [feature gate](concepts.md#feature-gate) for the idea in
short.

## The gate posture

`Host::run()` only exists once `.entitlement(...)` has been called. An
ungated product passes `omale::Open`, which abstains on every check, so each
requirement falls back to its own `when_unclaimed`. A product that sells
features passes its [provider](#providers) instead; grants from its processor
modules count on top of it.

- `omale::Open` for a product without rules of its own. It has no opinion on any
  feature. Grants from [authorities](concepts.md#authority) still count on top
  of it.
- Your own [provider](concepts.md#provider), for rules such as a licence file
  ([Providers](#providers)).

## Require a feature

| Setting | Meaning |
| --- | --- |
| `when_unclaimed(Access::Full)` | the default: no provider has an opinion, so allow. An `Open` product is visibly ungated. |
| `when_unclaimed(Access::None)` | a paid feature: never free by accident. |
| `when_denied(Availability::ReadOnly)` | when denied, still let `GET`/`HEAD`/`OPTIONS` through. |
| `when_denied(Availability::Degraded)` | when denied, let everything through; the module reads its limits and degrades itself. |

Who is checked depends on the route:

- On an org route (`org_scoped`), the org's grants count if the caller holds a
  seat there (a live membership whose role is not seatless), plus the caller's
  own grants. `Host::seatless_roles(["billing"])` names roles that belong to
  an org without using its features.
- On any other route, the caller's own grants, or a seat in any org entitled
  to the feature.

Operators pass every feature check. Modules listed in `Host::essential([...])`
are never gated.

## Grants

Features are granted by events. A processor module (payments, licence
import, trials) emits `omale::Grant`, and the built-in grants provider,
always composed ahead of the product's own, allows the feature from then on:

```rust
pub async fn activate_plan(mc: &ModuleCtx<Billing>, org: &str) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    // Record the subscription in your own tables here, in the same transaction.
    enqueue(
        &mut tx,
        &Grant {
            subject: GrantSubject::Org(OrgId(org.into())),
            features: ["reports.premium".to_string()].into_iter().collect(),
            limits: [("tasks.max".to_string(), 500)].into_iter().collect(),
            valid_until: None,
            source: "billing".into(),
        },
    )
    .await?;
    tx.commit().await
}
```

- `Grant` is believed only from modules listed in `.processors(["billing"])`
  ([record trust](events.md#record-trust)).
- A grant is the current truth for its source and subject (`Deployment`,
  `Subject(..)` or `Org(..)`): emitting again replaces it, a grant with no
  features revokes, `valid_until` ends it.
- Enforcement reads local state. A payment service being down never blocks a
  request.
- `limits` are quotas the gate does not interpret. A module that enforces
  them keeps a copy with `omale::replicas::grants` (`provision`, `fold`,
  `granted_limit`), as in
  [`crates/omale-conformance/src/grants.rs`](../crates/omale-conformance/src/grants.rs).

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
