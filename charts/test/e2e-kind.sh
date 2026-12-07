#!/usr/bin/env bash
# End-to-end check of the omale chart on a throwaway kind cluster, with the
# reference server (examples/basic) as the product image.
#
#   charts/test/e2e-kind.sh            # builds the image, runs, deletes the cluster
#   KEEP_CLUSTER=1 charts/test/e2e-kind.sh   # keep the cluster for inspection
#
# Needs docker, kind, kubectl, helm, curl. Proves: pods ready, /health/ready
# 200 on the app Service, /metrics 200 with the token (401 without) on the
# operator Service, /metrics absent through the app Ingress and a blocked
# path answered 503 there, the NetworkPolicy keeping other namespaces off
# the app port, an op Job (`op host migrate`) completing, and a pod stopping
# promptly on SIGTERM.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
chart="$repo/charts/omale"
cluster="${CLUSTER:-omale-chart-e2e}"
image="${IMAGE:-omale-example:chart-e2e}"
ns=omale-e2e
release=basic
ingress_nginx="https://raw.githubusercontent.com/kubernetes/ingress-nginx/controller-v1.15.1/deploy/static/provider/kind/deploy.yaml"
kc=(kubectl --context "kind-$cluster")
pids=()

step() { printf '\n== %s\n' "$*"; }
fail() { printf 'FAIL: %s\n' "$*" >&2; exit 1; }
cleanup() {
  for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
  if [ -z "${KEEP_CLUSTER:-}" ]; then kind delete cluster --name "$cluster" >/dev/null 2>&1 || true; fi
}
trap cleanup EXIT

# expect <status> <curl args…>
expect() {
  local want=$1; shift
  local got
  got=$(curl -s -o /dev/null -w '%{http_code}' --max-time 10 "$@" || true)
  [ "$got" = "$want" ] || fail "curl $* → $got, expected $want"
  echo "ok  $want  $*"
}

# forward <target> <remote port> [namespace] → sets $port to a free local
# port kubectl picked (never a fixed one: something else may own it).
forward() {
  local log
  log=$(mktemp)
  "${kc[@]}" -n "${3:-$ns}" port-forward "$1" ":$2" >"$log" 2>&1 &
  pids+=($!)
  port=""
  for _ in $(seq 1 50); do
    port=$(sed -n 's/^Forwarding from 127\.0\.0\.1:\([0-9]*\).*/\1/p' "$log" | head -1)
    [ -n "$port" ] && return 0
    sleep 0.2
  done
  cat "$log" >&2
  fail "port-forward to $1 did not come up"
}

step "image $image"
if [ -z "${SKIP_BUILD:-}" ]; then
  docker build -f "$repo/Dockerfile" -t "$image" "$repo"
fi

step "kind cluster $cluster"
kind delete cluster --name "$cluster" >/dev/null 2>&1 || true
cat <<'EOF' | kind create cluster --name "$cluster" --wait 120s --config -
kind: Cluster
apiVersion: kind.x-k8s.io/v1alpha4
nodes:
  - role: control-plane
    labels:
      ingress-ready: "true"
EOF
for img in "$image" postgres:16-alpine curlimages/curl:8.11.1; do
  docker image inspect "$img" >/dev/null 2>&1 || docker pull -q "$img"
  kind load docker-image --name "$cluster" "$img" >/dev/null
done

step "ingress-nginx"
"${kc[@]}" apply -f "$ingress_nginx" >/dev/null
"${kc[@]}" -n ingress-nginx rollout status deploy/ingress-nginx-controller --timeout=300s
# admission-webhook cert jobs may already be gone (ttl); the webhook must answer
"${kc[@]}" -n ingress-nginx wait --for=condition=complete job --all --timeout=120s >/dev/null 2>&1 || true

step "throwaway Postgres + secrets (test only; the chart ships no database)"
"${kc[@]}" create namespace "$ns"
"${kc[@]}" create namespace e2e-scraper
"${kc[@]}" -n "$ns" apply -f "$here/postgres.yaml"
"${kc[@]}" -n "$ns" rollout status deploy/postgres --timeout=180s
token="e2e-$(date +%s)-token"
"${kc[@]}" -n "$ns" create secret generic pgsql-e2e-app \
  --from-literal=uri='postgres://omale:omale@postgres:5432/app'
"${kc[@]}" -n "$ns" create secret generic e2e-config \
  --from-literal=OMALE_METRICS_TOKEN="$token"

