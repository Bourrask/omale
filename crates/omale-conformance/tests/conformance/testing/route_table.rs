//! The route table is parsed from the axum router's debug output, which is
//! not a stable axum API: this pins the parse against routers of every shape;
//! an axum upgrade that changes the format fails here instead of an
//! inventory test passing on an empty table.

use omale::testing::{routes_of, RouteEntry};
use omale::{get, post, ApiRouter, AppCtx, DevAuthenticator, Host, Module, ModuleCtx, Open};

fn entry(path: &str, methods: &[&str], prefix: bool) -> RouteEntry {
    RouteEntry {
        path: path.to_string(),
        methods: methods.iter().map(|m| m.to_string()).collect(),
        prefix,
    }
}

async fn ok() -> &'static str {
    "ok"
}

#[test]
fn every_shape_of_route_is_listed() {
    let api: axum::Router = ApiRouter::new()
        .api_route("/api", get(ok).post(ok))
        .finish_api(&mut Default::default());
    let nested = axum::Router::new()
        .route("/", axum::routing::get(ok))
        .route("/items/{id}", axum::routing::put(ok).delete(ok));
    let router = axum::Router::new()
        .route("/plain", axum::routing::get(ok))
        .route("/any", axum::routing::any(ok))
        .merge(api)
        .nest("/nested", nested)
        .nest_service("/static", axum::routing::any(ok))
        .merge(axum::Router::new().route("/merged", axum::routing::patch(ok)))
        .fallback(ok)
        .layer(axum::middleware::from_fn(
            |req: axum::extract::Request, next: axum::middleware::Next| async move {
                next.run(req).await
            },
        ));
    assert_eq!(
        routes_of(&router),
        vec![
            entry("/any", &["*"], false),
            entry("/api", &["GET", "POST"], false),
            entry("/merged", &["PATCH"], false),
            entry("/nested", &["GET"], false),
            entry("/nested/items/{id}", &["DELETE", "PUT"], false),
            entry("/plain", &["GET"], false),
            entry("/static", &["*"], true),
        ],
        "the fallback is not a route; a nest_service is one prefix"
    );
}

#[test]
fn an_empty_router_lists_nothing() {
    assert_eq!(routes_of(&axum::Router::new()), Vec::<RouteEntry>::new());
}

struct Shapes;

impl Module for Shapes {
    type Config = ();
    fn name(&self) -> &'static str {
        "shapes"
    }
    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(
            ApiRouter::new()
                .api_route("/documented", post(ok))
                .route("/hook", axum::routing::post(ok)),
        )
    }
    fn operator_routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(ApiRouter::new().api_route("/report", get(ok)))
    }
}

#[tokio::test]
async fn a_host_s_two_listeners_are_listed_apart() -> anyhow::Result<()> {
    let app = omale::testing::spawn(
        Host::new()
            .module(Shapes)
            .authenticator(DevAuthenticator::default())
            .entitlement(Open),
    )
    .await?;
    let table = app.route_table();
    let has = |routes: &[RouteEntry], path: &str, method: &str| {
        routes
            .iter()
            .any(|r| r.path == path && r.methods.iter().any(|m| m == method))
    };
    for (path, method) in [
        ("/shapes/documented", "POST"),
        ("/shapes/hook", "POST"),
        ("/manifest.json", "GET"),
        ("/openapi.json", "GET"),
    ] {
        assert!(
            has(&table.app, path, method),
            "app listener: {method} {path} in {:#?}",
            table.app
        );
    }
    assert!(
        has(&table.operator, "/shapes/report", "GET"),
        "{:#?}",
        table.operator
    );
    assert!(
        !table.app.iter().any(|r| r.path == "/shapes/report"),
        "{:#?}",
        table.app
    );
    assert!(
        !table.operator.iter().any(|r| r.path == "/shapes/hook"),
        "{:#?}",
        table.operator
    );
    Ok(())
}
