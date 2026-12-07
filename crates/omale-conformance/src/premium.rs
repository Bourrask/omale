use omale::{get, Access, ApiRouter, AppCtx, Module, ModuleCtx, Requirements};

/// A gated-only module: denied unless a grant or licence provider covers
/// `premium.feature`.
#[derive(Default)]
pub struct Premium;

#[async_trait::async_trait]
impl Module for Premium {
    type Config = ();
    fn name(&self) -> &'static str {
        "premium"
    }

    fn requires(&self) -> Requirements {
        Requirements::feature("premium.feature").when_unclaimed(Access::None)
    }

    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(ApiRouter::new().api_route("/", get(|| async { "premium content" })))
    }
}
