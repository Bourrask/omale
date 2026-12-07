use axum::http::header;
use axum::response::{Html, IntoResponse};

const APP_JS: &str = include_str!(concat!(env!("OUT_DIR"), "/ui/app.js"));
const APP_CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/ui/app.css"));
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
    Html(INDEX_HTML)
}

pub(crate) async fn app_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        APP_JS,
    )
}

pub(crate) async fn app_css() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        APP_CSS,
    )
}