step "helm install"
repo_name="${image%:*}"
tag="${image##*:}"
helm --kube-context "kind-$cluster" -n "$ns" install "$release" "$chart" \
  -f "$here/kind-values.yaml" \
  --set image.repository="$repo_name" --set image.tag="$tag" \
  --wait --timeout 5m
"${kc[@]}" -n "$ns" get pods -o wide

step "op Job"
"${kc[@]}" -n "$ns" wait --for=condition=complete "job/$release-omale-op-migrate" --timeout=180s
oplog=$("${kc[@]}" -n "$ns" logs "job/$release-omale-op-migrate")
grep -q "migrations applied" <<<"$oplog" || fail "op host migrate did not report its migrations"
echo "ok  op host migrate completed: $(tail -1 <<<"$oplog")"

step "app Service"
forward "svc/$release-omale" 8080; app=$port
expect 200 "http://127.0.0.1:$app/health/ready"
expect 200 "http://127.0.0.1:$app/health/live"
expect 404 "http://127.0.0.1:$app/metrics"

step "operator Service"
forward "svc/$release-omale-operator" 8081; op=$port
expect 200 -H "Authorization: Bearer $token" "http://127.0.0.1:$op/metrics"
expect 401 "http://127.0.0.1:$op/metrics"
metrics=$(curl -s -H "Authorization: Bearer $token" "http://127.0.0.1:$op/metrics")
grep -q '^omale_db_up 1' <<<"$metrics" || fail "/metrics did not report omale_db_up 1"
echo "ok  omale_db_up 1"

step "app Ingress"
forward svc/ingress-nginx-controller 80 ingress-nginx; ing=$port
# The controller picks a new Ingress up asynchronously (503 until synced).
for _ in $(seq 60); do
  [ "$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 -H "Host: omale.e2e.test" "http://127.0.0.1:$ing/health/ready" || true)" = 200 ] && break
  sleep 1
done
expect 200 -H "Host: omale.e2e.test" "http://127.0.0.1:$ing/health/ready"
expect 404 -H "Host: omale.e2e.test" "http://127.0.0.1:$ing/metrics"
expect 404 -H "Host: omale.e2e.test" -H "Authorization: Bearer $token" "http://127.0.0.1:$ing/metrics"
expect 503 -H "Host: omale.e2e.test" "http://127.0.0.1:$ing/internal/hook"

step "NetworkPolicy"
incluster() { # incluster <namespace> <curl args…> → http code (000 = no connection)
  local n=$1; shift
  "${kc[@]}" -n "$n" run "probe-$RANDOM" --rm -i --restart=Never --quiet \
    --image=curlimages/curl:8.11.1 --image-pull-policy=Never -- \
    curl -s -o /dev/null -w '%{http_code}' --max-time 5 "$@" 2>/dev/null || true
}
svc="$release-omale.$ns.svc.cluster.local"
got=$(incluster e2e-scraper -H "Authorization: Bearer $token" "http://$release-omale-operator.$ns.svc.cluster.local:8081/metrics")
[ "${got: -3}" = "200" ] || fail "scraper namespace → operator /metrics: $got, expected 200"
echo "ok  scraper namespace reaches the operator port"
got=$(incluster default "http://$svc:8080/health/live")
[ "${got: -3}" != "200" ] || fail "default namespace reached the app port"
echo "ok  default namespace is kept off the app port ($got)"
got=$(incluster e2e-scraper "http://$svc:8080/health/live")
[ "${got: -3}" != "200" ] || fail "scraper namespace reached the app port"
echo "ok  scraper namespace is kept off the app port ($got)"

step "graceful shutdown"
# SIGTERM must end the pod well inside terminationGracePeriodSeconds (30 s):
# the binary drains and exits instead of waiting for SIGKILL.
pod=$("${kc[@]}" -n "$ns" get pod -l app.kubernetes.io/component=server -o jsonpath='{.items[0].metadata.name}')
start=$(date +%s)
"${kc[@]}" -n "$ns" delete pod "$pod" --wait=true --timeout=60s >/dev/null
elapsed=$(( $(date +%s) - start ))
[ "$elapsed" -lt 15 ] || fail "pod took ${elapsed}s to stop on SIGTERM"
echo "ok  pod stopped ${elapsed}s after SIGTERM"
"${kc[@]}" -n "$ns" rollout status "deploy/$release-omale" --timeout=120s >/dev/null

step "all checks passed"
