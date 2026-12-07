# Gating in depth

This page covers the exact verdict rule and gating outside routes. Read
[Gating](gating.md) first.

## Combining verdicts

Each [provider](concepts.md#provider) answers a check with a `Verdict`. The host
combines them:

1. Any `Deny` denies.
2. Otherwise the most permissive `Allow` wins, bounded by the most restrictive
   `Cap`.
3. With no `Allow`, `when_unclaimed` applies, still capped.

The built-in grants provider always runs ahead of the product's own.

Worked examples, for a route with the default `when_unclaimed(Access::Full)`:

| Verdicts                          | Access                                       |
| --------------------------------- | -------------------------------------------- |
| `Allow(Full)` + `Cap(ReadOnly)`   | `ReadOnly`                                   |
| `Allow(ReadOnly)` + `Allow(Full)` | `Full`                                       |
| `Allow(Full)` + `Deny("expired")` | `None`                                       |
| `Cap(ReadOnly)` alone             | `ReadOnly` (the cap lowers `when_unclaimed`) |
| `Abstain` everywhere              | `Full` (`when_unclaimed`)                    |

With `when_unclaimed(Access::None)`, the last two rows give `None`.

## Nav, widgets, schedules and wiring

`nav_requires`, `Nav::requires` and `Widget::requires` take the same
`Requirements`. `/manifest.json` then shows refused entries as `locked`. This is
display only, so always put the `requires` layer on the routes behind them too.

`Requirements::requires_producer::<E>()` stands a feature down when the product
composes no producer of `E` ([optional wiring](events.md#optional-wiring)). It
chains with a feature:
`Requirements::feature("reports.premium").requires_producer::<TaskCreated>()`.
It is checked before entitlement, and for everyone: operators and essential
modules included.

- Unwired routes answer 404.
- Unwired nav entries and widgets drop out of the manifest.
- Schedules have no caller and take only the wiring requirement, their own and
  the module's.
