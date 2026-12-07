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

The same event serves other authorities: a `rollout` module granting a flag
to the whole deployment (`GrantSubject::Deployment`), a licence import
granting what a signed file lists, a billing module granting a plan's
features when a payment clears.

- `Grant` is believed only from modules listed in `.authorities(["admin"])`
  ([record trust](events.md#record-trust)).
- A grant is the current truth for its source and subject (`Deployment`,
  `Subject(..)` or `Org(..)`): emitting again replaces it, a grant with no
  features revokes, `valid_until` ends it.
- Enforcement reads local state. The issuing system being down never blocks
  a request.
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
