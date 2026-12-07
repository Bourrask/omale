use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};

#[cfg(feature = "ui")]
const ASSETS: Option<(&str, &str)> = Some((
    include_str!(concat!(env!("OUT_DIR"), "/ui/app.js")),
    include_str!(concat!(env!("OUT_DIR"), "/ui/app.css")),
));
#[cfg(not(feature = "ui"))]
const ASSETS: Option<(&str, &str)> = None;

const NOT_BUILT_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<title>omale · debug console</title>
</head>
<body>
<p>The console UI is not built: enable feature <code>ui</code> of omale-debug (needs Node 22 + pnpm). The JSON API under <code>/_debug/api/</code> works without it.</p>
</body>
</html>
"#;

const INDEX_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>omale · debug console</title>
<link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16'%3E%3Ccircle cx='8' cy='8' r='6.5' fill='none' stroke='%232a78d6' stroke-width='2.2'/%3E%3C/svg%3E" />
<link rel="stylesheet" href="/_debug/assets/app.css" />
</head>
<body>
<div id="root"></div>
<script src="/_debug/assets/app.js"></script>
</body>
</html>
"#;

pub(crate) async fn index() -> Html<&'static str> {
    Html(if ASSETS.is_some() {
        INDEX_HTML
    } else {
        NOT_BUILT_HTML
    })
}

pub(crate) async fn app_js() -> Response {
    asset(ASSETS.map(|(js, _)| js), "text/javascript; charset=utf-8")
}

pub(crate) async fn app_css() -> Response {
    asset(ASSETS.map(|(_, css)| css), "text/css; charset=utf-8")
}

fn asset(body: Option<&'static str>, content_type: &'static str) -> Response {
    let Some(body) = body else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response()
}
