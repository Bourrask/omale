use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::{header, request::Parts};
use axum::response::Html;

use crate::PageHead;

/// A page served in several variants (one per language, say). `choose` reads
/// the request and names a key of `heads`, or none for the default. `vary`
/// names the headers the choice depends on (e.g. `"Cookie, Accept-Language"`)
/// for a cache to key on.
#[derive(Clone)]
pub struct PageVariants {
    pub heads: BTreeMap<String, PageHead>,
    pub choose: ChooseVariant,
    pub vary: &'static str,
}

impl std::fmt::Debug for PageVariants {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PageVariants")
            .field("heads", &self.heads.keys().collect::<Vec<_>>())
            .field("vary", &self.vary)
            .finish()
    }
}

/// Async: the choice may look something up, and the future owns what it needs.
pub type ChooseVariant = Arc<
    dyn Fn(&Parts) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send>>
        + Send
        + Sync,
>;

/// [`PageVariants`] with every document built once at boot.
pub(crate) struct Served {
    pub(crate) default: Arc<str>,
    pub(crate) docs: BTreeMap<String, Arc<str>>,
    pub(crate) choose: ChooseVariant,
    pub(crate) vary: &'static str,
}

type UncachedHtml = ([(header::HeaderName, &'static str); 1], Html<String>);

pub(crate) fn serve_html(
    doc: Arc<str>,
) -> impl Fn() -> std::future::Ready<UncachedHtml> + Clone + Send + Sync + 'static {
    move || std::future::ready(([(header::CACHE_CONTROL, "no-cache")], Html(doc.to_string())))
}

pub(crate) fn serve_variant(
    v: Arc<Served>,
) -> impl Fn(
    Parts,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = axum::response::Response> + Send>>
       + Clone
       + Send
       + Sync
       + 'static {
    use axum::response::IntoResponse;
    move |parts: Parts| {
        let v = v.clone();
        let chosen = (v.choose)(&parts);
        Box::pin(async move {
            let doc = chosen
                .await
                .and_then(|k| v.docs.get(&k).cloned())
                .unwrap_or_else(|| v.default.clone());
            (
                [(header::CACHE_CONTROL, "no-cache"), (header::VARY, v.vary)],
                Html(doc.to_string()),
            )
                .into_response()
        })
    }
}
