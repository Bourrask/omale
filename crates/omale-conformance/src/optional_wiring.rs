//! Optional wiring fixtures: `Reports` uses `Paid` and `Joined` when the
//! product composes their producers (`Payments`, `People`), and its
//! revenue routes, nav entry, widget and schedule stand down otherwise.
//! `Addon` ties its whole module, schedules included, to `Paid`.

use omale::{
    contract, get, Ack, ApiRouter, AppCtx, Consumes, Event, Frontend, Module, ModuleCtx, ModuleTx,
    NavEntry, Produces, Replicates, Requirements, Schedule, UiSurface, Widget,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

static UI: omale::Dir = omale::include_dir!("$CARGO_MANIFEST_DIR/tests/fixtures/ui-dist");

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Paid {
    pub account: String,
}

impl Event for Paid {
    const NAME: &'static str = "optional.paid";
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Joined {
    pub person: String,
}

impl Event for Joined {
    const NAME: &'static str = "optional.joined";
}

pub struct Payments;

impl Produces<Paid> for Payments {}

#[async_trait::async_trait]
impl Module for Payments {
    type Config = ();
    fn name(&self) -> &'static str {
        "payments"
    }
    contract! {
        produces: [Paid],
    }
}

pub struct People;

impl Produces<Joined> for People {}

#[async_trait::async_trait]
impl Module for People {
    type Config = ();
    fn name(&self) -> &'static str {
        "people"
    }
    contract! {
        produces: [Joined],
    }
}

pub struct Reports;

#[async_trait::async_trait]
impl Consumes<Paid> for Reports {
    async fn handle(&self, _ev: Paid, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<Ack> {
        Ok(Ack::Done)
    }
}

#[async_trait::async_trait]
impl Replicates<Joined> for Reports {
    async fn fold(&self, _ev: Joined, _tx: &mut ModuleTx<'_, Self>) -> anyhow::Result<()> {
        Ok(())
    }
}

fn paid_wired() -> Requirements {
    Requirements::none().requires_producer::<Paid>()
}

fn surface(nav: &'static [NavEntry]) -> UiSurface {
    UiSurface {
        assets: &UI,
        entry: "src/main.ts",
        nav,
    }
}

#[async_trait::async_trait]
impl Module for Reports {
    type Config = ();
    fn name(&self) -> &'static str {
        "reports"
    }
    contract! {
        consumes: [optional Paid],
        replicates: [optional Joined],
    }
    fn routes(&self, mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        let wired = serde_json::json!({
            "paid": mc.wired::<Paid>(),
            "joined": mc.wired::<Joined>(),
        });
        Some(
            ApiRouter::new()
                .api_route(
                    "/wired",
                    get(move || {
                        let wired = wired.clone();
                        async move { axum::Json(wired) }
                    }),
                )
                .api_route("/deals", get(|| async { "deals" }))
                .api_route(
                    "/revenue",
                    get(|| async { "revenue" }).route_layer(omale::requires_producer::<Paid>()),
                ),
        )
    }
    fn operator_routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(
            ApiRouter::new().merge(
                ApiRouter::new()
                    .api_route("/revenue", get(|| async { "revenue" }))
                    .route_layer(omale::requires(paid_wired())),
            ),
        )
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(surface(&[
                NavEntry {
                    label: "Deals",
                    path: "/ui/deals",
                },
                NavEntry {
                    label: "Revenue",
                    path: "/ui/revenue",
                },
            ])),
            operator: None,
            shared: &[],
        })
    }
    fn nav_requires(&self) -> Vec<(&'static str, Requirements)> {
        vec![("/ui/revenue", paid_wired())]
    }
    fn widgets(&self) -> Vec<Widget> {
        vec![
            Widget::user("deals-card"),
            Widget::user("revenue-card").requires(paid_wired()),
        ]
    }
    fn schedules(&self) -> Vec<Schedule<Self>> {
        vec![
            Schedule::every(
                "digest",
                std::time::Duration::from_secs(3600),
                |_, _| async { Ok(()) },
            ),
            Schedule::every(
                "sync-revenue",
                std::time::Duration::from_secs(3600),
                |_, _| async { Ok(()) },
            )
            .requires_producer::<Paid>(),
        ]
    }
}

/// A whole module tied to `Paid`.
pub struct Addon;

#[async_trait::async_trait]
impl Module for Addon {
    type Config = ();
    fn name(&self) -> &'static str {
        "addon"
    }
    fn requires(&self) -> Requirements {
        paid_wired()
    }
    fn schedules(&self) -> Vec<Schedule<Self>> {
        vec![Schedule::every(
            "refresh",
            std::time::Duration::from_secs(3600),
            |_, _| async { Ok(()) },
        )]
    }
    fn routes(&self, _mc: &ModuleCtx<Self>) -> Option<ApiRouter<AppCtx>> {
        Some(ApiRouter::new().api_route("/", get(|| async { "addon" })))
    }
    fn frontend(&self) -> Option<Frontend> {
        Some(Frontend {
            user: Some(surface(&[NavEntry {
                label: "Addon",
                path: "/ui/addon",
            }])),
            operator: None,
            shared: &[],
        })
    }
}
