# Contributing

## Prerequisites

- Rust 1.95 with rustfmt and clippy. `rust-toolchain.toml` pins it.
- Docker, for the test Postgres.
- Node 22 and pnpm (`corepack enable`) for the UI: `just`, `pnpm -r test`, and
  the crates' `ui` feature (off by default), whose `build.rs` builds the UI.
  `cargo test --workspace` runs without them. Use pnpm only, never npm.
- [`just`](https://github.com/casey/just).

## Running the checks

Tests need Postgres on `127.0.0.1:5433`, with user and password `omale`.

```sh
just          # fmt check, clippy -D warnings, the whole test suite, UI tests
just test     # starts Postgres if needed, cargo test --workspace, drops test databases
just db-up    # Postgres 16 in the container omale-pg; just db-down removes it
```

To run a single test, set the database URL:

```sh
OMALE_TEST_DATABASE_URL=postgres://omale:omale@127.0.0.1:5433/postgres \
  cargo test -p omale-conformance --test conformance -- <name>
```

Each test creates a throwaway `omale_test_*` database and drops it, with its
module roles, when done. Set `OMALE_TEST_KEEP_DB=1` to keep both for inspection.
`just db-sweep` drops what killed processes leave behind.

Other recipes:

- `just test-conformance` runs the guarantee suite only.
- `just test-nats` tests the NATS transport and starts a JetStream server.
- `just test-ui` runs the pnpm tests.
- `just chart-lint chart-test` checks the Helm chart.

## Toolchain bumps

The compile-fail expectations
(`crates/omale-conformance/tests/compile_fail/*.stderr`) depend on the exact
rustc version. After changing `rust-toolchain.toml`, run `just bless` and review
the diff. Never edit those files by hand.

## Where changes go

- A new guarantee gets a test in `omale-conformance`. Use a compile-fail case
  when the claim is "this cannot be written", an integration test otherwise.
- Changed behaviour updates the matching guide in `docs/`.
- `schemars` (0.9) and the React version are part of the public contract. Bump
  them deliberately.
