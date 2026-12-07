//! Assembling a listener's router. Both listeners go through the same code:
//! their auth semantics cannot fork.

use std::sync::Arc;

use aide::axum::ApiRouter;
use aide::openapi::{Info, OpenApi};
use aide::scalar::Scalar;
use axum::response::IntoResponse;
use axum::{Extension, Json, Router};
use sqlx::PgPool;

use super::build::MountedRouter;
use super::AppCtx;
use crate::tenancy::{auth_mw, operator_mw, AuthChain, Listener};

async fn serve_openapi(Extension(api): Extension<Arc<OpenApi>>) -> impl IntoResponse {
    Json(api)
}

/// A surface with no routes still gets a router of its own, to serve its
/// assets. They always answer at `/<module-id>/_ui/`, the one base a remote is
/// built for; a root-mounted router carries that prefix itself (which also
/// keeps two root-mounted UIs from colliding).
pub(super) fn with_ui_assets(
    module: &str,
    at_root: bool,
    router: Option<ApiRouter<AppCtx>>,
    surface: Option<&crate::frontend::UiSurface>,
) -> Option<ApiRouter<AppCtx>> {
    let path = if at_root {
        format!("{}{{*path}}", crate::frontend::ui_base(module))
    } else {
        "/_ui/{*path}".to_string()
    };
    match surface {
        Some(surface) => Some(
            router
                .unwrap_or_else(ApiRouter::new)
                .route(&path, crate::frontend::serve_dir_route(surface.assets)),
        ),
        None => router,
    }
}

pub(super) fn assemble_router(
    routers: Vec<MountedRouter>,
    manifest: crate::frontend::ManifestState,
    chain: Arc<AuthChain>,
    ctx: &AppCtx,
    listener: Listener,
) -> Assembled {
    let title = match listener {
        Listener::App => "omale",
        Listener::Operator => "omale operator",
    };
    let mut app: ApiRouter<AppCtx> = ApiRouter::new();
    for MountedRouter {
        at_root,
        module,
        router,
    } in routers
    {
        if at_root {
            app = app.merge(router);
        } else {
            app = app.nest(&format!("/{module}"), router);
        }
    }
    // The manifest and `/_omale/me` are public contract a shell composes
    // from and are documented; `/openapi.json` and `/docs` use plain
    // `.route`: they do not document themselves.
    app = app.api_route(
        "/manifest.json",
        aide::axum::routing::get_with(serve_manifest, |op| {
            op.summary("Frontend composition manifest")
                .description(
                    "Composed modules, their UI entries and nav, and whether each surface \
                     is entitled for the caller.",
                )
                .tag("host")
        }),
    );
    app = app.api_route(
        crate::frontend::me::PATH,
        aide::axum::routing::get_with(crate::frontend::me::serve_me, |op| {
            op.summary("Current subject")
                .description(
                    "The caller's subject id, operator marking and live org memberships \
                     (from the host's membership fold). A visitor: no subject, no orgs.",
                )
                .tag("host")
        }),
    );
    app = app
        .route("/openapi.json", axum::routing::get(serve_openapi))
        .route(
            "/docs",
            Scalar::new("/openapi.json").with_title(title).axum_route(),
        );

    let mut api = OpenApi {
        info: Info {
            title: title.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            ..Info::default()
        },
        ..OpenApi::default()
    };
    let router: Router<AppCtx> = app.finish_api(&mut api);
    Assembled {
        routes: router.with_state(ctx.clone()),
        api: Arc::new(api),
        manifest: Arc::new(manifest),
        chain,
        ctx: ctx.clone(),
        listener,
    }
}

/// One listener's routes before layering. Extras merged later still land
/// inside the auth chain; merging into the layered router would put them
/// outside it.
#[derive(Clone)]
pub(super) struct Assembled {
    routes: axum::Router,
    api: Arc<OpenApi>,
    manifest: Arc<crate::frontend::ManifestState>,
    chain: Arc<AuthChain>,
    ctx: AppCtx,
    listener: Listener,
}

impl Assembled {
    /// The [`Listener`] marker sits outside the auth chain: authenticators
    /// see which listener they run on.
    pub(super) fn finish(&self, extra: Option<axum::Router>) -> axum::Router {
        let mut routes = self.routes.clone();
        if let Some(extra) = extra {
            // route_layer: the rule wraps the extras' routes only, never the
            // merged fallback (unknown paths stay 404).
            routes = routes.merge(extra.route_layer(axum::middleware::from_fn(operator_mw)));
        }
        let routes = routes
            .layer(Extension(self.api.clone()))
            .layer(Extension(self.manifest.clone()))
            .layer(Extension(self.ctx.clone()))
            .layer(axum::middleware::from_fn_with_state(
                self.chain.clone(),
                auth_mw,
            ))
            // Outside the auth chain to trace refusals, inside the
            // listener marker it labels.
            .layer(axum::middleware::from_fn(crate::telemetry::http_span_mw))
            .layer(Extension(self.listener))
            .merge(health_routes(self.ctx.inner.host_pool.clone()));
        // Outside the auth chain like the probes (a scraper carries no
        // session), guarded by the optional bearer token instead.
        let routes = match self.listener {
            Listener::Operator => routes.merge(crate::metrics::metrics_routes(
                self.ctx.inner.metrics.clone(),
            )),
            Listener::App => routes,
        };
        routes.layer(compression())
    }
}

