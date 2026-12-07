# Tenancy and auth

This page shows how a request gets an identity, how routes are scoped to an
[org](concepts.md#org), and how Postgres keeps each org's rows apart. The host
does all of it before your handler runs, and no module can skip it.

## Subjects and orgs

The chain turns a request into a `Subject` (an id and an operator flag), or
into nobody. The `Subject` extractor answers 401 for nobody; leave it out for
public routes. `GET /_omale/me` returns the caller's subject, operator flag
and memberships.

`org_scoped(router)` nests routes under `/orgs/{org_id}` behind the
membership guard: 401 without a subject, 403 `{"error":"not_a_member"}` for
anyone not a current member. A failed lookup is a 500, never a pass. Its proof
is `OrgScope` (`org()`, `subject()`, `role()`), a 500 outside `org_scoped`.

## Row-level security

Tables listed in `Module::org_tables` must have an `org_id` column. The host
enables row-level security on them, keyed on the org the transaction is bound
to:

| Transaction | Org tables |
| --- | --- |
| `scope.tx(&mc)` | the scope's org only |
| `mc.tx_for_org(&org)` | that org only (jobs, ops) |
| `mc.tx_cross_org()` | every org (the one spelling for it, easy to audit) |
| `mc.tx()` | raises an error |

So `SELECT title FROM tasks` without a `WHERE` returns only the caller's
org, and an insert with another org's `org_id` is refused by Postgres. Tables
not listed are not filtered. Events carry their producer's org binding to the
consumer; an event staged in an unbound transaction is delivered unbound, and
a consumer touching an org table then dead-letters.

## Memberships

The guard reads the host's own membership table, filled from
`omale::MembershipChanged` records that the host believes only from the
module declared as the directory (`Host::directory("members")`):

```rust
pub async fn add_member(
    mc: &ModuleCtx<Members>,
    org: &str,
    subject: &str,
    role: &str,
) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    // Write your own invitation or member row here, in the same transaction.
    enqueue(
        &mut tx,
        &MembershipChanged {
            subject: SubjectId(subject.into()),
            org: OrgId(org.into()),
            role: Some(Role(role.into())),
        },
    )
    .await?;
    tx.commit().await
}
```
request
  -> authenticator chain   who is calling?      401 if nobody
  -> membership guard      member of this org?  403 if not
  -> your handler          transaction bound to the org
  -> Postgres              row-level security filters by org
```

## Authenticators

An authenticator turns a request into a [`Subject`](concepts.md#subject): an id
and an operator flag. A binary normally installs none. The deployment picks one
with `OMALE_AUTH` ([variables](deploying.md#environment)):

| `OMALE_AUTH` | Authenticator              | Trusts                                                                                     |
| ------------ | -------------------------- | ------------------------------------------------------------------------------------------ |
| `dev`        | `DevAuthenticator`         | `X-Debug-Subject` (default `dev`) and `X-Debug-Operator: true`. Refused in release builds. |
| `proxy`      | `Oauth2ProxyAuthenticator` | The identity headers of oauth2-proxy or another OIDC-terminating proxy.                    |
| unset        | `dev` in debug builds      | Nothing: a release build refuses to boot.                                                  |

For anything else, implement `Authenticator`. Return `Ok(None)` to let the next
one answer. The first `Some` wins.

```rust
pub struct ApiKeys {
    keys: HashMap<String, String>,
}

#[async_trait::async_trait]
impl Authenticator for ApiKeys {
    async fn authenticate(&self, parts: &Parts) -> Result<Option<Subject>, AuthError> {
        let Some(key) = parts.headers.get("x-api-key") else {
            return Ok(None);
        };
        let key = key.to_str().map_err(|_| AuthError::Invalid("x-api-key".into()))?;
        match self.keys.get(key) {
            Some(id) => Ok(Some(Subject { id: SubjectId(id.clone()), operator: false })),
            None => Err(AuthError::Invalid("unknown api key".into())),
        }
    }
}
```

Install it with `.authenticator(ApiKeys { keys })`, repeated to chain. In a
handler, the `Subject` extractor answers 401 when nobody is calling. Leave it
out for public routes. `GET /_omale/me` returns the caller's subject, operator
flag and memberships.

## Row-level security

Wrap a router in `org_scoped(router)`. Its routes move under `/orgs/{org_id}`
and only current members reach them. The handler takes `OrgScope` (`org()`,
`subject()`, `role()`).

List your org tables in `Module::org_tables`. Each needs an `org_id` column. The
host turns on Postgres row-level security for them. Postgres then filters every
query by the org the transaction is bound to:

| Transaction           | Sees in org tables                      |
| --------------------- | --------------------------------------- |
| `scope.tx(&mc)`       | the scope's org only                    |
| `mc.tx_for_org(&org)` | that org only (jobs, ops)               |
| `mc.tx_cross_org()`   | every org (one spelling, easy to audit) |
| `mc.tx()`             | nothing: any access raises an error     |

Under `scope.tx`, `SELECT title FROM tasks` with no `WHERE` returns only the
caller's org, and Postgres refuses an insert with another org's `org_id`.
Unlisted tables are not filtered.

## Memberships

The membership guard reads the host's own table. One module, the
[directory](concepts.md#directory), fills it by emitting
`omale::MembershipChanged` (an [event](concepts.md#event)). Declare it with
`Host::directory("members")`.

```rust
pub async fn add_member(
    mc: &ModuleCtx<Members>,
    org: &str,
    subject: &str,
    role: &str,
) -> anyhow::Result<()> {
    let mut tx = mc.tx().await?;
    // Write your own invitation or member row here, in the same transaction.
    enqueue(
        &mut tx,
        &MembershipChanged {
            subject: SubjectId(subject.into()),
            org: OrgId(org.into()),
            role: Some(Role(role.into())),
        },
    )
    .await?;
    tx.commit().await
}
```

`Members` declares `Produces<MembershipChanged>` like any producer
([Events](events.md#declaring-and-producing)). `role: None` revokes. The host
believes this record only from the directory; no other module can make
someone a member. A module that needs membership facts keeps a
[replica](concepts.md#replica) of the event in its own schema. It never reads
the host's table. `examples/basic` has a minimal directory.

## Operators

An [operator](concepts.md#operator) passes every
[feature gate](concepts.md#feature-gate); modules carry no bypass code.
Operator routes and operator UIs are served only on the operator listener
(`OMALE_OPERATOR_ADDR`), and nowhere without one. Keep it off the public
ingress, behind a stricter proxy.

`Module::operator_routes` mounts like `routes`, but these routes are not
org-scoped. Extract `omale::Operator` and read across orgs explicitly:

```rust
async fn all_task_counts(
    _op: Operator,
    Extension(mc): Extension<ModuleCtx<Stats>>,
) -> Result<Json<Vec<OrgTaskCount>>, ApiError> {
    let mut tx = mc.tx_cross_org().await?;
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT org_id, created FROM task_counts ORDER BY org_id")
            .fetch_all(tx.conn())
            .await?;
    // ...
}
```

Operator routes are not mounted on the app listener, which answers them 404. On
the operator listener, `omale::Operator` answers 403
`{"error":"operator_required"}` to a caller without the operator mark. Tests
mark an operator with `.operators(["ops"])` and call `app.operator_req(...)`
(`examples/basic/tests/operator.rs`).

## What can go wrong

| Symptom                                   | Cause and fix                                                                     |
| ----------------------------------------- | --------------------------------------------------------------------------------- |
| 401 on an org route                       | No authenticator recognised the caller. Under `dev`, send `X-Debug-Subject`.      |
| 403 `{"error":"not_a_member"}`            | Not a current member of that org. Emit `MembershipChanged` from the directory.    |
| Every org-table query errors              | The code uses `mc.tx()`. Use `scope.tx`, `tx_for_org` or `tx_cross_org`.          |
| A consumer dead-letters on an org table   | The event was staged in an unbound transaction. Stage it in a bound one.          |
| Boot fails with an `OMALE_AUTH*` variable | The binary installs `.authenticator(...)`, which fixes auth. Remove the variable. |
| Boot fails in release                     | `OMALE_AUTH` is unset or `dev`. Set `OMALE_AUTH=proxy`.                           |
| 403 `{"error":"operator_required"}`       | The caller is not an operator. On the app listener the path is a 404.             |

## Details

- A failed membership lookup is a 500, never a pass. `OrgScope` outside
  `org_scoped` is a 500. A revocation wins over earlier role grants.
- An event carries its producer's org binding to each consumer, on its
  [envelope](concepts.md#envelope).
- Org ids are opaque, but a blank id, one containing `*` (the every-org value)
  or one with control characters is never bound. The guard refuses it like a
  non-member and `tx_for_org` returns an error. A `MembershipChanged` naming it
  is rejected unfolded. An event whose envelope carries it dead-letters. A
  snapshot item naming it fails the replica's bootstrap.
- Anyone who can reach a `proxy` listener directly can forge any identity. Keep
  it behind the proxy, or set trusted peers or a shared secret. Failing headers
  get a 401.
- Host policy can add the operator mark, never remove it:
  `.operators(["alice"])`, or `.operator_by_listener()` for everyone
  authenticated on the operator listener. Each has an environment form. Under
  `dev`, the default subject is an operator on the operator listener only.
- `operator_routes` mount under `/<module-id>`, or at the root with
  `mount_at_root`.
- `SingleTenant` answers every request with one local user, for desktop builds.
