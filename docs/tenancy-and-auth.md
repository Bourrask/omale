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

A binary normally installs no authenticator; the deployment picks one with
`OMALE_AUTH`: `dev` (`DevAuthenticator`, trusts `X-Debug-Subject`, default
`dev`, and `X-Debug-Operator: true`; refused in release builds), `proxy`
(`Oauth2ProxyAuthenticator`, trusts the identity headers of a fronting
oauth2-proxy or any OIDC-terminating proxy), or unset (`dev` in debug,
`proxy` in release). Its variables are in
[Deploying](deploying.md#environment).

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

Operators are deployment staff, marked by the authenticator (the proxy's
operator group, `X-Debug-Operator` under `dev`) or by host policy, which can
only add the mark: `.operators(["alice"])`, `.operator_by_listener()`
(everyone authenticated on the operator listener) or
`.operator_org("staff")` (members of that org, per the directory). Each has
an environment form ([Deploying](deploying.md#environment)). Operators pass
every entitlement gate, so modules carry no bypass code.

| Transaction           | Sees in org tables                      |
| --------------------- | --------------------------------------- |
| `scope.tx(&mc)`       | the scope's org only                    |
| `mc.tx_for_org(&org)` | that org only (jobs, ops)               |
| `mc.tx_cross_org()`   | every org (one spelling, easy to audit) |
| `mc.tx()`             | nothing: any access raises an error     |

Under `scope.tx`, `SELECT title FROM tasks` with no `WHERE` returns only the
caller's org, and Postgres refuses an insert with another org's `org_id`.
Unlisted tables are not filtered.