/// tower-http's default predicate is kept on purpose: it skips server-sent
/// events, which a compression buffer would hold back.
fn compression() -> tower_http::compression::CompressionLayer {
    tower_http::compression::CompressionLayer::new()
        .br(true)
        .gzip(true)
        // Brotli's default (11) costs a second on a megabyte bundle, on every
        // uncached response; 5 keeps most of the gain at a fraction of it.
        .quality(tower_http::CompressionLevel::Precise(5))
}

/// Liveness probe path: 200 `ok` while the process serves.
pub const HEALTH_LIVE: &str = "/health/live";
/// Readiness probe path: 200 `ok` when the database answers, 503 `error`
/// otherwise.
pub const HEALTH_READY: &str = "/health/ready";
/// Dependency status path: `{"database": {"status": "ok" | "error"}}`,
/// always 200 (the probe is `/health/ready`).
pub const HEALTH_DEPENDENCIES: &str = "/health/dependencies";

const READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Outside the auth chain: a load balancer or kubelet carries no credentials,
/// and a probe must never call an identity provider.
fn health_routes(pool: PgPool) -> axum::Router {
    let ready_pool = pool.clone();
    axum::Router::new()
        .route(HEALTH_LIVE, axum::routing::get(|| async { "ok" }))
        .route(
            HEALTH_READY,
            axum::routing::get(move || {
                let pool = ready_pool.clone();
                async move {
                    if database_ok(&pool).await {
                        (http::StatusCode::OK, "ok")
                    } else {
                        (http::StatusCode::SERVICE_UNAVAILABLE, "error")
                    }
                }
            }),
        )
        .route(
            HEALTH_DEPENDENCIES,
            axum::routing::get(move || {
                let pool = pool.clone();
                async move {
                    let status = if database_ok(&pool).await {
                        "ok"
                    } else {
                        "error"
                    };
                    Json(serde_json::json!({ "database": { "status": status } }))
                }
            }),
        )
}

/// The error is logged, never answered: probes are unauthenticated.
async fn database_ok(pool: &PgPool) -> bool {
    match tokio::time::timeout(
        READY_TIMEOUT,
        sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(pool),
    )
    .await
    {
        Ok(Ok(_)) => true,
        Ok(Err(e)) => {
            warn_database_unavailable(&e);
            false
        }
        Err(_) => {
            tracing::warn!("readiness: database did not answer in time");
            false
        }
    }
}

fn warn_database_unavailable(e: &sqlx::Error) {
    tracing::warn!(error = %e, "readiness: database unavailable");
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ManifestQuery {
    /// Evaluate each surface as the gate would on the module's
    /// `/orgs/{org_id}/…` routes. The caller must be a live member of the org
    /// (403 otherwise; 401 without a subject). A surface locked here may still
    /// be served on subject-level routes through a membership in another org.
    /// Omit for the subject-level answer.
    org: Option<String>,
}

/// Each surface's state is the gate's own decision for this request, with
/// membership verified exactly as on org-scoped routes: the manifest never
/// promises what the routes then refuse.
async fn serve_manifest(
    Extension(manifest): Extension<Arc<crate::frontend::ManifestState>>,
    axum::extract::Query(q): axum::extract::Query<ManifestQuery>,
    parts: axum::http::request::Parts,
) -> Result<Json<crate::frontend::ManifestDoc>, crate::error::ApiError> {
    use crate::entitlement::OrgContext;
    let subject = parts.extensions.get::<crate::tenancy::Subject>();
    let org = match (q.org, subject) {
        (None, _) => OrgContext::Unscoped,
        (Some(_), None) => {
            return Err(crate::error::ApiError::new(
                http::StatusCode::UNAUTHORIZED,
                "unauthorized",
            ))
        }
        // The operator passes every gate; the org context changes nothing.
        (Some(_), Some(s)) if s.operator => OrgContext::Unscoped,
        (Some(id), Some(_)) => {
            match crate::entitlement::org_context(&parts.extensions, &id, &manifest.grantless)
                .await?
            {
                Some(org) => org,
                None => return Err(crate::error::ApiError::forbidden("not_a_member")),
            }
        }
    };
    Ok(Json(manifest.render(&parts.extensions, &org).await?))
}
