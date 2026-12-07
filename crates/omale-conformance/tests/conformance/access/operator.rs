//! Operator-only surfaces: extra routes handed to the host (the debug
//! console) exist only on the operator listener, inside the one auth chain, and
//! answer operators only; `omale::Operator` is the same rule as an extractor;
//! the listener a request arrived on is visible to authenticators.

use crate::support::free_addr;
use omale::{
    get, ApiRouter, AppCtx, DevAuthenticator, Host, MembershipChanged, Module, ModuleCtx,
    Oauth2ProxyAuthenticator, Open, OrgId, Role, Subject, SubjectId,
};

/// App + operator routes that echo the resolved subject and its operator flag.
struct Whoami;

impl Module for Whoami {
    type Config = ();
    fn name(&self) -> &'static str {
        "whoami"
    }
    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(ApiRouter::new().api_route(
            "/me",
            get(|s: Subject| async move { format!("{}:{}", s.id.0, s.operator) }),
        ))
    }
    fn operator_routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(ApiRouter::new().api_route(
            "/me",
            get(|s: Subject| async move { format!("{}:{}", s.id.0, s.operator) }),
        ))
    }
}

fn extras() -> axum::Router {
    axum::Router::new().route("/_extra", axum::routing::get(|| async { "extra" }))
}

/// DevAuthenticator: the default subject is an operator on the operator
/// listener only; an explicit subject is never promoted.
#[tokio::test]
async fn dev_default_subject_is_operator_on_the_operator_listener_only() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Whoami)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let (_, body) = app.req("GET", "/whoami/me", None, None).await?;
    assert_eq!(body, "dev:false");
    let (_, body) = app.operator_req("GET", "/whoami/me", None, None).await?;
    assert_eq!(body, "dev:true");
    let (_, body) = app
        .operator_req("GET", "/whoami/me", Some("alice"), None)
        .await?;
    assert_eq!(body, "alice:false");
    Ok(())
}

async fn http_status(
    addr: std::net::SocketAddr,
    path: &str,
    headers: &[(&str, &str)],
) -> anyhow::Result<u16> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await?;
    let extra: String = headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect();
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: t\r\n{extra}Connection: close\r\n\r\n")
                .as_bytes(),
        )
        .await?;
    let mut response = String::new();
    stream.read_to_string(&mut response).await?;
    let status = response
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("no status line in {response:?}"))?;
    Ok(status.parse()?)
}

async fn wait_for(addr: std::net::SocketAddr) {
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Over real sockets: extras never reach the app listener, and on the operator
/// listener they sit behind the auth chain and the operator rule.
#[tokio::test]
async fn serve_mounts_extras_only_on_the_operator_listener_for_operators() -> anyhow::Result<()> {
    let first = omale::testing::spawn(
        Host::new()
            .module(Whoami)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let (addr, operator) = (free_addr()?, free_addr()?);
    let app = Host::new()
        .module(Whoami)
        .authenticator(DevAuthenticator {
            default_subject: None,
            ..Default::default()
        })
        .entitlement(Open)
        .database_url(first.database_url())
        .spawn_relays(false)
        .addr(addr)
        .operator_addr(operator)
        .build()
        .await?;
    let task = omale::spawn(app.serve_with_operator(extras()));
    wait_for(addr).await;
    wait_for(operator).await;

    let root = [("x-debug-subject", "root"), ("x-debug-operator", "true")];
    assert_eq!(http_status(addr, "/_extra", &[]).await?, 404);
    assert_eq!(http_status(addr, "/_extra", &root).await?, 404);
    assert_eq!(http_status(operator, "/_extra", &[]).await?, 401);
    assert_eq!(
        http_status(operator, "/_extra", &[("x-debug-subject", "alice")]).await?,
        403
    );
    assert_eq!(http_status(operator, "/_extra", &root).await?, 200);
    task.abort();
    Ok(())
}

/// The in-memory seam: extras attached to the test host follow the same
/// rules as `serve_with_operator`.
#[tokio::test]
async fn operator_extras_answer_operators_only() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Whoami)
            .authenticator(DevAuthenticator {
                default_subject: None,
                ..Default::default()
            })
            .entitlement(Open),
    )
    .await?
    .with_operator_extra(extras());
    let operator = [("x-debug-subject", "root"), ("x-debug-operator", "true")];

    assert_eq!(app.get_raw("/_extra").await?.0, 404);
    let (status, _) = app.req_headers("GET", "/_extra", &operator, None).await?;
    assert_eq!(status, 404);

    let (status, body) = app.operator_req("GET", "/_extra", None, None).await?;
    assert_eq!(status, 401);
    assert_eq!(body["error"], "unauthorized");
    let (status, body) = app
        .operator_req("GET", "/_extra", Some("alice"), None)
        .await?;
    assert_eq!(status, 403);
    assert_eq!(body["error"], "operator_required");
    let (status, _) = app
        .operator_req_headers("GET", "/_extra", &operator, None)
        .await?;
    assert_eq!(status, 200);

    let (status, _) = app
        .operator_req("GET", "/whoami/me", Some("alice"), None)
        .await?;
    assert_eq!(status, 200);
    Ok(())
}

