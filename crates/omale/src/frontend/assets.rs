use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use include_dir::Dir;

/// `application/octet-stream` when the extension is unknown.
pub(crate) fn content_type(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Serve `path` from `dir`: 404 when absent. Assets are hash-named by
/// convention: everything is cached as immutable except HTML documents,
/// which must revalidate.
pub(crate) fn serve_asset(dir: &'static Dir<'static>, path: &str) -> Response {
    let Some(file) = dir.get_file(path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let cache = if path.ends_with(".html") {
        "no-cache"
    } else {
        "public, max-age=31536000, immutable"
    };
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static(content_type(path)),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static(cache)),
        ],
        file.contents(),
    )
        .into_response()
}

/// For a `{*path}` wildcard route, with the same content-type and cache policy
/// as every module's `/_ui/{*path}`: framework-provided UI crates serve
/// their own assets identically. Mount it with a plain `.route(...)` so the
/// assets stay out of the OpenAPI document.
pub fn serve_dir_route(dir: &'static Dir<'static>) -> axum::routing::MethodRouter<crate::AppCtx> {
    axum::routing::get(
        move |axum::extract::Path(path): axum::extract::Path<String>| async move {
            serve_asset(dir, &path)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::resolve_entry;
    use crate::UiSurface;

    static FIXTURE: Dir = include_dir::include_dir!("$CARGO_MANIFEST_DIR/src");

    #[test]
    fn content_types() {
        assert_eq!(content_type("a/b.JS"), "text/javascript");
        assert_eq!(content_type("x.mjs"), "text/javascript");
        assert_eq!(content_type("x.woff2"), "font/woff2");
        assert_eq!(content_type("noext"), "application/octet-stream");
    }

    #[test]
    fn literal_entry_fallback() {
        let s = UiSurface {
            assets: &FIXTURE,
            entry: "lib.rs",
            nav: &[],
        };
        assert_eq!(resolve_entry(&s).as_deref(), Some("lib.rs"));
        let missing = UiSurface {
            entry: "nope.js",
            ..s
        };
        assert_eq!(resolve_entry(&missing), None);
    }

    static VITE: Dir = include_dir::include_dir!(
        "$CARGO_MANIFEST_DIR/../omale-conformance/tests/fixtures/ui-dist"
    );

    #[test]
    fn vite_manifest_entry() {
        let s = UiSurface {
            assets: &VITE,
            entry: "src/main.ts",
            nav: &[],
        };
        assert_eq!(
            resolve_entry(&s).as_deref(),
            Some("assets/entry-abc12345.js")
        );
        // With a manifest present, the entry is a bundler name, never a path.
        let literal = UiSurface {
            entry: "assets/entry-abc12345.js",
            ..s
        };
        assert_eq!(resolve_entry(&literal), None);
    }
}
