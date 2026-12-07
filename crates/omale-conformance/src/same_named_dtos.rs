//! Two modules with a same-named DTO type: the merged OpenAPI document
//! must disambiguate the second `Widget` instead of silently overwriting the
//! first.

use omale::{get, ApiRouter, AppCtx, Module, ModuleCtx};
use schemars::JsonSchema;
use serde::Serialize;

pub mod widgets_a {
    use super::*;

    #[derive(Serialize, JsonSchema)]
    pub struct Widget {
        pub grams: i64,
    }

    pub struct WidgetsA;

    #[async_trait::async_trait]
    impl Module for WidgetsA {
        type Config = ();
        fn name(&self) -> &'static str {
            "widgets-a"
        }
        fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
            Some(ApiRouter::new().api_route("/", get(|| async { axum::Json(Widget { grams: 1 }) })))
        }
    }
}

pub mod widgets_b {
    use super::*;

    #[derive(Serialize, JsonSchema)]
    pub struct Widget {
        pub label: String,
    }

    pub struct WidgetsB;

    #[async_trait::async_trait]
    impl Module for WidgetsB {
        type Config = ();
        fn name(&self) -> &'static str {
            "widgets-b"
        }
        fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
            Some(ApiRouter::new().api_route(
                "/",
                get(|| async {
                    axum::Json(Widget {
                        label: "x".to_string(),
                    })
                }),
            ))
        }
    }
}