/// Operator routes guarded by the `Operator` extractor.
struct Audit;

impl Module for Audit {
    type Config = ();
    fn name(&self) -> &'static str {
        "audit"
    }
    fn operator_routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(ApiRouter::new().api_route(
            "/all",
            get(|op: omale::Operator| async move { op.subject().id.0.clone() }),
        ))
    }
}

#[tokio::test]
async fn operator_extractor_rejects_anonymous_and_non_operators() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Audit)
            .authenticator(DevAuthenticator {
                default_subject: None,
                ..Default::default()
            })
            .entitlement(Open),
    )
    .await?;
    let (status, body) = app.operator_req("GET", "/audit/all", None, None).await?;
    assert_eq!(
        (status.as_u16(), &body["error"]),
        (401, &"unauthorized".into())
    );
    let (status, body) = app
        .operator_req("GET", "/audit/all", Some("alice"), None)
        .await?;
    assert_eq!(
        (status.as_u16(), &body["error"]),
        (403, &"operator_required".into())
    );
    let operator = [("x-debug-subject", "root"), ("x-debug-operator", "true")];
    let (status, body) = app
        .operator_req_headers("GET", "/audit/all", &operator, None)
        .await?;
    assert_eq!((status.as_u16(), body), (200, "root".into()));
    Ok(())
}

/// Routes echoing the `Listener` marker the host stamped on the request.
struct Where;

impl Module for Where {
    type Config = ();
    fn name(&self) -> &'static str {
        "where"
    }
    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(
            ApiRouter::new().route(
                "/listener",
                axum::routing::get(
                    |axum::Extension(l): axum::Extension<omale::Listener>| async move {
                        format!("{l:?}")
                    },
                ),
            ),
        )
    }
    fn operator_routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        self.routes(mc)
    }
}

#[tokio::test]
async fn every_request_carries_its_listener() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Where)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    assert_eq!(app.get_raw("/where/listener").await?.2, b"App");
    assert_eq!(
        app.operator_get_raw("/where/listener").await?.2,
        b"Operator"
    );
    Ok(())
}

#[tokio::test]
async fn dev_operator_listener_promotion_can_be_switched_off() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Whoami)
            .authenticator(DevAuthenticator {
                promote_on_operator_listener: false,
                ..Default::default()
            })
            .entitlement(Open),
    )
    .await?;
    let (_, body) = app.operator_req("GET", "/whoami/me", None, None).await?;
    assert_eq!(body, "dev:false");
    Ok(())
}

/// A root-mounted operator route alone (the shell's bundle) is not an operator
/// surface worth warning about; a nested one, an operator UI, or extras are.
#[tokio::test]
async fn unserved_operator_warning_ignores_root_mounted_operator_routes() -> anyhow::Result<()> {
    struct RootOperator;
    impl Module for RootOperator {
        type Config = ();
        fn name(&self) -> &'static str {
            "root-operator"
        }
        fn mount_at_root(&self) -> bool {
            true
        }
        fn operator_routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
            Some(ApiRouter::new().route("/", axum::routing::get(|| async { "shell" })))
        }
    }
    let app = omale::testing::spawn(
        Host::new()
            .module(RootOperator)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    assert!(app.app().operator_modules().is_empty());

    let app = omale::testing::spawn(
        Host::new()
            .module(RootOperator)
            .module(Whoami)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    assert_eq!(app.app().operator_modules(), ["whoami"]);
    Ok(())
}

/// Over real sockets: the listener hands the TCP peer to the auth chain and
/// `Oauth2ProxyAuthenticator::trusted_peers` sees the proxy's address —
/// forwarded identity from outside the allowlist is refused, not trusted.
#[tokio::test]
async fn trusted_peers_sees_the_real_socket_peer() -> anyhow::Result<()> {
    let first = omale::testing::spawn(
        Host::new()
            .module(Whoami)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let identity = [("x-forwarded-email", "ada@example.com")];
    for (cidr, expected) in [("127.0.0.0/8", 200), ("10.0.0.0/8", 401)] {
        let addr = free_addr()?;
        let app = Host::new()
            .module(Whoami)
            .authenticator(Oauth2ProxyAuthenticator::new().trusted_peers([cidr])?)
            .entitlement(Open)
            .database_url(first.database_url())
            .spawn_relays(false)
            .addr(addr)
            .build()
            .await?;
        let task = omale::spawn(app.serve());
        wait_for(addr).await;
        assert_eq!(
            http_status(addr, "/whoami/me", &identity).await?,
            expected,
            "peer 127.0.0.1 against {cidr}"
        );
        task.abort();
    }
    Ok(())
}

/// An embedder with no signal to send (a desktop app closing its window)
/// shuts the listeners down gracefully through `serve_until`.
#[tokio::test]
async fn serve_until_stops_when_the_embedder_says_so() -> anyhow::Result<()> {
    let first = omale::testing::spawn(
        Host::new()
            .module(Whoami)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let addr = free_addr()?;
    let app = Host::new()
        .module(Whoami)
        .authenticator(DevAuthenticator::default())
        .entitlement(Open)
        .database_url(first.database_url())
        .spawn_relays(false)
        .addr(addr)
        .build()
        .await?;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = omale::spawn(app.serve_until(async move {
        let _ = stopped.await;
    }));
    wait_for(addr).await;
    assert_eq!(http_status(addr, "/whoami/me", &[]).await?, 200);
    let _ = stop.send(());
    tokio::time::timeout(std::time::Duration::from_secs(10), task)
        .await
        .expect("serve_until returned after the stop")??;
    assert!(
        tokio::net::TcpStream::connect(addr).await.is_err(),
        "the listener is closed"
    );
    Ok(())
}

/// The operator policy as the only source of marking, the way an IdP
/// without groups runs.
fn plain_dev() -> DevAuthenticator {
    DevAuthenticator {
        default_subject: None,
        promote_on_operator_listener: false,
    }
}

/// Allowlisted subject ids are operators on both listeners; others are not.
#[tokio::test]
async fn allowlisted_subjects_are_operators() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Whoami)
            .authenticator(plain_dev())
            .operators(["alice"])
            .entitlement(Open),
    )
    .await?;
    let (_, body) = app.req("GET", "/whoami/me", Some("alice"), None).await?;
    assert_eq!(body, "alice:true");
    let (_, body) = app.req("GET", "/whoami/me", Some("bob"), None).await?;
    assert_eq!(body, "bob:false");
    let (_, body) = app
        .operator_req("GET", "/whoami/me", Some("alice"), None)
        .await?;
    assert_eq!(body, "alice:true");
    Ok(())
}

