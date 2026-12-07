pg_container := "omale-pg"
pg_url := "postgres://omale:omale@127.0.0.1:5433/postgres"

# Full check: lint, then the whole test suite against a fresh DB, then the
# UI side (needs Node 22 + pnpm).
default: lint lint-ui test test-ui-crates test-ui

# Start a throwaway Postgres on :5433 (idempotent).
db-up:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -z "$(docker ps -q -f name=^/{{pg_container}}$)" ]; then
      if [ -n "$(docker ps -aq -f name=^/{{pg_container}}$)" ]; then docker rm -f {{pg_container}} >/dev/null; fi
      docker run -d --name {{pg_container}} \
        -e POSTGRES_USER=omale -e POSTGRES_PASSWORD=omale \
        -p 5433:5432 postgres:16-alpine >/dev/null
    fi
    for i in $(seq 1 30); do
      if docker exec {{pg_container}} pg_isready -U omale >/dev/null 2>&1; then exit 0; fi
      sleep 0.5
    done
    echo "postgres did not become ready" >&2; exit 1

db-down:
    -docker rm -f {{pg_container}} >/dev/null 2>&1

# Drop leftover test databases (each TestApp::spawn creates a fresh one) and
# the roles they leave: module roles and test owners whose database is gone.
# A role anything still depends on (a database grant, an owned object) is
# never touched, so other databases on the server keep theirs. Module roles
# from before the provisioning comment carry no database name; for those,
# having no dependency at all is what proves the database gone. Commits
# every 1000 drops so the lock table never holds a whole sweep.
db-sweep:
    #!/usr/bin/env bash
    set -euo pipefail
    for db in $(docker exec {{pg_container}} psql -U omale -Atc \
        "SELECT datname FROM pg_database WHERE datname LIKE 'omale_test_%'" 2>/dev/null); do
      docker exec {{pg_container}} psql -U omale -c \
        "DROP DATABASE IF EXISTS \"$db\" WITH (FORCE)" >/dev/null
    done
    docker exec -i {{pg_container}} psql -U omale -v ON_ERROR_STOP=1 -q <<'SQL'
    DO $$
    DECLARE
        r record;
        n int := 0;
    BEGIN
        FOR r IN
            SELECT a.rolname FROM pg_roles a
            LEFT JOIN pg_shdescription d
                ON d.objoid = a.oid AND d.classoid = 'pg_authid'::regclass
            WHERE NOT EXISTS (
                    SELECT 1 FROM pg_shdepend s
                    WHERE s.refclassid = 'pg_authid'::regclass AND s.refobjid = a.oid)
              AND ((a.rolname ~ '^om_[0-9a-f]{16}$'
                    AND (d.description IS NULL
                         OR (d.description LIKE 'omale module role of database omale\_test\_%'
                             AND NOT EXISTS (
                                 SELECT 1 FROM pg_database
                                 WHERE 'omale module role of database ' || datname = d.description))))
                OR (a.rolname ~ '^omale_test_owner_[0-9a-f]{32}$'
                    AND NOT EXISTS (
                        SELECT 1 FROM pg_database
                        WHERE datname = 'omale_test_' || substr(a.rolname, 18))))
        LOOP
            EXECUTE format('DROP ROLE IF EXISTS %I', r.rolname);
            n := n + 1;
            IF n % 1000 = 0 THEN
                COMMIT;
            END IF;
        END LOOP;
        RAISE NOTICE 'dropped % leaked test roles', n;
    END $$;
    SQL

# The whole Rust suite (unit, integration, conformance, compile-fail), with
# default features, so no Node needed. Ephemeral DB.
test: db-up
    #!/usr/bin/env bash
    set -euo pipefail
    export OMALE_TEST_DATABASE_URL="{{pg_url}}"
    cargo test --workspace
    just db-sweep

# The crates behind feature `ui` with their UIs built (needs Node 22 + pnpm).
test-ui-crates: db-up
    #!/usr/bin/env bash
    set -euo pipefail
    export OMALE_TEST_DATABASE_URL="{{pg_url}}"
    cargo test -p omale-shell -p omale-debug -p omale-ui-build --all-features
    just db-sweep

# Just the guarantee suite: conformance tests, compile-fail, and the binaries
# that need a process of their own.
test-conformance: db-up
    OMALE_TEST_DATABASE_URL="{{pg_url}}" cargo test -p omale-conformance
    just db-sweep

# NATS transport tests: boots a throwaway JetStream-enabled nats-server
# alongside Postgres.
nats_container := "omale-nats-js"
test-nats: db-up
    #!/usr/bin/env bash
    set -euo pipefail
    if [ -z "$(docker ps -q -f name=^/{{nats_container}}$)" ]; then
      if [ -n "$(docker ps -aq -f name=^/{{nats_container}}$)" ]; then docker rm -f {{nats_container}} >/dev/null; fi
      docker run -d --name {{nats_container}} -p 4223:4222 nats:2-alpine -js >/dev/null
      sleep 1
    fi
    export OMALE_TEST_DATABASE_URL="{{pg_url}}"
    export OMALE_TEST_NATS_URL="nats://127.0.0.1:4223"
    cargo test -p omale-conformance --features nats --test nats
    just db-sweep

