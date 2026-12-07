//! Health probes answer on both listeners outside the auth chain, since a
//! probe carries no credentials and must never reach an identity provider;
//! readiness follows the database.

use async_trait::async_trait;
use omale::{AuthError, Authenticator, Host, Open, Subject, HEALTH_LIVE, HEALTH_READY};

/// An authenticator that refuses every request: probes must not care.
struct RefuseAll;

#[async_trait]
impl Authenticator for RefuseAll {
    async fn authenticate(
        &self,
        _parts: &http::request::Parts,
    ) -> Result<Option<Subject>, AuthError> {
        Err(AuthError::Invalid("no".into()))
    }
}

#[tokio::test]
async fn probes_answer_without_credentials_on_both_listeners() -> anyhow::Result<()> {
    let app = omale::testing::spawn(Host::new().authenticator(RefuseAll).entitlement(Open)).await?;

    let (status, _) = app.req("GET", "/_omale/me", None, None).await?;
    assert_eq!(status, 401);

    for path in [HEALTH_LIVE, HEALTH_READY] {
        let (status, _, body) = app.get_raw(path).await?;
        assert_eq!(status, 200, "{path}");
        assert_eq!(body, b"ok", "{path}");
        let (status, _, body) = app.operator_get_raw(path).await?;
        assert_eq!(status, 200, "operator {path}");
        assert_eq!(body, b"ok", "operator {path}");
    }
    let (status, deps) = app.req("GET", "/health/dependencies", None, None).await?;
    assert_eq!(status, 200);
    assert_eq!(deps, serde_json::json!({ "database": { "status": "ok" } }));
    Ok(())
}

#[tokio::test]
async fn readiness_fails_when_the_database_is_gone() -> anyhow::Result<()> {
    let app = omale::testing::spawn(Host::new().entitlement(Open)).await?;
    let (status, _, _) = app.get_raw(HEALTH_READY).await?;
    assert_eq!(status, 200);

    // Closing the host pool is what a lost database looks like to it.
    app.debug_source().host_pool.close().await;
    let (status, _, body) = app.get_raw(HEALTH_READY).await?;
    assert_eq!(status, 503);
    assert_eq!(body, b"error");
    let (_, deps) = app.req("GET", "/health/dependencies", None, None).await?;
    assert_eq!(deps["database"]["status"], "error");
    // Liveness is the process, not its dependencies.
    let (status, _, _) = app.get_raw(HEALTH_LIVE).await?;
    assert_eq!(status, 200);
    Ok(())
}