/// `operator_by_listener`: any authenticated subject on the operator
/// listener is an operator; the app listener is untouched, and an
/// anonymous request stays anonymous.
#[tokio::test]
async fn operator_by_listener_promotes_on_the_operator_listener_only() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Whoami)
            .authenticator(plain_dev())
            .operator_by_listener()
            .entitlement(Open),
    )
    .await?;
    let (_, body) = app.req("GET", "/whoami/me", Some("alice"), None).await?;
    assert_eq!(body, "alice:false");
    let (_, body) = app
        .operator_req("GET", "/whoami/me", Some("alice"), None)
        .await?;
    assert_eq!(body, "alice:true");
    let (status, _) = app.operator_req("GET", "/whoami/me", None, None).await?;
    assert_eq!(status, 401);
    Ok(())
}

/// `role: None` revokes.
fn membership(subject: &str, org: &str, role: Option<&str>) -> MembershipChanged {
    MembershipChanged {
        subject: SubjectId(subject.into()),
        org: OrgId(org.into()),
        role: role.map(|r| Role(r.into())),
    }
}

/// `operator_org`: membership of the designated org in the declared
/// directory makes an operator. Other orgs, other sources and revoked
/// memberships do not.
#[tokio::test]
async fn members_of_the_operator_org_are_operators() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Whoami)
            .directory("dir")
            .authenticator(plain_dev())
            .operator_org("staff")
            .entitlement(Open),
    )
    .await?;
    let me = |who: &'static str| {
        let app = &app;
        async move { app.req("GET", "/whoami/me", Some(who), None).await }
    };

    app.deliver("dir", &membership("alice", "staff", Some("member")))
        .await?;
    assert_eq!(me("alice").await?.1, "alice:true");

    // Another org — a tenant's own group — confers nothing.
    app.deliver("dir", &membership("bob", "acme", Some("owner")))
        .await?;
    assert_eq!(me("bob").await?.1, "bob:false");

    // A membership from anything but the declared directory is never folded.
    app.deliver("rogue", &membership("mallory", "staff", Some("member")))
        .await?;
    assert_eq!(me("mallory").await?.1, "mallory:false");

    app.deliver("dir", &membership("alice", "staff", None))
        .await?;
    assert_eq!(me("alice").await?.1, "alice:false");
    Ok(())
}

/// An operator org with no declared directory would silently mark nobody —
/// the boot refuses instead.
#[tokio::test]
async fn operator_org_without_a_directory_fails_boot() -> anyhow::Result<()> {
    let err = omale::testing::spawn(
        Host::new()
            .module(Whoami)
            .authenticator(plain_dev())
            .operator_org("staff")
            .entitlement(Open),
    )
    .await
    .err()
    .expect("must fail boot");
    assert!(err.to_string().contains("directory"), "{err}");
    Ok(())
}