# Regenerate trybuild expectations after a toolchain bump.
bless: db-up
    TRYBUILD=overwrite cargo test -p omale-conformance --test compile_fail

fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

# Everything CI's rust job lints: formatting, clippy, file length. No Node.
lint: fmt-check clippy file-length

# Every feature but the UI builds (those need Node: clippy-ui), then the
# default features a product builds with.
clippy:
    cargo clippy --workspace --all-targets --features omale/otel,omale/nats,omale-conformance/nats -- -D warnings
    cargo clippy --workspace -- -D warnings

# Clippy with every feature, the UI builds included (needs Node 22 + pnpm).
clippy-ui:
    cargo clippy --workspace --all-targets --all-features -- -D warnings

file-length:
    tools/check-file-length

# Run the example server on 127.0.0.1:8080 and its operator listener on :8081,
# or wherever OMALE_ADDR / OMALE_OPERATOR_ADDR say. Its own database, recreated
# each run, so every run answers like the README.
run-example: db-up
    docker exec {{pg_container}} psql -U omale -d postgres -q \
      -c "DROP DATABASE IF EXISTS omale_example WITH (FORCE)" -c "CREATE DATABASE omale_example"
    OMALE_DATABASE_URL="postgres://omale:omale@127.0.0.1:5433/omale_example" OMALE_ADDR="${OMALE_ADDR:-127.0.0.1:8080}" OMALE_OPERATOR_ADDR="${OMALE_OPERATOR_ADDR:-127.0.0.1:8081}" cargo run -p omale-example-basic

# The same with the tasks UI in the default shell: browse http://127.0.0.1:8080
# (app) and :8081 (operator). Needs Node 22 + pnpm. `just example-grant acme`
# unlocks the Report page for acme.
run-example-ui: db-up
    docker exec {{pg_container}} psql -U omale -d postgres -q \
      -c "DROP DATABASE IF EXISTS omale_example WITH (FORCE)" -c "CREATE DATABASE omale_example"
    OMALE_DATABASE_URL="postgres://omale:omale@127.0.0.1:5433/omale_example" OMALE_ADDR="${OMALE_ADDR:-127.0.0.1:8080}" OMALE_OPERATOR_ADDR="${OMALE_OPERATOR_ADDR:-127.0.0.1:8081}" cargo run -p omale-example-basic --features ui

# Grant reports.premium to an org of the running example (an op: it writes
# the outbox, the server relays the grant).
example-grant org="acme":
    OMALE_DATABASE_URL="postgres://omale:omale@127.0.0.1:5433/omale_example" cargo run -p omale-example-basic -- op licences grant org={{org}}

# Production image of the reference server (static musl → scratch). The
# build context is this repo.
image tag="omale-example":
    docker build -f Dockerfile -t {{tag}} .

# The glibc/debian-slim variant (docker/Dockerfile).
image-debian tag="omale-example:debian":
    docker build -f docker/Dockerfile -t {{tag}} .

# psql against whatever serves :5433 (compose db or omale-pg).
psql *args:
    docker run --rm -it --network host postgres:16-alpine \
      psql "{{pg_url}}" {{args}}

# UI unit tests: every package of the pnpm workspace (pnpm-workspace.yaml).
test-ui:
    pnpm install --frozen-lockfile && pnpm test

# Structural lint of the UI sources (eslint.config.js): complexity, size, arity,
# nesting; then clippy with the UI features on.
lint-ui: clippy-ui
    pnpm install --frozen-lockfile && pnpm lint

# Helm chart recipes need helm, kubeconform, the helm-unittest plugin and kind.
chart := "charts/omale"
kubeconform_crds := "https://raw.githubusercontent.com/datreeio/CRDs-catalog/main/{{.Group}}/{{.ResourceKind}}_{{.ResourceAPIVersion}}.json"

# helm lint + kubeconform --strict of every example (ci/*.yaml), k8s 1.30 and 1.33.
chart-lint:
    #!/usr/bin/env bash
    set -euo pipefail
    for values in {{chart}}/ci/*.yaml; do
      helm lint --strict {{chart}} -f "$values"
      for k8s in 1.30.0 1.33.0; do
        helm template lint {{chart}} -f "$values" | kubeconform -strict -summary \
          -kubernetes-version "$k8s" -schema-location default \
          -schema-location '{{kubeconform_crds}}' -
      done
    done

# Template assertions (charts/omale/tests).
chart-test:
    helm unittest {{chart}}

# Real install on a throwaway kind cluster (deleted afterwards).
chart-e2e:
    charts/test/e2e-kind.sh

# Package the chart into target/chart.
chart-package:
    helm package {{chart}} -d target/chart
